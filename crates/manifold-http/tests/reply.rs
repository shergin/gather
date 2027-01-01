//! The reply that comes beside the response: what a server logs and bills by. There is one for
//! each request that got to the service, whether it ran or was refused there.

mod http_kit;

use std::fmt;

use http_kit::{JSON, Kit, RESPONSE, TEXT, asking, block_on, encoded, get, post};
use manifold::{Failure, Object, Schema, resolvers};
use manifold_engine::{Budget, Cut, Error, ErrorKind, Request, Response, Stop};
use manifold_http::{Answer, Endpoint, HttpRequest, HttpResponse};
use manifold_plan::{Refusal, Reply, Step, Value};

/// The `Accept` header of a client of each media type.
const CLIENTS: [&str; 2] = ["application/graphql-response+json", "application/json, application/graphql-response+json;q=0.5"];

/// The response to `http` and its reply. The response is, to the byte, what is written from the
/// reply, if there is one. A client that does not take events is served the same response, and
/// it comes with the same reply: each is asked for of an endpoint that `make` makes.
#[track_caller]
fn both(make: &dyn Fn() -> Endpoint, http: HttpRequest<'_>, request: &dyn Fn() -> Request<'static>) -> (HttpResponse, Option<Reply>) {
    let (response, reply) = block_on(make().answer(http, request()));
    if let Some(reply) = &reply {
        assert_eq!(response.body, reply.to_json_with(&code, None), "{http:?}");
    }
    let Answer::Whole(served, told) = block_on(make().serve(http, request())) else { panic!("{http:?}\nis answered with events") };
    assert_eq!(response, served, "{http:?}");
    assert_eq!(format!("{reply:?}"), format!("{told:?}"), "{http:?}");
    (response, reply)
}

/// The same for `document`, asked for with a `POST` and with a `GET` by a client of each media
/// type. All of the replies are checked, and the statuses and media types are returned.
#[track_caller]
fn each_way(make: &dyn Fn() -> Endpoint, document: &str, request: &dyn Fn() -> Request<'static>, check: &dyn Fn(&HttpResponse, Option<Reply>)) -> Vec<(u16, &'static str)> {
    let (body, query) = (asking(document), format!("query={}", encoded(document)));
    let mut found = Vec::new();
    for http in [post(&body), get(&query)] {
        for accept in CLIENTS {
            let (response, reply) = both(make, HttpRequest { accept: Some(accept), ..http }, request);
            found.push((response.status, response.content_type));
            check(&response, reply);
        }
    }
    found
}

#[track_caller]
fn answered(reply: Option<Reply>) -> Response {
    match reply {
        Some(Reply::Answered(response)) => response,
        other => panic!("it ran, and the reply is {other:?}"),
    }
}

#[track_caller]
fn refused(reply: Option<Reply>) -> Refusal {
    match reply {
        Some(Reply::Refused(refusal)) => refusal,
        other => panic!("the service refused it, and the reply is {other:?}"),
    }
}

// ---- A schema with costs and with failures that keep something ---------------------------

/// What an application fails with.
#[derive(Debug, PartialEq)]
struct Denied {
    code: &'static str,
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not for you")
    }
}

#[derive(Object)]
struct Query;

#[resolvers]
impl Query {
    fn free(&self) -> i32 {
        1
    }

    #[graphql(cost = 5)]
    async fn paid(&self, #[graphql(default = 0)] n: i32) -> Option<i32> {
        Some(n)
    }

    fn secret(&self) -> Result<Option<i32>, Failure> {
        Err(Failure::of(Denied { code: "FORBIDDEN" }))
    }

    fn plain(&self) -> Result<Option<i32>, String> {
        Err("gone".to_owned())
    }

    async fn stuck(&self) -> Option<i32> {
        std::future::pending().await
    }
}

/// What an error has as its `extensions`.
fn code(error: &Error) -> Option<Value> {
    let code = error.source::<Denied>()?.code;
    Some(Value::Object(vec![("code".into(), code.into())]))
}

fn endpoint() -> Endpoint {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = b.build().unwrap_or_else(|error| panic!("{error}")).serve().query(Query).build().unwrap_or_else(|errors| panic!("{errors}"));
    Endpoint::new(service).error_extensions(code)
}

const RAN: [(u16, &str); 4] = [(200, RESPONSE), (200, JSON), (200, RESPONSE), (200, JSON)];
const FAILED: [(u16, &str); 4] = [(294, RESPONSE), (200, JSON), (294, RESPONSE), (200, JSON)];

// ---- A request that ran -----------------------------------------------------------------

#[test]
fn what_a_request_was_charged() {
    let ways = each_way(&endpoint, "{ free paid more: paid(n: 2) }", &Request::default, &|response, reply| {
        let reply = answered(reply);
        assert_eq!((reply.spent, reply.cut, reply.errors.len()), (10, None, 0));
        assert_eq!(reply.data, br#"{"free":1,"paid":0,"more":2}"#);
        assert_eq!(response.body, br#"{"data":{"free":1,"paid":0,"more":2}}"#);
    });
    assert_eq!(ways, RAN);
    each_way(&endpoint, "{ free }", &Request::default, &|_, reply| assert_eq!(answered(reply).spent, 0));
}

#[test]
fn a_request_that_was_cut_short() {
    let budget = || Request::default().budget(Budget { points: 5, ..Budget::UNLIMITED });
    let ways = each_way(&endpoint, "{ free paid }", &budget, &|_, reply| {
        let reply = answered(reply);
        assert_eq!((reply.spent, reply.cut), (5, None));
    });
    assert_eq!(ways, RAN);

    let budget = || Request::default().budget(Budget { points: 4, ..Budget::UNLIMITED });
    let ways = each_way(&endpoint, "{ free paid }", &budget, &|_, reply| {
        let reply = answered(reply);
        assert_eq!((reply.spent, reply.cut), (0, Some(Cut::Points)));
        assert_eq!(reply.errors.iter().map(|error| (error.kind, error.path_json())).collect::<Vec<_>>(), [(ErrorKind::Cut, r#"["paid"]"#.to_owned())]);
        assert_eq!(reply.data, br#"{"free":1,"paid":null}"#);
    });
    assert_eq!(ways, FAILED);

    let budget = || Request::default().budget(Budget { bytes: 3, ..Budget::UNLIMITED });
    each_way(&endpoint, "{ free paid }", &budget, &|_, reply| assert_eq!(answered(reply).cut, Some(Cut::Bytes)));
}

/// A stop is told of in the reply, with what was charged before it.
#[test]
fn a_request_that_was_stopped() {
    let (endpoint, body, stop) = (endpoint(), asking("{ free paid stuck }"), Stop::new());
    let mut answer = Box::pin(endpoint.answer(post(&body), Request::default().stop(&stop)));
    let mut poll = || answer.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
    assert!(poll().is_pending());
    stop.now();
    let std::task::Poll::Ready((response, reply)) = poll() else { panic!("a request that is stopped answers") };
    let reply = answered(reply);
    assert_eq!((response.status, reply.spent, reply.cut), (294, 5, Some(Cut::Stop)));
    assert!(response.body.ends_with(br#""data":{"free":1,"paid":0,"stuck":null}}"#), "{}", String::from_utf8_lossy(&response.body));
}

/// The errors have what they kept, which the response shows as much of as `extensions` says.
#[test]
fn errors_with_what_they_kept() {
    let ways = each_way(&endpoint, "{ secret plain free }", &Request::default, &|response, reply| {
        let reply = answered(reply);
        let found: Vec<_> = reply.errors.iter().map(|error| (&*error.message, error.path_json(), error.source::<Denied>())).collect();
        assert_eq!(found, [("not for you", r#"["secret"]"#.to_owned(), Some(&Denied { code: "FORBIDDEN" })), ("gone", r#"["plain"]"#.to_owned(), None)]);
        assert_eq!(
            String::from_utf8_lossy(&response.body),
            r#"{"errors":[{"message":"not for you","locations":[{"line":1,"column":3}],"path":["secret"],"extensions":{"code":"FORBIDDEN"}},{"message":"gone","locations":[{"line":1,"column":10}],"path":["plain"]}],"data":{"secret":null,"plain":null,"free":1}}"#
        );
    });
    assert_eq!(ways, FAILED);

    // Errors that are not listed are counted.
    let budget = || Request::default().budget(Budget { errors: 1, ..Budget::UNLIMITED });
    each_way(&endpoint, "{ secret plain }", &budget, &|_, reply| {
        let reply = answered(reply);
        assert_eq!((reply.errors.len(), reply.unlisted), (1, 1));
    });
}

#[test]
fn a_mutation_has_a_reply() {
    let (kit, body) = (Kit::new(), asking("mutation { add(by: 2) count }"));
    let (response, reply) = block_on(kit.endpoint.answer(post(&body), Request::default()));
    assert_eq!((response.status, answered(reply).data), (200, br#"{"add":2,"count":2}"#.to_vec()));
    assert_eq!(kit.count(), 2);
}

// ---- One that did not -------------------------------------------------------------------

#[test]
fn a_request_that_the_service_refused() {
    for (document, status, step, says) in [
        ("{ free", 400, Step::Syntax, "expected"),
        ("{ no }", 422, Step::Validation, "type `Query` has no field `no`"),
        ("query A { free } query B { free }", 422, Step::Operation, "operation"),
    ] {
        let ways = each_way(&endpoint, document, &Request::default, &|response, reply| {
            let refusal = refused(reply);
            assert_eq!((refusal.step, refusal.errors.len()), (step, 1), "{document}");
            assert!(refusal.errors[0].message().contains(says), "{refusal:?}");
            // The response was written from it.
            assert_eq!(response.body, Reply::Refused(refusal).to_json());
        });
        assert_eq!(ways, [(status, RESPONSE), (status, JSON), (status, RESPONSE), (status, JSON)], "{document}");
    }
}

/// Variables are read when the operation is to run, which is as far as this one got.
#[test]
fn a_request_whose_variables_the_service_refused() {
    let document = "query ($n: Int!) { paid(n: $n) }";
    let body = format!(r#"{{"query":{},"variables":{{"n":"one"}}}}"#, http_kit::quoted(document));
    let query = format!("query={}&variables={}", encoded(document), encoded(r#"{"n":"one"}"#));
    // In a URL they are a text of their own, which the service finds is not JSON.
    let not_json = format!("query={}&variables=NONSENSE", encoded(document));
    for http in [post(&body), get(&query), get(&not_json)] {
        for (accept, media) in CLIENTS.into_iter().zip([RESPONSE, JSON]) {
            let (response, reply) = both(&endpoint, HttpRequest { accept: Some(accept), ..http }, &Request::default);
            assert_eq!((response.status, response.content_type), (422, media));
            assert_eq!(refused(reply).step, Step::Variables);
        }
    }
}

/// There is no place in the document to point at, and what else is wrong with the request is not
/// looked for: the same is said whatever its variables are.
#[test]
fn a_subscription_that_is_asked_for_as_one_response() {
    let document = "subscription A($to: Int!) { ticks(to: $to) } query B { hello }";
    let said = "a subscription is answered with a stream of events, which one response has no room for: ask for it with `Accept: text/event-stream`, or over a WebSocket";
    let kit = Kit::new();
    for variables in ["null", "{}", r#"{"to":1}"#, r#"{"to":"no"}"#] {
        let asked = |name: &str| format!(r#"{{"query":{},"operationName":"{name}","variables":{variables}}}"#, http_kit::quoted(document));
        for (accept, media) in CLIENTS.into_iter().zip([RESPONSE, JSON]) {
            let (response, reply) = both(&|| Kit::new().endpoint, HttpRequest { accept: Some(accept), ..post(&asked("A")) }, &Request::default);
            assert_eq!((response.status, response.content_type, response.allow), (422, media, None));
            assert_eq!(String::from_utf8(response.body).unwrap(), format!(r#"{{"errors":[{{"message":"{said}"}}]}}"#));
            assert!(reply.is_none(), "{reply:?}");
        }
        // It goes by the operation that is asked for, and not by what else the document has.
        let (response, reply) = block_on(kit.endpoint.answer(post(&asked("B")), Request::default()));
        assert_eq!((response.status, answered(reply).data), (200, br#"{"hello":"hello, world"}"#.to_vec()));
    }
}

/// The method, the headers and the parameters are the endpoint's to refuse, and the service
/// was not asked. So is a mutation by `GET`, and a subscription, whose documents are all right.
#[test]
fn a_request_that_never_got_to_the_service() {
    let asked = asking("{ hello }");
    let mutation = format!("query={}", encoded("mutation { count }"));
    let subscription = asking("subscription { ticks }");
    let kit = || Kit::new().endpoint;
    for (status, http) in [
        (405, HttpRequest { method: "PUT", ..post(&asked) }),
        (405, get(&mutation)),
        (406, HttpRequest { accept: Some("text/html"), ..post(&asked) }),
        (415, HttpRequest { content_type: None, ..post(&asked) }),
        (415, HttpRequest { content_type: Some("text/plain"), ..post(&asked) }),
        (400, post("{")),
        (400, post(&b"\xff"[..])),
        (422, post("{}")),
        (422, post("[]")),
        (422, post(r#"{"query":1}"#)),
        (422, get("")),
        (422, post(&subscription)),
        (422, get("query=subscription%7Bticks%7D")),
    ] {
        for (accept, media) in CLIENTS.into_iter().zip([RESPONSE, JSON]) {
            let (http, media) = if status == 406 { (http, TEXT) } else { (HttpRequest { accept: Some(accept), ..http }, media) };
            let (response, reply) = both(&kit, http, &Request::default);
            assert_eq!((response.status, response.content_type), (status, media), "{http:?}");
            assert!(reply.is_none(), "{http:?}\nhas the reply {reply:?}");
        }
    }
}
