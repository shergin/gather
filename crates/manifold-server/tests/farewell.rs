//! How a server winds down, and how a WebSocket ends that has to: the closes of the server, what
//! they wait for, and for how long.

mod serve_kit;
mod wire_kit;

use futures_util::FutureExt;
use manifold_server::Admission;
use serve_kit::{COMPLETE, Door, Kit, Pieces, Whole, events, listen, ms, post, tick};
use tokio::net::TcpStream;
use tokio::time::{Instant, pause};
use wire_kit::{ACK, GONE, INIT, PING, PONG, complete, connect, data, handshake, heard, one, open, serve_with, soon, subscribe, two};

const AWAY: &str = "1001: Going away";
const PANICKED: &str = "1011: Internal error";
const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;

// ---- A WebSocket ------------------------------------------------------------------------

#[tokio::test]
async fn a_websocket_ends_its_operations_and_is_closed() {
    let kit = Kit::new();
    let mut served = kit.serve().await;
    let mut client = connect(served.address).await;
    for id in ["a", "b"] {
        client.say(&subscribe(id, &listen(id))).await;
        kit.hub.send(id, 1);
        assert_eq!(client.hear().await, heard(id, 1));
    }
    assert_eq!(kit.handler.idle().now_or_never(), None);

    served.stop();
    let mut last = client.hear_all(4).await;
    last[..2].sort();
    assert_eq!(last, [complete("a"), complete("b"), AWAY.to_owned(), GONE.to_owned()]);
    soon(kit.handler.idle()).await;
    served.ended().await;
    assert_eq!((kit.hub.dropped("a"), kit.hub.dropped("b")), (1, 1));
}

#[tokio::test]
async fn a_query_on_a_websocket_is_answered_with_what_it_has() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", r#"{ hello wait(on: "a") }"#)).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    kit.handler.shutdown();
    let answer = client.hear().await;
    assert!(answer.ends_with(r#""data":{"hello":"hello, world","wait":null}}}"#), "{answer}");
    assert_eq!(client.hear_all(2).await, [complete("1"), AWAY.to_owned()]);
}

#[tokio::test]
async fn a_websocket_whose_source_always_has_an_event_ends_too() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", "subscription { always(say: 4) }")).await;
    assert_eq!(client.hear().await, data("1", r#"{"always":4}"#));
    kit.handler.shutdown();
    let last = soon(async {
        loop {
            let text = client.hear().await;
            if text != data("1", r#"{"always":4}"#) {
                break text;
            }
        }
    })
    .await;
    assert_eq!((last, client.hear().await), (complete("1"), AWAY.to_owned()));
}

#[tokio::test]
async fn a_websocket_on_which_nothing_runs_is_closed() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let (mut silent, mut quiet) = (open(served.address).await, connect(served.address).await);
    kit.handler.shutdown();
    assert_eq!([silent.hear().await, quiet.hear().await], [AWAY, AWAY]);
    drop((silent, quiet));
    soon(kit.handler.idle()).await;
}

#[tokio::test]
async fn a_websocket_that_is_opened_afterwards_is_closed() {
    let kit = Kit::new();
    let served = kit.serve().await;
    kit.handler.shutdown();
    let mut client = open(served.address).await;
    assert_eq!(client.hear().await, AWAY);
}

#[tokio::test]
async fn a_handler_is_idle_when_its_last_websocket_is_closed() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let (first, second) = (connect(served.address).await, connect(served.address).await);
    let idle = tokio::spawn({
        let handler = kit.handler.clone();
        async move { handler.idle().await }
    });
    drop(first);
    // The second is there still, and is heard.
    let mut second = second;
    second.say(PING).await;
    assert_eq!(second.hear().await, PONG);
    assert!(!idle.is_finished());
    drop(second);
    soon(idle).await.unwrap();
}

#[tokio::test]
#[ignore = "a WebSocket is counted when its task first runs, and not when its handshake is answered"]
async fn a_websocket_is_open_from_its_handshake_on() {
    let kit = Kit::new();
    let response = soon(kit.handler.handle(handshake().map(|()| String::new()))).await;
    assert_eq!(response.status(), 101);
    assert_eq!(kit.handler.idle().now_or_never(), None);
    // Nothing serves it, so it is over as soon as its task has run.
    soon(kit.handler.idle()).await;
}

#[tokio::test]
async fn a_client_that_does_not_answer_a_close_is_waited_for_a_little() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    kit.handler.shutdown();
    // The client answers when it is asked for the next frame, which it is not.
    assert_eq!(client.hear().await, AWAY);
    pause();
    let start = Instant::now();
    soon(kit.handler.idle()).await;
    assert!(start.elapsed() > ms(1_000) && start.elapsed() <= ms(5_010), "{:?}", start.elapsed());
}

#[tokio::test]
#[ignore = "while a client takes nothing the connection waits for it, and hears of nothing else"]
async fn a_websocket_whose_client_takes_nothing_is_closed_too() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("s", &listen("a"))).await;
    // Answers of 4 megabytes, more than the sockets of either side hold.
    let fields: String = (0..500).map(|n| format!("a{n}: hello(name: $n) ")).collect();
    let payload = format!(r#"{{"query":"query($n: String) {{ {fields} }}","variables":{{"n":"{}"}}}}"#, "x".repeat(8_000));
    for id in 0..12 {
        client.say(&format!(r#"{{"id":"{id}","type":"subscribe","payload":{payload}}}"#)).await;
    }
    kit.hub.until("a", |channel| channel.opened == 1).await;
    kit.handler.shutdown();
    assert!(tokio::time::timeout(ms(20_000), kit.handler.idle()).await.is_ok(), "the connection is still open");
}

// ---- A panic ----------------------------------------------------------------------------

#[tokio::test]
async fn a_resolver_that_panics_closes_its_websocket_and_no_other() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let (mut client, mut other) = (connect(served.address).await, connect(served.address).await);
    client.say(&subscribe("1", &listen("a"))).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    client.say(&subscribe("2", "{ panics }")).await;
    assert_eq!(client.hear_all(2).await, [PANICKED, GONE]);
    kit.hub.until("a", |channel| channel.dropped == 1).await;
    other.say(&subscribe("1", "{ hello }")).await;
    assert_eq!(other.hear().await, data("1", r#"{"hello":"hello, world"}"#));
    drop(other);
    soon(kit.handler.idle()).await;
}

#[tokio::test]
async fn a_gate_that_panics_closes_the_websocket() {
    let greeting = Door::new().greeting(|_, _| async { panic!("a gate of the tests panics") });
    let kit = Kit::with(greeting, |handler| handler);
    let served = kit.serve().await;
    let mut client = open(served.address).await;
    client.say(INIT).await;
    assert_eq!(client.hear_all(2).await, [PANICKED, GONE]);
    soon(kit.handler.idle()).await;

    let replying = Door::new().greeting(|_, _| async { Ok(Admission::default()) }).replying(|| panic!("a gate of the tests panics"));
    let kit = Kit::with(replying, |handler| handler);
    let served = kit.serve().await;
    let mut client = open(served.address).await;
    client.say(INIT).await;
    client.say(&subscribe("1", "{ hello }")).await;
    assert_eq!(client.hear_all(3).await, [ACK, PANICKED, GONE]);
    soon(kit.handler.idle()).await;
}

// ---- The server -------------------------------------------------------------------------

#[tokio::test]
async fn a_server_with_nothing_to_do_returns_at_once() {
    let kit = Kit::new();
    let mut served = kit.serve().await;
    // A connection that is kept and one on which nothing was sent are nothing to wait for.
    let (mut first, second) = (one(served.address).await, two(served.address).await);
    first.ask(post("{ hello }")).await.is(200, HELLO);
    second.ask(post("{ hello }")).await.is(200, HELLO);
    let silent = TcpStream::connect(served.address).await.unwrap();
    let address = served.address;
    pause();
    let start = Instant::now();
    served.stop();
    served.ended().await;
    // The time that a server gives is 10 seconds.
    assert!(start.elapsed() < ms(9_000), "{:?}", start.elapsed());
    first.closed().await;
    drop(silent);
    assert!(TcpStream::connect(address).await.is_err());
}

#[tokio::test]
async fn requests_that_run_finish_and_no_connection_is_accepted() {
    let kit = Kit::new();
    let mut served = kit.serve().await;
    let (address, second) = (served.address, two(served.address).await);
    let first = tokio::spawn(async move { one(address).await.ask(post(r#"{ wait(on: "a") }"#)).await });
    let second = tokio::spawn(async move { second.ask(post(r#"{ wait(on: "b") }"#)).await });
    for name in ["a", "b"] {
        kit.hub.until(name, |channel| channel.opened == 1).await;
    }
    served.stop();
    soon(async {
        while TcpStream::connect(address).await.is_ok() {
            tokio::time::sleep(ms(5)).await;
        }
    })
    .await;
    assert!(!served.serving.is_finished());
    kit.hub.send("a", 1);
    kit.hub.send("b", 2);
    first.await.unwrap().is(200, r#"{"data":{"wait":1}}"#);
    second.await.unwrap().is(200, r#"{"data":{"wait":2}}"#);
    served.ended().await;
}

#[tokio::test]
async fn streams_of_events_end_with_their_server() {
    let kit = Kit::new();
    let mut served = kit.serve().await;
    let (mut first, second) = (one(served.address).await, two(served.address).await);
    let mut streams = [Pieces(first.send(events(&listen("a"))).await.into_body()), Pieces(second.send(events(&listen("b"))).await.into_body())];
    for (name, stream) in ["a", "b"].into_iter().zip(&mut streams) {
        kit.hub.send(name, 1);
        assert_eq!(stream.next().await, tick(1));
    }
    served.stop();
    for mut stream in streams {
        assert_eq!(stream.rest().await.concat(), COMPLETE);
    }
    served.ended().await;
    first.closed().await;
}

#[tokio::test]
async fn a_server_waits_no_longer_than_its_grace_for_a_request() {
    let kit = Kit::built(|handler| handler.time(ms(3_600_000)));
    let mut served = serve_with(&kit.handler, |server| server.grace(ms(2_000))).await;
    let address = served.address;
    let asking = tokio::spawn(async move { one(address).await.ask(post(r#"{ wait(on: "a") }"#)).await });
    kit.hub.until("a", |channel| channel.opened == 1).await;
    pause();
    let start = Instant::now();
    served.stop();
    served.ended().await;
    assert!(start.elapsed() >= ms(2_000) && start.elapsed() < ms(2_100), "{:?}", start.elapsed());
    // What still runs goes on for as long as the runtime does.
    kit.hub.send("a", 1);
    asking.await.unwrap().is(200, r#"{"data":{"wait":1}}"#);
}

#[tokio::test]
async fn a_server_gives_ten_seconds_unless_it_is_told_otherwise() {
    let kit = Kit::built(|handler| handler.time(ms(3_600_000)));
    let mut served = kit.serve().await;
    let address = served.address;
    let _asking = tokio::spawn(async move { one(address).await.ask(post(r#"{ wait(on: "a") }"#)).await });
    kit.hub.until("a", |channel| channel.opened == 1).await;
    pause();
    let start = Instant::now();
    served.stop();
    served.ended().await;
    assert!(start.elapsed() >= ms(10_000) && start.elapsed() < ms(10_100), "{:?}", start.elapsed());
}

#[tokio::test]
async fn a_server_waits_no_longer_than_its_grace_for_a_websocket() {
    let kit = Kit::new();
    let mut served = serve_with(&kit.handler, |server| server.grace(ms(2_000))).await;
    let mut client = connect(served.address).await;
    pause();
    let start = Instant::now();
    served.stop();
    // The client hears the close, and does not answer it.
    assert_eq!(client.hear().await, AWAY);
    served.ended().await;
    assert!(start.elapsed() >= ms(2_000) && start.elapsed() < ms(2_100), "{:?}", start.elapsed());
    assert_eq!(kit.handler.idle().now_or_never(), None);
}

#[tokio::test]
async fn a_websocket_may_take_three_seconds_to_say_who_it_is() {
    let served = Kit::new().serve().await;
    let start = Instant::now();
    let mut client = open(served.address).await;
    pause();
    assert_eq!(client.hear().await, "4408: Connection initialisation timeout");
    assert!(start.elapsed() >= ms(3_000) && start.elapsed() < ms(14_000), "{:?}", start.elapsed());
}

#[tokio::test]
async fn a_server_that_is_told_at_once_serves_nothing() {
    let kit = Kit::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    soon(manifold_server::Server::new(kit.handler.clone()).serve(listener, async {})).await;
    assert!(TcpStream::connect(address).await.is_err());
    // The handler was told to wind down too.
    assert_eq!(kit.stream(&listen("a")).await.rest().await, [COMPLETE]);
    Whole::of(soon(kit.handler.handle(post("{ hello }"))).await).await.is(200, HELLO);
}
