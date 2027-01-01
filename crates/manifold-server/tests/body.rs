//! The body of a request: how much of it is read, and until when. And the body of a response.

mod serve_kit;

use std::sync::atomic::Ordering::SeqCst;

use bytes::Bytes;
use http_body::Body as _;
use http_body_util::BodyExt;
use manifold_server::Body;
use serve_kit::{Kit, Script, Step, asking, ms, posted};
use tokio::time::Instant;

const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;
const LONG: &str = "the body of the request is longer than this server takes";

#[tokio::test]
async fn a_body_may_be_as_long_as_the_bound_and_no_longer() {
    let body = asking("{ hello }");
    let kit = Kit::built(|handler| handler.body(body.len()));
    kit.ask(posted(body.clone())).await.is(200, HELLO);
    kit.ask(posted(format!("{body} "))).await.says(413, LONG);
}

#[tokio::test]
async fn a_body_that_does_not_say_its_length_is_held_to_the_bound_as_it_comes() {
    let kit = Kit::built(|handler| handler.body(21));
    kit.ask(posted(Script::new([Step::Data(r#"{"query":"#), Step::Data(r#""{ hello }"}"#)]))).await.is(200, HELLO);
    // It is over the bound in its second piece, and nothing behind that is read.
    let body = Script::new([Step::Data(r#"{"query":"#), Step::Data(r#""{ hello }" }"#), Step::Fail]);
    let polled = body.polled();
    kit.ask(posted(body)).await.says(413, LONG);
    assert_eq!(polled.load(SeqCst), 2);
}

#[tokio::test]
async fn a_body_that_says_it_is_too_long_is_not_read_at_all() {
    let kit = Kit::built(|handler| handler.body(21));
    let body = Script::new([Step::Data("{}")]).saying(22);
    let polled = body.polled();
    kit.ask(posted(body)).await.says(413, LONG);
    assert_eq!(polled.load(SeqCst), 0);
}

#[tokio::test]
async fn a_body_may_be_a_mebibyte_unless_the_handler_says_otherwise() {
    let kit = Kit::new();
    let body = |length: usize| asking("{ hello }") + &" ".repeat(length - asking("{ hello }").len());
    kit.ask(posted(body(1 << 20))).await.is(200, HELLO);
    kit.ask(posted(body((1 << 20) + 1))).await.says(413, LONG);
}

#[tokio::test]
async fn a_body_comes_in_as_many_pieces_as_it_likes() {
    let text: &'static str = asking("{ hello }").leak();
    let pieces = (0..text.len()).flat_map(|at| [Step::Data(&text[at..=at]), Step::Data("")]);
    Kit::new().ask(posted(Script::new(pieces))).await.is(200, HELLO);
}

#[tokio::test]
async fn a_piece_that_is_not_in_one_part_is_read_whole() {
    use bytes::Buf;
    let parts = Bytes::from_static(br#"{"query":"#).chain(Bytes::from_static(br#""{ hello }"}"#));
    let body = http_body_util::Full::new(parts);
    Kit::built(|handler| handler.body(21)).ask(posted(body)).await.is(200, HELLO);
}

#[tokio::test]
async fn trailers_are_passed_over() {
    let text: &'static str = asking("{ hello }").leak();
    Kit::new().ask(posted(Script::new([Step::Data(text), Step::Trailers]))).await.is(200, HELLO);
}

#[tokio::test]
async fn a_body_that_breaks_off_is_refused() {
    let text: &'static str = asking("{ hello }").leak();
    let kit = Kit::new();
    kit.ask(posted(Script::new([Step::Data(text), Step::Fail]))).await.says(400, "the body of the request could not be read to its end");
    assert!(kit.replies().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_body_that_does_not_end_is_not_waited_for() {
    let text: &'static str = asking("{ hello }").leak();
    let kit = Kit::built(|handler| handler.time(ms(400)));
    let start = Instant::now();
    kit.ask(posted(Script::new([Step::Data(text), Step::Never]))).await.says(408, "the body of the request did not come in time");
    assert_eq!(start.elapsed(), ms(400));
}

#[tokio::test(start_paused = true)]
async fn a_body_that_comes_a_little_at_a_time_has_one_time_for_all_of_it() {
    let kit = Kit::built(|handler| handler.time(ms(400)));
    let start = Instant::now();
    let drip = (0..10).flat_map(|_| [Step::Wait(ms(100)), Step::Data(" ")]);
    assert_eq!(kit.ask(posted(Script::new(drip))).await.status, 408);
    assert_eq!(start.elapsed(), ms(400));
}

#[tokio::test]
async fn a_whole_body_is_one_piece_that_says_its_length() {
    for body in [Body::from("four"), Body::from("four".to_owned()), Body::from(b"four".to_vec()), Body::from(Bytes::from_static(b"four"))] {
        let mut body = body;
        assert_eq!((body.size_hint().exact(), body.is_end_stream()), (Some(4), false));
        assert_eq!(body.frame().await.unwrap().unwrap().into_data().unwrap(), "four");
        assert_eq!((body.size_hint().exact(), body.is_end_stream()), (Some(0), true));
        assert!(body.frame().await.is_none());
    }
    for mut body in [Body::empty(), Body::default(), Body::from("")] {
        assert_eq!((body.size_hint().exact(), body.is_end_stream()), (Some(0), true));
        assert!(body.frame().await.is_none());
    }
}
