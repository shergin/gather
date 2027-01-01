//! A panic ends the request that it happened in, and nothing else.

mod serve_kit;

use http_body::Body as _;
use manifold_server::{Admission, Panic};
use serve_kit::{Door, Kit, Pieces, events, listen, next, post, soon, tick};

const FAILED: &str = "the server failed to answer this request";
const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;

#[tokio::test]
async fn a_resolver_that_panics_is_answered_with_500() {
    let kit = Kit::new();
    kit.ask(post("{ hello panics }")).await.says(500, FAILED);
    assert!(kit.replies().is_empty());
    kit.ask(post("{ hello }")).await.is(200, HELLO);
}

#[tokio::test]
async fn a_context_without_what_a_resolver_reads_is_answered_with_500() {
    let kit = Kit::with(Door::new().admitting(|_| async { Ok(Admission::default()) }), |handler| handler);
    kit.ask(post("{ viewer }")).await.says(500, FAILED);
    kit.ask(post("{ hello }")).await.is(200, HELLO);
}

#[tokio::test]
async fn a_gate_that_panics_is_answered_with_500() {
    let door = Door::new().admitting(|head| {
        let wrong = head.headers.contains_key("x-wrong");
        async move {
            assert!(!wrong, "a gate of the tests panics");
            Ok(Admission::default())
        }
    });
    let kit = Kit::with(door, |handler| handler);
    let mut request = post("{ hello }");
    request.headers_mut().insert("x-wrong", "yes".parse().unwrap());
    kit.ask(request).await.says(500, FAILED);
    kit.ask(post("{ hello }")).await.is(200, HELLO);
}

#[tokio::test]
async fn a_gate_that_panics_at_a_reply_is_answered_with_500() {
    let kit = Kit::with(Door::new().replying(|| panic!("a gate of the tests panics")), |handler| handler);
    kit.ask(post("{ hello }")).await.says(500, FAILED);
}

#[tokio::test]
async fn a_panic_in_the_middle_of_a_stream_breaks_it_off() {
    let kit = Kit::new();
    let mut pieces = kit.stream(r#"subscription { listen(to: "a") { lucky } }"#).await;
    for number in [12, 13, 14] {
        kit.hub.send("a", number);
    }
    assert_eq!(pieces.take().await, Ok(Some(next(r#"{"data":{"listen":{"lucky":12}}}"#))));
    assert_eq!(pieces.take().await, Err(Panic));
    // The source is dropped there and then, and not when the body is.
    assert_eq!((kit.hub.taken("a"), kit.hub.dropped("a")), (2, 1));
    assert!(pieces.0.is_end_stream());
    assert_eq!(pieces.take().await, Ok(None));
    assert_eq!(Panic.to_string(), "the request panicked");

    let mut pieces = kit.stream(&listen("b")).await;
    kit.hub.send("b", 1);
    assert_eq!(pieces.next().await, tick(1));
}

#[tokio::test]
async fn a_gate_that_panics_at_a_reply_breaks_a_stream_off() {
    let kit = Kit::with(Door::new().replying(|| panic!("a gate of the tests panics")), |handler| handler);
    let mut pieces = Pieces::of(soon(kit.handler.handle(events("subscription { count(to: 2) }"))).await);
    assert_eq!(pieces.take().await, Err(Panic));
    assert_eq!(pieces.take().await, Ok(None));
}
