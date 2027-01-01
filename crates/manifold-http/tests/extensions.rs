//! The `extensions` that a host gives the errors of resolvers, those of fields and the one that a
//! subscription could not be opened for: they are in every answer, whichever way the request came
//! and whichever media type it is answered in.

mod http_kit;
mod hub_kit;
mod socket_kit;

use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use http_kit::{EVENTS, JSON, Kit, RESPONSE, Woken, asking, block_on, encoded, get, post, told};
use hub_kit::{Denied, Kit as Hub};
use manifold_engine::{Budget, Error, ErrorKind, Request, Stop};
use manifold_http::{Answer, HttpRequest};
use manifold_plan::{Refusal, Reply, Step, Value};
use socket_kit::{error, line, not_opened, opens, reason, said, subscribe};

/// The message of the error as a code, if the error is a kernel's.
fn code(error: &Error) -> Option<Value> {
    (error.kind == ErrorKind::Failed).then(|| Value::Object(vec![("code".into(), error.message.to_uppercase().into())]))
}

const FAILS: &str = r#"{ hello fail(with: "no") }"#;
const PLAIN: &str = r#"{"errors":[{"message":"no","locations":[{"line":1,"column":9}],"path":["fail"]}],"data":{"hello":"hello, world","fail":null}}"#;
const EXTENDED: &str = r#"{"errors":[{"message":"no","locations":[{"line":1,"column":9}],"path":["fail"],"extensions":{"code":"NO"}}],"data":{"hello":"hello, world","fail":null}}"#;

/// The answers to a `POST` and to a `GET` for `document`, in each media type: the status, the
/// media type and the body.
#[track_caller]
fn answers(kit: &Kit, document: &str) -> Vec<(u16, &'static str, String)> {
    let (body, query) = (asking(document), format!("query={}", encoded(document)));
    let mut answers = Vec::new();
    for http in [post(&body), get(&query)] {
        for accept in ["application/graphql-response+json", "application/json"] {
            let answer = kit.ask(HttpRequest { accept: Some(accept), ..http });
            answers.push((answer.status, answer.content_type, answer.body));
        }
    }
    answers
}

#[test]
fn an_error_has_what_the_endpoint_gives_it() {
    let expected = |body: &str| [(294, RESPONSE), (200, JSON), (294, RESPONSE), (200, JSON)].map(|(status, media)| (status, media, body.to_owned()));
    assert_eq!(answers(&Kit::with(|endpoint| endpoint.error_extensions(code)), FAILS), expected(EXTENDED));
    assert_eq!(answers(&Kit::new(), FAILS), expected(PLAIN));
    // Nothing, and what is not an object, is not written.
    assert_eq!(answers(&Kit::with(|endpoint| endpoint.error_extensions(|_| None)), FAILS), expected(PLAIN));
    assert_eq!(answers(&Kit::with(|endpoint| endpoint.error_extensions(|_| Some("no object".into()))), FAILS), expected(PLAIN));
}

/// It is one setting among others, given in any order, and given again it is another.
#[test]
fn the_function_that_is_given_last_counts() {
    let twice = Kit::with(|endpoint| endpoint.error_extensions(|_| panic!("this one was replaced")).partial_status(200).error_extensions(code));
    let once = Kit::with(|endpoint| endpoint.error_extensions(code).partial_status(200));
    for kit in [twice, once] {
        let answer = kit.ask(post(&asking(FAILS)));
        assert_eq!((answer.status, &*answer.body), (200, EXTENDED));
    }
}

#[test]
fn a_mutation_that_fails() {
    let kit = Kit::with(|endpoint| endpoint.error_extensions(code));
    let answer = kit.ask(post(&asking(r#"mutation { must(with: "gone") }"#)));
    assert_eq!(answer.status, 294);
    assert_eq!(answer.body, r#"{"errors":[{"message":"gone","locations":[{"line":1,"column":12}],"path":["must"],"extensions":{"code":"GONE"}}],"data":null}"#);
}

/// The function sees each error, and says of each whether it has any.
#[test]
fn errors_that_differ_have_extensions_that_differ() {
    let kit = Kit::with(|endpoint| endpoint.error_extensions(|error| code(error).filter(|_| error.message != "failure 0")));
    let request = Request::default().budget(Budget { errors: 2, ..Budget::UNLIMITED });
    let answer = kit.ask_within(post(&asking("{ fails(times: 3) }")), request);
    let entry = |at: usize, more: &str| format!(r#"{{"message":"failure {at}","locations":[{{"line":1,"column":3}}],"path":["fails",{at}]{more}}}"#);
    let errors = [entry(0, ""), entry(1, r#","extensions":{"code":"FAILURE 1"}"#), r#"{"message":"1 more error is not listed"}"#.to_owned()];
    assert_eq!(answer.body, format!(r#"{{"errors":[{}],"data":{{"fails":[null,null,null]}}}}"#, errors.join(",")));
}

/// What is refused is refused in the endpoint's words or the service's. The function is for what
/// resolvers fail with, and is not asked.
#[test]
fn a_request_that_is_refused_has_none() {
    let (plain, kit) = (Kit::new(), Kit::with(|endpoint| endpoint.error_extensions(|_| panic!("nothing ran"))));
    let mutation = format!("query={}", encoded("mutation { count }"));
    let bodies = [asking("{ nothing }"), asking("{"), asking("query A { hello } query B { hello }"), "{}".to_owned(), "[".to_owned()];
    let unnamed = HttpRequest { content_type: None, ..post(&bodies[0]) };
    for http in bodies.iter().map(post).chain([get(&mutation), get(""), unnamed]) {
        let answer = kit.ask(http);
        assert!(answer.status >= 400, "{answer:?}");
        assert_eq!(answer, plain.ask(http));
    }
    // And where nothing is wrong there is nothing to ask of.
    assert_eq!(kit.data(post(&asking("{ hello }"))), r#"{"hello":"hello, world"}"#);
}

// ---- A subscription that could not be opened --------------------------------------------

/// The code that the error's failure kept, if it kept one.
fn kept(error: &Error) -> Option<Value> {
    Some(Value::Object(vec![("code".into(), error.source::<Denied>()?.code.clone().into())]))
}

#[track_caller]
fn refusal(reply: Option<Reply>) -> Refusal {
    match reply {
        Some(Reply::Refused(refusal)) => refusal,
        other => panic!("it is refused, and the reply is {other:?}"),
    }
}

/// What `document` is refused with, over each of the ways to ask for a subscription: a stream of
/// events by `POST` and by `GET`, and a WebSocket. They give the same errors, as JSON, and the same
/// refusal.
#[track_caller]
fn refused(kit: &Hub, document: &str) -> (String, Refusal) {
    let (body, query) = (asking(document), format!("query={}", encoded(document)));
    let mut answers = Vec::new();
    for http in [post(&body), get(&query)] {
        let Answer::Events(mut stream) = block_on(kit.endpoint.serve(HttpRequest { accept: Some(EVENTS), ..http }, Request::default())) else { panic!("{http:?}\nhas no stream") };
        let (piece, reply) = block_on(stream.next()).unwrap();
        let (answer, _) = told(&piece);
        let errors = answer[0].strip_prefix(r#"{"errors":"#).and_then(|rest| rest.strip_suffix('}')).unwrap_or_else(|| panic!("{answer:?}"));
        answers.push((errors.to_owned(), refusal(reply)));
    }
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", document));
    let (frame, reply) = block_on(socket.next());
    let text = line(frame);
    let errors = text.strip_prefix(r#"{"id":"1","type":"error","payload":"#).and_then(|rest| rest.strip_suffix('}')).unwrap_or_else(|| panic!("{text}"));
    answers.push((errors.to_owned(), refusal(reply)));
    assert!(answers.iter().all(|answer| *answer == answers[0]), "{answers:#?}");
    answers.swap_remove(0)
}

/// What opens a subscription fails as a field does, and its error has what the endpoint gives it.
#[test]
fn a_source_that_fails() {
    let plain = reason("not for you", 16);
    let coded = plain.replace("}]}]", r#"}],"extensions":{"code":"FORBIDDEN"}}]"#);
    let document = r#"subscription { deny(code: "FORBIDDEN") }"#;
    for (kit, errors) in [
        (Hub::with(|endpoint| endpoint.error_extensions(kept)), &coded),
        (Hub::new(), &plain),
        // Nothing, and what is not an object, is not written.
        (Hub::with(|endpoint| endpoint.error_extensions(|_| None)), &plain),
        (Hub::with(|endpoint| endpoint.error_extensions(|_| Some("no object".into()))), &plain),
    ] {
        let (found, refusal) = refused(&kit, document);
        assert_eq!((&found, refusal.step), (errors, Step::Source));
        // Whoever is handed the reply has the value as well, whatever the client is told.
        let failure = refusal.errors[0].failure().expect("a resolver failed");
        assert_eq!((failure.kind, failure.source::<Denied>()), (ErrorKind::Failed, Some(&Denied { code: "FORBIDDEN".to_owned() })));
    }
}

/// The function is asked about an error that has kept nothing, and may say something of its words.
#[test]
fn a_source_that_fails_with_words_alone() {
    let document = r#"subscription { refuse(with: "gone") }"#;
    let (found, refusal) = refused(&Hub::with(|endpoint| endpoint.error_extensions(kept)), document);
    assert_eq!(found, reason("gone", 16));
    let failure = refusal.errors[0].failure().expect("a resolver failed");
    assert_eq!((&*failure.message, failure.source::<Denied>()), ("gone", None));

    let (found, _) = refused(&Hub::with(|endpoint| endpoint.error_extensions(code)), document);
    assert_eq!(found, reason("gone", 16).replace("}]}]", r#"}],"extensions":{"code":"GONE"}}]"#));
}

/// An opening that waits fails when what it waits for has come.
#[test]
fn a_source_that_fails_later() {
    let kit = Hub::with(|endpoint| endpoint.error_extensions(kept));
    let mut socket = kit.connect();
    socket.receive(&subscribe("1", r#"subscription { deny(code: "LATE", after: "a") }"#));
    assert_eq!(said(&mut socket), [""; 0]);
    kit.hub.send("a", 1);
    assert_eq!(said(&mut socket), [error("1", &reason("not for you", 16).replace("}]}]", r#"}],"extensions":{"code":"LATE"}}]"#))]);
}

/// It is asked once about that error, and about no other that a subscription is refused for.
#[test]
fn a_refused_subscription_is_asked_about_once() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let kit = Hub::with(move |endpoint| {
        endpoint.error_extensions(move |error| {
            log.lock().unwrap().push(error.message.clone());
            None
        })
    });
    for (document, step, times) in [
        ("subscription { count(to: ", Step::Syntax, 0),
        ("subscription { nothing }", Step::Validation, 0),
        ("subscription { count }", Step::Validation, 0),
        ("subscription A { count(to: 1) } subscription B { count(to: 1) }", Step::Operation, 0),
        ("subscription ($to: Int!) { count(to: $to) }", Step::Variables, 0),
        (r#"subscription { refuse(with: "no") }"#, Step::Source, 1),
    ] {
        let (_, refusal) = refused(&kit, document);
        assert_eq!(refusal.step, step, "{document}");
        assert_eq!(refusal.errors.iter().filter(|error| error.failure().is_some()).count(), times, "{document}");
        // By each of the three ways.
        assert_eq!(std::mem::take(&mut *asked.lock().unwrap()), vec!["no"; 3 * times], "{document}");
    }
    // One response has no room for a subscription: it is not opened, and so it does not fail.
    let (response, reply) = block_on(kit.endpoint.answer(post(&asking(r#"subscription { refuse(with: "no") }"#)), Request::default()));
    assert_eq!((response.status, reply.is_none(), asked.lock().unwrap().len()), (422, true, 0));
}

/// Nothing failed where a stop was first, whether it came before the opening or while that waited:
/// the words are the library's, and nobody is asked about them.
#[test]
fn a_subscription_that_was_stopped_has_no_failure() {
    let kit = Hub::with(|endpoint| endpoint.error_extensions(|error| panic!("nothing failed, and it is asked about {error:?}")));
    let (document, stopped) = (opens("a"), reason("the subscription was not opened: the request was stopped", 16));
    for waits in [false, true] {
        let stop = Stop::new();
        let body = asking(&document);
        let mut serving = Box::pin(kit.endpoint.serve(HttpRequest { accept: Some(EVENTS), ..post(&body) }, Request::default().stop(&stop)));
        let woken = Arc::new(Woken::default());
        if waits {
            assert!(woken.poll(serving.as_mut()).is_pending());
        }
        stop.now();
        let Poll::Ready(Answer::Events(mut stream)) = woken.poll(serving.as_mut()) else { panic!("it is refused in a stream") };
        let (piece, reply) = block_on(stream.next()).unwrap();
        assert_eq!(told(&piece).0, [format!(r#"{{"errors":{stopped}}}"#)], "{waits}");
        assert!(refusal(reply).errors[0].failure().is_none(), "{waits}");

        let stop = Stop::new();
        let mut socket = kit.connect_with(Request::default().stop(&stop));
        socket.receive(&subscribe("1", &document));
        if waits {
            assert!(woken.poll(pin!(socket.next())).is_pending());
        }
        stop.now();
        let (frame, reply) = block_on(socket.next());
        assert_eq!(line(frame), not_opened("1"), "{waits}");
        assert!(refusal(reply).errors[0].failure().is_none(), "{waits}");
    }
}
