//! A handler that winds down: what ends, and what goes on. The stream of a subscription ends without
//! its `complete`, which would say that the subscription is over, and not that the server leaves.

mod serve_kit;

use futures_util::FutureExt;
use serve_kit::{COMPLETE, KEEP_ALIVE, Kit, Pieces, events, listen, ms, next, post, soon, tick};
use tokio::time::{Instant, sleep};

#[tokio::test]
async fn a_live_stream_ends_without_complete() {
    let kit = Kit::new();
    let mut pieces = kit.stream(&listen("a")).await;
    kit.hub.send("a", 1);
    assert_eq!(pieces.next().await, tick(1));

    let waiting = tokio::spawn(async move { pieces.rest().await });
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    kit.handler.shutdown();
    // It ends, and does not break.
    assert_eq!(waiting.await.unwrap(), [""; 0]);
    assert_eq!(kit.hub.dropped("a"), 1);
}

/// A subscription whose source ended before is over, and says so.
#[tokio::test]
async fn a_stream_that_was_over_has_said_so() {
    let kit = Kit::new();
    let mut pieces = kit.stream(&listen("a")).await;
    kit.hub.end("a");
    assert_eq!(pieces.next().await, COMPLETE);
    kit.handler.shutdown();
    assert_eq!(pieces.rest().await, [""; 0]);
}

/// It is waited for, with the lines that keep the stream alive meanwhile, and is whole. The event
/// that is there behind it is not taken.
#[tokio::test(start_paused = true)]
async fn an_event_that_is_being_answered_has_its_whole_answer() {
    let kit = Kit::built(|handler| handler.time(ms(600)).keep_alive(ms(1_000)));
    let mut pieces = kit.stream(r#"subscription { listen(to: "a") { number held(by: "b") more: held(by: "c") } }"#).await;
    [1, 2].iter().for_each(|number| kit.hub.send("a", *number));
    let hub = kit.hub.clone();
    let reading = tokio::spawn(async move { pieces.rest().await });
    hub.until("b", |channel| channel.opened == 1).await;
    kit.handler.shutdown();
    kit.handler.shutdown();
    // Longer than a request may take, which does not bound this.
    sleep(ms(2_500)).await;
    hub.send("b", 7);
    hub.until("c", |channel| channel.opened == 1).await;
    hub.send("c", 8);
    let answer = next(r#"{"data":{"listen":{"number":1,"held":7,"more":8}}}"#);
    assert_eq!(soon(reading).await.unwrap(), [KEEP_ALIVE, KEEP_ALIVE, &answer]);
    assert_eq!((hub.taken("a"), hub.dropped("a"), kit.replies().len()), (1, 1, 1));
}

#[tokio::test]
async fn a_stream_that_always_has_an_event_ends_too() {
    let kit = Kit::new();
    let mut pieces = kit.stream("subscription { always(say: 4) }").await;
    for _ in 0..3 {
        assert_eq!(pieces.next().await, next(r#"{"data":{"always":4}}"#));
    }
    kit.handler.shutdown();
    assert_eq!(pieces.rest().await, [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn a_request_with_one_answer_finishes() {
    let kit = Kit::new();
    let start = Instant::now();
    let answering = tokio::spawn(kit.handler.handle(post("{ slow(millis: 5000) }")));
    tokio::task::yield_now().await;
    kit.handler.shutdown();
    serve_kit::Whole::of(soon(answering).await.unwrap()).await.is(200, r#"{"data":{"slow":5000}}"#);
    assert_eq!(start.elapsed(), ms(5_000));
}

#[tokio::test(start_paused = true)]
async fn a_subscription_that_is_asked_for_afterwards_ends_at_once() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(500)));
    kit.handler.shutdown();
    let start = Instant::now();
    kit.hub.send("a", 1);
    let rest = kit.stream(&listen("a")).await.rest().await;
    assert_eq!((rest, start.elapsed()), (vec![], ms(0)));
    assert_eq!((kit.hub.opened("a"), kit.hub.dropped("a")), (1, 1));
    // Any other request is answered as before.
    kit.ask(post("{ hello }")).await.is(200, r#"{"data":{"hello":"hello, world"}}"#);
}

#[tokio::test]
async fn the_clones_of_a_handler_wind_down_together() {
    let kit = Kit::new();
    let mut pieces = kit.stream(&listen("a")).await;
    let clone = kit.handler.clone();
    clone.shutdown();
    clone.shutdown();
    assert_eq!(pieces.rest().await, [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn a_stream_says_nothing_after_its_end() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(500)));
    let mut pieces = kit.stream(&listen("a")).await;
    assert_eq!(pieces.next().await, KEEP_ALIVE);
    kit.handler.shutdown();
    assert_eq!(pieces.rest().await, [""; 0]);
}

#[tokio::test]
async fn a_handler_without_a_websocket_is_idle() {
    let kit = Kit::new();
    assert_eq!(kit.handler.idle().now_or_never(), Some(()));
    // A stream is part of a connection, which whatever serves it waits for.
    let _response = soon(kit.handler.handle(events(&listen("a")))).await;
    assert_eq!(kit.handler.idle().now_or_never(), Some(()));
}

#[tokio::test(start_paused = true)]
async fn a_query_that_is_answered_as_events_finishes() {
    let kit = Kit::new();
    let mut pieces = kit.stream("{ slow(millis: 5000) }").await;
    kit.handler.shutdown();
    assert_eq!(pieces.rest().await, [next(r#"{"data":{"slow":5000}}"#), COMPLETE.to_owned()]);
}

#[tokio::test(start_paused = true)]
async fn a_query_that_is_answered_as_events_has_its_time_still() {
    let kit = Kit::built(|handler| handler.time(ms(600)));
    let mut pieces = kit.stream(r#"{ wait(on: "never") }"#).await;
    kit.handler.shutdown();
    let start = Instant::now();
    let rest = pieces.rest().await;
    assert!(rest[0].ends_with("\"data\":{\"wait\":null}}\n\n"), "{}", rest[0]);
    assert_eq!(start.elapsed(), ms(600));
}

#[tokio::test]
async fn a_subscription_that_is_opening_opens_and_ends() {
    let kit = Kit::new();
    let answering = tokio::spawn(kit.handler.handle(events(r#"subscription { later(to: "a") }"#)));
    kit.hub.until("a", |channel| channel.opened == 1).await;
    kit.handler.shutdown();
    tokio::task::yield_now().await;
    assert!(!answering.is_finished());
    kit.hub.send("a", 0);
    kit.hub.send("a", 1);
    assert_eq!(Pieces::of(soon(answering).await.unwrap()).rest().await, [""; 0]);
    assert_eq!((kit.hub.taken("a"), kit.hub.dropped("a")), (1, 1));
}
