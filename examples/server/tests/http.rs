//! The example, spoken to over HTTP as any client would.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use manifold::{Budget, Id};
use manifold_example::app::{App, Limits, Shelf};
use manifold_example::server::serve;
use manifold_example::store::{Store, Tables};

const BOB: &str = "Authorization: Bearer reader-2";
const GRAPHQL: &str = "application/graphql-response+json; charset=utf-8";

/// A server of its own for each test, on a port that is free.
fn start(app: App) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || serve(listener, Arc::new(app)));
    address
}

fn sample() -> SocketAddr {
    start(App::sample().unwrap())
}

/// The sample with other limits, and with a shelf that is `walk` away.
fn limited(limits: Limits, walk: Duration) -> SocketAddr {
    start(App::new(Store::new(Tables::sample()), Shelf::new(HashMap::from([(Id::from("book-1"), 2)]), walk), limits).unwrap())
}

struct Answer {
    status: u16,
    headers: String,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().filter_map(|line| line.split_once(": ")).find(|(found, _)| *found == name).map(|(_, value)| value)
    }
}

/// Sends `message` as it is, and reads until the server hangs up.
fn send(server: SocketAddr, message: &str) -> Answer {
    let mut stream = TcpStream::connect(server).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    stream.write_all(message.as_bytes()).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    let _ = stream.shutdown(Shutdown::Both);
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let (first, headers) = head.split_once("\r\n").unwrap();
    Answer { status: first.split(' ').nth(1).unwrap().parse().unwrap(), headers: headers.replace("\r\n", "\n"), body: body.to_owned() }
}

fn post_as(server: SocketAddr, header: &str, body: &str) -> Answer {
    let headers = format!("Host: {server}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{header}", body.len());
    send(server, &format!("POST /graphql HTTP/1.1\r\n{}\r\n\r\n{body}", headers.trim_end()))
}

/// Posts a document, with `variables` as JSON.
fn ask(server: SocketAddr, header: &str, document: &str, variables: &str) -> Answer {
    let document = document.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    post_as(server, header, &format!(r#"{{"query":"{document}","variables":{variables}}}"#))
}

#[track_caller]
fn check(answer: &Answer, status: u16, body: &str) {
    assert_eq!((answer.status, answer.body.as_str()), (status, body));
}

#[test]
fn a_query_with_variables() {
    let document = "query ($search: BookFilter, $order: BookOrder!) {
        books(filter: $search, order: $order) { title genre published averageRating copiesOnShelf author { name } reviews(first: 1) { rating reader { name } } }
    }";
    let answer = ask(sample(), "", document, r#"{"search":{"title":"the","published":{"to":"1865-10-25"}},"order":"NEWEST_FIRST"}"#);
    let moon = r#"{"title":"From the Earth to the Moon","genre":"SCIENCE_FICTION","published":"1865-10-25","averageRating":3,"copiesOnShelf":1,"author":{"name":"Jules Verne"},"reviews":[{"rating":3,"reader":{"name":"Bob"}}]}"#;
    let notes =
        r#"{"title":"Notes on the Analytical Engine","genre":"ESSAY","published":"1843-09-05","averageRating":null,"copiesOnShelf":null,"author":{"name":"Ada Lovelace"},"reviews":[]}"#;
    let last = r#"{"title":"The Last Man","genre":"SCIENCE_FICTION","published":"1826-01-23","averageRating":null,"copiesOnShelf":0,"author":{"name":"Mary Shelley"},"reviews":[]}"#;
    check(&answer, 200, &format!(r#"{{"data":{{"books":[{moon},{notes},{last}]}}}}"#));
    assert_eq!(answer.header("Content-Type"), Some(GRAPHQL));
}

#[test]
fn defaults_stand_where_nothing_is_given() {
    let answer = ask(sample(), "", r#"{ books(first: 2) { title } early: books(filter: { published: { to: "1820-01-01" } }) { title } }"#, "null");
    check(&answer, 200, r#"{"data":{"books":[{"title":"Frankenstein"},{"title":"From the Earth to the Moon"}],"early":[{"title":"Frankenstein"}]}}"#);
}

#[test]
fn a_mutation_is_there_for_the_next_one_and_for_the_next_request() {
    let server = sample();
    let document = r#"mutation ($review: NewReview!) {
        first: addReview(review: $review) { id text finished book { averageRating } reader { name } }
        second: addReview(review: { book: "book-2", rating: 1 }) { id text finished book { averageRating } }
    }"#;
    let answer = ask(server, BOB, document, r#"{"review":{"book":"book-2","rating":4,"text":"Lonely.","finished":"2026-12-30"}}"#);
    let first = r#"{"id":"review-4","text":"Lonely.","finished":"2026-12-30","book":{"averageRating":4},"reader":{"name":"Bob"}}"#;
    let second = r#"{"id":"review-5","text":"","finished":null,"book":{"averageRating":2.5}}"#;
    check(&answer, 200, &format!(r#"{{"data":{{"first":{first},"second":{second}}}}}"#));

    let answer = ask(server, "", r#"{ node(id: "book-2") { ... on Book { reviews { id } } } }"#, "null");
    check(&answer, 200, r#"{"data":{"node":{"reviews":[{"id":"review-4"},{"id":"review-5"}]}}}"#);
}

#[test]
fn a_union_and_an_interface_with_fragments() {
    let document = r#"{
        search(text: "la") { __typename ... on Book { title } ... on Author { name born } }
        node(id: "review-1") { id ...of }
        nothing: node(id: "review-9") { id }
    }
    fragment of on Review { rating book { id title } }"#;
    let found = r#"[{"__typename":"Book","title":"The Last Man"},{"__typename":"Author","name":"Ada Lovelace","born":"1815-12-10"}]"#;
    let node = r#"{"id":"review-1","rating":5,"book":{"id":"book-1","title":"Frankenstein"}}"#;
    let answer = ask(sample(), "", document, "null");
    check(&answer, 200, &format!(r#"{{"data":{{"search":{found},"node":{node},"nothing":null}}}}"#));
}

#[test]
fn an_error_has_a_code_and_a_place() {
    let server = sample();
    let document = r#"{ me { email } node(id: "reader-3") { id ... on Reader { email } } }"#;
    let data = r#"{"me":{"email":"bob@library.example"},"node":{"id":"reader-3","email":null}}"#;
    let error = r#"{"message":"this is not for you to see","locations":[{"line":1,"column":58}],"path":["node","email"],"extensions":{"code":"FORBIDDEN"}}"#;
    check(&ask(server, BOB, document, "null"), 294, &format!(r#"{{"errors":[{error}],"data":{data}}}"#));

    // A librarian may see it.
    let data = r#"{"me":{"email":"ada@library.example"},"node":{"id":"reader-3","email":"cleo@library.example"}}"#;
    check(&ask(server, "Authorization: Bearer reader-1", document, "null"), 200, &format!(r#"{{"data":{data}}}"#));
}

#[test]
fn a_mutation_that_is_not_right_changes_nothing() {
    let server = sample();
    let failed = |message: &str, code: &str| {
        format!(r#"{{"errors":[{{"message":"{message}","locations":[{{"line":1,"column":12}}],"path":["addReview"],"extensions":{{"code":"{code}"}}}}],"data":null}}"#)
    };
    let add = |header: &str, review: &str| ask(server, header, &format!("mutation {{ addReview(review: {review}) {{ id }} }}"), "null");
    check(&add("", r#"{ book: "book-1", rating: 5 }"#), 294, &failed("this is for readers who say who they are", "UNAUTHENTICATED"));
    check(&add(BOB, r#"{ book: "book-9", rating: 5 }"#), 294, &failed("there is no `book-9`", "NOT_FOUND"));
    check(&add(BOB, r#"{ book: "book-1", rating: 6 }"#), 294, &failed("a rating is from 1 to 5", "INVALID"));
    check(&ask(server, "", r#"{ node(id: "review-4") { id } }"#, "null"), 200, r#"{"data":{"node":null}}"#);
}

#[test]
fn a_request_that_is_not_right_is_refused() {
    let server = sample();
    let refused = |message: &str, column: usize| format!(r#"{{"errors":[{{"message":"{message}","locations":[{{"line":1,"column":{column}}}]}}]}}"#);
    check(&ask(server, "", "{ books(", "null"), 400, &refused("expected an argument, found the end of the document", 9));
    check(&ask(server, "", "{ bok }", "null"), 422, &refused("type `Query` has no field `bok`", 3));

    // A scalar of the schema's own is held to what its code reads.
    let wrong = r#"variable `$day`: `\"1830-02-30\"` is not a value of `Date!`: `1830-02-30` is not a day written as `1843-09-05`"#;
    let document = "query ($day: Date!) { books(filter: { published: { from: $day } }) { id } }";
    check(&ask(server, "", document, r#"{"day":"1830-02-30"}"#), 422, &refused(wrong, 8));
}

#[test]
fn a_get_runs_queries_only() {
    let server = sample();
    let answer = send(server, "GET /graphql?query=query($id:ID!)%7Bnode(id:$id)%7Bid%7D%7D&variables=%7B%22id%22:%22book-1%22%7D HTTP/1.1\r\n\r\n");
    check(&answer, 200, r#"{"data":{"node":{"id":"book-1"}}}"#);

    let answer = send(server, "GET /graphql?query=mutation%7BaddReview(review:%7Bbook:1,rating:1%7D)%7Bid%7D%7D HTTP/1.1\r\n\r\n");
    check(&answer, 405, r#"{"errors":[{"message":"a mutation is to be asked for with POST"}]}"#);
    assert_eq!(answer.header("Allow"), Some("POST"));
}

#[test]
fn a_request_over_its_budget_is_cut_short() {
    // Two books at 10 points each fit, and three do not.
    let limits = Limits { budget: Budget { points: 20, ..Budget::UNLIMITED }, ..Limits::default() };
    let server = limited(limits, Duration::ZERO);
    let answer = ask(server, "", "{ books(first: 1) { copiesOnShelf } }", "null");
    check(&answer, 200, r#"{"data":{"books":[{"copiesOnShelf":2}]}}"#);

    let answer = ask(server, "", "{ books(first: 3) { id copiesOnShelf } }", "null");
    assert_eq!(answer.status, 294);
    assert!(answer.body.contains(r#""path":["books",0,"copiesOnShelf"],"extensions":{"code":"CUT_SHORT"}"#), "{}", answer.body);
    let data = r#""data":{"books":[{"id":"book-1","copiesOnShelf":null},{"id":"book-3","copiesOnShelf":null},{"id":"book-4","copiesOnShelf":null}]}}"#;
    assert!(answer.body.ends_with(data), "{}", answer.body);
}

#[test]
fn a_response_over_its_budget_is_not_delivered() {
    let limits = Limits { budget: Budget { bytes: 40, ..Budget::UNLIMITED }, ..Limits::default() };
    let answer = ask(limited(limits, Duration::ZERO), "", "{ books { id title } }", "null");
    assert_eq!(answer.status, 294);
    assert!(answer.body.ends_with(r#""extensions":{"code":"CUT_SHORT"}}],"data":null}"#), "{}", answer.body);
}

#[test]
fn a_request_that_takes_too_long_answers_with_what_it_has() {
    let limits = Limits { time: Duration::from_millis(50), ..Limits::default() };
    let answer = ask(limited(limits, Duration::from_secs(600)), "", "{ books(first: 1) { title copiesOnShelf } }", "null");
    assert_eq!(answer.status, 294);
    assert!(answer.body.contains(r#""path":["books",0,"copiesOnShelf"],"extensions":{"code":"CUT_SHORT"}"#), "{}", answer.body);
    assert!(answer.body.ends_with(r#""data":{"books":[{"title":"Frankenstein","copiesOnShelf":null}]}}"#), "{}", answer.body);
}

#[test]
fn what_is_not_graphql_is_refused_before_it() {
    let server = sample();
    let long = format!(r#"{{"query":"{{ me {{ id }} }}{}"}}"#, " ".repeat(300 << 10));
    check(&post_as(server, "", &long), 413, "the body is too long");
    check(&post_as(server, "Authorization: Bearer nobody", "{}"), 401, "no reader is known by this `Authorization`");
    check(&send(server, "GET / HTTP/1.1\r\n\r\n"), 404, "there is only `/graphql` here");
    check(&send(server, "hello\r\n\r\n"), 400, "this is not a request of HTTP/1.1");
    let chunked = "POST /graphql HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    check(&send(server, chunked), 501, "a body is sent with its `Content-Length` here, and not in chunks");
    let endless = format!("GET /graphql HTTP/1.1\r\nX: {}\r\n\r\n", "x".repeat(20 << 10));
    check(&send(server, &endless), 431, "the headers are too long, or do not end");
}

#[test]
fn requests_run_beside_each_other() {
    // Each waits half a second at the shelf: one after another they would take four.
    let limits = Limits { time: Duration::from_secs(20), ..Limits::default() };
    let server = limited(limits, Duration::from_millis(500));
    let start = std::time::Instant::now();
    thread::scope(|scope| {
        for id in 0..8 {
            scope.spawn(move || {
                let id = format!("book-{}", id % 4 + 1);
                let answer = ask(server, "", "query ($id: ID!) { node(id: $id) { id ... on Book { copiesOnShelf } } }", &format!(r#"{{"id":"{id}"}}"#));
                let copies = if id == "book-1" { "2" } else { "null" };
                check(&answer, 200, &format!(r#"{{"data":{{"node":{{"id":"{id}","copiesOnShelf":{copies}}}}}}}"#));
            });
        }
    });
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
}

/// What GraphiQL and other tools send first.
const INTROSPECTION: &str = "query IntrospectionQuery {
  __schema {
    queryType { name } mutationType { name } subscriptionType { name }
    types { ...FullType }
    directives { name description locations args { ...InputValue } }
  }
}
fragment FullType on __Type {
  kind name description
  fields(includeDeprecated: true) { name description args { ...InputValue } type { ...TypeRef } isDeprecated deprecationReason }
  inputFields { ...InputValue }
  interfaces { ...TypeRef }
  enumValues(includeDeprecated: true) { name description isDeprecated deprecationReason }
  possibleTypes { ...TypeRef }
}
fragment InputValue on __InputValue { name description type { ...TypeRef } defaultValue }
fragment TypeRef on __Type { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } } } } } }";

#[test]
fn a_tool_can_ask_for_the_schema() {
    let answer = ask(sample(), "", INTROSPECTION, "null");
    assert_eq!(answer.status, 200);
    let start = r#"{"data":{"__schema":{"queryType":{"name":"Query"},"mutationType":{"name":"Mutation"},"subscriptionType":null,"types":["#;
    assert!(answer.body.starts_with(start), "{}", &answer.body[..200]);
    for part in [
        r#""name":"Date","description":"A day of the calendar, written as `1843-09-05`.""#,
        r#""possibleTypes":[{"kind":"OBJECT","name":"Book","ofType":null},{"kind":"OBJECT","name":"Author","ofType":null}]"#,
        r#""defaultValue":"\"0001-01-01\"""#,
        r#""defaultValue":"TITLE""#,
    ] {
        assert!(answer.body.contains(part), "{part} is not in {}", answer.body);
    }
}
