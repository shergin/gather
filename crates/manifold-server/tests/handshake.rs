//! The handshake of a WebSocket: which is answered with 101, and what the others are told.

mod serve_kit;
mod wire_kit;

use futures_util::FutureExt;
use http::{HeaderMap, HeaderValue, Request, StatusCode};
use http_body_util::Full;
use serve_kit::{Kit, Whole};
use wire_kit::{ACK, INIT, handshake, one, open_with};

/// A handshake with one header changed, or left out.
fn with(name: &'static str, value: Option<&'static str>) -> Request<()> {
    let mut request = handshake();
    match value {
        Some(value) => _ = request.headers_mut().insert(name, value.parse().unwrap()),
        None => _ = request.headers_mut().remove(name),
    }
    request
}

async fn ask(request: Request<()>) -> Whole {
    Kit::new().ask(request.map(|()| String::new())).await
}

#[tokio::test]
async fn a_handshake_that_is_right_switches_protocols() {
    let answer = ask(handshake()).await;
    answer.is(101, "");
    let wanted = [
        ("connection", "Upgrade"),
        ("upgrade", "websocket"),
        ("sec-websocket-protocol", "graphql-transport-ws"),
        // What the RFC has for the key of its example.
        ("sec-websocket-accept", "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
    ];
    let wanted: HeaderMap = wanted.into_iter().map(|(name, value)| (name.parse().unwrap(), HeaderValue::from_static(value))).collect();
    assert_eq!(answer.headers, wanted);
}

#[tokio::test]
async fn a_handshake_may_be_written_as_browsers_write_it() {
    for (name, value) in [
        ("connection", "keep-alive, upgrade"),
        ("upgrade", "WebSocket"),
        ("upgrade", "h2c, websocket"),
        ("sec-websocket-protocol", "graphql-ws, graphql-transport-ws"),
        ("sec-websocket-protocol", "graphql-transport-ws,other"),
    ] {
        let answer = ask(with(name, Some(value))).await;
        assert_eq!((answer.status, answer.header("sec-websocket-protocol")), (101, Some("graphql-transport-ws")), "{name}: {value}");
    }
}

#[tokio::test]
async fn a_list_of_protocols_may_come_in_several_lines() {
    let mut request = with("sec-websocket-protocol", Some("other"));
    request.headers_mut().append("sec-websocket-protocol", "graphql-transport-ws".parse().unwrap());
    request.headers_mut().insert("connection", "keep-alive".parse().unwrap());
    request.headers_mut().append("connection", "Upgrade".parse().unwrap());
    assert_eq!(ask(request).await.status, 101);
}

#[tokio::test]
async fn a_handshake_without_connection_upgrade_is_refused() {
    for value in [None, Some("keep-alive"), Some("upgraded")] {
        ask(with("connection", value)).await.says(400, "a request for a WebSocket says `Connection: Upgrade`");
    }
}

#[tokio::test]
async fn a_handshake_of_another_version_is_told_which_is_spoken() {
    for value in [None, Some("8"), Some("14"), Some("130")] {
        let answer = ask(with("sec-websocket-version", value)).await;
        answer.says(426, "this server speaks version 13 of the WebSocket protocol");
        assert_eq!(answer.header("sec-websocket-version"), Some("13"));
    }
}

#[tokio::test]
async fn a_handshake_without_a_key_is_refused() {
    ask(with("sec-websocket-key", None)).await.says(400, "a request for a WebSocket has a `Sec-WebSocket-Key`");
}

#[tokio::test]
async fn a_handshake_that_does_not_offer_the_protocol_is_refused() {
    for value in [None, Some("graphql-ws"), Some("Graphql-Transport-Ws"), Some("graphql-transport-ws2")] {
        ask(with("sec-websocket-protocol", value)).await.says(400, "this server speaks the protocol `graphql-transport-ws` over a WebSocket, which the request does not offer");
    }
}

#[tokio::test]
async fn a_request_that_asks_for_no_websocket_is_any_request() {
    // A `GET` without a document, which the endpoint refuses.
    for value in [None, Some("h2c"), Some("websockets")] {
        let answer = ask(with("upgrade", value)).await;
        assert_eq!((answer.status, answer.header("content-type")), (422, Some(serve_kit::RESPONSE)));
    }
    let mut post = serve_kit::post("{ hello }");
    post.headers_mut().extend(handshake().headers().clone());
    Kit::new().ask(post).await.is(200, r#"{"data":{"hello":"hello, world"}}"#);
}

#[tokio::test]
async fn a_handshake_that_is_refused_leaves_its_connection_to_the_next_request() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut one = one(served.address).await;
    let refused = with("sec-websocket-version", Some("8")).map(|()| Full::default());
    let mut refused = refused;
    *refused.uri_mut() = "/graphql".parse().unwrap();
    assert_eq!(one.ask(refused).await.status, 426);
    one.ask(serve_kit::post("{ hello }")).await.is(200, r#"{"data":{"hello":"hello, world"}}"#);
    assert_eq!(kit.handler.idle().now_or_never(), Some(()));
}

#[tokio::test]
async fn a_client_is_handed_a_websocket() {
    let served = Kit::new().serve().await;
    // The client checks `Sec-WebSocket-Accept` and the protocol itself.
    let (mut client, response) = open_with(served.address, with("sec-websocket-protocol", Some("graphql-ws, graphql-transport-ws"))).await;
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(response.headers()["sec-websocket-protocol"], "graphql-transport-ws");
    client.say(INIT).await;
    assert_eq!(client.hear().await, ACK);
}

#[tokio::test]
async fn a_websocket_at_another_path_is_not_found() {
    let served = Kit::new().serve().await;
    let mut one = one(served.address).await;
    let mut request = handshake().map(|()| Full::default());
    *request.uri_mut() = "/other".parse().unwrap();
    one.ask(request).await.says(404, "there is nothing at this path");
}
