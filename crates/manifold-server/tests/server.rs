//! A server over real sockets: HTTP/1.1 and HTTP/2, paths, and streams of events.

mod serve_kit;
mod wire_kit;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use http::Request;
use http::request::Parts;
use manifold_server::{Handler, Peer};
use serve_kit::{COMPLETE, Door, Kit, Pieces, RESPONSE, asking, by, endpoint, events, listen, post, tick, viewer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use wire_kit::{connect, one, serve_with, soon, two};

const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;

#[tokio::test]
async fn both_versions_of_http_are_answered_alike() {
    let served = Kit::new().serve().await;
    let (mut one, two) = (one(served.address).await, two(served.address).await);
    for (document, status) in [("{ hello }", 200), ("{ nothing }", 422), ("{ hello panics }", 500)] {
        let (first, second) = (one.ask(post(document)).await, two.ask(post(document)).await);
        assert_eq!((first.status, second.status), (status, status));
        assert_eq!((&first.body, first.header("content-type")), (&second.body, second.header("content-type")));
    }
    let answer = one.ask(Request::get("/graphql?query=%7Bhello%7D").body(Default::default()).unwrap()).await;
    answer.is(200, HELLO);
    assert_eq!((answer.header("content-type"), answer.header("content-length")), (Some(RESPONSE), Some("33")));
}

/// The first line of the response to a request for this document.
async fn status_line(address: SocketAddr, document: &str) -> String {
    let (mut stream, body) = (TcpStream::connect(address).await.unwrap(), asking(document));
    let head = format!("POST /graphql HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    stream.write_all((head + &body).as_bytes()).await.unwrap();
    let mut response = String::new();
    soon(stream.read_to_string(&mut response)).await.unwrap();
    response.lines().next().unwrap().to_owned()
}

/// Of those of an endpoint, 294 is the one that HTTP has no name for.
#[tokio::test]
async fn a_status_has_its_reason() {
    let served = Kit::new().serve().await;
    for (document, line) in [
        ("{ hello }", "HTTP/1.1 200 OK"),
        (r#"{ hello fail(with: "no") }"#, "HTTP/1.1 294 Partial Success"),
        ("{", "HTTP/1.1 400 Bad Request"),
        ("{ nothing }", "HTTP/1.1 422 Unprocessable Entity"),
        ("{ panics }", "HTTP/1.1 500 Internal Server Error"),
    ] {
        assert_eq!(status_line(served.address, document).await, line, "{document}");
    }
    // Another status in its place has the name that it has anywhere.
    for (status, line) in [(200, "HTTP/1.1 200 OK"), (202, "HTTP/1.1 202 Accepted")] {
        let handler = Handler::builder(endpoint().0.partial_status(status)).build();
        let served = serve_with(&handler, |server| server).await;
        assert_eq!(status_line(served.address, r#"{ hello fail(with: "no") }"#).await, line);
    }
    // HTTP/2 has no reasons, and answers all the same.
    let two = two(served.address).await;
    assert_eq!(two.ask(post(r#"{ hello fail(with: "no") }"#)).await.status, 294);
}

#[tokio::test]
async fn a_connection_is_kept_for_the_next_request() {
    let served = Kit::new().serve().await;
    // `One` has one connection, and would fail if the server closed it.
    let mut one = one(served.address).await;
    for name in ["Ada", "Bob", "Cleo"] {
        one.ask(by(name, post("{ viewer }"))).await.is(200, &format!(r#"{{"data":{{"viewer":"{name}"}}}}"#));
    }
}

#[tokio::test]
async fn another_path_is_not_found() {
    let served = Kit::new().serve().await;
    let (mut one, two) = (one(served.address).await, two(served.address).await);
    for path in ["/", "/graphql/", "/graphq", "/graphql/more", "/Graphql", "/?path=/graphql"] {
        let request = || {
            let mut request = post("{ hello }");
            *request.uri_mut() = path.parse().unwrap();
            request
        };
        one.ask(request()).await.says(404, "there is nothing at this path");
        two.ask(request()).await.says(404, "there is nothing at this path");
    }
    one.ask(post("{ hello }")).await.is(200, HELLO);
}

#[tokio::test]
async fn a_server_answers_at_the_path_it_is_given() {
    let served = serve_with(&Kit::new().handler, |server| server.path("/api/v1")).await;
    let mut one = one(served.address).await;
    assert_eq!(one.ask(post("{ hello }")).await.status, 404);
    let mut request = post("{ hello }");
    *request.uri_mut() = "/api/v1?trace=1".parse().unwrap();
    one.ask(request).await.is(200, HELLO);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_requests_at_once_are_answered_each_with_its_own() {
    let served = Kit::new().serve().await;
    let address = served.address;
    let shared = two(address).await;
    let asking = (0..200).map(|number| {
        let name = format!("viewer-{number}");
        let on_shared = (number % 2 == 0).then(|| shared.ask(by(&name, post("{ viewer slow(millis: 5) }"))));
        async move {
            let answer = match on_shared {
                Some(asking) => asking.await,
                None => one(address).await.ask(by(&name, post("{ viewer slow(millis: 5) }"))).await,
            };
            answer.is(200, &format!(r#"{{"data":{{"viewer":"{name}","slow":5}}}}"#));
        }
    });
    futures_util::future::join_all(asking).await;
}

#[tokio::test]
async fn a_body_that_says_it_is_too_long_is_refused_before_it_is_sent() {
    let served = Kit::built(|handler| handler.body(10)).serve().await;
    let mut stream = TcpStream::connect(served.address).await.unwrap();
    let head = "POST /graphql HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 11\r\nExpect: 100-continue\r\n\r\n";
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut answer = [0; 12];
    soon(stream.read_exact(&mut answer)).await.unwrap();
    assert_eq!(&answer, b"HTTP/1.1 413");
}

#[tokio::test]
async fn events_come_over_http_1_as_they_are_made() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut one = one(served.address).await;
    let response = one.send(events(&listen("a"))).await;
    for (name, value) in [("content-type", "text/event-stream"), ("transfer-encoding", "chunked"), ("cache-control", "no-cache"), ("x-accel-buffering", "no")] {
        assert_eq!(response.headers()[name], value);
    }
    let mut pieces = Pieces(response.into_body());
    for number in 1..=3 {
        kit.hub.send("a", number);
        assert_eq!(pieces.next().await, tick(number));
    }
    kit.hub.end("a");
    assert_eq!(pieces.rest().await, [COMPLETE]);
    // The connection is there for another request.
    one.ask(post("{ hello }")).await.is(200, HELLO);
}

#[tokio::test]
async fn several_streams_share_a_connection_of_http_2() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let two = two(served.address).await;
    let mut streams = Vec::new();
    for name in ["a", "b", "c"] {
        streams.push((name, Pieces(two.send(events(&listen(name))).await.into_body())));
    }
    for number in 1..=3 {
        for (name, stream) in streams.iter_mut().rev() {
            kit.hub.send(name, number);
            assert_eq!(stream.next().await, tick(number));
        }
    }
    // One of them is given up, and the others and the connection go on.
    drop(streams.remove(1));
    kit.hub.until("b", |channel| channel.dropped == 1).await;
    two.ask(post("{ hello }")).await.is(200, HELLO);
    for (name, stream) in &mut streams {
        assert_eq!(kit.hub.dropped(name), 0);
        kit.hub.end(name);
        // HTTP/2 may end a stream with a piece that is empty.
        assert_eq!(stream.rest().await.concat(), COMPLETE);
    }
}

#[tokio::test]
async fn a_client_that_is_gone_ends_its_subscription() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut first = one(served.address).await;
    let mut pieces = Pieces(first.send(events(&listen("a"))).await.into_body());
    kit.hub.send("a", 1);
    assert_eq!(pieces.next().await, tick(1));
    drop((first, pieces));
    kit.hub.until("a", |channel| channel.dropped == 1).await;

    let second = two(served.address).await;
    let response = second.send(events(&listen("b"))).await;
    drop((second, response));
    kit.hub.until("b", |channel| channel.dropped == 1).await;
}

#[tokio::test]
async fn a_client_that_is_gone_ends_its_query() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let two = two(served.address).await;
    tokio::select! {
        _ = two.send(post(r#"{ wait(on: "a") }"#)) => panic!("nobody sends to the channel"),
        () = kit.hub.until("a", |channel| channel.opened == 1) => {}
    }
    drop(two);
    kit.hub.until("a", |channel| channel.dropped == 1).await;
    // There was no answer, and the gate is told of none.
    assert!(kit.replies().is_empty());
}

#[tokio::test]
async fn a_stream_that_panics_is_broken_off_and_not_ended() {
    use http_body_util::BodyExt;
    let kit = Kit::new();
    let served = kit.serve().await;
    let (mut one, two) = (one(served.address).await, two(served.address).await);
    for (name, response) in [("a", one.send(events(r#"subscription { listen(to: "a") { lucky } }"#)).await), ("b", two.send(events(r#"subscription { listen(to: "b") { lucky } }"#)).await)] {
        kit.hub.send(name, 13);
        assert!(soon(response.into_body().collect()).await.is_err());
    }
    two.ask(post("{ hello }")).await.is(200, HELLO);
}

#[tokio::test]
async fn the_gate_sees_who_a_connection_is_from() {
    let peers = Arc::new(Mutex::new(Vec::new()));
    let note = |peers: &Arc<Mutex<Vec<Peer>>>, head: &Parts| peers.lock().unwrap().push(*head.extensions.get::<Peer>().unwrap());
    let (admitted, greeted) = (peers.clone(), peers.clone());
    let door = Door::new()
        .admitting(move |head| {
            note(&admitted, head);
            async { Ok(viewer("Ada")) }
        })
        .greeting(move |head, _| {
            note(&greeted, head);
            async { Ok(viewer("Ada")) }
        });
    let served = Kit::with(door, |handler| handler).serve().await;
    let (mut one, two, client) = (one(served.address).await, two(served.address).await, connect(served.address).await);
    one.ask(post("{ hello }")).await.is(200, HELLO);
    one.ask(post("{ hello }")).await.is(200, HELLO);
    two.ask(post("{ hello }")).await.is(200, HELLO);
    let socket = client.0.get_ref().local_addr().unwrap();
    assert_eq!(*peers.lock().unwrap(), [socket, one.address, one.address, two.address].map(Peer));
}
