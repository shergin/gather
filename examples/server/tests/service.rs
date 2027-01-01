//! The example without a connection: its schema, how often it asks the store, and what the
//! server is told of a request besides the response.

use std::time::Duration;

use manifold::{Budget, Context, Cut, Reply, Request, Response, Stop};
use manifold_example::app::{App, Limits, Shelf};
use manifold_example::schema::Problem;
use manifold_example::server::block_on;
use manifold_example::store::{Store, Tables};
use manifold_http::HttpRequest;

fn run(app: &App, document: &str) -> String {
    let context = app.context(None);
    let reply = block_on(app.endpoint.service().execute(document, None, None, Request::new(&context)), Duration::from_secs(20), &Stop::new());
    String::from_utf8(reply.to_json()).unwrap()
}

#[test]
fn a_list_asks_a_loader_once() {
    let app = App::sample().unwrap();
    let answer = run(&app, "{ books { author { name } } }");
    let names = ["Mary Shelley", "Jules Verne", "Ada Lovelace", "Mary Shelley"].map(|name| format!(r#"{{"author":{{"name":"{name}"}}}}"#));
    assert_eq!(answer, format!(r#"{{"data":{{"books":[{}]}}}}"#, names.join(",")));
    assert_eq!(app.store.lookups(), 1);
}

#[test]
fn two_fields_share_the_call_of_a_loader() {
    let app = App::sample().unwrap();
    let answer = run(&app, "{ books(first: 2) { averageRating reviews { rating } } }");
    let books = r#"{"averageRating":4.5,"reviews":[{"rating":5},{"rating":4}]},{"averageRating":3,"reviews":[{"rating":3}]}"#;
    assert_eq!(answer, format!(r#"{{"data":{{"books":[{books}]}}}}"#));
    assert_eq!(app.store.lookups(), 1);
}

/// What the server gets for a body: the status, and the reply if there is one.
fn answer(app: &App, body: &str) -> (u16, Option<Reply>) {
    let request = HttpRequest { method: "POST", query: "", content_type: Some("application/json"), accept: None, body: body.as_bytes() };
    let (response, reply) = app.answer(request, None);
    (response.status, reply)
}

#[track_caller]
fn answered(app: &App, body: &str) -> Response {
    match answer(app, body) {
        (_, Some(Reply::Answered(response))) => response,
        (status, reply) => panic!("it ran, and is answered with {status} and {reply:?}"),
    }
}

/// Ten points for each book that someone goes to the shelf for, and one for each that the
/// reviews are asked of, with one more for the key that the loader is given.
#[test]
fn the_server_is_told_what_a_request_was_charged() {
    let app = App::sample().unwrap();
    for (body, spent) in
        [(r#"{"query":"{ books { title } }"}"#, 0), (r#"{"query":"{ books(first: 3) { copiesOnShelf } }"}"#, 30), (r#"{"query":"{ books(first: 3) { reviews { rating } } }"}"#, 6)]
    {
        let response = answered(&app, body);
        assert_eq!((response.spent, response.cut, response.errors.len()), (spent, None, 0), "{body}");
    }
}

#[test]
fn the_server_is_told_that_a_request_was_cut_short() {
    let limits = Limits { budget: Budget { points: 20, ..Budget::UNLIMITED }, ..Limits::default() };
    let app = App::new(Store::new(Tables::sample()), Shelf::new(Tables::sample_shelf(), Duration::ZERO), limits).unwrap();
    let response = answered(&app, r#"{"query":"{ books(first: 3) { copiesOnShelf } }"}"#);
    assert_eq!((response.spent, response.cut, response.errors.len()), (0, Some(Cut::Points), 3));
}

#[test]
fn the_server_is_told_why_a_field_failed() {
    let app = App::sample().unwrap();
    let response = answered(&app, r#"{"query":"{ node(id: \"reader-2\") { ... on Reader { email } } }"}"#);
    assert!(matches!(response.errors[0].source::<Problem>(), Some(Problem::Unauthenticated)), "{:?}", response.errors);
}

#[test]
fn the_server_is_told_of_a_request_that_did_not_run() {
    let app = App::sample().unwrap();
    assert!(matches!(answer(&app, r#"{"query":"{ price }"}"#), (422, Some(Reply::Refused(_)))));
    assert!(matches!(answer(&app, "{}"), (422, None)));
}

/// `App::new` fails if a request would lack something. This one does not, and it is the viewer,
/// whom each request brings, that makes the context whole.
#[test]
fn a_request_lacks_nothing() {
    let app = App::sample().unwrap();
    let service = app.endpoint.service();
    assert_eq!(service.lacking(&app.context(None)), [""; 0]);
    let lacking = service.lacking(&Context::new());
    assert_eq!(lacking.len(), 7, "{lacking:#?}");
    assert!(lacking.contains(&"the context has no context value of type `manifold_example::schema::Viewer`".to_owned()), "{lacking:#?}");
    assert!(lacking.contains(&"the context has no loader `manifold_example::loaders::BookById`".to_owned()), "{lacking:#?}");
}

#[test]
fn the_schema_is_what_the_types_say() {
    let app = App::sample().unwrap();
    assert_eq!(app.endpoint.service().schema().to_string(), include_str!("schema.graphql").trim_end());
}
