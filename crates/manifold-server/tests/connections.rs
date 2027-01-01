//! How many connections a server has at once. One more waits, and is not told so: it is in the
//! queue of the system until another has ended.

mod serve_kit;
mod wire_kit;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use futures_util::future::join_all;
use manifold_server::{Peer, Server};
use serve_kit::{COMPLETE, Door, Kit, Pieces, Whole, events, listen, ms, post, tick, viewer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};
use tokio_tungstenite::tungstenite::Message;
use wire_kit::{AWAY, Client, GONE, INIT, PANICKED, PING, PONG, Served, complete, connect, data, heard, one, open, serve_with, soon, subscribe, two};

const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;

/// As long as what is to be answered at once is given to come, and is not to.
const AT_ONCE: std::time::Duration = ms(150);

/// A request on a connection of its own, which ends with its answer.
fn ask(address: SocketAddr, document: &str) -> JoinHandle<Whole> {
    let request = post(document);
    tokio::spawn(async move { one(address).await.ask(request).await })
}

/// Asks where there is no room, and sees that there is no answer.
async fn waits(address: SocketAddr) -> JoinHandle<Whole> {
    let asking = ask(address, "{ hello }");
    sleep(AT_ONCE).await;
    assert!(!asking.is_finished(), "there was room");
    asking
}

async fn is_answered(asking: JoinHandle<Whole>) {
    soon(asking).await.unwrap().is(200, HELLO);
}

/// A server for so many connections, which are kept for as long as their clients like.
async fn serving(kit: &Kit, most: usize) -> Served {
    serve_with(&kit.handler, |server| server.connections(most).idle(ms(3_600_000))).await
}

// ---- One more ---------------------------------------------------------------------------

#[tokio::test]
async fn one_more_than_the_bound_waits_until_one_has_ended() {
    let kit = Kit::new();
    let served = serving(&kit, 2).await;
    let (mut first, second) = (one(served.address).await, two(served.address).await);
    first.ask(post("{ hello }")).await.is(200, HELLO);
    second.ask(post("{ hello }")).await.is(200, HELLO);
    // Neither of them asks for anything now.
    let (third, fourth) = (waits(served.address).await, waits(served.address).await);
    // Those that are in go on.
    first.ask(post("{ hello }")).await.is(200, HELLO);
    second.ask(post("{ hello }")).await.is(200, HELLO);
    drop(first);
    // The third ends with its answer, and makes room for the fourth.
    is_answered(third).await;
    is_answered(fourth).await;
    second.ask(post("{ hello }")).await.is(200, HELLO);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn many_connections_are_answered_a_few_at_a_time() {
    let kit = Kit::new();
    let served = serving(&kit, 3).await;
    let asking: Vec<_> = (0..12).map(|_| ask(served.address, r#"{ wait(on: "a") }"#)).collect();
    for answered in 0..12 {
        // As many run as may, and no more.
        let running = (answered + 3).min(12);
        kit.hub.until("a", |channel| channel.opened >= running).await;
        if answered % 4 == 0 {
            sleep(ms(50)).await;
        }
        assert_eq!((kit.hub.opened("a"), kit.hub.dropped("a")), (running, answered));
        kit.hub.send("a", 1);
        kit.hub.until("a", |channel| channel.dropped == answered + 1).await;
    }
    for answer in join_all(asking).await {
        answer.unwrap().is(200, r#"{"data":{"wait":1}}"#);
    }
}

/// Requests that share a connection share its place.
#[tokio::test]
async fn a_connection_of_http_2_has_one_place() {
    let kit = Kit::new();
    let served = serving(&kit, 1).await;
    let two = two(served.address).await;
    let mut stream = Pieces(two.send(events(&listen("a"))).await.into_body());
    for answer in join_all((0..20).map(|_| two.ask(post("{ hello }")))).await {
        answer.is(200, HELLO);
    }
    let asking = waits(served.address).await;
    kit.hub.end("a");
    assert_eq!(stream.rest().await.concat(), COMPLETE);
    assert!(!asking.is_finished());
    drop((two, stream));
    is_answered(asking).await;
}

#[tokio::test]
async fn there_is_no_bound_unless_it_is_said() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut kept = join_all((0..60).map(|_| one(served.address))).await;
    for one in &mut kept {
        one.ask(post("{ hello }")).await.is(200, HELLO);
    }
    let server = |server: fn(Server<Door>) -> Server<Door>| format!("{:?}", server(Server::new(Kit::new().handler)));
    assert!(server(|server| server).contains("connections: None"));
    assert!(server(|server| server.connections(7)).contains("connections: Some(7)"));
    // More than can be counted is none either.
    let served = serve_with(&kit.handler, |server| server.connections(usize::MAX)).await;
    one(served.address).await.ask(post("{ hello }")).await.is(200, HELLO);
}

#[test]
#[should_panic(expected = "a server with no connections answers nobody")]
fn a_server_without_connections_is_none() {
    _ = Server::new(Kit::new().handler).connections(0);
}

// ---- How a place is given up ------------------------------------------------------------

/// Which is what keeps a client that does nothing from keeping everyone else out.
#[tokio::test]
async fn a_connection_that_is_idle_gives_its_place_up() {
    let kit = Kit::new();
    let served = serve_with(&kit.handler, |server| server.connections(1).idle(ms(400))).await;
    let start = Instant::now();
    let mut kept = one(served.address).await;
    kept.ask(post("{ hello }")).await.is(200, HELLO);
    is_answered(waits(served.address).await).await;
    assert!(start.elapsed() >= ms(400), "{:?}", start.elapsed());
    kept.closed().await;

    // One that says nothing at all, and one that does not come to the end of its head.
    for said in ["", "POST /graphql HTTP/1.1\r\nHost:"] {
        let mut silent = TcpStream::connect(served.address).await.unwrap();
        silent.write_all(said.as_bytes()).await.unwrap();
        is_answered(waits(served.address).await).await;
        _ = soon(silent.read_to_end(&mut Vec::new())).await;
    }
}

/// The time of a kept connection is for HTTP/1.1. One of HTTP/2 is asked whether its client is there,
/// and is kept for as long as it says so.
#[tokio::test]
async fn a_connection_of_http_2_that_is_idle_keeps_its_place() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(100)));
    let served = serve_with(&kit.handler, |server| server.connections(1).idle(ms(100))).await;
    let two = two(served.address).await;
    two.ask(post("{ hello }")).await.is(200, HELLO);
    let asking = waits(served.address).await;
    sleep(ms(400)).await;
    assert!(!asking.is_finished());
    two.ask(post("{ hello }")).await.is(200, HELLO);
    drop(two);
    is_answered(asking).await;
}

/// A request and a stream have their connection for as long as they last, however quiet they are.
#[tokio::test]
async fn a_connection_that_is_used_keeps_its_place() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(3_600_000)));
    let served = serve_with(&kit.handler, |server| server.connections(1).idle(ms(100))).await;
    let asking = ask(served.address, r#"{ wait(on: "a") }"#);
    kit.hub.until("a", |channel| channel.opened == 1).await;
    let next = waits(served.address).await;
    kit.hub.send("a", 1);
    soon(asking).await.unwrap().is(200, r#"{"data":{"wait":1}}"#);
    is_answered(next).await;

    let mut first = one(served.address).await;
    let mut stream = Pieces(first.send(events(&listen("b"))).await.into_body());
    let next = waits(served.address).await;
    kit.hub.send("b", 1);
    assert_eq!(stream.next().await, tick(1));
    kit.hub.end("b");
    assert_eq!(stream.rest().await, [COMPLETE]);
    is_answered(next).await;
}

/// A WebSocket counts for as long as it is open, which is longer than the connection does that it was
/// taken out of.
#[tokio::test]
async fn a_websocket_keeps_its_place_until_it_has_ended() {
    /// Something that ends the connection, and what the client hears of it.
    type End = (&'static str, &'static [&'static str]);
    const ENDS: [End; 6] = [
        ("the client closes", &["1000: done"]),
        ("the client is gone", &[]),
        ("a wrong message", &["4400: `no` is not a message that a client sends", GONE]),
        ("the gate panics", &[PANICKED, GONE]),
        ("no pong", &[]),
        ("the handler winds down", &[AWAY, GONE]),
    ];
    for (how, hears) in ENDS {
        let door = Door::new().greeting(|_, _| async { Ok(viewer("Ada")) }).replying(move || assert!(how != "the gate panics", "a gate of the tests panics"));
        let kit = Kit::with(door, |handler| handler.keep_alive(ms(if how == "no pong" { 300 } else { 3_600_000 })));
        let served = serve_with(&kit.handler, |server| server.connections(1).idle(ms(50))).await;
        let mut client = open(served.address).await;
        // From its handshake on, and after it was let in.
        let asking = waits(served.address).await;
        client.say(INIT).await;
        client.hear().await;
        client.say(&subscribe("1", &listen("a"))).await;
        kit.hub.until("a", |channel| channel.opened == 1).await;
        if how != "no pong" {
            sleep(AT_ONCE).await;
        }
        assert!(!asking.is_finished(), "{how}");
        let client = ends(how, client, &kit).await;
        if let Some(mut client) = client {
            for text in hears {
                assert_eq!(client.hear().await, *text, "{how}");
            }
        }
        // The one that waited is asked about by a gate that may panic: that is an answer too.
        let answer = soon(asking).await.unwrap();
        assert_eq!(answer.status, if how == "the gate panics" { 500 } else { 200 }, "{how}");
        soon(kit.handler.idle()).await;
    }
}

/// Has a WebSocket end like this. Gives the client, if it is there to hear of it.
async fn ends(how: &str, mut client: Client, kit: &Kit) -> Option<Client> {
    match how {
        "the client closes" => {
            let done = tokio_tungstenite::tungstenite::protocol::CloseFrame { code: 1000.into(), reason: "done".into() };
            client.send(Message::Close(Some(done))).await;
        }
        "the client is gone" => return None,
        "a wrong message" => client.say(r#"{"type":"no"}"#).await,
        "the gate panics" => client.say(&subscribe("2", "{ hello }")).await,
        "no pong" => {
            // It is there, and reads nothing, until the server has given it up.
            kit.hub.until("a", |channel| channel.dropped == 1).await;
            return None;
        }
        "the handler winds down" => kit.handler.shutdown(),
        _ => unreachable!("{how}"),
    }
    Some(client)
}

/// An operation that panics ends no connection.
#[tokio::test]
async fn a_websocket_keeps_its_place_past_a_panic() {
    let kit = Kit::new();
    let served = serving(&kit, 1).await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", "{ panics }")).await;
    assert!(client.hear().await.starts_with(r#"{"id":"1","type":"error""#));
    let asking = waits(served.address).await;
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
    drop(client);
    is_answered(asking).await;
}

/// A handshake that is refused is a request like any other, and the place is the connection's.
#[tokio::test]
async fn websockets_and_requests_share_the_places() {
    let kit = Kit::new();
    let served = serving(&kit, 3).await;
    let (mut first, second) = (connect(served.address).await, connect(served.address).await);
    let mut kept = one(served.address).await;
    kept.ask(post("{ hello }")).await.is(200, HELLO);
    let asking = waits(served.address).await;
    first.say(&subscribe("1", &listen("a"))).await;
    kit.hub.send("a", 1);
    assert_eq!(first.hear().await, heard("1", 1));
    drop(second);
    is_answered(asking).await;
    // The place of the one that went is there for a WebSocket too.
    let mut third = connect(served.address).await;
    third.say(&subscribe("1", "{ hello }")).await;
    assert_eq!(third.hear_all(2).await, [data("1", r#"{"hello":"hello, world"}"#), complete("1")]);
    _ = waits(served.address).await;
}

// ---- Together with the rest -------------------------------------------------------------

/// A server that is full is told to leave as any is: who waits is not let in any more, and who is in
/// has their answer.
#[tokio::test]
async fn a_server_that_is_full_winds_down() {
    let kit = Kit::new();
    let mut served = serving(&kit, 2).await;
    let address = served.address;
    let asking = ask(address, r#"{ wait(on: "a") }"#);
    kit.hub.until("a", |channel| channel.opened == 1).await;
    let mut client = connect(address).await;
    let waiting = waits(address).await;
    served.stop();
    assert_eq!(client.hear_all(2).await, [AWAY, GONE]);
    sleep(AT_ONCE).await;
    assert!(!served.serving.is_finished() && TcpStream::connect(address).await.is_err());
    kit.hub.send("a", 1);
    soon(asking).await.unwrap().is(200, r#"{"data":{"wait":1}}"#);
    served.ended().await;
    // There was room by then, and nobody to give it.
    assert!(soon(waiting).await.is_err());
    assert!(kit.replies().iter().all(|reply| !reply.contains("hello")));
}

/// The bound is the server's, whatever is put around the handler, and may be said before that or
/// after. A WebSocket keeps its place through a layer.
#[tokio::test]
async fn the_bound_holds_around_a_layer() {
    for bound_first in [true, false] {
        let (kit, peers) = (Kit::new(), Arc::new(Mutex::new(Vec::new())));
        let noted = peers.clone();
        let layer = move |route| Noted { inner: route, peers: noted };
        let served = match bound_first {
            true => serve_with(&kit.handler, |server| server.connections(1).wrap(layer)).await,
            false => serve_with(&kit.handler, |server| server.wrap(layer).connections(1)).await,
        };
        let client = connect(served.address).await;
        let asking = waits(served.address).await;
        assert_eq!(peers.lock().unwrap().len(), 1, "no layer is told of who waits");
        drop(client);
        is_answered(asking).await;
        assert_eq!(peers.lock().unwrap().len(), 2);
    }
}

/// The place of a WebSocket is among the extensions of its request, as its peer is. A layer that does
/// not pass them on takes it out of the bound.
#[tokio::test]
async fn a_layer_that_drops_the_extensions_drops_the_place() {
    let kit = Kit::new();
    let served = serve_with(&kit.handler, |server| server.connections(1).wrap(|inner| Bare { inner })).await;
    let mut client = connect(served.address).await;
    ask(served.address, "{ hello }").await.unwrap().is(200, HELLO);
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
}

/// A layer that passes a request on without its extensions, but for what hyper upgrades it with.
#[derive(Clone)]
struct Bare<S> {
    inner: S,
}

impl<S: tower_service::Service<http::Request<B>>, B> tower_service::Service<http::Request<B>> for Bare<S> {
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut std::task::Context<'_>) -> std::task::Poll<Result<(), S::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut request: http::Request<B>) -> S::Future {
        let upgrade = request.extensions_mut().remove::<hyper::upgrade::OnUpgrade>();
        request.extensions_mut().clear();
        upgrade.map(|upgrade| request.extensions_mut().insert(upgrade));
        self.inner.call(request)
    }
}

/// A layer that notes who each request is from.
#[derive(Clone)]
struct Noted<S> {
    inner: S,
    peers: Arc<Mutex<Vec<Peer>>>,
}

impl<S: tower_service::Service<http::Request<B>>, B> tower_service::Service<http::Request<B>> for Noted<S> {
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut std::task::Context<'_>) -> std::task::Poll<Result<(), S::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: http::Request<B>) -> S::Future {
        self.peers.lock().unwrap().push(*request.extensions().get::<Peer>().unwrap());
        self.inner.call(request)
    }
}
