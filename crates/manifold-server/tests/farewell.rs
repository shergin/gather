//! How a server winds down, and how a WebSocket ends that has to: the closes of the server, what
//! they wait for, and for how long.

mod serve_kit;
mod wire_kit;

use futures_util::FutureExt;
use std::time::Duration;

use manifold_server::Admission;
use serve_kit::{COMPLETE, Door, Kit, Pieces, Whole, events, listen, ms, post, tick, viewer};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, pause, sleep};
use wire_kit::{ACK, Client, GONE, INIT, PING, PONG, complete, connect, data, handshake, heard, one, open, serve_with, soon, subscribe, two};

const AWAY: &str = "1001: Going away";
const PANICKED: &str = "1011: Internal error";
/// The refusal of a subscription that was stopped before it had opened.
fn refused(id: &str) -> String {
    format!(r#"{{"id":"{id}","type":"error","payload":[{{"message":"the subscription was not opened: the request was stopped","locations":[{{"line":1,"column":16}}]}}]}}"#)
}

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

/// A connection that winds down with this query running on it, and a subscription that has
/// ended, so that the client knows.
async fn winding_down(kit: &Kit, client: &mut Client) {
    client.say(&subscribe("q", r#"{ hello wait(on: "q") }"#)).await;
    client.say(&subscribe("s", &listen("s"))).await;
    kit.hub.until("q", |channel| channel.opened == 1).await;
    kit.hub.until("s", |channel| channel.opened == 1).await;
    kit.handler.shutdown();
    assert_eq!(client.hear().await, complete("s"));
}

#[tokio::test]
async fn a_query_on_a_websocket_goes_on_to_its_answer() {
    // The close is not to wait for the next ping, which is an hour away.
    let kit = Kit::built(|handler| handler.keep_alive(ms(3_600_000)));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    winding_down(&kit, &mut client).await;
    kit.hub.send("q", 5);
    let answer = data("q", r#"{"hello":"hello, world","wait":5}"#);
    assert_eq!(client.hear_all(4).await, [answer, complete("q"), AWAY.to_owned(), GONE.to_owned()]);
}

#[tokio::test]
async fn a_websocket_is_closed_when_its_client_gives_up_the_last_query() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(3_600_000)));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    winding_down(&kit, &mut client).await;
    client.say(&complete("q")).await;
    assert_eq!(client.hear().await, AWAY);
}

#[tokio::test]
async fn a_query_on_a_websocket_that_winds_down_has_its_time_and_no_more() {
    let kit = Kit::built(|handler| handler.time(ms(300)));
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    winding_down(&kit, &mut client).await;
    let answer = client.hear().await;
    assert!(answer.ends_with(r#""data":{"hello":"hello, world","wait":null}}}"#), "{answer}");
    assert_eq!(client.hear_all(2).await, [complete("q"), AWAY.to_owned()]);
}

#[tokio::test]
async fn a_websocket_that_winds_down_takes_queries_and_refuses_subscriptions() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    winding_down(&kit, &mut client).await;
    client.say(&subscribe("1", "{ hello }")).await;
    assert_eq!(client.hear_all(2).await, [data("1", r#"{"hello":"hello, world"}"#), complete("1")]);
    client.say(&subscribe("2", "mutation { add(by: 4) }")).await;
    assert_eq!(client.hear_all(2).await, [data("2", r#"{"add":4}"#), complete("2")]);
    client.say(&subscribe("3", &listen("late"))).await;
    assert_eq!(client.hear().await, refused("3"));
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
    assert_eq!(kit.hub.taken("late"), 0);
    kit.hub.send("q", 5);
    assert_eq!(client.hear_all(3).await[2], AWAY);
}

#[tokio::test]
async fn a_subscription_on_a_websocket_that_has_not_opened_is_refused() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", r#"subscription { later(to: "a") }"#)).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    kit.handler.shutdown();
    assert_eq!(client.hear_all(2).await, [refused("1"), AWAY.to_owned()]);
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
    // The address is free as soon as nothing listens there.
    soon(async {
        while TcpListener::bind(address).await.is_err() {
            sleep(ms(5)).await;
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
async fn a_server_gives_the_time_of_a_request_and_a_second_unless_it_is_told_otherwise() {
    // The gate gives this request more time than the server waits for.
    let door = Door::new().admitting(|_| async { Ok(viewer("Ada").time(ms(3_600_000))) });
    let kit = Kit::with(door, |handler| handler.time(ms(5_000)));
    let mut served = kit.serve().await;
    let address = served.address;
    let _asking = tokio::spawn(async move { one(address).await.ask(post(r#"{ wait(on: "a") }"#)).await });
    kit.hub.until("a", |channel| channel.opened == 1).await;
    pause();
    let start = Instant::now();
    served.stop();
    served.ended().await;
    assert!(start.elapsed() >= ms(6_000) && start.elapsed() < ms(6_100), "{:?}", start.elapsed());
}

#[tokio::test]
async fn a_server_without_a_time_waits_without_one() {
    let kit = Kit::built(|handler| handler.time(Duration::MAX));
    let mut served = kit.serve().await;
    one(served.address).await.ask(post("{ hello }")).await.is(200, HELLO);
    served.stop();
    served.ended().await;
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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    soon(manifold_server::Server::new(kit.handler.clone()).serve(listener, async {})).await;
    assert!(TcpStream::connect(address).await.is_err());
    // The handler was told to wind down too.
    assert_eq!(kit.stream(&listen("a")).await.rest().await, [COMPLETE]);
    Whole::of(soon(kit.handler.handle(post("{ hello }"))).await).await.is(200, HELLO);
}
