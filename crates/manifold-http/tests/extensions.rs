//! The `extensions` that a host gives the errors of fields: they are in every answer, whichever
//! way the request came and whichever media type it is answered in.

mod http_kit;

use http_kit::{JSON, Kit, RESPONSE, asking, encoded, get, post};
use manifold_engine::{Budget, Error, ErrorKind, Request};
use manifold_http::HttpRequest;
use manifold_plan::Value;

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
