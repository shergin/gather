//! The time of a request with one answer. What is done by then is answered with.

mod serve_kit;

use manifold_server::Handler;
use serve_kit::{Door, Kit, Script, Step, Whole, asking, endpoint, ms, post, posted, soon, stopped, viewer};
use std::time::Duration;
use tokio::time::{Instant, sleep};

#[tokio::test(start_paused = true)]
async fn a_request_that_takes_too_long_is_answered_with_what_it_has() {
    let kit = Kit::built(|handler| handler.time(ms(900)));
    let start = Instant::now();
    let answer = kit.ask(post(r#"{ hello slow(millis: 200) wait(on: "never") }"#)).await;
    answer.is(294, &format!(r#"{{"errors":[{}],"data":{{"hello":"hello, world","slow":200,"wait":null}}}}"#, stopped(27, "wait")));
    assert_eq!(start.elapsed(), ms(900));
    // What it waited for was dropped, and the gate was told of the answer as of any.
    assert_eq!((kit.hub.opened("never"), kit.hub.dropped("never")), (1, 1));
    assert_eq!(kit.replies(), [format!("nobody: {}", answer.body)]);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_is_done_in_time_is_not_touched() {
    let kit = Kit::built(|handler| handler.time(ms(900)));
    let start = Instant::now();
    kit.ask(post("{ slow(millis: 899) }")).await.is(200, r#"{"data":{"slow":899}}"#);
    assert_eq!(start.elapsed(), ms(899));
}

#[tokio::test(start_paused = true)]
async fn a_request_has_half_a_minute_unless_the_handler_says_otherwise() {
    let (endpoint, _hub) = endpoint();
    let handler = Handler::builder(endpoint).build();
    let start = Instant::now();
    assert_eq!(Whole::of(soon(handler.handle(post(r#"{ wait(on: "never") }"#))).await).await.status, 294);
    assert_eq!(start.elapsed(), ms(30_000));
}

#[tokio::test(start_paused = true)]
async fn the_time_counts_from_the_head() {
    let door = Door::new().admitting(|_| async {
        sleep(ms(300)).await;
        Ok(viewer("Ada"))
    });
    let kit = Kit::with(door, |handler| handler.time(ms(1_000)));
    let body = |millis: u64| {
        let text: &'static str = asking(&format!("{{ slow(millis: {millis}) }}")).leak();
        posted(Script::new([Step::Wait(ms(300)), Step::Data(text)]))
    };
    // The gate and the body have had 600 of the 1000.
    let start = Instant::now();
    kit.ask(body(399)).await.is(200, r#"{"data":{"slow":399}}"#);
    assert_eq!(start.elapsed(), ms(999));
    let start = Instant::now();
    assert_eq!(kit.ask(body(401)).await.status, 294);
    assert_eq!(start.elapsed(), ms(1_000));
}

#[tokio::test(start_paused = true)]
async fn a_time_without_an_end_is_none() {
    let kit = Kit::built(|handler| handler.time(Duration::MAX));
    Whole::of(kit.handler.handle(post("{ slow(millis: 2000000000) }")).await).await.is(200, r#"{"data":{"slow":2000000000}}"#);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_is_dropped_does_not_run_on() {
    let kit = Kit::new();
    let mut answering = Box::pin(kit.handler.handle(post(r#"{ wait(on: "a") }"#)));
    assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(answering.as_mut().poll(cx))).await.is_pending());
    assert_eq!((kit.hub.opened("a"), kit.hub.dropped("a")), (1, 0));
    drop(answering);
    assert_eq!(kit.hub.dropped("a"), 1);
}
