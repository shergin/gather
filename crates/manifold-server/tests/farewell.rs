//! How a server winds down, and how a WebSocket ends that has to: the closes of the server, what
//! they wait for, and for how long. A subscription is let go without a word: its client takes a
//! `complete` or an `error` for the end of it, and a connection that closes for a reason to ask again.

mod serve_kit;
mod wire_kit;

use futures_util::FutureExt;
use std::time::Duration;

use serve_kit::{COMPLETE, Door, Kit, Pieces, Whole, events, listen, ms, next, post, tick, viewer};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, pause, resume, sleep};
use wire_kit::{AWAY, Client, GONE, INIT, PING, PONG, complete, connect, data, handshake, heard, one, open, serve_with, soon, subscribe, two};

/// A subscription whose answer to an event of `to` waits for a number of `by`.
fn held(to: &str, by: &str) -> String {
    format!(r#"subscription {{ listen(to: "{to}") {{ number held(by: "{by}") }} }}"#)
}

const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;

// ---- A WebSocket ------------------------------------------------------------------------

#[tokio::test]
async fn a_websocket_lets_its_subscriptions_go_and_is_closed() {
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
    assert_eq!(client.hear_all(2).await, [AWAY, GONE]);
    soon(kit.handler.idle()).await;
    served.ended().await;
    assert_eq!((kit.hub.dropped("a"), kit.hub.dropped("b")), (1, 1));
}

/// A connection that winds down with this query running on it, and that has let a subscription go.
async fn winding_down(kit: &Kit, client: &mut Client) {
    client.say(&subscribe("q", r#"{ hello wait(on: "q") }"#)).await;
    client.say(&subscribe("s", &listen("s"))).await;
    kit.hub.until("q", |channel| channel.opened == 1).await;
    kit.hub.until("s", |channel| channel.opened == 1).await;
    kit.handler.shutdown();
    kit.hub.until("s", |channel| channel.dropped == 1).await;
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
async fn a_websocket_that_winds_down_takes_queries_and_starts_no_subscription() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    winding_down(&kit, &mut client).await;
    client.say(&subscribe("1", "{ hello }")).await;
    assert_eq!(client.hear_all(2).await, [data("1", r#"{"hello":"hello, world"}"#), complete("1")]);
    client.say(&subscribe("2", "mutation { add(by: 4) }")).await;
    assert_eq!(client.hear_all(2).await, [data("2", r#"{"add":4}"#), complete("2")]);
    client.say(&subscribe("3", &listen("late"))).await;
    client.say(PING).await;
    // Nothing is said of it: what follows is the answer to what came behind it.
    assert_eq!(client.hear().await, PONG);
    assert_eq!(kit.hub.opened("late"), 0);
    kit.hub.send("q", 5);
    assert_eq!(client.hear_all(3).await[2], AWAY);
}

/// A handler that is told twice, or a server that is told after its handler was, does nothing more.
#[tokio::test]
async fn winding_down_twice_is_winding_down_once() {
    let kit = Kit::new();
    let mut served = kit.serve().await;
    let (mut client, mut idle) = (connect(served.address).await, connect(served.address).await);
    winding_down(&kit, &mut client).await;
    kit.handler.shutdown();
    assert_eq!(idle.hear_all(2).await, [AWAY, GONE]);
    served.stop();
    kit.hub.send("q", 5);
    let answer = data("q", r#"{"hello":"hello, world","wait":5}"#);
    assert_eq!(client.hear_all(4).await, [answer, complete("q"), AWAY.to_owned(), GONE.to_owned()]);
    served.ended().await;
}

#[tokio::test]
async fn an_event_that_is_being_answered_on_a_websocket_has_its_whole_answer() {
    for through_server in [true, false] {
        // No ping wakes the connection in the meantime.
        let kit = Kit::built(|handler| handler.keep_alive(ms(3_600_000)));
        let mut served = kit.serve().await;
        let mut client = connect(served.address).await;
        client.say(&subscribe("1", &held("a", "b"))).await;
        client.say(&subscribe("idle", &listen("c"))).await;
        [1, 2].iter().for_each(|number| kit.hub.send("a", *number));
        for name in ["b", "c"] {
            kit.hub.until(name, |channel| channel.opened == 1).await;
        }
        if through_server {
            served.stop()
        } else {
            kit.handler.shutdown()
        }
        // The other is let go, and this one is waited for.
        kit.hub.until("c", |channel| channel.dropped == 1).await;
        client.say(PING).await;
        assert_eq!(client.hear().await, PONG);
        kit.hub.send("b", 7);
        assert_eq!(client.hear_all(3).await, [&data("1", r#"{"listen":{"number":1,"held":7}}"#), AWAY, GONE]);
        // The second event was there, and was not taken.
        assert_eq!((kit.hub.taken("a"), kit.hub.dropped("a")), (1, 1));
        soon(kit.handler.idle()).await;
        assert_eq!(kit.replies(), [r#"nobody: {"data":{"listen":{"number":1,"held":7}}}"#]);
    }
}

#[tokio::test]
async fn a_subscription_on_a_websocket_that_has_not_opened_is_let_go() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let mut client = connect(served.address).await;
    client.say(&subscribe("1", r#"subscription { later(to: "a") }"#)).await;
    kit.hub.until("a", |channel| channel.opened == 1).await;
    kit.handler.shutdown();
    assert_eq!(client.hear_all(2).await, [AWAY, GONE]);
    assert_eq!((kit.hub.dropped("a"), kit.replies()), (1, vec![]));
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
    assert_eq!((last, client.hear().await), (AWAY.to_owned(), GONE.to_owned()));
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

/// A gate that is being asked has nothing more to say for a server that leaves.
#[tokio::test]
async fn a_websocket_whose_gate_is_being_asked_is_closed() {
    let kit = Kit::with(Door::new().greeting(|_, _| std::future::pending()), |handler| handler.hello(ms(3_600_000)));
    let served = kit.serve().await;
    let mut client = open(served.address).await;
    client.say(INIT).await;
    client.say(PING).await;
    assert_eq!(client.hear().await, PONG);
    kit.handler.shutdown();
    assert_eq!(client.hear_all(2).await, [AWAY, GONE]);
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
    let start = Instant::now();
    served.stop();
    served.ended().await;
    // The time that a server gives is 31 seconds.
    assert!(start.elapsed() < ms(20_000), "{:?}", start.elapsed());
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
    // The response comes to its end as it does when a stream is over, and says no more.
    for mut stream in streams {
        assert_eq!(stream.rest().await.concat(), "");
    }
    served.ended().await;
    first.closed().await;
}

#[tokio::test]
async fn an_event_that_is_being_answered_as_a_stream_has_its_whole_answer() {
    let kit = Kit::new();
    let mut served = kit.serve().await;
    let (mut first, second) = (one(served.address).await, two(served.address).await);
    let streams = [("a", "b", first.send(events(&held("a", "b"))).await), ("c", "d", second.send(events(&held("c", "d"))).await)];
    for (to, by, _) in &streams {
        [1, 2].iter().for_each(|number| kit.hub.send(to, *number));
        kit.hub.until(by, |channel| channel.opened == 1).await;
    }
    served.stop();
    sleep(ms(50)).await;
    assert!(!served.serving.is_finished());
    for (to, by, response) in streams {
        kit.hub.send(by, 7);
        assert_eq!(Pieces(response.into_body()).rest().await.concat(), next(r#"{"data":{"listen":{"number":1,"held":7}}}"#));
        assert_eq!((kit.hub.taken(to), kit.hub.dropped(to)), (1, 1));
    }
    served.ended().await;
}

/// The answer to an event has no time of its own, and the grace is what bounds it.
#[tokio::test]
async fn a_server_waits_no_longer_than_its_grace_for_the_answer_to_an_event() {
    let kit = Kit::built(|handler| handler.time(ms(100)).keep_alive(ms(3_600_000)));
    let mut served = serve_with(&kit.handler, |server| server.grace(ms(2_000))).await;
    let (mut first, mut client) = (one(served.address).await, connect(served.address).await);
    let response = first.send(events(&held("a", "never"))).await;
    client.say(&subscribe("1", &held("b", "neither"))).await;
    for (to, by) in [("a", "never"), ("b", "neither")] {
        kit.hub.send(to, 1);
        kit.hub.until(by, |channel| channel.opened == 1).await;
    }
    pause();
    let start = Instant::now();
    served.stop();
    served.ended().await;
    assert!(start.elapsed() >= ms(2_000) && start.elapsed() < ms(2_100), "{:?}", start.elapsed());
    // Neither was cut short. Both go on for as long as the runtime does.
    resume();
    assert_eq!((kit.hub.dropped("never"), kit.hub.dropped("neither")), (0, 0));
    ["never", "neither"].iter().for_each(|name| kit.hub.send(name, 7));
    assert_eq!(Pieces(response.into_body()).rest().await.concat(), next(r#"{"data":{"listen":{"number":1,"held":7}}}"#));
    assert_eq!(client.hear_all(2).await, [&data("1", r#"{"listen":{"number":1,"held":7}}"#), AWAY]);
}

/// A server that leaves has the same to say to each of them at once, and waits for the last.
#[tokio::test]
async fn a_server_with_everything_at_once_goes_on_to_every_answer() {
    let kit = Kit::new();
    let mut served = kit.serve().await;
    let address = served.address;
    let asking = tokio::spawn(async move { one(address).await.ask(post(r#"{ wait(on: "a") }"#)).await });
    let second = two(address).await;
    let query = Pieces(second.send(events(r#"{ wait(on: "b") }"#)).await.into_body());
    let quiet = Pieces(second.send(events(&listen("c"))).await.into_body());
    let mut client = connect(address).await;
    client.say(&subscribe("1", r#"{ wait(on: "d") }"#)).await;
    client.say(&subscribe("2", &listen("e"))).await;
    for name in ["a", "b", "c", "d", "e"] {
        kit.hub.until(name, |channel| channel.opened == 1).await;
    }
    served.stop();
    let (mut query, mut quiet) = (query, quiet);
    assert_eq!(quiet.rest().await.concat(), "");
    for (number, name) in (1..).zip(["a", "b", "d"]) {
        assert!(!served.serving.is_finished());
        kit.hub.send(name, number);
    }
    asking.await.unwrap().is(200, r#"{"data":{"wait":1}}"#);
    assert_eq!(query.rest().await.concat(), next(r#"{"data":{"wait":2}}"#) + COMPLETE);
    assert_eq!(client.hear_all(4).await, [&data("1", r#"{"wait":3}"#), &complete("1"), AWAY, GONE]);
    served.ended().await;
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
    resume();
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
    let _client = connect(served.address).await;
    pause();
    let start = Instant::now();
    served.stop();
    // The client does not answer the close.
    served.ended().await;
    assert!(start.elapsed() >= ms(2_000) && start.elapsed() < ms(2_100), "{:?}", start.elapsed());
    assert_eq!(kit.handler.idle().now_or_never(), None);
}

#[tokio::test]
async fn a_websocket_may_take_three_seconds_to_say_who_it_is() {
    let kit = Kit::new();
    let served = kit.serve().await;
    let start = Instant::now();
    let _client = open(served.address).await;
    pause();
    soon(kit.handler.idle()).await;
    // And the client has five more to answer the close, which it does not.
    assert!(start.elapsed() >= ms(8_000) && start.elapsed() < ms(14_000), "{:?}", start.elapsed());
}

#[tokio::test]
async fn a_server_that_is_told_at_once_serves_nothing() {
    let kit = Kit::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    soon(manifold_server::Server::new(kit.handler.clone()).serve(listener, async {})).await;
    assert!(TcpStream::connect(address).await.is_err());
    // The handler was told to wind down too.
    assert_eq!(kit.stream(&listen("a")).await.rest().await, [""; 0]);
    Whole::of(soon(kit.handler.handle(post("{ hello }"))).await).await.is(200, HELLO);
}
