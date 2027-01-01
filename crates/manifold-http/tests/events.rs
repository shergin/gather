//! The stream of server-sent events that answers a request, and which requests have one. It is
//! held to the GraphQL over SSE protocol, in the mode that it calls distinct connections, and read
//! as the HTML standard has a client read it.

mod http_kit;
mod hub_kit;

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;

use http_kit::{EVENTS, Event, JSON, Json, RESPONSE, Random, Woken, asking, block_on, encoded, events, get, post, quoted, told};
use hub_kit::{Kit, Viewer};
use manifold_engine::{Budget, Context, Error, Request, Stop};
use manifold_http::{Answer, Endpoint, EventBody, HttpRequest, HttpResponse};
use manifold_plan::{Reply, Step, Value};

/// What the client urql sends with every query and mutation, and what with a subscription.
const URQL: &str = "application/graphql-response+json, application/graphql+json, application/json, text/event-stream, multipart/mixed";
const URQL_SUBSCRIPTION: &str = "text/event-stream, multipart/mixed";

const COMPLETE: &str = "event: complete\ndata: \n\n";

/// The event `next` with this answer, in which there is no line break.
fn next(answer: &str) -> String {
    format!("event: next\ndata: {answer}\n\n")
}

/// The same for an answer that has data and no errors.
fn data(data: &str) -> String {
    next(&format!(r#"{{"data":{data}}}"#))
}

/// The answer to a request that is refused for one reason, at a place in the first line of its
/// document.
fn refusal(message: &str, column: usize) -> String {
    format!(r#"{{"errors":[{{"message":{},"locations":[{{"line":1,"column":{column}}}]}}]}}"#, quoted(message))
}

/// The stream that `http` is answered with.
#[track_caller]
fn served<'a>(kit: &'a Kit, http: HttpRequest<'_>, request: Request<'a>) -> EventBody<'a> {
    match block_on(kit.endpoint.serve(http, request)) {
        Answer::Events(body) => body,
        Answer::Whole(response, _) => panic!("{http:?}\nis answered with {response:?}"),
    }
}

/// The stream for `document`, asked for with a `POST` by a client that takes events only.
#[track_caller]
fn stream<'a>(kit: &'a Kit, document: &str) -> EventBody<'a> {
    stream_within(kit, document, Request::default())
}

#[track_caller]
fn stream_within<'a>(kit: &'a Kit, document: &str, request: Request<'a>) -> EventBody<'a> {
    served(kit, HttpRequest { accept: Some(EVENTS), ..post(&asking(document)) }, request)
}

/// Every piece that there is, until the body ends or there is none for now.
#[track_caller]
fn pieces(body: &mut EventBody<'_>) -> Vec<Vec<u8>> {
    let (woken, mut pieces) = (Arc::new(Woken::default()), Vec::new());
    while let Poll::Ready(Some(piece)) = woken.poll(pin!(body.next())) {
        pieces.push(piece);
        assert!(pieces.len() < 1_000, "there is no end to it");
    }
    pieces
}

/// The same as one text.
#[track_caller]
fn sent(body: &mut EventBody<'_>) -> String {
    String::from_utf8(pieces(body).concat()).expect("an event stream is UTF-8")
}

// ---- Reading a stream -------------------------------------------------------------------

/// The reader of these tests, by the examples of the HTML standard and by its rules, whichever of
/// the three ways the lines end.
#[test]
fn a_stream_is_read_as_the_standard_says() {
    let event = |ty: &str, data: &str, id: &str| Event { ty: ty.to_owned(), data: data.to_owned(), id: id.to_owned() };
    for (stream, expected) in [
        ("data: YHOO\ndata: +2\ndata: 10\n\n", vec![event("message", "YHOO\n+2\n10", "")]),
        (": test stream\n\ndata: first event\nid: 1\n\ndata:second event\nid\n\ndata:  third event\n\n", {
            vec![event("message", "first event", "1"), event("message", "second event", ""), event("message", " third event", "")]
        }),
        // The last of these has no empty line after it.
        ("data\n\ndata\ndata\n\ndata:", vec![event("message", "", ""), event("message", "\n", "")]),
        ("data:test\n\ndata: test\n\n", vec![event("message", "test", ""), event("message", "test", "")]),
        ("event: add\ndata: 73857293\n\nevent: remove\ndata: 2153\n\n", vec![event("add", "73857293", ""), event("remove", "2153", "")]),
        // An event without data is none, and its type is not the next one's.
        ("event: a\n\ndata: 1\n\n\n\n", vec![event("message", "1", "")]),
        ("event: a\ndata: \n\n", vec![event("a", "", "")]),
        ("event: a\nevent: b\n:data: 0\nData: 0\nretry: 10\nother\ndata: a: b\n\n", vec![event("b", "a: b", "")]),
        ("\u{feff}data: 1\n\ndata: 2\n", vec![event("message", "1", "")]),
    ] {
        for end in ["\n", "\r\n", "\r"] {
            assert_eq!(events(stream.replace('\n', end).as_bytes()), expected, "{stream:?} with {end:?}");
        }
    }
}

// ---- One response or a stream -----------------------------------------------------------

/// What a client is answered with, by what its `Accept` header says of events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    /// It does not take them: one response, and none to a subscription.
    Response,
    /// It takes one response as well, and ranks it as high or higher: events for a subscription,
    /// and one response for anything else.
    Either,
    /// It takes no response else, or ranks it lower: events, whatever it asks for.
    Events,
}

/// What a request asks for, as far as the choice goes by it.
#[derive(Clone)]
enum Asks {
    /// A subscription, with the answers in its stream.
    Subscription(Vec<String>),
    /// Something else, with one answer: a query, a mutation, or nothing that could be made out.
    Other,
    /// A subscription, by its text, which the service has no operation for. Whoever takes both
    /// is told what is wrong, in one way or the other.
    Unplanned,
    /// Nothing that HTTP has an endpoint answer: this is one response in every case.
    Nothing,
}

/// A request, all but its `Accept` header.
struct Asked {
    method: &'static str,
    query: String,
    content_type: Option<&'static str>,
    body: String,
    asks: Asks,
}

impl Asked {
    fn http<'h>(&'h self, accept: Option<&'h str>) -> HttpRequest<'h> {
        HttpRequest { method: self.method, query: &self.query, content_type: self.content_type, accept, body: self.body.as_bytes() }
    }
}

/// One request of each kind, by `POST` and by `GET`, and some that are refused at each step that
/// there is to refuse one. None of them changes what another is answered.
fn every_request() -> Vec<Asked> {
    let both = "query A { hello } subscription B($to: Int!) { count(to: $to) } mutation C { add(by: 0) }";
    let operation = |document: &str, name: &str, variables: &str| format!(r#"{{"query":{},"operationName":{name},"variables":{variables}}}"#, quoted(document));
    let count = |to: i32| (1..=to).map(|number| format!(r#"{{"data":{{"count":{number}}}}}"#)).collect();
    let mut requests = Vec::new();
    for (document, name, variables, asks) in [
        ("subscription { count(to: 2) }", "", "", Asks::Subscription(count(2))),
        ("subscription { count(to: 0) }", "", "", Asks::Subscription(count(0))),
        (both, "B", r#"{"to":1}"#, Asks::Subscription(count(1))),
        // What is wrong with its variables, and with its opening.
        (both, "B", "{}", Asks::Subscription(vec![refusal("variable `$to` of type `Int!` is given no value", 34)])),
        (r#"subscription { refuse(with: "no") }"#, "", "", Asks::Subscription(vec![refusal("no", 16)])),
        ("{ hello }", "", "", Asks::Other),
        (both, "A", "", Asks::Other),
        ("mutation { add(by: 0) }", "", "", Asks::Other),
        (both, "C", "", Asks::Other),
        (r#"{ hello must(with: "no") }"#, "", "", Asks::Other),
        // What is wrong with its text, by the schema, with its operation and with its variables.
        ("{ hello", "", "", Asks::Other),
        ("{ nothing }", "", "", Asks::Other),
        ("mutation { nothing }", "", "", Asks::Other),
        (both, "", "", Asks::Other),
        (both, "D", "", Asks::Other),
        ("query ($name: String!) { hello(name: $name) }", "", r#"{"name":1}"#, Asks::Other),
        ("subscription { count(to: 2)", "", "", Asks::Unplanned),
        ("subscription { nothing }", "", "", Asks::Unplanned),
    ] {
        let body = match (name, variables) {
            ("", "") => asking(document),
            ("", variables) => operation(document, "null", variables),
            (name, "") => operation(document, &quoted(name), "null"),
            (name, variables) => operation(document, &quoted(name), variables),
        };
        if !document.starts_with("mutation") && name != "C" {
            let query = format!("query={}&operationName={name}&variables={}", encoded(document), encoded(variables));
            requests.push(Asked { method: "GET", query, content_type: None, body: String::new(), asks: asks.clone() });
        }
        requests.push(Asked { method: "POST", query: String::new(), content_type: Some("application/json"), body, asks });
    }
    let subscription = asking("subscription { count(to: 2) }");
    for (method, query, content_type, body, asks) in [
        // There is nothing that is asked for, or it cannot be read.
        ("POST", "", Some("application/json"), "NONSENSE", Asks::Other),
        ("POST", "", Some("application/json"), "{}", Asks::Other),
        ("GET", "", None, "", Asks::Other),
        ("GET", "query=%7Bhello%7D&query=%7Bhello%7D", None, "", Asks::Other),
        // The method, the content type, and a mutation with `GET`.
        ("PUT", "", Some("application/json"), &*subscription, Asks::Nothing),
        ("POST", "", Some("text/plain"), &*subscription, Asks::Nothing),
        ("POST", "", None, &*subscription, Asks::Nothing),
        ("GET", "query=mutation%7Badd(by:0)%7D", None, "", Asks::Nothing),
    ] {
        requests.push(Asked { method, query: query.to_owned(), content_type, body: body.to_owned(), asks });
    }
    requests
}

/// Finds that `choice` is made for each of `requests` with this header, and that what is said is
/// what [`Endpoint::answer`] says: in one response, which is the same then, or in the stream.
#[track_caller]
fn chosen<'r>(kit: &Kit, accept: Option<&str>, choice: Choice, requests: impl IntoIterator<Item = &'r Asked>) {
    let answer = |http: HttpRequest<'_>| block_on(kit.endpoint.answer(http, Request::default()));
    for asked in requests {
        let http = asked.http(accept);
        let (alike, taking_all) = (answer(http), answer(asked.http(None)));
        let streams = match (choice, &asked.asks) {
            (_, Asks::Nothing) | (Choice::Response, _) | (Choice::Either, Asks::Other) => Some(false),
            (Choice::Events, _) | (Choice::Either, Asks::Subscription(_)) => Some(true),
            (Choice::Either, Asks::Unplanned) => None,
        };
        match block_on(kit.endpoint.serve(http, Request::default())) {
            Answer::Whole(response, reply) => {
                assert_ne!(streams, Some(true), "{http:?}\nis answered with {response:?}");
                // What a client that takes events only is told all the same is in the media type
                // of the specification.
                let alone = choice == Choice::Events && alike.status == 406;
                assert_eq!(response, if alone { taking_all } else { alike }, "{http:?}");
                let right = match response.status {
                    200 | 294 => matches!(reply, Some(Reply::Answered(_))),
                    405 | 406 | 415 => reply.is_none(),
                    // The endpoint refuses some of these, and the service others.
                    _ => !matches!(reply, Some(Reply::Answered(_))),
                };
                assert!(right, "{http:?}\nis answered with {response:?} from {reply:?}");
                if choice == Choice::Response && matches!(asked.asks, Asks::Subscription(_)) {
                    assert!(matches!(response.status, 406 | 422), "a subscription has no one answer: {response:?}");
                }
            }
            Answer::Events(mut body) => {
                let is_stream = body.is_stream();
                let sent = sent(&mut body);
                // A subscription that was refused has no stream of its own.
                let opened = matches!(&asked.asks, Asks::Subscription(answers) if !answers.iter().any(|answer| answer.contains("errors")));
                assert_eq!((is_stream, body.is_stream()), (opened, opened), "{http:?}\nis answered with {sent}");
                assert_ne!(streams, Some(false), "{http:?}\nis answered with {sent}");
                let expected = match &asked.asks {
                    Asks::Subscription(answers) => answers.clone(),
                    _ => vec![String::from_utf8(taking_all.body).unwrap()],
                };
                assert_eq!(told(sent.as_bytes()), (expected, true), "{http:?}\nis answered with {sent}");
            }
        }
    }
}

#[track_caller]
fn chosen_by(choice: Choice, headers: &[&str]) {
    let (kit, requests) = (Kit::new(), every_request());
    for accept in headers {
        chosen(&kit, Some(accept), choice, &requests);
    }
}

/// A client takes events where it names their type, and not where a range has them in it.
#[test]
fn a_client_that_does_not_name_events() {
    chosen(&Kit::new(), None, Choice::Response, &every_request());
    chosen_by(
        Choice::Response,
        &[
            "application/graphql-response+json",
            "application/json",
            "application/graphql-response+json, application/json;q=0.9",
            "multipart/mixed;subscriptionSpec=1.0, application/json",
            "*/*",
            "text/*",
            "text/*, application/json",
            "text/*, */*;q=0.1",
            "text/html, application/xml;q=0.9",
            "",
            // A weight of 0 is a type that is not taken.
            "text/event-stream;q=0",
            "text/event-stream;q=0.000",
            "text/event-stream;q=0, application/json",
            "application/json;q=0, text/event-stream;q=0",
            "text/event-stream;q=0, */*",
            "TEXT/Event-Stream ; Q=0 , application/graphql-response+json",
            // Types that are others, and what is no type.
            "text/event-streams, application/json",
            "text/event, application/json",
            "text/event-stream+json",
            "application/event-stream, application/json",
            "text/event_stream, application/json",
            "xtext/event-stream, application/json",
            "event-stream, application/json",
            "text, event-stream, application/json",
            "text event-stream, application/json",
            "text/event stream, application/json",
            "text/event-stream x, application/json",
            "/event-stream, application/json",
            ";text/event-stream, application/json",
            "application/json;text/event-stream",
        ],
    );
}

/// What a whole response can be in is ranked as high, by one of its two types, or higher.
#[test]
fn a_client_that_takes_events_and_a_response() {
    chosen_by(
        Choice::Either,
        &[
            URQL,
            "application/json, text/event-stream",
            "text/event-stream, application/json",
            "text/event-stream, application/graphql-response+json",
            "text/event-stream;q=0.5, application/json;q=0.5",
            "text/event-stream;q=0.5, application/json;q=0.501",
            "text/event-stream;q=0.9, application/json",
            "text/event-stream;q=0.001, application/graphql-response+json;q=0.001",
            "text/event-stream;q=0.5, application/graphql-response+json;q=0.1, application/json;q=0.5",
            "text/event-stream;q=0.5, application/graphql-response+json;q=0.5, application/json;q=0",
            "application/json, text/event-stream, */*;q=0.1",
            // A range takes one response as well as a name does.
            "text/event-stream, */*",
            "text/event-stream;q=0.1, */*",
            "application/*, text/event-stream",
            "text/event-stream;q=0.5, application/json;q=0, */*;q=0.5",
            // A type that is given twice has the higher of its weights.
            "text/event-stream;q=0, application/json;q=0.5, text/event-stream;q=0.5",
            "text/event-stream;q=0.5, application/json;q=0.5, text/event-stream;q=0.1",
            "application/json;q=0.5, text/event-stream;q=0.5, application/json;q=0.1",
            // Case, spaces, other parameters, and elements that say nothing.
            "TEXT/EVENT-STREAM,APPLICATION/JSON",
            "  Text/Event-Stream ;\tQ=0.5 ,\tApplication/JSON ; q=0.5  ",
            "text/event-stream; charset=utf-8, application/json; charset=utf-8",
            "text/event-stream;q=\"0.5\", application/json;charset=utf-8;q=0.5",
            ", nonsense, text/event-stream;, /, ;q=1, 😀, application/json,,",
        ],
    );
}

#[test]
fn a_client_that_takes_events_first() {
    chosen_by(
        Choice::Events,
        &[
            EVENTS,
            URQL_SUBSCRIPTION,
            "text/event-stream;q=0.001",
            "text/event-stream, application/json;q=0.9",
            "application/json;q=0.9, application/graphql-response+json;q=0.5, text/event-stream",
            "application/graphql-response+json;q=0.499, text/event-stream;q=0.5",
            "application/graphql-response+json;q=0.1, application/json;q=0.2, text/event-stream;q=0.9",
            "text/event-stream;q=0.1, application/json;q=0",
            "text/event-stream;q=0.1, application/json;q=0.0, application/graphql-response+json;q=0.000",
            "text/event-stream;q=0.1, application/json;q=0.5, text/event-stream;q=0.6",
            // Types that no response is in.
            "text/event-stream, application/graphql+json",
            "text/event-stream;q=0.5, text/html, text/json",
            // Ranges that are ranked lower, or overruled by what names a type.
            "text/event-stream, */*;q=0.1",
            "application/*;q=0.5, text/event-stream",
            "text/event-stream;q=0.1, */*;q=0",
            "*/*, application/json;q=0.1, text/event-stream;q=0.5, application/graphql-response+json;q=0.2",
            "text/event-stream;q=0.5, application/*;q=0.1, */*",
            // Case, spaces, other parameters, and elements that say nothing.
            "Text/Event-Stream",
            "\ttext/event-stream ; q=1.000 ",
            "text/event-stream;charset=UTF-8;q=0.5, application/json;profile=x;q=0.4",
            "text/event-stream;",
            ", ,text/event-stream,",
            "nonsense, text/event-stream;q=0.5, application, json, /json",
        ],
    );
}

/// A weight that is none is 0, as it is for the media types of one response.
#[test]
fn a_weight_that_is_none() {
    for weight in ["2", "1.001", "-1", "abc", "", "NaN", "inf", "0.5x"] {
        chosen_by(Choice::Response, &[&format!("text/event-stream;q={weight}, application/json"), &format!("text/event-stream;q={weight}")]);
        chosen_by(Choice::Events, &[&format!("application/json;q={weight}, text/event-stream;q=0.1")]);
    }
}

/// One element of a header at random: how it is written, with the type or the range that it is
/// of, if it is of one, and the weight that it gives it.
fn element(random: &mut Random) -> (String, &'static str, usize) {
    let name = match random.below(12) {
        0..=3 => EVENTS,
        4 | 5 => "application/json",
        6 | 7 => "application/graphql-response+json",
        8 => random.pick(&["*/*", "text/*", "application/*"]),
        9 => random.pick(&["text/html", "multipart/mixed", "application/graphql+json", "text/event-streams", "application/event-stream"]),
        _ => return (random.pick(&["", "text", "/", ";q=0.5", "event-stream", "text/", "application json", "q=1", "😀;q=1"]).to_owned(), "", 0),
    };
    let cased: String = name.chars().map(|c| if random.below(4) == 0 { c.to_ascii_uppercase() } else { c }).collect();
    let mut space = || random.pick(&["", "", " ", "\t", "  "]).to_owned();
    let (before, after, [a, b]) = (space(), space(), [space(), space()]);
    // In thousandths. Few enough that two are the same now and then.
    let (written, weight) = match random.below(8) {
        0..=2 => (String::new(), 1_000),
        3 => (format!(";{a}q={}", random.pick(&["0", "0.0", "0.000", "x", "-1", "1.5", ""])), 0),
        4 => (format!("{a};{b}Q=1.0"), 1_000),
        _ => {
            let thousandths = [1, 100, 250, 500, 999][random.below(5)];
            (format!("{a};{b}q=0.{thousandths:03}{a}"), thousandths)
        }
    };
    let more = random.pick(&["", "", ";charset=utf-8", "; a=\"b\"", ";", ";flag"]);
    let parameters = if random.below(2) == 0 { format!("{more}{written}") } else { format!("{written}{more}") };
    (format!("{before}{cased}{parameters}{after}"), name, weight)
}

/// Headers at random, each held to the table of the readme.
#[test]
fn random_accept_headers() {
    let (kit, requests, mut random, mut counts) = (Kit::new(), every_request(), Random(11), [0; 3]);
    for _ in 0..3_000 {
        let elements: Vec<_> = (0..1 + random.below(5)).map(|_| element(&mut random)).collect();
        let accept = elements.iter().map(|(text, ..)| &**text).collect::<Vec<_>>().join(",");
        let given = |to: &str| elements.iter().filter(|(_, name, _)| *name == to).map(|(.., weight)| *weight).max();
        let events = given(EVENTS).unwrap_or(0);
        // What names a type goes before the ranges that it is in, whichever weighs more.
        let whole = ["application/json", "application/graphql-response+json"].map(|name| given(name).or(given("application/*")).or(given("*/*")).unwrap_or(0));
        let whole = whole[0].max(whole[1]);
        let choice = match (events, whole) {
            (0, _) => Choice::Response,
            (events, whole) if events > whole => Choice::Events,
            _ => Choice::Either,
        };
        counts[choice as usize] += 1;
        let some: Vec<&Asked> = (0..3).map(|_| &requests[random.below(requests.len())]).collect();
        chosen(&kit, Some(&accept), choice, some);
    }
    assert!(counts.iter().all(|count| *count >= 300), "{counts:?}");
}

/// Whether the service keeps the plan of what it was asked, and whether it makes one: a request
/// that takes too much work to plan is refused as one that is wrong is.
#[test]
fn a_service_that_keeps_no_plans_and_one_that_makes_none() {
    let headers = [(None, Choice::Response), (Some(URQL), Choice::Either), (Some(URQL_SUBSCRIPTION), Choice::Events)];
    let kit = Kit::made(|service| service.cache(0, 0), |endpoint| endpoint);
    for (accept, choice) in headers {
        chosen(&kit, accept, choice, &every_request());
    }

    let kit = Kit::made(|service| service.planning(manifold_plan::Budget { work: 1, ..manifold_plan::Budget::UNLIMITED }), |endpoint| endpoint);
    let requests =
        [("{ hello more: hello }", Asks::Other), ("mutation { add(by: 1) more: add(by: 1) }", Asks::Other), (r#"subscription { listen(to: "a") { number half } }"#, Asks::Unplanned)];
    let requests = requests.map(|(document, asks)| Asked { method: "POST", query: String::new(), content_type: Some("application/json"), body: asking(document), asks });
    for (accept, choice) in headers {
        chosen(&kit, accept, choice, &requests);
    }
    for asked in &requests {
        let (_, reply) = block_on(served(&kit, asked.http(Some(EVENTS)), Request::default()).next_with_reply()).unwrap();
        assert!(matches!(reply, Some(Reply::Refused(refusal)) if refusal.step == Step::Planning), "{}", asked.body);
    }
    assert_eq!((kit.sum(), kit.hub.opened("a")), (0, 0));
}

/// Headers that were damaged, or are no headers: a request is answered, in one way or the other.
#[test]
fn damaged_accept_headers() {
    let (kit, requests, mut random) = (Kit::new(), every_request(), Random(12));
    for turn in 0..3_000 {
        let accept = match turn % 3 {
            0 => random.text(40),
            1 => random.damaged_text(URQL),
            _ => random.damaged_text("text/event-stream;q=0.5, application/json;q=0.4;a=\"b\", */*"),
        };
        let asked = &requests[random.below(requests.len())];
        match block_on(kit.endpoint.serve(asked.http(Some(&accept)), Request::default())) {
            Answer::Whole(response, _) => assert!(matches!(response.status, 200 | 294 | 400 | 405 | 406 | 415 | 422), "{accept:?}: {response:?}"),
            Answer::Events(mut body) => {
                assert!(accept.to_ascii_lowercase().contains(EVENTS), "{accept:?}");
                assert!(told(sent(&mut body).as_bytes()).1, "{accept:?}");
            }
        }
    }
}

/// What a server holds to a deadline and what not, and what it logs for one response: for each
/// that a request may come to.
#[test]
fn whether_events_go_on_and_what_a_response_was_written_from() {
    #[derive(Debug, PartialEq)]
    enum Is {
        Stream,
        OneAnswer,
        Answered,
        Refused,
        Wrong,
    }
    const EITHER: &str = "application/json, text/event-stream";
    let kit = Kit::new();
    let (query, mutation, failing) = (asking("{ hello }"), asking("mutation { add(by: 0) }"), asking(r#"{ must(with: "no") }"#));
    let (syntax, validation) = (asking("{"), asking("{ nothing }"));
    let (count, empty, refused) = (asking("subscription { count(to: 1) }"), asking("subscription { count(to: 0) }"), asking(r#"subscription { refuse(with: "no") }"#));
    let variables = r#"{"query":"query ($name: String!) { hello(name: $name) }","variables":{"name":1}}"#;
    let to = r#"{"query":"subscription ($to: Int!) { count(to: $to) }"}"#;
    for (http, events, either, response) in [
        (post(&count), Is::Stream, Is::Stream, Is::Wrong),
        (post(&empty), Is::Stream, Is::Stream, Is::Wrong),
        // Which steps refuse a subscription: its variables, and its opening.
        (post(to), Is::OneAnswer, Is::OneAnswer, Is::Wrong),
        (post(&refused), Is::OneAnswer, Is::OneAnswer, Is::Wrong),
        (post(&query), Is::OneAnswer, Is::Answered, Is::Answered),
        (get("query=%7Bhello%7D"), Is::OneAnswer, Is::Answered, Is::Answered),
        (post(&mutation), Is::OneAnswer, Is::Answered, Is::Answered),
        (post(&failing), Is::OneAnswer, Is::Answered, Is::Answered),
        (post(&syntax), Is::OneAnswer, Is::Refused, Is::Refused),
        (post(&validation), Is::OneAnswer, Is::Refused, Is::Refused),
        (post(variables), Is::OneAnswer, Is::Refused, Is::Refused),
        (post("{}"), Is::OneAnswer, Is::Wrong, Is::Wrong),
        (post("NONSENSE"), Is::OneAnswer, Is::Wrong, Is::Wrong),
        (HttpRequest { method: "PUT", ..post(&count) }, Is::Wrong, Is::Wrong, Is::Wrong),
        (HttpRequest { content_type: None, ..post(&query) }, Is::Wrong, Is::Wrong, Is::Wrong),
        (get("query=mutation%7Badd(by:0)%7D"), Is::Wrong, Is::Wrong, Is::Wrong),
    ] {
        for (accept, expected) in [(EVENTS, events), (EITHER, either), ("application/json", response), ("text/html", Is::Wrong)] {
            let http = HttpRequest { accept: Some(accept), ..http };
            let found = match block_on(kit.endpoint.serve(http, Request::default())) {
                Answer::Events(body) if body.is_stream() => Is::Stream,
                Answer::Events(_) => Is::OneAnswer,
                Answer::Whole(response, Some(reply)) => {
                    assert_eq!(response.body, reply.to_json(), "{http:?}");
                    if matches!(reply, Reply::Answered(_)) { Is::Answered } else { Is::Refused }
                }
                Answer::Whole(_, None) => Is::Wrong,
            };
            assert_eq!(found, expected, "{http:?}");
        }
    }
}

// ---- What is in a stream ----------------------------------------------------------------

/// An event for each answer, in order, and one that says it is over.
#[test]
fn a_subscription_with_events() {
    let kit = Kit::new();
    let body = br#"{ "query": "subscription { count(to: 3) }" }"#;
    for http in [post(body), get("query=subscription%7Bcount(to:3)%7D"), HttpRequest { accept: Some(URQL), ..post(body) }] {
        let mut body = served(&kit, HttpRequest { accept: http.accept.or(Some(EVENTS)), ..http }, Request::default());
        assert_eq!(
            sent(&mut body),
            "event: next\ndata: {\"data\":{\"count\":1}}\n\nevent: next\ndata: {\"data\":{\"count\":2}}\n\nevent: next\ndata: {\"data\":{\"count\":3}}\n\nevent: complete\ndata: \n\n"
        );
    }
    assert_eq!(EventBody::CONTENT_TYPE, "text/event-stream");
}

/// Each is there as soon as its event is, whatever is still to come.
#[test]
fn events_that_come_one_by_one() {
    let kit = Kit::new();
    let mut body = stream(&kit, r#"subscription { listen(to: "a") { number } }"#);
    assert_eq!((sent(&mut body), kit.hub.listeners("a")), (String::new(), 1));
    for number in 1..4 {
        kit.hub.send("a", number);
        assert_eq!(sent(&mut body), data(&format!(r#"{{"listen":{{"number":{number}}}}}"#)));
    }
    // What came before the end is told before it.
    kit.hub.send("a", 4);
    kit.hub.end("a");
    assert_eq!(sent(&mut body), data(r#"{"listen":{"number":4}}"#) + COMPLETE);
}

#[test]
fn a_subscription_without_events() {
    let kit = Kit::new();
    assert_eq!(sent(&mut stream(&kit, "subscription { count(to: 0) }")), COMPLETE);
    let mut body = stream(&kit, r#"subscription { listen(to: "a") { number } }"#);
    assert_eq!(sent(&mut body), "");
    kit.hub.end("a");
    assert_eq!(sent(&mut body), COMPLETE);
}

/// There is no answer to the request before it is known whether the subscription opens, and
/// whoever waits for it is woken.
#[test]
fn a_subscription_that_opens_later() {
    let (kit, woken) = (Kit::new(), Arc::new(Woken::default()));
    let http = HttpRequest { accept: Some(EVENTS), ..post(r#"{"query":"subscription { later(to: \"a\") }"}"#) };
    let mut serving = pin!(kit.endpoint.serve(http, Request::default()));
    assert_eq!(kit.hub.opened("a"), 0, "nothing runs before the answer is waited for");
    assert!(woken.poll(serving.as_mut()).is_pending());
    kit.hub.send("a", 1);
    assert!(woken.is_woken());
    let Poll::Ready(Answer::Events(mut body)) = woken.poll(serving.as_mut()) else { panic!("it has opened") };
    assert_eq!(sent(&mut body), "");
    kit.hub.send("a", 2);
    kit.hub.end("a");
    assert_eq!((sent(&mut body), kit.hub.opened("a")), (data(r#"{"later":2}"#) + COMPLETE, 1));

    // One that fails after a while is refused in the stream.
    let mut serving = pin!(kit.endpoint.serve(HttpRequest { body: br#"{"query":"subscription { later(to: \"b\") }"}"#, ..http }, Request::default()));
    assert!(woken.poll(serving.as_mut()).is_pending());
    kit.hub.end("b");
    assert!(woken.is_woken());
    let Poll::Ready(Answer::Events(mut body)) = woken.poll(serving.as_mut()) else { panic!("it is refused with events") };
    assert_eq!(sent(&mut body), next(&refusal("there is nothing to hear", 16)) + COMPLETE);

    // And one that is given up is done with.
    let mut serving = Box::pin(kit.endpoint.serve(HttpRequest { body: br#"{"query":"subscription { later(to: \"c\") }"}"#, ..http }, Request::default()));
    assert!(woken.poll(serving.as_mut()).is_pending());
    assert_eq!(kit.hub.listeners("c"), 1);
    drop(serving);
    assert_eq!(kit.hub.all_listeners(), 0);
}

/// Any operation has a stream if its client wants one: one answer, and it runs once.
#[test]
fn a_query_and_a_mutation() {
    let kit = Kit::new();
    let http = HttpRequest { accept: Some(EVENTS), ..get("query=%7Bhello%7D") };
    assert_eq!(sent(&mut served(&kit, http, Request::default())), data(r#"{"hello":"hello, world"}"#) + COMPLETE);
    assert_eq!(sent(&mut stream(&kit, "{ hello }")), data(r#"{"hello":"hello, world"}"#) + COMPLETE);
    assert_eq!(sent(&mut stream(&kit, "mutation { add(by: 2, turns: 3) again: add(by: 3) }")), data(r#"{"add":2,"again":5}"#) + COMPLETE);
    assert_eq!(kit.sum(), 5);

    // One that waits is waited for in the stream.
    let mut body = stream(&kit, r#"{ wait(on: "a") }"#);
    assert_eq!(sent(&mut body), "");
    kit.hub.send("a", 7);
    assert_eq!(sent(&mut body), data(r#"{"wait":7}"#) + COMPLETE);
}

#[test]
fn operation_names_and_variables() {
    let kit = Kit::new();
    let document = "query A { hello } query B($name: String!) { hello(name: $name) } subscription C($to: Int! = 2) { count(to: $to) } subscription D { count(to: 0) }";
    for (name, variables, expected) in [
        ("A", "{}", data(r#"{"hello":"hello, world"}"#) + COMPLETE),
        ("B", r#"{"name":"é😀\n\"&+%"}"#, data(r#"{"hello":"hello, é😀\n\"&+%"}"#) + COMPLETE),
        ("C", r#"{"to":1}"#, data(r#"{"count":1}"#) + COMPLETE),
        ("C", "null", data(r#"{"count":1}"#) + &data(r#"{"count":2}"#) + COMPLETE),
        ("D", "{}", COMPLETE.to_owned()),
    ] {
        let body = format!(r#"{{"query":{},"operationName":"{name}","variables":{variables}}}"#, quoted(document));
        let query = format!("query={}&operationName={name}&variables={}", encoded(document), encoded(variables));
        for http in [post(&body), get(&query)] {
            assert_eq!(sent(&mut served(&kit, HttpRequest { accept: Some(EVENTS), ..http }, Request::default())), expected, "{name} with {variables}");
        }
    }
}

/// A field that fails for one event is an error of that answer, with what the endpoint gives it as
/// its extensions, and the stream goes on.
#[test]
fn a_field_that_fails() {
    let code = |error: &Error| Some(Value::Object(vec![("code".into(), error.message.to_uppercase().into())]));
    let extended = [r#","extensions":{"code":"1 IS ODD"}"#, r#","extensions":{"code":"GONE"}"#];
    for (kit, [odd, gone]) in [(Kit::new(), ["", ""]), (Kit::with(|endpoint| endpoint.extensions(code)), extended)] {
        let failed = format!(r#"{{"errors":[{{"message":"gone","locations":[{{"line":1,"column":9}}],"path":["fail"]{gone}}}],"data":{{"hello":"hello, world","fail":null}}}}"#);
        assert_eq!(sent(&mut stream(&kit, r#"{ hello fail(with: "gone") }"#)), next(&failed) + COMPLETE);

        // Where the field may be null, and where it takes the whole answer with it.
        for (field, null, fine) in [("half", r#"{"listen":{"half":null}}"#, 1), ("even", "null", 2)] {
            (1..3).for_each(|number| kit.hub.send(field, number));
            kit.hub.end(field);
            let mut body = stream(&kit, &format!(r#"subscription {{ listen(to: "{field}") {{ {field} }} }}"#));
            let failed = format!(r#"{{"errors":[{{"message":"1 is odd","locations":[{{"line":1,"column":37}}],"path":["listen","{field}"]{odd}}}],"data":{null}}}"#);
            assert_eq!(sent(&mut body), next(&failed) + &data(&format!(r#"{{"listen":{{"{field}":{fine}}}}}"#)) + COMPLETE);
        }
    }
}

/// The context is there for every event, and each answer has the whole budget.
#[test]
fn the_request_is_every_event_s() {
    let kit = Kit::new();
    let context = Context::new().with(Viewer("ada"));
    let request = Request::new(&context).budget(Budget { errors: 1, ..Budget::UNLIMITED });
    let error = |message: &str, column: usize, path: &str| format!(r#"{{"message":"{message}","locations":[{{"line":1,"column":{column}}}],"path":[{path}]}}"#);
    (1..4).for_each(|number| kit.hub.send("a", number));
    kit.hub.end("a");
    let odd = |number: i32| {
        let error = error(&format!("{number} is odd"), 41, r#""listen","half""#);
        next(&format!(r#"{{"errors":[{error}],"data":{{"listen":{{"viewer":"ada","half":null}}}}}}"#))
    };
    let expected = odd(1) + &data(r#"{"listen":{"viewer":"ada","half":1}}"#) + &odd(3) + COMPLETE;
    assert_eq!(sent(&mut stream_within(&kit, r#"subscription { listen(to: "a") { viewer half } }"#, request)), expected);

    let errors = error("no", 10, r#""fail""#) + r#",{"message":"1 more error is not listed"}"#;
    let expected = next(&format!(r#"{{"errors":[{errors}],"data":{{"viewer":"ada","fail":null,"more":null}}}}"#)) + COMPLETE;
    assert_eq!(sent(&mut stream_within(&kit, r#"{ viewer fail(with: "no") more: fail(with: "no") }"#, request)), expected);
}

// ---- What is wrong with a request -------------------------------------------------------

/// A client that reads events is told of it in the stream, with the same words as in a response.
/// Nothing ran, and no error has extensions.
#[test]
fn a_request_that_is_refused() {
    let kit = Kit::with(|endpoint| endpoint.extensions(|_| panic!("nothing ran")));
    let two = "query A { hello } subscription B { count(to: 1) }";
    let message = |message: &str| format!(r#"{{"errors":[{{"message":{}}}]}}"#, quoted(message));
    for (body, expected) in [
        (asking("{ hello"), refusal("expected a field, `...` or `}`, found the end of the document", 8)),
        (asking("subscription { nothing }"), refusal("type `Subscription` has no field `nothing`", 16)),
        (asking(two), message("the document has several operations: the request has to name one")),
        (format!(r#"{{"query":"{two}","operationName":"C"}}"#), message("the document has no operation named `C`")),
        (asking("subscription ($to: Int!) { count(to: $to) }"), refusal("variable `$to` of type `Int!` is given no value", 15)),
        (asking(r#"subscription { refuse(with: "not\n\"today\"") }"#), r#"{"errors":[{"message":"not\n\"today\"","locations":[{"line":1,"column":16}]}]}"#.to_owned()),
        // What the service is not asked at all.
        ("{}".to_owned(), message("the request has no `query`, which is the document it asks for")),
        ("[]".to_owned(), message("the body is not a JSON object")),
        (r#"{"query":"{ hello }","variables":[]}"#.to_owned(), message("`variables` is not an object")),
        ("{\n\"query\":\n}".to_owned(), message("the body of the request is not JSON: a value is expected, at line 3, column 1")),
    ] {
        for accept in [EVENTS, URQL_SUBSCRIPTION, "application/json;q=0.5, text/event-stream"] {
            let mut stream = served(&kit, HttpRequest { accept: Some(accept), ..post(&body) }, Request::default());
            assert_eq!(sent(&mut stream), next(&expected) + COMPLETE, "{body}");
        }
    }
    let several = "{\n  nothing\n  hello(nam: 1)\n}";
    let errors = r#"{"message":"type `Query` has no field `nothing`","locations":[{"line":2,"column":3}]},{"message":"field `Query.hello` has no argument `nam`","locations":[{"line":3,"column":9}]}"#;
    assert_eq!(sent(&mut stream(&kit, several)), next(&format!(r#"{{"errors":[{errors}]}}"#)) + COMPLETE);
    assert_eq!(sent(&mut served(&kit, HttpRequest { accept: Some(EVENTS), ..post(b"\xff") }, Request::default())), next(&message("the body of the request is not UTF-8")) + COMPLETE);
}

/// What is wrong with it as a request of HTTP is one response: its method, the content type of its
/// body, and a mutation with `GET`. That is in the media type of the specification, unless the
/// client takes the other and ranks it higher.
#[test]
fn a_request_of_http_that_is_wrong() {
    let (kit, post_only) = (Kit::new(), Kit::with(|endpoint| endpoint.get(false)));
    let (body, mutation) = (asking("subscription { count(to: 1) }"), "query=mutation%7Badd(by:1)%7D");
    let subscription = get("query=subscription%7Bcount(to:1)%7D");
    let several = format!("query={}&operationName=B", encoded("subscription A { count(to: 1) } mutation B { add(by: 1) }"));
    let unnamed = "the request does not say what its body is: it is to have the content type application/json";
    let unserved = "the body of a request is to be JSON, with the content type application/json";
    for (kit, http, status, allow, message) in [
        (&kit, HttpRequest { method: "PUT", ..post(&body) }, 405, Some("GET, POST"), "a request is to be made with GET or POST"),
        (&kit, HttpRequest { method: "HEAD", ..subscription }, 405, Some("GET, POST"), "a request is to be made with GET or POST"),
        (&kit, get(mutation), 405, Some("POST"), "a mutation is to be asked for with POST"),
        (&kit, get(&several), 405, Some("POST"), "a mutation is to be asked for with POST"),
        (&kit, HttpRequest { content_type: None, ..post(&body) }, 415, None, unnamed),
        (&kit, HttpRequest { content_type: Some("text/plain"), ..post(&body) }, 415, None, unserved),
        (&post_only, subscription, 405, Some("POST"), "a request is to be made with POST"),
        (&post_only, get(mutation), 405, Some("POST"), "a request is to be made with POST"),
        (&post_only, HttpRequest { method: "PUT", ..post(&body) }, 405, Some("POST"), "a request is to be made with POST"),
    ] {
        for (accept, content_type) in [
            (EVENTS, RESPONSE),
            (URQL_SUBSCRIPTION, RESPONSE),
            ("text/event-stream, application/json;q=0.5", RESPONSE),
            ("text/event-stream, application/json;q=0.5, application/graphql-response+json;q=0.4", JSON),
        ] {
            let expected = HttpResponse { status, content_type, allow, body: format!(r#"{{"errors":[{{"message":"{message}"}}]}}"#).into_bytes() };
            match block_on(kit.endpoint.serve(HttpRequest { accept: Some(accept), ..http }, Request::default())) {
                Answer::Whole(response, reply) => assert!(response == expected && reply.is_none(), "{http:?}\nis answered with {response:?} from {reply:?}"),
                Answer::Events(mut body) => panic!("{http:?}\nis answered with {}", sent(&mut body)),
            }
        }
    }
    assert_eq!(kit.sum(), 0);
    // With `POST` everything is there as ever, where `GET` is not answered.
    assert_eq!(sent(&mut stream(&post_only, "subscription { count(to: 1) }")), data(r#"{"count":1}"#) + COMPLETE);
    assert_eq!(sent(&mut stream(&post_only, "mutation { add(by: 1) }")), data(r#"{"add":1}"#) + COMPLETE);
}

// ---- Line breaks ------------------------------------------------------------------------

/// The body of a request for `document` with these texts of JSON as the variable `$json`, all of
/// them or the one there is.
fn with_raw(document: &str, json: &[String], one: bool) -> String {
    let texts: Vec<String> = json.iter().map(|json| quoted(json)).collect();
    let texts = if one { texts[0].clone() } else { format!("[{}]", texts.join(",")) };
    format!(r#"{{"query":{},"variables":{{"json":{texts}}}}}"#, quoted(document))
}

/// JSON may have a line break between any two of its tokens, and a resolver may hand it over with
/// those. An event stream has no line break in a line of data. The client reads the same value.
#[test]
fn answers_with_line_breaks() {
    let kit = Kit::new();
    let texts = [
        "~[~1~,~\"b c\"~,~{~}~,~[~]~]~",
        "~{~\"a\"~:~null~,~ \"data: b\" ~:~  [~  true ~]~}~",
        "{~}",
        "[~]",
        "~-1.5e3~",
        "~\"~\"~",
        "[~:~]",
        // No line breaks to an event stream, and none of JSON.
        "[~\"\u{2028}\u{2029}\u{85}\u{b}\u{c}\"~]",
        "[~\"\\n\\r\\u000a: \\\\n\"~]",
    ];
    let mut counted = 0;
    for line_break in ["\n", "\r", "\r\n", "\n\n", "\r\r", "\n\r", "\r\r\n", "\r\n\r\n", "\n \n", " \r\n\t"] {
        let texts: Vec<String> = texts.iter().map(|text| text.replace('~', line_break)).filter(|text| Json::read(text).is_some()).collect();
        let values: Vec<Json> = texts.iter().map(|text| Json::read(text).unwrap()).collect();
        let (all, each) = (with_raw("subscription ($json: [Raw!]!) { raws(of: $json) }", &texts, false), with_raw("query ($json: Raw!) { raw(json: $json) }", &texts[..1], true));
        for (body, field, values) in [(all, "raws", &values[..]), (each, "raw", &values[..1])] {
            let mut stream = served(&kit, HttpRequest { accept: Some(EVENTS), ..post(&body) }, Request::default());
            let mut bytes = Vec::new();
            for value in values {
                let (piece, reply) = block_on(stream.next_with_reply()).unwrap();
                let (answers, complete) = told(&piece);
                assert!(answers.len() == 1 && !complete, "{:?}", String::from_utf8_lossy(&piece));
                let expected = Json::Object(vec![("data".to_owned(), Json::Object(vec![(field.to_owned(), value.clone())]))]);
                assert_eq!(Json::read(&answers[0]), Some(expected), "{:?}", String::from_utf8_lossy(&piece));
                // The lines are those that were handed over.
                let handed = String::from_utf8(reply.unwrap().to_json()).unwrap();
                assert_eq!(answers[0], handed.replace("\r\n", "\n").replace('\r', "\n"));
                counted += usize::from(handed.contains(['\r', '\n']));
                bytes.extend(piece);
            }
            bytes.extend(pieces(&mut stream).concat());
            assert_eq!(told(&bytes).0.len(), values.len());
            assert!(told(&bytes).1);
        }
    }
    assert!(counted >= 50, "{counted} answers had a line break");
}

#[test]
fn a_line_of_data_for_each_line_of_an_answer() {
    let kit = Kit::new();
    for (json, expected) in [("[1,\n2]", "[1,\ndata: 2]"), ("[1,\r2]", "[1,\ndata: 2]"), ("[1,\r\n2]", "[1,\ndata: 2]"), ("[\n\n  1\r\r\n]", "[\ndata: \ndata:   1\ndata: \ndata: ]")] {
        let body = with_raw("query ($json: Raw!) { raw(json: $json) }", &[json.to_owned()], true);
        let mut stream = served(&kit, HttpRequest { accept: Some(EVENTS), ..post(&body) }, Request::default());
        assert_eq!(sent(&mut stream), data(&format!(r#"{{"raw":{expected}}}"#)) + COMPLETE);
    }
}

// ---- Pieces -----------------------------------------------------------------------------

/// Bodies of every kind, whose pieces are all there: what is asked for, and the answers.
fn bodies() -> Vec<(String, Vec<String>)> {
    let breaks = with_raw("subscription ($json: [Raw!]!) { raws(of: $json) }", &["[\n1,\r2\r\n]".to_owned(), "7".to_owned()], false);
    let data = |data: &str| format!(r#"{{"data":{data}}}"#);
    vec![
        (asking("subscription { count(to: 3) }"), (1..4).map(|number| data(&format!(r#"{{"count":{number}}}"#))).collect()),
        (asking("subscription { count(to: 0) }"), vec![]),
        (asking("{ hello }"), vec![data(r#"{"hello":"hello, world"}"#)]),
        (asking("mutation { add(by: 0) }"), vec![data(r#"{"add":0}"#)]),
        (breaks, vec![data("{\"raws\":[\n1,\n2\n]}"), data(r#"{"raws":7}"#)]),
        (asking(r#"subscription { refuse(with: "no") }"#), vec![refusal("no", 16)]),
        (asking("{ nothing }"), vec![refusal("type `Query` has no field `nothing`", 3)]),
        ("{}".to_owned(), vec![r#"{"errors":[{"message":"the request has no `query`, which is the document it asks for"}]}"#.to_owned()]),
    ]
}

/// A server that has nothing to send may send this, and nobody is told of anything.
#[test]
fn a_keep_alive_between_two_pieces_says_nothing() {
    assert_eq!(events(EventBody::KEEP_ALIVE), []);
    let kit = Kit::new();
    for (body, answers) in bodies() {
        let pieces = pieces(&mut served(&kit, HttpRequest { accept: Some(EVENTS), ..post(&body) }, Request::default()));
        assert_eq!(told(&pieces.concat()), (answers.clone(), true), "{body}");
        // In each set of the places that there are, the first and the last among them.
        for places in 0..1_u32 << (pieces.len() + 1) {
            for times in [1, 3] {
                let kept = |place: usize| if places & (1 << place) == 0 { Vec::new() } else { EventBody::KEEP_ALIVE.repeat(times) };
                let mut stream = kept(0);
                for (number, piece) in pieces.iter().enumerate() {
                    stream.extend_from_slice(piece);
                    stream.extend(kept(number + 1));
                }
                assert_eq!(told(&stream), (answers.clone(), true), "{:?}", String::from_utf8_lossy(&stream));
            }
        }
    }
}

/// A piece is the bytes of one event: `next` with an answer, or `complete`.
#[test]
fn a_piece_is_one_event() {
    let kit = Kit::new();
    for (body, answers) in bodies() {
        let pieces = pieces(&mut served(&kit, HttpRequest { accept: Some(EVENTS), ..post(&body) }, Request::default()));
        let counts: Vec<usize> = pieces.iter().map(|piece| events(piece).len()).collect();
        assert_eq!(counts, vec![1; answers.len() + 1], "{body}");
    }
}

/// There is a reply exactly with what was written from one.
#[test]
fn the_replies_of_events() {
    let code = |error: &Error| Some(Value::Object(vec![("code".into(), error.message.clone().into())]));
    let kit = Kit::with(move |endpoint| endpoint.extensions(code));
    let failing = (asking(r#"{ hello fail(with: "no") }"#), vec![String::new()]);
    for (body, answers) in bodies().into_iter().chain([failing]) {
        let mut stream = served(&kit, HttpRequest { accept: Some(EVENTS), ..post(&body) }, Request::default());
        let (mut replies, mut complete) = (0, false);
        while let Some((piece, reply)) = block_on(stream.next_with_reply()) {
            let (said, last) = told(&piece);
            complete |= last;
            let Some(reply) = reply else {
                // What the endpoint refuses, the service was never asked.
                assert!(said.is_empty() || body == "{}", "{said:?} has no reply");
                continue;
            };
            replies += 1;
            assert_eq!(said, [String::from_utf8(reply.to_json_with(&code)).unwrap().replace("\r\n", "\n").replace('\r', "\n")], "{body}");
            match reply {
                Reply::Refused(refusal) => assert_eq!(refusal.step, if body.contains("refuse") { Step::Source } else { Step::Validation }),
                Reply::Answered(response) => assert_eq!(response.errors.len(), usize::from(body.contains("fail"))),
            }
        }
        assert!(complete && block_on(stream.next_with_reply()).is_none());
        assert_eq!(replies, if body == "{}" { 0 } else { answers.len() }, "{body}");
    }
}

/// The body has ended, however often it is asked for more.
#[test]
fn nothing_follows_complete() {
    let kit = Kit::new();
    for (body, _) in bodies() {
        let mut stream = served(&kit, HttpRequest { accept: Some(EVENTS), ..post(&body) }, Request::default());
        assert!(sent(&mut stream).ends_with(COMPLETE), "{body}");
        for _ in 0..3 {
            assert_eq!(block_on(stream.next()), None, "{body}");
            assert!(block_on(stream.next_with_reply()).is_none(), "{body}");
        }
    }
    // Nor is a source asked again that has ended, whatever is sent to it.
    let mut stream = stream(&kit, r#"subscription { listen(to: "a") { number } }"#);
    kit.hub.end("a");
    assert_eq!((sent(&mut stream), kit.hub.listeners("a")), (COMPLETE.to_owned(), 0));
    kit.hub.send("a", 1);
    assert_eq!((block_on(stream.next()), kit.hub.opened("a")), (None, 1));
}

// ---- Waiting ----------------------------------------------------------------------------

/// An answer that is being made when the wait for it is given up is there for the next: that of an
/// event, which the source does not give again, and that of a mutation, which runs once.
#[test]
fn a_wait_that_is_given_up_loses_nothing() {
    for document in
        [r#"subscription { listen(to: "a") { number slow(turns: 20) } }"#, "mutation { add(by: 1, turns: 9) then: add(by: 1, turns: 9) }", "subscription { count(to: 3) }", "{ nothing }"]
    {
        let [patient, impatient] = [(); 2].map(|()| Kit::new());
        for kit in [&patient, &impatient] {
            (1..4).for_each(|number| kit.hub.send("a", number));
            kit.hub.end("a");
        }
        let expected = sent(&mut stream(&patient, document));
        let (mut body, woken) = (stream(&impatient, document), Arc::new(Woken::default()));
        let (mut stream, mut given_up) = (Vec::new(), 0);
        loop {
            match woken.poll_once(pin!(body.next())) {
                Poll::Ready(Some(piece)) => stream.extend(piece),
                Poll::Ready(None) => break,
                Poll::Pending => {
                    assert!(woken.is_woken(), "{document} is waited for, and nothing wakes who waits");
                    given_up += 1;
                }
            }
        }
        assert_eq!((String::from_utf8(stream).unwrap(), impatient.sum()), (expected, patient.sum()), "{document}");
        assert!(given_up >= 10 || !document.contains("turns"), "a wait was given up {given_up} times");
    }
}

/// Given up because nothing came for a while, as a server does that keeps the connection alive.
#[test]
fn a_keep_alive_between_two_waits() {
    let kit = Kit::new();
    let mut body = stream(&kit, r#"subscription { listen(to: "a") { number held(by: "b") } }"#);
    let mut stream = Vec::new();
    for (name, number) in [("none", 0), ("a", 1), ("none", 0), ("b", 2), ("a", 3), ("b", 4), ("none", 0)] {
        for _ in 0..3 {
            stream.extend(pieces(&mut body).concat());
            stream.extend_from_slice(EventBody::KEEP_ALIVE);
        }
        kit.hub.send(name, number);
    }
    // Each channel was asked for once by what listens to it.
    assert_eq!((kit.hub.opened("a"), kit.hub.opened("b")), (1, 2));
    kit.hub.end("a");
    stream.extend(pieces(&mut body).concat());
    let answers = [(1, 2), (3, 4)].map(|(number, held)| format!(r#"{{"data":{{"listen":{{"number":{number},"held":{held}}}}}}}"#));
    assert_eq!(told(&stream), (answers.to_vec(), true));
}

/// Whoever waits for the next piece is woken by what brings one: an event, what its answer waits
/// for, and the end of the source. Until then it is not.
#[test]
fn an_event_wakes_the_task_that_waits() {
    let (kit, woken) = (Kit::new(), Arc::new(Woken::default()));
    let mut body = stream(&kit, r#"subscription { listen(to: "a") { held(by: "b") } }"#);
    let mut wakes = |change: &dyn Fn(), piece: Option<&str>| {
        let mut next = pin!(body.next());
        assert!(woken.poll(next.as_mut()).is_pending());
        assert!(!woken.is_woken());
        change();
        assert!(woken.is_woken(), "nobody is woken for {piece:?}");
        let polled = woken.poll(next).map(|piece| piece.map(|piece| String::from_utf8(piece).unwrap()));
        assert_eq!(polled, piece.map_or(Poll::Pending, |piece| Poll::Ready(Some(piece.to_owned()))));
    };
    wakes(&|| kit.hub.send("a", 1), None);
    wakes(&|| kit.hub.send("b", 2), Some(&data(r#"{"listen":{"held":2}}"#)));
    wakes(&|| kit.hub.end("a"), Some(COMPLETE));
}

/// A wait that one task gave up and another took up is the other's.
#[test]
fn an_event_wakes_the_task_that_waits_last() {
    let (kit, stop) = (Kit::new(), Stop::new());
    let mut body = stream_within(&kit, r#"subscription { listen(to: "a") { number } }"#, Request::default().stop(&stop));
    for (change, piece) in
        [(&(|| kit.hub.send("a", 1)) as &dyn Fn(), data(r#"{"listen":{"number":1}}"#)), (&|| kit.hub.send("a", 2), data(r#"{"listen":{"number":2}}"#)), (&|| stop.now(), COMPLETE.to_owned())]
    {
        let [first, last] = [(); 2].map(|()| Arc::new(Woken::default()));
        assert!(first.poll(pin!(body.next())).is_pending());
        assert!(last.poll(pin!(body.next())).is_pending());
        change();
        assert_eq!((first.is_woken(), last.is_woken()), (false, true));
        assert_eq!(sent(&mut body), piece);
    }
}

// ---- Ends -------------------------------------------------------------------------------

/// That is how a client ends a subscription: whatever it is doing, its source is dropped.
#[test]
fn dropping_the_body_drops_the_source() {
    let kit = Kit::new();
    for document in [r#"subscription { listen(to: "a") { number } }"#, r#"subscription { listen(to: "a") { number held(by: "b") } }"#, r#"{ wait(on: "a") }"#] {
        for (polled, answering) in [(false, false), (true, false), (true, true)] {
            let (opened, mut body) = (kit.hub.opened("a"), stream(&kit, document));
            if polled {
                assert_eq!(sent(&mut body), "");
            }
            assert_eq!(kit.hub.opened("a") - opened, usize::from(polled || !document.starts_with('{')), "{document}");
            if answering {
                // An answer is there and not taken, is being made, or was the last thing sent.
                kit.hub.send("a", 1);
                let sent = sent(&mut body);
                assert_eq!((sent.is_empty(), kit.hub.listeners("b")), if document.contains("held") { (true, 1) } else { (false, 0) });
            }
            drop(body);
            assert_eq!(kit.hub.all_listeners(), 0, "{document}");
        }
    }
    // It ends nothing else.
    let (one, mut other) = (stream(&kit, r#"subscription { listen(to: "c") { number } }"#), stream(&kit, r#"subscription { listen(to: "d") { number } }"#));
    drop(one);
    assert_eq!((kit.hub.listeners("c"), kit.hub.listeners("d")), (0, 1));
    kit.hub.send("d", 1);
    assert_eq!(sent(&mut other), data(r#"{"listen":{"number":1}}"#));
}

/// The stream is ended as it is when the events are, and not left open: the client is told.
#[test]
fn a_stop_completes_the_stream() {
    let (kit, stop, woken) = (Kit::new(), Stop::new(), Arc::new(Woken::default()));
    let mut body = stream_within(&kit, r#"subscription { listen(to: "a") { number } }"#, Request::default().stop(&stop));
    kit.hub.send("a", 1);
    assert_eq!(block_on(body.next()).unwrap(), data(r#"{"listen":{"number":1}}"#).into_bytes());
    {
        let mut next = pin!(body.next());
        assert!(woken.poll(next.as_mut()).is_pending());
        stop.now();
        assert!(woken.is_woken(), "the stop wakes who waits for the next piece");
        // What comes after it is not answered.
        kit.hub.send("a", 2);
        assert_eq!(woken.poll(next.as_mut()), Poll::Ready(Some(COMPLETE.into())));
    }
    assert_eq!((block_on(body.next()), kit.hub.listeners("a")), (None, 0));
    // One that always has another event is ended too.
    let stop = Stop::new();
    let mut body = stream_within(&kit, "subscription { always(say: 1) }", Request::default().stop(&stop));
    (0..3).for_each(|_| assert_eq!(block_on(body.next()).unwrap(), data(r#"{"always":1}"#).into_bytes()));
    stop.now();
    assert_eq!(sent(&mut body), COMPLETE);
}

/// What is being done when the stop comes is cut short, and the client has that and `complete`.
#[test]
fn a_stop_of_what_is_being_done() {
    let cut = |field: &str, column: usize, path: &str, data: &str| {
        let errors = format!(r#"{{"message":"field `{field}` was not resolved: the request was stopped","locations":[{{"line":1,"column":{column}}}],"path":[{path}]}}"#);
        next(&format!(r#"{{"errors":[{errors}],"data":{data}}}"#)) + COMPLETE
    };
    let held = cut("held", 41, r#""listen","held""#, r#"{"listen":{"number":1,"held":null}}"#);
    let wait = cut("wait", 3, r#""wait""#, r#"{"wait":null,"hello":"hello, world"}"#);
    for (document, expected) in [(r#"subscription { listen(to: "a") { number held(by: "b") } }"#, held), (r#"{ wait(on: "c") hello }"#, wait)] {
        let (kit, stop) = (Kit::new(), Stop::new());
        let mut body = stream_within(&kit, document, Request::default().stop(&stop));
        (1..3).for_each(|number| kit.hub.send("a", number));
        assert_eq!(sent(&mut body), "");
        stop.now();
        assert_eq!((sent(&mut body), kit.hub.all_listeners()), (expected, 0));
    }

    // One that has not opened yet is refused.
    let (kit, stop, woken) = (Kit::new(), Stop::new(), Arc::new(Woken::default()));
    let http = HttpRequest { accept: Some(EVENTS), ..post(r#"{"query":"subscription { later(to: \"a\") }"}"#) };
    let mut serving = pin!(kit.endpoint.serve(http, Request::default().stop(&stop)));
    assert!(woken.poll(serving.as_mut()).is_pending());
    stop.now();
    assert!(woken.is_woken());
    let Poll::Ready(Answer::Events(mut body)) = woken.poll(serving.as_mut()) else { panic!("it is refused with events") };
    assert_eq!(sent(&mut body), next(&refusal("field `later` was not resolved: the request was stopped", 16)) + COMPLETE);
}

/// A stop that comes before the subscription has opened refuses it, whether its opening waits or
/// not: a stream without an event would look like a subscription that had none. What one that has
/// opened says is an end, and a query has its answer.
#[test]
fn a_stop_before_the_opening() {
    let refused = |message: &str| next(&refusal(message, 16)) + COMPLETE;
    let not_opened = refused("the subscription was not opened: the request was stopped");
    let given_up = refused("field `later` was not resolved: the request was stopped");
    for (document, expected) in [
        ("subscription { count(to: 2) }", &not_opened),
        ("subscription { always(say: 1) }", &not_opened),
        (r#"subscription { listen(to: "a") { number } }"#, &not_opened),
        (r#"subscription { later(to: "a") }"#, &given_up),
        // That is why it was not opened, stopped or not.
        (r#"subscription { refuse(with: "no") }"#, &refused("no")),
        ("{ hello }", &(data(r#"{"hello":"hello, world"}"#) + COMPLETE)),
    ] {
        for stopped_first in [true, false] {
            let (kit, stop, body) = (Kit::new(), Stop::new(), asking(document));
            let http = HttpRequest { accept: Some(EVENTS), ..post(&body) };
            if stopped_first {
                stop.now();
            }
            let serving = kit.endpoint.serve(http, Request::default().stop(&stop));
            stop.now();
            let Answer::Events(mut body) = block_on(serving) else { panic!("{document} is answered with events") };
            assert!(!body.is_stream(), "{document}");
            let (first, reply) = block_on(body.next_with_reply()).unwrap();
            if document.starts_with("subscription") {
                assert!(matches!(reply, Some(Reply::Refused(refusal)) if refusal.step == Step::Source), "{document}");
            }
            assert_eq!(String::from_utf8(first).unwrap() + &sent(&mut body), *expected, "{document}");
            assert_eq!(kit.hub.all_listeners(), 0, "{document}");
        }
    }
    let (kit, stop) = (Kit::new(), Stop::new());
    let mut body = stream_within(&kit, "subscription { count(to: 2) }", Request::default().stop(&stop));
    stop.now();
    assert!(body.is_stream());
    assert_eq!(sent(&mut body), COMPLETE);
}

// ---- Threads and lifetimes --------------------------------------------------------------

fn is_send<T: Send>(value: T) -> T {
    value
}

/// Starts an answer whose request is made here, all of it, and is gone when this returns.
fn started<'a>(endpoint: &'a Endpoint, document: &str) -> impl Future<Output = Answer<'a>> + Send + use<'a> {
    let body = format!(r#"{{"query":{},"operationName":"A","variables":{{"to":"a"}}}}"#, quoted(document));
    let (method, query, content_type, accept) = (String::from("POST"), String::from("other=1"), String::from("application/json"), String::from(EVENTS));
    let http = HttpRequest { method: &method, query: &query, content_type: Some(&content_type), accept: Some(&accept), body: body.as_bytes() };
    endpoint.serve(http, Request::default())
}

/// What a server holds of a stream goes on on whichever thread there is, and holds on to nothing of
/// the request.
#[test]
fn a_stream_is_sent_between_threads() {
    const fn sends<T: Send>() {}
    const { sends::<EventBody<'static>>() };
    const { sends::<Answer<'static>>() };
    let kit = Kit::new();
    let answer = is_send(started(&kit.endpoint, r#"subscription A($to: String!) { listen(to: $to) { number slow(turns: 2) } }"#));
    assert_eq!(kit.hub.opened("a"), 0, "nothing runs before the answer is waited for");
    let Answer::Events(mut body) = block_on(answer) else { panic!("it is not answered with events") };
    kit.hub.send("a", 1);
    assert!(block_on(is_send(body.next())).is_some());
    kit.hub.send("a", 2);
    assert!(block_on(is_send(body.next_with_reply())).is_some());
    assert!(Arc::new(Woken::default()).poll(pin!(body.next())).is_pending());
    let hub = &kit.hub;
    std::thread::scope(|scope| {
        scope.spawn(move || {
            hub.send("a", 3);
            assert_eq!(sent(&mut body), data(r#"{"listen":{"number":3,"slow":3}}"#));
        });
    });
    assert_eq!(hub.listeners("a"), 0);
}

// ---- At random --------------------------------------------------------------------------

/// Operations, each a document with the name of one of its operations and its variables. Some
/// listen to the channel `a`, and the others have all they need.
const OPERATIONS: [(&str, &str, &str); 14] = [
    (r#"subscription { listen(to: "a") { number slow(turns: 3) } }"#, "null", "null"),
    (r#"subscription { listen(to: "a") { half number } }"#, "null", "null"),
    (r#"subscription A($to: String!) { listen(to: $to) { even } } query B { hello }"#, r#""A""#, r#"{"to":"a"}"#),
    (r#"subscription { later(to: "a") }"#, "null", "null"),
    ("subscription A($to: String!) { later(to: $to) }", "null", r#"{"to":"a"}"#),
    (r#"{ wait(on: "a") hello }"#, "null", "{}"),
    ("subscription { count(to: 4) }", "null", "null"),
    ("subscription ($json: [Raw!]!) { raws(of: $json) }", "null", r#"{"json":["[\n1,\r\"data: \\n\",\r\n\n{}]"," {\"a\"\r:\r\r2\n} ","nonsense"]}"#),
    ("query A { hello } query B($name: String!) { hello(name: $name) fail(with: \"é\\n\") }", r#""B""#, r#"{"name":"\r\n"}"#),
    ("mutation { add(by: 3, turns: 4) then: add(by: 1, turns: 1) }", "null", "null"),
    (r#"subscription { refuse(with: "é") }"#, "null", "null"),
    ("subscription ($to: Int!) { count(to: $to) }", "null", r#"{"to":"1"}"#),
    ("subscription { nothing }", "null", "null"),
    ("query A { hello } query B { hello }", "null", "null"),
];

/// What the service alone answers, in order, where everything that is waited for is there.
fn alone(kit: &Kit, document: &str, name: Option<&str>, variables: &str) -> Vec<String> {
    let text = |reply: Reply| String::from_utf8(reply.to_json()).unwrap().replace("\r\n", "\n").replace('\r', "\n");
    match block_on(kit.endpoint.service().subscribe(document, name, Some(variables), Request::default())) {
        Err(refusal) => vec![text(Reply::Refused(refusal))],
        Ok(mut subscription) => std::iter::from_fn(|| block_on(subscription.next())).map(text).collect(),
    }
}

/// One request of `kit`, with events, keep-alives and waits that are given up in an order of this
/// seed, held to what `other` answers alone. Gives what came of it, for a count.
fn run(seed: u64, [kit, other]: [&Kit; 2]) -> &'static str {
    [kit, other].iter().for_each(|kit| kit.clear());
    let (mut random, stop, woken) = (Random(seed), Stop::new(), Arc::new(Woken::default()));
    let (document, name, variables) = OPERATIONS[random.below(OPERATIONS.len())];
    let listens = document.contains(r#""a""#) || variables.contains(r#""a""#) && variables.contains("to");
    let body = format!(r#"{{"query":{},"operationName":{name},"variables":{variables}}}"#, quoted(document));
    let name = name.strip_prefix('"').and_then(|name| name.strip_suffix('"'));
    let query = format!("query={}&operationName={}&variables={}", encoded(document), name.unwrap_or(""), encoded(variables));
    let http = if random.below(2) == 0 && !document.starts_with("mutation") { get(&query) } else { post(&body) };
    let http = HttpRequest { accept: Some(random.pick(&[EVENTS, URQL_SUBSCRIPTION, "application/json;q=0.2, text/event-stream;q=0.3"])), ..http };

    // The next number of the channel, or its end, for both kits.
    let mut ended = false;
    let mut event = |random: &mut Random| {
        let number = (random.below(6) != 0).then(|| random.below(100) as i32);
        for kit in [kit, other] {
            match number {
                Some(number) => kit.hub.send("a", number),
                None => kit.hub.end("a"),
            }
        }
        let before = ended;
        ended |= number.is_none();
        !before
    };
    let mut serving = Some(Box::pin(kit.endpoint.serve(http, Request::default().stop(&stop))));
    let mut events: Option<EventBody<'_>> = None;
    let (mut stream, mut over, mut waits) = (Vec::new(), false, false);
    for _ in 0..random.below(60) {
        match random.below(10) {
            0..=2 => {
                let changed = event(&mut random);
                assert!(!waits || !changed || !listens || woken.is_woken(), "nobody is woken for an event of {document}");
                waits = false;
            }
            3 if events.is_some() => stream.extend_from_slice(EventBody::KEEP_ALIVE),
            turn => {
                // Given up at once, or only where there is nothing for now.
                let patient = turn < 7;
                let polled = match (&mut serving, &mut events) {
                    (Some(future), _) => {
                        let polled = if patient { woken.poll(future.as_mut()) } else { woken.poll_once(future.as_mut()) };
                        polled.map(|answer| match answer {
                            Answer::Events(body) => events = Some(body),
                            Answer::Whole(response, _) => panic!("{http:?}\nis answered with {response:?}"),
                        })
                    }
                    (None, Some(body)) => {
                        let next = pin!(body.next());
                        let polled = if patient { woken.poll(next) } else { woken.poll_once(next) };
                        polled.map(|piece| match piece {
                            Some(piece) => {
                                assert!(!over, "after the end there is {piece:?}");
                                stream.extend(piece);
                            }
                            None => over = true,
                        })
                    }
                    (None, None) => unreachable!("there is one or the other"),
                };
                if polled.is_ready() && events.is_some() {
                    serving = None;
                }
                waits = polled.is_pending() && !woken.is_woken();
                assert!(!waits || listens, "{document} waits for nothing");
            }
        }
        assert!(kit.hub.all_listeners() <= usize::from(listens && !over));
    }

    let mut finish = |stream: &mut Vec<u8>| {
        if let Some(future) = serving.take() {
            let Answer::Events(body) = block_on(future) else { panic!("{http:?}\nis not answered with events") };
            events = Some(body);
        }
        stream.extend(pieces(events.as_mut().unwrap()).concat());
        assert_eq!(block_on(events.as_mut().unwrap().next()), None);
    };
    let end = ["ended", "stopped", "dropped"][random.below(3)];
    match end {
        // Everything that is waited for comes to its end.
        "ended" => {
            [kit, other].iter().for_each(|kit| kit.hub.end("a"));
            finish(&mut stream);
        }
        "stopped" => {
            stop.now();
            finish(&mut stream);
        }
        _ => drop((serving, events)),
    }
    other.hub.end("a");
    assert_eq!(kit.hub.all_listeners(), 0);

    let (said, complete) = told(&stream);
    let expected = alone(other, document, name, variables);
    if end == "ended" {
        assert_eq!((&said, complete, kit.sum()), (&expected, true, other.sum()), "{document}");
    } else {
        assert!(complete || end == "dropped", "{document} is stopped, and not complete");
        // Where it was stopped there is one answer more at most, which was cut short.
        let cut = said.last().is_some_and(|last| last.contains("the request was stopped"));
        let whole = &said[..said.len() - usize::from(cut)];
        assert!(expected.starts_with(whole) && !(cut && end == "dropped"), "{document} is answered with {said:#?}, and not {expected:#?}");
    }
    if complete { end } else { "cut off" }
}

/// Requests at random, each told what the service alone answers, whoever waits and for how long.
#[test]
fn random_streams() {
    let (kits, mut counts) = ([Kit::new(), Kit::new()], BTreeMap::new());
    for seed in 0..3_000 {
        *counts.entry(run(seed, kits.each_ref())).or_insert(0) += 1;
    }
    for what in ["ended", "stopped", "dropped", "cut off"] {
        assert!(counts.get(what).is_some_and(|count| *count >= 50), "{counts:?}, and not enough of {what}");
    }
}
