//! The example, spoken to over HTTP and WebSockets as any client would.

use std::collections::HashMap;
use std::future::pending;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use futures_util::{SinkExt, StreamExt};
use manifold::{Budget, Id};
use manifold_example::app::{self, App, Shelf};
use manifold_example::store::{Store, Tables};
use manifold_server::{HandlerBuilder, Server};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const BOB: &str = "Authorization: Bearer reader-2";
const GRAPHQL: &str = "application/graphql-response+json; charset=utf-8";
/// How long anything is waited for that is to come: long enough for a machine that is busy.
const PATIENCE: Duration = Duration::from_secs(20);

/// A server of its own for each test, on a port that is free, for as long as the test runs.
async fn start(library: HandlerBuilder<App>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(Server::new(library.build()).serve(listener, pending()));
    address
}

async fn sample() -> SocketAddr {
    start(app::sample().unwrap()).await
}

/// The library with a shelf that is `walk` away.
fn distant(walk: Duration) -> HandlerBuilder<App> {
    app::library(Store::new(Tables::sample()), Shelf::new(HashMap::from([(Id::from("book-1"), 2)]), walk)).unwrap()
}

struct Answer {
    status: u16,
    headers: String,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().filter_map(|line| line.split_once(": ")).find(|(found, _)| found.eq_ignore_ascii_case(name)).map(|(_, value)| value)
    }
}

/// Sends `message` as it is, and reads until the server hangs up.
async fn send(server: SocketAddr, message: &str) -> Answer {
    let mut stream = TcpStream::connect(server).await.unwrap();
    stream.write_all(message.as_bytes()).await.unwrap();
    let mut text = String::new();
    timeout(PATIENCE, stream.read_to_string(&mut text)).await.unwrap().unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let (first, headers) = head.split_once("\r\n").unwrap_or((head, ""));
    Answer { status: first.split(' ').nth(1).unwrap().parse().unwrap(), headers: headers.replace("\r\n", "\n"), body: body.to_owned() }
}

async fn post_as(server: SocketAddr, header: &str, body: &str) -> Answer {
    let headers = format!("Host: library\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{header}", body.len());
    send(server, &format!("POST /graphql HTTP/1.1\r\n{}\r\n\r\n{body}", headers.trim_end())).await
}

/// A request for `document` as JSON, with `variables` as JSON.
fn request(document: &str, variables: &str) -> String {
    let document = document.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    format!(r#"{{"query":"{document}","variables":{variables}}}"#)
}

async fn ask(server: SocketAddr, header: &str, document: &str, variables: &str) -> Answer {
    post_as(server, header, &request(document, variables)).await
}

#[track_caller]
fn check(answer: &Answer, status: u16, body: &str) {
    assert_eq!((answer.status, answer.body.as_str()), (status, body));
}

#[tokio::test]
async fn a_query_with_variables() {
    let document = "query ($search: BookFilter, $order: BookOrder!) {
        books(filter: $search, order: $order) { title genre published averageRating copiesOnShelf author { name } reviews(first: 1) { rating reader { name } } }
    }";
    let answer = ask(sample().await, "", document, r#"{"search":{"title":"the","published":{"to":"1865-10-25"}},"order":"NEWEST_FIRST"}"#).await;
    let moon = r#"{"title":"From the Earth to the Moon","genre":"SCIENCE_FICTION","published":"1865-10-25","averageRating":3,"copiesOnShelf":1,"author":{"name":"Jules Verne"},"reviews":[{"rating":3,"reader":{"name":"Bob"}}]}"#;
    let notes =
        r#"{"title":"Notes on the Analytical Engine","genre":"ESSAY","published":"1843-09-05","averageRating":null,"copiesOnShelf":null,"author":{"name":"Ada Lovelace"},"reviews":[]}"#;
    let last = r#"{"title":"The Last Man","genre":"SCIENCE_FICTION","published":"1826-01-23","averageRating":null,"copiesOnShelf":0,"author":{"name":"Mary Shelley"},"reviews":[]}"#;
    check(&answer, 200, &format!(r#"{{"data":{{"books":[{moon},{notes},{last}]}}}}"#));
    assert_eq!(answer.header("Content-Type"), Some(GRAPHQL));
}

#[tokio::test]
async fn defaults_stand_where_nothing_is_given() {
    let answer = ask(sample().await, "", r#"{ books(first: 2) { title } early: books(filter: { published: { to: "1820-01-01" } }) { title } }"#, "null").await;
    check(&answer, 200, r#"{"data":{"books":[{"title":"Frankenstein"},{"title":"From the Earth to the Moon"}],"early":[{"title":"Frankenstein"}]}}"#);
}

#[tokio::test]
async fn a_mutation_is_there_for_the_next_one_and_for_the_next_request() {
    let server = sample().await;
    let document = r#"mutation ($review: NewReview!) {
        first: addReview(review: $review) { id text finished book { averageRating } reader { name } }
        second: addReview(review: { book: "book-2", rating: 1 }) { id text finished book { averageRating } }
    }"#;
    let answer = ask(server, BOB, document, r#"{"review":{"book":"book-2","rating":4,"text":"Lonely.","finished":"2026-12-30"}}"#).await;
    let first = r#"{"id":"review-4","text":"Lonely.","finished":"2026-12-30","book":{"averageRating":4},"reader":{"name":"Bob"}}"#;
    let second = r#"{"id":"review-5","text":"","finished":null,"book":{"averageRating":2.5}}"#;
    check(&answer, 200, &format!(r#"{{"data":{{"first":{first},"second":{second}}}}}"#));

    let answer = ask(server, "", r#"{ node(id: "book-2") { ... on Book { reviews { id } } } }"#, "null").await;
    check(&answer, 200, r#"{"data":{"node":{"reviews":[{"id":"review-4"},{"id":"review-5"}]}}}"#);
}

#[tokio::test]
async fn a_union_and_an_interface_with_fragments() {
    let document = r#"{
        search(text: "la") { __typename ... on Book { title } ... on Author { name born } }
        node(id: "review-1") { id ...of }
        nothing: node(id: "review-9") { id }
    }
    fragment of on Review { rating book { id title } }"#;
    let found = r#"[{"__typename":"Book","title":"The Last Man"},{"__typename":"Author","name":"Ada Lovelace","born":"1815-12-10"}]"#;
    let node = r#"{"id":"review-1","rating":5,"book":{"id":"book-1","title":"Frankenstein"}}"#;
    let answer = ask(sample().await, "", document, "null").await;
    check(&answer, 200, &format!(r#"{{"data":{{"search":{found},"node":{node},"nothing":null}}}}"#));
}

#[tokio::test]
async fn an_error_has_a_code_and_a_place() {
    let server = sample().await;
    let document = r#"{ me { email } node(id: "reader-3") { id ... on Reader { email } } }"#;
    let data = r#"{"me":{"email":"bob@library.example"},"node":{"id":"reader-3","email":null}}"#;
    let error = r#"{"message":"this is not for you to see","locations":[{"line":1,"column":58}],"path":["node","email"],"extensions":{"code":"FORBIDDEN"}}"#;
    check(&ask(server, BOB, document, "null").await, 294, &format!(r#"{{"errors":[{error}],"data":{data}}}"#));

    // A librarian may see it.
    let data = r#"{"me":{"email":"ada@library.example"},"node":{"id":"reader-3","email":"cleo@library.example"}}"#;
    check(&ask(server, "Authorization: Bearer reader-1", document, "null").await, 200, &format!(r#"{{"data":{data}}}"#));
}

#[tokio::test]
async fn a_mutation_that_is_not_right_changes_nothing() {
    let server = sample().await;
    let failed = |message: &str, code: &str| {
        format!(r#"{{"errors":[{{"message":"{message}","locations":[{{"line":1,"column":12}}],"path":["addReview"],"extensions":{{"code":"{code}"}}}}],"data":null}}"#)
    };
    let add = async |header: &str, review: &str| ask(server, header, &format!("mutation {{ addReview(review: {review}) {{ id }} }}"), "null").await;
    check(&add("", r#"{ book: "book-1", rating: 5 }"#).await, 294, &failed("this is for readers who say who they are", "UNAUTHENTICATED"));
    check(&add(BOB, r#"{ book: "book-9", rating: 5 }"#).await, 294, &failed("there is no `book-9`", "NOT_FOUND"));
    check(&add(BOB, r#"{ book: "book-1", rating: 6 }"#).await, 294, &failed("a rating is from 1 to 5", "INVALID"));
    check(&ask(server, "", r#"{ node(id: "review-4") { id } }"#, "null").await, 200, r#"{"data":{"node":null}}"#);
}

#[tokio::test]
async fn a_request_that_is_not_right_is_refused() {
    let server = sample().await;
    let refused = |message: &str, column: usize| format!(r#"{{"errors":[{{"message":"{message}","locations":[{{"line":1,"column":{column}}}]}}]}}"#);
    check(&ask(server, "", "{ books(", "null").await, 400, &refused("expected an argument, found the end of the document", 9));
    check(&ask(server, "", "{ bok }", "null").await, 422, &refused("type `Query` has no field `bok`", 3));

    // A scalar of the schema's own is held to what its code reads.
    let wrong = r#"variable `$day`: `\"1830-02-30\"` is not a value of `Date!`: `1830-02-30` is not a day written as `1843-09-05`"#;
    let document = "query ($day: Date!) { books(filter: { published: { from: $day } }) { id } }";
    check(&ask(server, "", document, r#"{"day":"1830-02-30"}"#).await, 422, &refused(wrong, 8));
}

#[tokio::test]
async fn a_get_runs_queries_only() {
    let server = sample().await;
    let answer = send(server, "GET /graphql?query=query($id:ID!)%7Bnode(id:$id)%7Bid%7D%7D&variables=%7B%22id%22:%22book-1%22%7D HTTP/1.1\r\nConnection: close\r\n\r\n").await;
    check(&answer, 200, r#"{"data":{"node":{"id":"book-1"}}}"#);

    let answer = send(server, "GET /graphql?query=mutation%7BaddReview(review:%7Bbook:1,rating:1%7D)%7Bid%7D%7D HTTP/1.1\r\nConnection: close\r\n\r\n").await;
    check(&answer, 405, r#"{"errors":[{"message":"a mutation is to be asked for with POST"}]}"#);
    assert_eq!(answer.header("Allow"), Some("POST"));
}

#[tokio::test]
async fn a_request_over_its_budget_is_cut_short() {
    // Two books at 10 points each fit, and three do not.
    let server = start(distant(Duration::ZERO).budget(Budget { points: 20, ..Budget::UNLIMITED })).await;
    let answer = ask(server, "", "{ books(first: 1) { copiesOnShelf } }", "null").await;
    check(&answer, 200, r#"{"data":{"books":[{"copiesOnShelf":2}]}}"#);

    let answer = ask(server, "", "{ books(first: 3) { id copiesOnShelf } }", "null").await;
    assert_eq!(answer.status, 294);
    assert!(answer.body.contains(r#""path":["books",0,"copiesOnShelf"],"extensions":{"code":"CUT_SHORT"}"#), "{}", answer.body);
    let data = r#""data":{"books":[{"id":"book-1","copiesOnShelf":null},{"id":"book-3","copiesOnShelf":null},{"id":"book-4","copiesOnShelf":null}]}}"#;
    assert!(answer.body.ends_with(data), "{}", answer.body);
}

#[tokio::test]
async fn a_response_over_its_budget_is_not_delivered() {
    let server = start(distant(Duration::ZERO).budget(Budget { bytes: 40, ..Budget::UNLIMITED })).await;
    let answer = ask(server, "", "{ books { id title } }", "null").await;
    assert_eq!(answer.status, 294);
    assert!(answer.body.ends_with(r#""extensions":{"code":"CUT_SHORT"}}],"data":null}"#), "{}", answer.body);
}

#[tokio::test]
async fn a_request_that_takes_too_long_answers_with_what_it_has() {
    let server = start(distant(Duration::from_secs(600)).time(Duration::from_millis(50))).await;
    let answer = ask(server, "", "{ books(first: 1) { title copiesOnShelf } }", "null").await;
    assert_eq!(answer.status, 294);
    assert!(answer.body.contains(r#""path":["books",0,"copiesOnShelf"],"extensions":{"code":"CUT_SHORT"}"#), "{}", answer.body);
    assert!(answer.body.ends_with(r#""data":{"books":[{"title":"Frankenstein","copiesOnShelf":null}]}}"#), "{}", answer.body);
}

#[tokio::test]
async fn what_is_not_graphql_is_refused_before_it() {
    let server = sample().await;
    // A body that says it is too long is refused before any of it came.
    let long = "POST /graphql HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: 300000\r\n\r\n";
    check(&send(server, long).await, 413, "the body of the request is longer than this server takes");
    check(&send(server, "GET / HTTP/1.1\r\nConnection: close\r\n\r\n").await, 404, "there is nothing at this path");
    check(&send(server, "hello\r\n\r\n").await, 400, "");
    let endless = format!("GET /graphql HTTP/1.1\r\n{}\r\n", "X: x\r\n".repeat(200));
    check(&send(server, &endless).await, 431, "");

    let answer = post_as(server, "", "not JSON").await;
    assert_eq!((answer.status, answer.header("Content-Type")), (400, Some(GRAPHQL)));
}

#[tokio::test]
async fn a_body_may_come_in_chunks() {
    let chunked =
        "POST /graphql HTTP/1.1\r\nConnection: close\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\nb\r\n{\"query\":\"{\r\ne\r\n me { id } }\"}\r\n0\r\n\r\n";
    check(&send(sample().await, chunked).await, 200, r#"{"data":{"me":null}}"#);
}

#[tokio::test]
async fn a_reader_nobody_knows_is_not_let_in() {
    let server = sample().await;
    for header in ["Authorization: Bearer nobody", "Authorization: reader-2"] {
        let answer = ask(server, header, "{ me { id } }", "null").await;
        check(&answer, 401, "no reader is known by this `Authorization`");
        assert_eq!(answer.header("WWW-Authenticate"), Some("Bearer"));
    }
}

#[tokio::test]
async fn requests_run_beside_each_other() {
    // Each waits a second at the shelf: one after another they would take eight.
    let server = start(distant(Duration::from_secs(1)).time(PATIENCE)).await;
    let start = Instant::now();
    join_all((0..8).map(async |id| {
        let id = format!("book-{}", id % 4 + 1);
        let answer = ask(server, "", "query ($id: ID!) { node(id: $id) { id ... on Book { copiesOnShelf } } }", &format!(r#"{{"id":"{id}"}}"#)).await;
        let copies = if id == "book-1" { "2" } else { "null" };
        check(&answer, 200, &format!(r#"{{"data":{{"node":{{"id":"{id}","copiesOnShelf":{copies}}}}}}}"#));
    }))
    .await;
    assert!(start.elapsed() < Duration::from_secs(6), "{:?}", start.elapsed());
}

// ---- A WebSocket ------------------------------------------------------------------------

/// A client of the protocol `graphql-transport-ws`.
struct Socket(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Socket {
    /// Opens a WebSocket, with `Authorization` in the handshake if it is given one.
    async fn open(server: SocketAddr, authorization: Option<&str>) -> Socket {
        let mut request = format!("ws://{}/graphql", server).into_client_request().unwrap();
        request.headers_mut().insert("Sec-WebSocket-Protocol", "graphql-transport-ws".parse().unwrap());
        if let Some(authorization) = authorization {
            request.headers_mut().insert("Authorization", authorization.parse().unwrap());
        }
        let (socket, _) = timeout(PATIENCE, connect_async(request)).await.unwrap().unwrap();
        Socket(socket)
    }

    /// Opens one that is let in, with `payload` to say who it is.
    async fn admitted(server: SocketAddr, payload: &str) -> Socket {
        let mut socket = Socket::open(server, None).await;
        socket.init(payload).await;
        assert_eq!(socket.next().await, r#"{"type":"connection_ack"}"#);
        socket
    }

    async fn say(&mut self, text: String) {
        self.0.send(Message::text(text)).await.unwrap();
    }

    async fn init(&mut self, payload: &str) {
        self.say(format!(r#"{{"type":"connection_init","payload":{payload}}}"#)).await;
    }

    async fn subscribe(&mut self, id: u32, document: &str) {
        self.say(format!(r#"{{"id":"{id}","type":"subscribe","payload":{}}}"#, request(document, "null"))).await;
    }

    async fn message(&mut self) -> Message {
        loop {
            match timeout(PATIENCE, self.0.next()).await.unwrap().unwrap().unwrap() {
                Message::Ping(_) => {}
                message => return message,
            }
        }
    }

    /// The text of the next message.
    async fn next(&mut self) -> String {
        self.message().await.into_text().unwrap().to_string()
    }

    /// The code that the server closes the connection with, which it does now.
    async fn closed(&mut self) -> u16 {
        match self.message().await {
            Message::Close(Some(close)) => close.code.into(),
            message => panic!("the connection is to be closed, and the server says {message:?}"),
        }
    }
}

const PAYLOAD: &str = r#"{"authorization":"Bearer reader-2"}"#;

#[tokio::test]
async fn a_websocket_says_who_it_is() {
    let server = sample().await;
    let mut headed = Socket::open(server, Some("Bearer reader-1")).await;
    headed.init("null").await;
    assert_eq!(headed.next().await, r#"{"type":"connection_ack"}"#);
    // The payload goes before the header.
    let mut both = Socket::open(server, Some("Bearer reader-1")).await;
    both.init(PAYLOAD).await;
    assert_eq!(both.next().await, r#"{"type":"connection_ack"}"#);
    for (mut socket, name) in [(headed, "Ada"), (both, "Bob")] {
        socket.subscribe(1, "{ me { name } }").await;
        assert_eq!(socket.next().await, format!(r#"{{"id":"1","type":"next","payload":{{"data":{{"me":{{"name":"{name}"}}}}}}}}"#));
    }

    for (header, payload) in [(None, r#"{"authorization":"Bearer nobody"}"#), (None, r#"{"authorization":2}"#), (Some("Bearer nobody"), "null")] {
        let mut socket = Socket::open(server, header).await;
        socket.init(payload).await;
        assert_eq!(socket.closed().await, 4403, "{header:?} {payload}");
    }
}

#[tokio::test]
async fn a_websocket_that_does_not_say_who_it_is_is_closed() {
    let server = start(app::sample().unwrap().hello(Duration::from_millis(50))).await;
    assert_eq!(Socket::open(server, None).await.closed().await, 4408);
}

#[tokio::test]
async fn an_operation_of_a_websocket_that_takes_too_long_answers_with_what_it_has() {
    let server = start(distant(Duration::from_secs(600)).time(Duration::from_millis(500))).await;
    let mut socket = Socket::admitted(server, "null").await;
    socket.subscribe(1, "{ books(first: 1) { title copiesOnShelf } }").await;
    let answer = socket.next().await;
    assert!(answer.contains(r#""extensions":{"code":"CUT_SHORT"}"#), "{answer}");
    assert!(answer.ends_with(r#""data":{"books":[{"title":"Frankenstein","copiesOnShelf":null}]}}}"#), "{answer}");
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

#[tokio::test]
async fn a_tool_can_ask_for_the_schema() {
    let answer = ask(sample().await, "", INTROSPECTION, "null").await;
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
