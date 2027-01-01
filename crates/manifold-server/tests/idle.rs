//! How long a server keeps a connection on which nothing is asked.

mod serve_kit;
mod wire_kit;

use std::net::SocketAddr;
use std::time::Duration;

use manifold_server::Server;
use serve_kit::{Kit, Pieces, events, listen, ms, post, soon, tick};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, pause, resume, sleep};
use wire_kit::{one, serve_with};

/// How long the servers here wait.
const IDLE: Duration = ms(300);

const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;

/// A connection on which this much was sent, and that the server has accepted.
async fn saying(address: SocketAddr, bytes: &[u8]) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(bytes).await.unwrap();
    // Connections are accepted in their order, and this is the one behind it.
    one(address).await.ask(post("{ hello }")).await.is(200, HELLO);
    stream
}

/// The server ends the connection after the time that was given, and long before the half a
/// minute that it would take otherwise.
fn in_time(start: Instant) {
    assert!(start.elapsed() >= IDLE && start.elapsed() < ms(20_000), "{:?}", start.elapsed());
}

#[tokio::test]
async fn a_head_that_does_not_come_to_its_end_is_not_waited_for() {
    let served = serve_with(&Kit::new().handler, |server| server.idle(IDLE)).await;
    let start = Instant::now();
    let mut stream = saying(served.address, b"POST /graphql HTTP/1.1\r\nHost:").await;
    _ = soon(stream.read_to_end(&mut Vec::new())).await;
    in_time(start);
}

#[tokio::test]
async fn a_connection_that_says_nothing_is_not_waited_for() {
    let served = serve_with(&Kit::new().handler, |server| server.idle(IDLE)).await;
    let start = Instant::now();
    let mut stream = saying(served.address, b"").await;
    _ = soon(stream.read_to_end(&mut Vec::new())).await;
    in_time(start);
}

#[tokio::test]
async fn a_connection_that_is_kept_waits_for_the_next_request_for_as_long() {
    let served = serve_with(&Kit::new().handler, |server| server.idle(IDLE)).await;
    let mut one = one(served.address).await;
    let start = Instant::now();
    one.ask(post("{ hello }")).await.is(200, HELLO);
    one.closed().await;
    in_time(start);
}

#[test]
fn a_connection_has_half_a_minute_unless_the_server_says_otherwise() {
    let server = Server::new(Kit::new().handler);
    assert!(format!("{server:?}").contains("idle: 30s"), "{server:?}");
}

#[tokio::test]
async fn a_stream_that_is_quiet_for_longer_is_kept() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(3_600_000)));
    let served = serve_with(&kit.handler, |server| server.idle(ms(2_000))).await;
    let mut one = one(served.address).await;
    let mut pieces = Pieces(one.send(events(&listen("a"))).await.into_body());
    pause();
    sleep(ms(20_000)).await;
    resume();
    kit.hub.send("a", 1);
    assert_eq!(pieces.next().await, tick(1));
}

#[tokio::test]
async fn a_time_of_a_day_or_more_bounds_nothing() {
    for idle in [ms(24 * 60 * 60 * 1_000), Duration::MAX] {
        let kit = Kit::built(|handler| handler.keep_alive(Duration::MAX));
        let served = serve_with(&kit.handler, |server| server.idle(idle)).await;
        one(served.address).await.ask(post("{ hello }")).await.is(200, HELLO);
        wire_kit::two(served.address).await.ask(post("{ hello }")).await.is(200, HELLO);
        let mut client = wire_kit::connect(served.address).await;
        client.say(wire_kit::PING).await;
        assert_eq!(client.hear().await, wire_kit::PONG);
        let mut pieces = kit.stream(&listen("a")).await;
        kit.hub.send("a", 1);
        assert_eq!(pieces.next().await, tick(1));
    }
}

#[tokio::test]
async fn a_connection_of_http_2_that_does_not_answer_a_ping_is_dropped() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(200)));
    let served = kit.serve().await;
    let mut stream = TcpStream::connect(served.address).await.unwrap();
    // The preface, and settings that set nothing.
    stream.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0").await.unwrap();
    let mut said = Vec::new();
    _ = soon(stream.read_to_end(&mut said)).await;
    // The head of a ping: eight bytes, type 6, no flags, of no stream.
    assert!(said.windows(9).any(|head| head == [0, 0, 8, 6, 0, 0, 0, 0, 0]), "{said:?}");
}
