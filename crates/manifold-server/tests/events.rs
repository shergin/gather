//! Streams of server-sent events, as the body of a response that is read piece by piece.

mod serve_kit;

use std::future::poll_fn;
use std::task::Poll;

use futures_util::FutureExt;
use http_body::Body as _;
use http_body_util::BodyExt;
use serve_kit::{COMPLETE, KEEP_ALIVE, Kit, Pieces, Script, Step, asking, events, listen, ms, next, post, posted, soon, stopped, tick};
use tokio::time::{Instant, sleep};

#[tokio::test]
async fn the_head_comes_before_the_first_event() {
    let kit = Kit::new();
    let response = soon(kit.handler.handle(events(&listen("a")))).await;
    assert_eq!((response.status(), response.headers().len()), (http::StatusCode::OK, 3));
    for (name, value) in [("content-type", "text/event-stream"), ("cache-control", "no-cache"), ("x-accel-buffering", "no")] {
        assert_eq!(response.headers()[name], value);
    }
    assert_eq!((response.body().is_end_stream(), response.body().size_hint().exact()), (false, None));
    assert_eq!(kit.hub.taken("a"), 0);
}

#[tokio::test]
async fn each_event_is_one_piece() {
    let mut pieces = Kit::new().stream("subscription { count(to: 2) }").await;
    assert_eq!(pieces.take().await, Ok(Some(next(r#"{"data":{"count":1}}"#))));
    assert_eq!(pieces.take().await, Ok(Some(next(r#"{"data":{"count":2}}"#))));
    assert_eq!(pieces.take().await, Ok(Some(COMPLETE.to_owned())));
    assert_eq!(pieces.take().await, Ok(None));
    assert!(pieces.0.is_end_stream());
    assert_eq!(pieces.take().await, Ok(None));
}

#[tokio::test]
async fn an_event_is_sent_when_it_is_there() {
    let kit = Kit::new();
    let mut pieces = kit.stream(&listen("a")).await;
    for number in [3, 1, 2] {
        assert_eq!(pieces.take().now_or_never(), None);
        kit.hub.send("a", number);
        assert_eq!(pieces.next().await, tick(number));
    }
    kit.hub.end("a");
    assert_eq!(pieces.rest().await, [COMPLETE]);
}

#[tokio::test]
async fn a_query_and_a_refusal_are_streams_for_a_client_that_wants_one() {
    let kit = Kit::new();
    assert_eq!(kit.stream("{ hello }").await.rest().await, [next(r#"{"data":{"hello":"hello, world"}}"#), COMPLETE.to_owned()]);
    let refused = kit.stream("{ nothing }").await.rest().await;
    assert!(refused[0].starts_with("event: next\ndata: {\"errors\":["), "{}", refused[0]);
    assert_eq!(refused[1..], [COMPLETE]);
}

#[tokio::test]
async fn several_lines_of_accept_are_one_value_for_a_stream_too() {
    let mut request = post("subscription { count(to: 1) }");
    for line in ["application/json", "text/event-stream"] {
        request.headers_mut().append("accept", line.parse().unwrap());
    }
    let mut pieces = Pieces::of(soon(Kit::new().handler.handle(request)).await);
    assert_eq!(pieces.rest().await, [next(r#"{"data":{"count":1}}"#), COMPLETE.to_owned()]);
}

#[tokio::test(start_paused = true)]
async fn a_line_keeps_a_quiet_stream_alive() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(500)));
    let mut pieces = kit.stream(&listen("a")).await;
    let start = Instant::now();
    for quiet in 1..=3 {
        assert_eq!(pieces.next().await, KEEP_ALIVE);
        assert_eq!(start.elapsed(), ms(500 * quiet));
    }
}

#[tokio::test(start_paused = true)]
async fn the_wait_for_a_keep_alive_starts_again_after_each_piece() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(500)));
    let mut pieces = kit.stream(&listen("a")).await;
    let hub = kit.hub.clone();
    let start = Instant::now();
    tokio::spawn(async move {
        for number in 1..=2 {
            sleep(ms(400)).await;
            hub.send("a", number);
        }
    });
    let mut came = Vec::new();
    for _ in 0..4 {
        came.push((pieces.next().await, start.elapsed()));
    }
    assert_eq!(came, [(tick(1), ms(400)), (tick(2), ms(800)), (KEEP_ALIVE.to_owned(), ms(1_300)), (KEEP_ALIVE.to_owned(), ms(1_800))]);
}

#[tokio::test(start_paused = true)]
async fn a_stream_is_kept_alive_after_a_quarter_of_a_minute_unless_the_handler_says_otherwise() {
    let mut pieces = Kit::new().stream(&listen("a")).await;
    let start = Instant::now();
    assert_eq!(pieces.next().await, KEEP_ALIVE);
    assert_eq!(start.elapsed(), ms(15_000));
}

#[tokio::test(start_paused = true)]
async fn an_event_loses_nothing_to_the_keep_alives_before_it() {
    let kit = Kit::built(|handler| handler.keep_alive(ms(500)));
    let mut pieces = kit.stream(r#"subscription { listen(to: "a") { held(by: "b") } }"#).await;
    kit.hub.send("a", 1);
    assert_eq!([pieces.next().await, pieces.next().await], [KEEP_ALIVE, KEEP_ALIVE]);
    // The answer to the event was being made all the while.
    assert_eq!((kit.hub.taken("a"), kit.hub.opened("b"), kit.hub.dropped("b")), (1, 1, 0));
    kit.hub.send("b", 7);
    assert_eq!(pieces.next().await, next(r#"{"data":{"listen":{"held":7}}}"#));
}

#[tokio::test(start_paused = true)]
async fn a_subscription_that_has_opened_is_not_held_to_the_time() {
    let kit = Kit::built(|handler| handler.time(ms(200)));
    let mut pieces = kit.stream(&listen("a")).await;
    sleep(ms(10_000)).await;
    kit.hub.send("a", 1);
    assert_eq!(pieces.next().await, tick(1));
    // Nor is the answer to one of its events.
    let mut pieces = kit.stream(r#"subscription { listen(to: "b") { held(by: "c") } }"#).await;
    kit.hub.send("b", 1);
    let hub = kit.hub.clone();
    tokio::spawn(async move {
        sleep(ms(10_000)).await;
        hub.send("c", 2);
    });
    assert_eq!(pieces.next().await, next(r#"{"data":{"listen":{"held":2}}}"#));
}

#[tokio::test(start_paused = true)]
async fn a_subscription_that_does_not_open_in_time_is_refused() {
    let kit = Kit::built(|handler| handler.time(ms(600)));
    let start = Instant::now();
    let mut pieces = kit.stream(r#"subscription { later(to: "a") }"#).await;
    assert_eq!(start.elapsed(), ms(600));
    let rest = pieces.rest().await;
    assert_eq!((rest.len(), rest[1].as_str()), (2, COMPLETE));
    assert!(rest[0].starts_with("event: next\ndata: {\"errors\":[") && !rest[0].contains("\"data\":"), "{}", rest[0]);
    assert_eq!((kit.hub.opened("a"), kit.hub.dropped("a")), (1, 1));
    assert_eq!(kit.replies().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_subscription_that_opens_just_in_time_goes_on() {
    let kit = Kit::built(|handler| handler.time(ms(600)));
    let hub = kit.hub.clone();
    tokio::spawn(async move {
        sleep(ms(599)).await;
        hub.send("a", 0);
        sleep(ms(5_000)).await;
        hub.send("a", 1);
        hub.end("a");
    });
    let mut pieces = kit.stream(r#"subscription { later(to: "a") }"#).await;
    assert_eq!(pieces.rest().await, [next(r#"{"data":{"later":1}}"#), COMPLETE.to_owned()]);
}

#[tokio::test(start_paused = true)]
async fn a_query_that_is_answered_as_events_has_the_time_of_any_query() {
    let kit = Kit::built(|handler| handler.time(ms(600)).keep_alive(ms(200)));
    let start = Instant::now();
    // The time counts from the head here too.
    let mut request = posted(Script::new([Step::Wait(ms(100)), Step::Data(asking(r#"{ hello wait(on: "never") }"#).leak())]));
    request.headers_mut().insert("accept", "text/event-stream".parse().unwrap());
    let mut pieces = Pieces::of(soon(kit.handler.handle(request)).await);
    assert_eq!(start.elapsed(), ms(100));
    assert_eq!([pieces.next().await, pieces.next().await], [KEEP_ALIVE, KEEP_ALIVE]);
    let cut = format!(r#"{{"errors":[{}],"data":{{"hello":"hello, world","wait":null}}}}"#, stopped(9, "wait"));
    assert_eq!(pieces.next().await, next(&cut));
    assert_eq!(start.elapsed(), ms(600));
    assert_eq!(pieces.rest().await, [COMPLETE]);
}

#[tokio::test]
async fn dropping_the_body_drops_the_source() {
    let kit = Kit::new();
    let response = soon(kit.handler.handle(events(&listen("a")))).await;
    assert_eq!((kit.hub.opened("a"), kit.hub.dropped("a")), (1, 0));
    drop(response);
    assert_eq!(kit.hub.dropped("a"), 1);

    // Also in the middle of an answer.
    let mut pieces = kit.stream(r#"subscription { listen(to: "b") { held(by: "c") } }"#).await;
    kit.hub.send("b", 1);
    assert_eq!(pieces.take().now_or_never(), None);
    assert_eq!((kit.hub.opened("c"), kit.hub.dropped("c")), (1, 0));
    drop(pieces);
    assert_eq!((kit.hub.dropped("b"), kit.hub.dropped("c")), (1, 1));
}

#[tokio::test]
async fn a_source_that_has_ended_is_dropped_with_the_last_piece() {
    let kit = Kit::new();
    let mut pieces = kit.stream(&listen("a")).await;
    kit.hub.end("a");
    assert_eq!(pieces.rest().await, [COMPLETE]);
    assert_eq!(kit.hub.dropped("a"), 1);
}

#[tokio::test]
async fn an_event_is_taken_from_the_source_when_the_piece_before_it_was_taken() {
    let kit = Kit::new();
    for number in 1..=3 {
        kit.hub.send("a", number);
    }
    let mut pieces = kit.stream(&listen("a")).await;
    tokio::task::yield_now().await;
    assert_eq!(kit.hub.taken("a"), 0);
    for number in 1..=3 {
        assert_eq!(pieces.next().await, tick(number));
        tokio::task::yield_now().await;
        assert_eq!(kit.hub.taken("a"), number as usize);
    }
}

#[tokio::test]
async fn a_source_that_always_has_an_event_gives_one_for_each_poll() {
    let mut pieces = Kit::new().stream("subscription { always(say: 4) }").await;
    // More than tokio lets a task have at once.
    for _ in 0..1_000 {
        let Poll::Ready(Some(Ok(frame))) = poll_fn(|cx| Poll::Ready(std::pin::Pin::new(&mut pieces.0).poll_frame(cx))).await else { panic!("there is always another") };
        assert_eq!(frame.into_data().unwrap(), next(r#"{"data":{"always":4}}"#));
    }
}

#[tokio::test]
async fn two_streams_of_one_handler_go_each_its_own_way() {
    let kit = Kit::new();
    let (mut one, mut two) = (kit.stream(&listen("a")).await, kit.stream(&listen("b")).await);
    kit.hub.send("b", 2);
    assert_eq!(two.next().await, tick(2));
    assert!(one.0.frame().now_or_never().is_none());
    drop(two);
    kit.hub.send("a", 1);
    assert_eq!(one.next().await, tick(1));
}
