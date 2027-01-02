//! The example, asked over HTTP for what a router asks a subgraph for.

use std::future::pending;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use manifold::server::Server;
use manifold_subgraph::handler;
use manifold_subgraph::store::Store;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

/// How long an answer is waited for: long enough for a machine that is busy.
const PATIENCE: Duration = Duration::from_secs(20);

/// A server of its own for each test, on a port that is free, for as long as the test runs.
async fn start() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(Server::new(handler(Arc::new(Store::sample())).unwrap()).serve(listener, pending()));
    address
}

/// Sends the JSON `body`, and gives the status and the body of the answer when the server hangs up.
async fn ask(server: SocketAddr, body: &str) -> (u16, String) {
    let head = format!("POST /graphql HTTP/1.1\r\nHost: subgraph\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}", body.len());
    let mut stream = TcpStream::connect(server).await.unwrap();
    stream.write_all(format!("{head}\r\n\r\n{body}").as_bytes()).await.unwrap();
    let mut text = String::new();
    timeout(PATIENCE, stream.read_to_string(&mut text)).await.unwrap().unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_owned())
}

/// What the graph is composed from, which is the contract to the letter.
#[tokio::test]
async fn the_schema_is_served_as_text() {
    let contract = include_str!("schema.graphql").trim_end();
    let text = contract.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    let answer = ask(start().await, r#"{ "query": "{ _service { sdl } }" }"#).await;
    assert_eq!(answer, (200, format!(r#"{{"data":{{"_service":{{"sdl":"{text}"}}}}}}"#)));
}

/// In the order of the representations, whatever their types are. A review that is not there is
/// null, and so is an account, which this subgraph only refers to, with an error at its place. The
/// status 294 says that something failed beside what was found.
#[tokio::test]
async fn entities_are_found_by_their_representations() {
    let document = "query ($representations: [_Any!]!) { _entities(representations: $representations) { \
        ... on Product { rating acceptsReviews } ... on Review { stars product { id } } } }";
    let representations = r#"[
        { "__typename": "Review", "id": "review-2" },
        { "__typename": "Product", "id": "teapot", "discontinued": false },
        { "__typename": "Review", "id": "review-9" },
        { "__typename": "Account", "id": "ada" },
        { "__typename": "Product", "id": "kettle", "discontinued": false },
        { "__typename": "Review", "product": { "id": "kettle" }, "author": { "id": "bob" } },
        { "__typename": "Product", "id": "toaster", "discontinued": true }
    ]"#;
    let answer = ask(start().await, &format!(r#"{{ "query": "{document}", "variables": {{ "representations": {representations} }} }}"#)).await;
    let entities = [
        r#"{"stars":4,"product":{"id":"teapot"}}"#,
        r#"{"rating":4,"acceptsReviews":true}"#,
        "null",
        "null",
        r#"{"rating":3.5,"acceptsReviews":true}"#,
        r#"{"stars":2,"product":{"id":"kettle"}}"#,
        r#"{"rating":null,"acceptsReviews":false}"#,
    ];
    let error = r#"{"message":"`Account` is no entity of this subgraph","locations":[{"line":1,"column":38}],"path":["_entities",3]}"#;
    assert_eq!(answer, (294, format!(r#"{{"errors":[{error}],"data":{{"_entities":[{}]}}}}"#, entities.join(","))));
}

/// However many fail, each has its error at its place, and no error is at none: a router would give that
/// one to every entity, also to the one here that is there.
#[tokio::test]
async fn every_entity_that_fails_has_its_error() {
    let products: Vec<String> = (0..100).map(|n| format!(r#"{{ "__typename": "Product", "id": "product-{n}" }}"#)).collect();
    let document = "query ($representations: [_Any!]!) { _entities(representations: $representations) { ... on Product { acceptsReviews } } }";
    let kettle = r#"{ "__typename": "Product", "id": "kettle", "discontinued": false }"#;
    let (status, answer) = ask(start().await, &format!(r#"{{ "query": "{document}", "variables": {{ "representations": [{}, {kettle}] }} }}"#, products.join(", "))).await;
    let error = |n| format!(r#"{{"message":"the router did not say whether it is discontinued","locations":[{{"line":1,"column":102}}],"path":["_entities",{n},"acceptsReviews"]}}"#);
    let errors: Vec<String> = (0..100).map(error).collect();
    assert_eq!(answer, format!(r#"{{"errors":[{}],"data":{{"_entities":[{}{{"acceptsReviews":true}}]}}}}"#, errors.join(","), "null,".repeat(100)));
    assert_eq!(status, 294);
}
