//! The `extensions` that a host gives a response, beside its `errors` and its `data`: of one
//! response, of each event of a stream, and of each message of a WebSocket that carries a
//! response. Nothing else has them.

mod http_kit;
mod hub_kit;
mod socket_kit;

use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use http_kit::{EVENTS, JSON, RESPONSE, Woken, asking, block_on, encoded, get, post, quoted, told};
use hub_kit::{Denied, Viewer};
use manifold_engine::{Budget, Context, Cut, Error, Request};
use manifold_http::{Answer, Frame, HttpRequest, HttpResponse, Socket};
use manifold_plan::{Reply, Step, Value};
use socket_kit::*;

fn object<const N: usize>(members: [(&str, Value); N]) -> Value {
    Value::Object(members.map(|(name, value)| (name.into(), value)).into())
}

/// Who asked, and what came of it: the points that were charged, or the step that refused it.
fn bill(context: &Context, reply: &Reply) -> Option<Value> {
    let came = match reply {
        Reply::Answered(response) => ("spent", i64::try_from(response.spent).unwrap().into()),
        Reply::Refused(refusal) => ("refused", Value::enumeration(&format!("{:?}", refusal.step))),
    };
    Some(object([("viewer", context.get::<Viewer>().map(|viewer| viewer.0).into()), came]))
}

/// `answer`, which is the JSON of a response, with the bill of ada as its last member.
fn billed(answer: &str, came: &str) -> String {
    format!(r#"{},"extensions":{{"viewer":"ada",{came}}}}}"#, answer.strip_suffix('}').unwrap())
}

/// The response with this data and no errors, for so many points.
fn paid(data: &str, spent: u32) -> String {
    billed(&format!(r#"{{"data":{data}}}"#), &format!(r#""spent":{spent}"#))
}

/// The response to a request that was refused at this step, with its errors.
fn turned_down(errors: &str, step: Step) -> String {
    billed(&format!(r#"{{"errors":{errors}}}"#), &format!(r#""refused":"{step:?}""#))
}

fn ada() -> Context {
    Context::new().with(Viewer("ada"))
}

/// What `http` is answered with as one response, which a client that says nothing of events is
/// served as well.
#[track_caller]
fn whole<'a>(kit: &'a Kit, http: HttpRequest<'_>, request: Request<'a>) -> (HttpResponse, Option<Reply>) {
    let (response, reply) = block_on(kit.endpoint.answer(http, request));
    let Answer::Whole(served, _) = block_on(kit.endpoint.serve(http, request)) else { panic!("{http:?}\nis answered with events") };
    assert_eq!(served, response, "{http:?}");
    (response, reply)
}

/// The answers in the stream that `http` is served, with the reply that each was written from.
#[track_caller]
fn stream<'a>(kit: &'a Kit, http: HttpRequest<'_>, request: Request<'a>) -> Vec<(String, Option<Reply>)> {
    let Answer::Events(mut body) = block_on(kit.endpoint.serve(HttpRequest { accept: Some(EVENTS), ..http }, request)) else { panic!("{http:?}\nis answered with one response") };
    let (mut answers, mut complete) = (Vec::new(), false);
    while let Some((piece, reply)) = block_on(body.next()) {
        let (mut said, last) = told(&piece);
        complete |= last;
        answers.extend(said.pop().map(|answer| (answer, reply)));
        assert!(said.is_empty(), "a piece is one event");
    }
    assert!(complete, "{http:?}\nis never told that it was everything");
    answers
}

/// The same without the replies, for `document`.
#[track_caller]
fn streamed<'a>(kit: &'a Kit, document: &str, request: Request<'a>) -> Vec<String> {
    stream(kit, post(&asking(document)), request).into_iter().map(|(answer, _)| answer).collect()
}

/// Requests that the service refuses: the payload, the step, and the errors.
fn refused() -> Vec<(String, Step, String)> {
    let two = "query A { hello } query B { hello }";
    vec![
        (asking("{ hello"), Step::Syntax, reason("expected a field, `...` or `}`, found the end of the document", 8)),
        (asking("{ nothing }"), Step::Validation, reason("type `Query` has no field `nothing`", 3)),
        (asking(two), Step::Operation, r#"[{"message":"the document has several operations: the request has to name one"}]"#.to_owned()),
        (asking("query ($n: Int!) { paid(number: $n) }"), Step::Variables, reason("variable `$n` of type `Int!` is given no value", 8)),
    ]
}

/// The same for what can go wrong where a subscription opens.
fn not_opened() -> Vec<(String, Step, String)> {
    vec![(asking(r#"subscription { refuse(with: "no") }"#), Step::Source, reason("no", 16)), (asking(r#"subscription { deny(code: "FORBIDDEN") }"#), Step::Source, reason("not for you", 16))]
}

// ---- One response -----------------------------------------------------------------------

/// They are the last member of the response, whatever is in it, by either method and in either
/// media type. The status is what it is without them.
#[test]
fn one_response() {
    let kit = Kit::with(|endpoint| endpoint.reply_extensions(bill));
    let (context, error) = (ada(), |message: &str, column: usize, field: &str| reason(message, column).replace("}]}]", &format!(r#"}}],"path":["{field}"]}}]"#)));
    for (document, status, body) in [
        ("{ hello }", 200, paid(HELLO, 0)),
        // What was charged is in the reply.
        ("{ paid(number: 1) more: paid(number: 2) }", 200, paid(r#"{"paid":1,"more":2}"#, 10)),
        (r#"{ paid(number: 1) fail(with: "no") }"#, 294, billed(&format!(r#"{{"errors":{},"data":{{"paid":1,"fail":null}}}}"#, error("no", 19, "fail")), r#""spent":5"#)),
        (r#"{ must(with: "no") }"#, 294, billed(&format!(r#"{{"errors":{},"data":null}}"#, error("no", 3, "must")), r#""spent":0"#)),
    ] {
        let (body_of_post, query) = (asking(document), format!("query={}", encoded(document)));
        for http in [post(&body_of_post), get(&query)] {
            for (accept, media, status) in [(None, RESPONSE, status), (Some("application/json"), JSON, 200)] {
                let (response, reply) = whole(&kit, HttpRequest { accept, ..http }, Request::new(&context));
                assert_eq!((response.status, response.content_type, String::from_utf8(response.body).unwrap()), (status, media, body.clone()), "{http:?}");
                assert!(matches!(reply, Some(Reply::Answered(_))), "{http:?}");
            }
        }
    }
    let (response, _) = block_on(kit.endpoint.answer(post(&asking("mutation { add(by: 2) }")), Request::new(&context)));
    assert_eq!(String::from_utf8(response.body).unwrap(), paid(r#"{"add":2}"#, 0));
}

/// A request that the service refused has a reply as well, and it has no data.
#[test]
fn a_request_that_the_service_refused() {
    let (kit, context) = (Kit::with(|endpoint| endpoint.reply_extensions(bill)), ada());
    for (payload, step, errors) in refused() {
        let (response, reply) = whole(&kit, post(&payload), Request::new(&context));
        assert_eq!(response.status, if step == Step::Syntax { 400 } else { 422 }, "{payload}");
        assert_eq!(String::from_utf8(response.body).unwrap(), turned_down(&errors, step));
        assert!(matches!(reply, Some(Reply::Refused(refusal)) if refusal.step == step), "{payload}");
    }
}

// ---- A stream of events -----------------------------------------------------------------

/// Each event has its own, for what its own answer was charged. `complete` has no data to have
/// them in.
#[test]
fn each_event_of_a_stream() {
    let (kit, context) = (Kit::with(|endpoint| endpoint.reply_extensions(bill)), ada());
    (1..4).for_each(|number| kit.hub.send("a", number));
    kit.hub.end("a");
    let document = r#"subscription { listen(to: "a") { paid half more: paid } }"#;
    let half = |number: i32| {
        let error = format!(r#"{{"message":"{number} is odd","locations":[{{"line":1,"column":39}}],"path":["listen","half"]}}"#);
        billed(&format!(r#"{{"errors":[{error}],"data":{{"listen":{{"paid":{number},"half":null,"more":{number}}}}}}}"#), r#""spent":6"#)
    };
    let request = Request::new(&context);
    assert_eq!(streamed(&kit, document, request), [half(1), paid(r#"{"listen":{"paid":2,"half":1,"more":2}}"#, 6), half(3)]);

    // A subscription without events has an answer to nothing, and a query has one.
    assert_eq!(streamed(&kit, "subscription { count(to: 0) }", request), [""; 0]);
    assert_eq!(streamed(&kit, "{ paid(number: 7) }", request), [paid(r#"{"paid":7}"#, 5)]);
}

#[test]
fn a_refusal_in_a_stream() {
    let (kit, context) = (Kit::with(|endpoint| endpoint.reply_extensions(bill)), ada());
    for (payload, step, errors) in refused().into_iter().chain(not_opened()) {
        let [(answer, Some(Reply::Refused(refusal)))] = &stream(&kit, post(&payload), Request::new(&context))[..] else { panic!("there is one refusal for {payload}") };
        assert_eq!((answer, refusal.step), (&turned_down(&errors, step), step), "{payload}");
    }
}

// ---- A WebSocket ------------------------------------------------------------------------

#[test]
fn each_next_of_a_socket() {
    let (kit, context) = (Kit::with(|endpoint| endpoint.reply_extensions(bill)), ada());
    let mut socket = kit.connect_with(Request::new(&context));
    socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { paid } }"#));
    socket.receive(&subscribe("2", "{ a: paid(number: 1) b: paid(number: 2) }"));
    assert_eq!(said(&mut socket), [next("2", &paid(r#"{"a":1,"b":2}"#, 10)), complete("2")]);
    (1..3).for_each(|number| kit.hub.send("a", number));
    kit.hub.end("a");
    let event = |number: i32| next("1", &paid(&format!(r#"{{"listen":{{"paid":{number}}}}}"#), 3));
    assert_eq!(said(&mut socket), [event(1), event(2), complete("1")]);
}

/// The payload of an `error` is a list of errors, as the protocol has it, and has no room for
/// anything beside them. The function is not asked, for nobody would hear what it says.
#[test]
fn an_error_of_a_socket_has_none() {
    let kit = Kit::with(|endpoint| endpoint.reply_extensions(|_, reply| panic!("nobody is told of {reply:?}")));
    let mut socket = kit.connect();
    for (payload, step, errors) in refused().into_iter().chain(not_opened()) {
        socket.receive(&subscribe_with("1", &payload));
        let (frame, reply) = block_on(socket.next());
        assert_eq!(line(frame), error("1", &errors), "{payload}");
        assert!(matches!(reply, Some(Reply::Refused(refusal)) if refusal.step == step), "{payload}");
    }
}

// ---- What they are ----------------------------------------------------------------------

/// Every answer of each way to ask, where there is a field that fails and a request that is refused.
fn everything(kit: &Kit) -> Vec<String> {
    let documents = ["{ hello }", r#"{ hello fail(with: "no") }"#, "{ nothing }"];
    let mut answers: Vec<String> = documents.iter().map(|document| String::from_utf8(whole(kit, post(&asking(document)), Request::default()).0.body).unwrap()).collect();
    answers.extend(documents.iter().chain(&["subscription { count(to: 2) }"]).flat_map(|document| streamed(kit, document, Request::default())));
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", "subscription { count(to: 2) }"));
    answers.extend(said(&mut socket).iter().filter_map(|text| Some(text.split_once(r#""payload":"#)?.1.strip_suffix('}')?.to_owned())));
    answers
}

/// The specification has a map there.
#[test]
fn an_object_is_written_and_nothing_else() {
    let plain = everything(&Kit::new());
    assert_eq!(plain.len(), 10, "{plain:#?}");
    let given = [None, Some(Value::Null), Some("x".into()), Some(1.into()), Some(true.into()), Some(Value::enumeration("X")), Some(Value::List(vec![object([("a", 1.into())])]))];
    for value in given {
        let kept = value.clone();
        assert_eq!(everything(&Kit::with(move |endpoint| endpoint.reply_extensions(move |_, _| kept.clone()))), plain, "{value:?}");
    }
    for (value, written) in [(object([]), "{}"), (object([("b", vec![1, 2].into()), ("a", object([("c", "\"\n".into())]))]), r#"{"b":[1,2],"a":{"c":"\"\u000a"}}"#)] {
        let extended: Vec<String> = plain.iter().map(|answer| format!(r#"{},"extensions":{written}}}"#, answer.strip_suffix('}').unwrap())).collect();
        let found = everything(&Kit::with(move |endpoint| endpoint.reply_extensions(move |_, _| Some(value.clone()))));
        assert_eq!(found.iter().map(|answer| answer.replace("\\n", "\\u000a")).collect::<Vec<_>>(), extended);
    }
}

/// The extensions of an error are in the error, and those of the response after everything else.
#[test]
fn beside_those_of_an_error() {
    let code = |error: &Error| Some(object([("code", error.source::<Denied>()?.code.clone().into())]));
    let kit = Kit::with(|endpoint| endpoint.error_extensions(code).reply_extensions(bill));
    let (context, document) = (ada(), r#"{ deny(code: "MINE") paid(number: 1) }"#);
    let errors = r#"[{"message":"not for you","locations":[{"line":1,"column":3}],"path":["deny"],"extensions":{"code":"MINE"}}]"#;
    let expected = billed(&format!(r#"{{"errors":{errors},"data":{{"deny":null,"paid":1}}}}"#), r#""spent":5"#);
    let (response, _) = whole(&kit, post(&asking(document)), Request::new(&context));
    assert_eq!(String::from_utf8(response.body).unwrap(), expected);
    assert_eq!(streamed(&kit, document, Request::new(&context)), std::slice::from_ref(&expected));
    let mut socket = kit.connect_with(Request::new(&context));
    socket.receive(&subscribe("1", document));
    assert_eq!(said(&mut socket), [next("1", &expected), complete("1")]);

    // And in a refusal, which has both too.
    let errors = r#"[{"message":"not for you","locations":[{"line":1,"column":16}],"extensions":{"code":"YOURS"}}]"#;
    assert_eq!(streamed(&kit, r#"subscription { deny(code: "YOURS") }"#, Request::new(&context)), [turned_down(errors, Step::Source)]);
}

/// It is one setting among others, given in any order, and given again it is another.
#[test]
fn the_function_that_is_given_last_counts() {
    let context = ada();
    let twice = Kit::with(|endpoint| endpoint.reply_extensions(|_, _| panic!("this one was replaced")).error_extensions(|_| None).reply_extensions(bill).partial_status(200));
    let once = Kit::with(|endpoint| endpoint.partial_status(200).reply_extensions(bill));
    for kit in [twice, once] {
        let (response, _) = whole(&kit, post(&asking("{ hello }")), Request::new(&context));
        assert_eq!(String::from_utf8(response.body).unwrap(), paid(HELLO, 0));
    }
}

// ---- What the function is given ---------------------------------------------------------

/// Requests of several callers run on one endpoint beside each other, and each answer is made with
/// the context of its own.
#[test]
fn the_context_is_that_of_the_request() {
    let kit = Kit::with(|endpoint| endpoint.reply_extensions(bill));
    let [ada, bob] = ["ada", "bob"].map(|name| Context::new().with(Viewer(name)));
    let viewer = |name: &str| format!(r#"{{"data":{{"viewer":"{name}"}},"extensions":{{"viewer":"{name}","spent":0}}}}"#);
    let asked = asking("{ viewer }");
    // Both are there before either is answered.
    let [one, other] = [&ada, &bob].map(|context| kit.endpoint.answer(post(&asked), Request::new(context)));
    assert_eq!(String::from_utf8(block_on(other).0.body).unwrap(), viewer("bob"));
    assert_eq!(String::from_utf8(block_on(one).0.body).unwrap(), viewer("ada"));

    let mut sockets = [&ada, &bob].map(|context| kit.connect_with(Request::new(context)));
    for socket in &mut sockets {
        socket.receive(&subscribe("1", r#"subscription { listen(to: "a") { viewer } }"#));
    }
    for (socket, name) in sockets.iter_mut().zip(["ada", "bob"]) {
        kit.hub.send("a", 1);
        let expected = format!(r#"{{"data":{{"listen":{{"viewer":"{name}"}}}},"extensions":{{"viewer":"{name}","spent":0}}}}"#);
        assert_eq!(said(socket), [next("1", &expected)]);
    }

    // And one that says nothing of who it is has nobody.
    let (response, _) = whole(&kit, post(&asking("{ hello }")), Request::default());
    assert_eq!(String::from_utf8(response.body).unwrap(), format!(r#"{{"data":{HELLO},"extensions":{{"viewer":null,"spent":0}}}}"#));
}

/// An endpoint that writes down each reply that it is asked about.
fn logging() -> (Kit, Arc<Mutex<Vec<String>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let kept = log.clone();
    let kit = Kit::with(move |endpoint| {
        endpoint.reply_extensions(move |_, reply| {
            kept.lock().unwrap().push(format!("{reply:?}"));
            None
        })
    });
    (kit, log)
}

/// It is asked about the very reply that comes beside what is sent, and once for each.
#[test]
fn each_reply_is_asked_about_once() {
    let (kit, log) = logging();
    let take = || std::mem::take(&mut *log.lock().unwrap());
    let bodies: Vec<String> = refused().into_iter().map(|(payload, ..)| payload).chain([asking("{ paid(number: 1) }"), asking(r#"{ fail(with: "no") }"#)]).collect();
    for body in &bodies {
        let (_, reply) = block_on(kit.endpoint.answer(post(body), Request::default()));
        assert_eq!(take(), [format!("{:?}", reply.unwrap())], "{body}");
    }

    let streams = not_opened().into_iter().map(|(payload, ..)| payload).chain([asking("subscription { count(to: 3) }"), asking("subscription { count(to: 0) }")]);
    for body in bodies.iter().cloned().chain(streams) {
        let replies: Vec<String> = stream(&kit, post(&body), Request::default()).into_iter().map(|(_, reply)| format!("{:?}", reply.unwrap())).collect();
        assert_eq!(take(), replies, "{body}");
    }

    // A refusal is an `error` here, and nobody asks about it.
    let (mut socket, mut replies) = (kit.connect(), Vec::new());
    for (id, document) in [("1", "subscription { count(to: 3) }"), ("2", "{ paid(number: 1) }"), ("3", "{ nothing }"), ("4", r#"subscription { refuse(with: "no") }"#)] {
        socket.receive(&subscribe(id, document));
    }
    while let Poll::Ready((frame, reply)) = Arc::new(Woken::default()).poll(pin!(socket.next())) {
        let Frame::Text(text) = frame else { panic!("the connection is closed: {frame:?}") };
        replies.extend(reply.filter(|_| text.contains(r#""type":"next""#)).map(|reply| format!("{reply:?}")));
    }
    assert_eq!((take(), replies.len()), (replies, 4));
}

/// There is no reply before there is an answer, and none to what was given up.
#[test]
fn a_request_that_is_not_answered_is_not_asked_about() {
    let (kit, log) = logging();
    let waits = asking(&wait("a"));
    let mut answer = Box::pin(kit.endpoint.answer(post(&waits), Request::default()));
    assert!(Arc::new(Woken::default()).poll(answer.as_mut()).is_pending());
    drop(answer);
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", &wait("a")));
    assert_eq!(said(&mut socket), [""; 0]);
    socket.receive(&complete("1"));
    assert_eq!(said(&mut socket), [""; 0]);
    assert_eq!(*log.lock().unwrap(), [""; 0]);
}

/// What was charged is there also where there were too few points: for what was paid for before
/// they were gone.
#[test]
fn what_was_charged_of_a_budget() {
    let (kit, context) = (Kit::with(|endpoint| endpoint.reply_extensions(bill)), ada());
    let request = Request::new(&context).budget(Budget { points: 7, ..Budget::UNLIMITED });
    let (response, reply) = whole(&kit, post(&asking("{ a: paid(number: 1) b: paid(number: 2) }")), request);
    let Some(Reply::Answered(reply)) = reply else { panic!("it ran") };
    assert_eq!((reply.spent, reply.cut), (5, Some(Cut::Points)));
    let body = String::from_utf8(response.body).unwrap();
    assert!(body.ends_with(r#""data":null,"extensions":{"viewer":"ada","spent":5}}"#), "{body}");
}

// ---- What the endpoint refuses itself ---------------------------------------------------

/// The service was not asked, so there is no reply to ask about: the answer is, to the byte, that of
/// an endpoint that gives no extensions.
#[test]
fn what_the_endpoint_refuses_has_none() {
    let (plain, kit) = (Kit::new(), Kit::with(|endpoint| endpoint.reply_extensions(|_, reply| panic!("there is no reply, and it is {reply:?}"))));
    let (asked, mutation) = (asking("{ hello }"), format!("query={}", encoded("mutation { add(by: 1) }")));
    let listen = asking("subscription { count(to: 1) }");
    let hash = format!(r#"{{"extensions":{{"persistedQuery":{{"version":1,"sha256Hash":{}}}}}}}"#, quoted("ab"));
    for (status, http) in [
        (405, HttpRequest { method: "PUT", ..post(&asked) }),
        (405, get(&mutation)),
        (406, HttpRequest { accept: Some("text/html"), ..post(&asked) }),
        (415, HttpRequest { content_type: None, ..post(&asked) }),
        (400, post("{")),
        (422, post("{}")),
        (422, post(r#"{"query":1}"#)),
        (422, post(&listen)),
        (422, post(r#"{"documentId":"1"}"#)),
        (200, post(&hash)),
    ] {
        let (response, reply) = whole(&kit, http, Request::default());
        assert_eq!((response.status, reply.is_none()), (status, true), "{http:?}");
        assert_eq!(response, whole(&plain, http, Request::default()).0, "{http:?}");
        // In a stream, where that is how it is said: a subscription is answered there.
        if !matches!(status, 405 | 406 | 415) && http.body != listen.as_bytes() {
            let [(answer, None)] = &stream(&kit, http, Request::default())[..] else { panic!("{http:?}\nhas a reply") };
            assert_eq!(answer.as_bytes(), response.body, "{http:?}");
        }
    }

    // An operation too many, and a document that is not known.
    let mut socket = kit.connect().limit(0);
    socket.receive(&subscribe("1", "{ hello }"));
    assert_eq!(said(&mut socket), [too_many("1", 0)]);
    let mut socket: Socket<'_> = kit.connect();
    socket.receive(&subscribe_with("1", r#"{"documentId":"1"}"#));
    let [said] = &said(&mut socket)[..] else { panic!("there is one `error`") };
    assert!(said.starts_with(r#"{"id":"1","type":"error","payload":[{"message":"#) && said.ends_with("}]}"), "{said}");
}
