//! A request whose body is coded, compressed most likely, as its `Content-Encoding` says. The handler
//! reads none that is, and says so with a 415. A layer that decodes one takes the header away. How
//! much of such a body is read past is in `unread.rs`, with the other answers that do without a body.

mod serve_kit;
mod wire_kit;

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use manifold_server::{Body, plain};
use serve_kit::{Door, Kit, Script, Step, asking, events, post, posted};
use tower_service::Service;
use wire_kit::{one, serve, serve_with, two};

const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;
const CODED: &str = "the body of the request is compressed, and this server does not read such a body";
const LONG: &str = "the body of the request is longer than this server takes";

/// The request with these lines of `Content-Encoding`.
fn coded<B>(lines: &[&str], mut request: Request<B>) -> Request<B> {
    for line in lines {
        request.headers_mut().append("content-encoding", line.parse().unwrap());
    }
    request
}

// ---- What is refused, and what is not ---------------------------------------------------

/// Whatever the coding is, and wherever it stands among those that change nothing. What the body has
/// is not looked at: here it is not compressed at all.
#[tokio::test]
async fn a_body_that_is_coded_is_answered_with_415() {
    let kit = Kit::new();
    for lines in [&["gzip"][..], &["GZIP"], &["zstd"], &["of-my-own"], &["br, identity"], &["identity,gzip"], &[" , gzip"], &["identity", "gzip"], &["gzip", "identity"], &["", "br"]] {
        for request in [post("{ hello }"), post("mutation { add(by: 1) }"), events("{ hello }")] {
            let answer = kit.ask(coded(lines, request)).await;
            answer.says(415, CODED);
            assert_eq!((answer.header("accept-encoding"), answer.headers.len()), (Some("identity"), 2), "{lines:?}");
        }
    }
    // Nothing ran.
    assert!(kit.replies().is_empty());
    kit.ask(post("mutation { add(by: 1) }")).await.is(200, r#"{"data":{"add":1}}"#);
}

/// `identity` is the word for a body as it is, and a header without a word says nothing.
#[tokio::test]
async fn a_body_that_is_as_it_is_meant_is_read() {
    let kit = Kit::new();
    for lines in [&["identity"][..], &["Identity"], &[""], &[" "], &[","], &["identity, identity"], &["identity", "", "IDENTITY"]] {
        kit.ask(coded(lines, post("{ hello }"))).await.is(200, HELLO);
    }
    assert_eq!(kit.replies().len(), 7);
}

/// Where there is no body there is nothing that could be compressed, and the header is passed over: the
/// answer is the one that there is without it.
#[tokio::test]
async fn a_request_without_a_body_is_answered_as_ever() {
    let served = serve(&Kit::new().handler).await;
    let (mut one, two) = (one(served.address).await, two(served.address).await);
    let get = || Request::get("/graphql?query=%7B%20hello%20%7D").body(Full::<Bytes>::default()).unwrap();
    let empty = || posted(Full::<Bytes>::default());
    let bare = || Request::delete("/graphql").body(Full::<Bytes>::default()).unwrap();
    for (request, status) in [(get as fn() -> _, 200), (empty, 400), (bare, 405)] {
        let as_ever = Kit::new().ask(request()).await;
        assert_eq!(as_ever.status, status);
        for lines in [&["gzip"][..], &["br", "gzip"]] {
            let mut over_one = one.ask(coded(lines, request())).await;
            let mut over_two = two.ask(coded(lines, request())).await;
            for answer in [&mut over_one, &mut over_two] {
                // What the connection adds.
                answer.headers.remove("date");
                answer.headers.remove("content-length");
                assert_eq!(*answer, as_ever, "{status} {lines:?}");
            }
        }
    }
}

// ---- The gate ---------------------------------------------------------------------------

/// Who is not let in hears that, and not what is wrong with the body.
#[tokio::test]
async fn the_gate_is_asked_before_the_coding_is_looked_at() {
    let door = Door::new().admitting(|head| {
        let stranger = !head.headers.contains_key("authorization");
        // The gate sees the header, as it sees all of them.
        assert_eq!(head.headers["content-encoding"], "gzip");
        async move { if stranger { Err(plain(StatusCode::UNAUTHORIZED, "say who you are")) } else { Ok(serve_kit::viewer("Ada")) } }
    });
    let kit = Kit::with(door, |handler| handler);
    let request = || coded(&["gzip"], post("{ hello }"));
    let refused = kit.ask(request()).await;
    refused.says(401, "say who you are");
    assert_eq!(refused.header("accept-encoding"), None);
    kit.ask(serve_kit::by("Ada", request())).await.says(415, CODED);
}

/// The coding is looked at before the length: what a body is that nobody can read does not matter.
#[tokio::test]
async fn a_body_that_is_coded_and_too_long_is_coded() {
    let kit = Kit::built(|handler| handler.body(2));
    kit.ask(coded(&["gzip"], post("{ hello }"))).await.says(415, CODED);
    kit.ask(coded(&["gzip"], posted(Script::new([Step::Data("{}")]).saying(1 << 30)))).await.says(415, CODED);
    kit.ask(coded(&["identity"], post("{ hello }"))).await.says(413, LONG);
}

// ---- A layer that decodes ---------------------------------------------------------------

/// A layer that reads the coding `repeated`: a number, and a text that is the body so many times over.
/// As a layer for `gzip` does, it takes the header away, and leaves one that it does not know.
#[derive(Clone)]
struct Repeats<S>(S);

/// `text`, which is to come out `times` times.
fn repeated(times: usize, text: &str) -> Request<Full<Bytes>> {
    coded(&["repeated"], posted(format!("{times} {text}").into()))
}

impl<S, B> Service<Request<B>> for Repeats<S>
where
    S: Service<Request<Full<Bytes>>, Response = Response<Body>, Error = Infallible, Future: Send> + Clone + Send + 'static,
    B: http_body::Body<Data: Send, Error: std::fmt::Debug> + Send + 'static,
{
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response<Body>, Infallible>> + Send>>;

    fn poll_ready(&mut self, cx: &mut TaskContext<'_>) -> Poll<Result<(), Infallible>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        let mut inner = self.0.clone();
        Box::pin(async move {
            let (mut head, body) = request.into_parts();
            let mut body = body.collect().await.unwrap().to_bytes();
            if head.headers.get("content-encoding").is_some_and(|coding| coding == "repeated") {
                head.headers.remove("content-encoding");
                let text = String::from_utf8(body.to_vec()).unwrap();
                let (times, text) = text.split_once(' ').unwrap();
                body = text.repeat(times.parse().unwrap()).into();
            }
            inner.call(Request::from_parts(head, body.into())).await
        })
    }
}

#[tokio::test]
async fn a_body_that_a_layer_has_decoded_is_read() {
    let kit = Kit::new();
    let served = serve_with(&kit.handler, |server| server.wrap(Repeats)).await;
    let (mut one, two) = (one(served.address).await, two(served.address).await);
    let body = asking("{ hello }");
    one.ask(repeated(1, &body)).await.is(200, HELLO);
    two.ask(repeated(1, &body)).await.is(200, HELLO);
    one.ask(post("{ hello }")).await.is(200, HELLO);
    // One that it does not read stays as it is, and is refused behind it.
    one.ask(coded(&["gzip"], post("{ hello }"))).await.says(415, CODED);
    two.ask(coded(&["gzip"], post("{ hello }"))).await.says(415, CODED);
    assert_eq!(kit.replies().len(), 3);
}

/// The bound on a body is for what the handler is given: a few bytes that come out as many are many.
#[tokio::test]
async fn the_bound_on_a_body_counts_what_was_decoded() {
    let kit = Kit::built(|handler| handler.body(1_000));
    let served = serve_with(&kit.handler, |server| server.wrap(Repeats)).await;
    let mut one = one(served.address).await;
    // So many blanks are read to their end, and there is no request in them.
    one.ask(repeated(1_000, " ")).await.is(400, r#"{"errors":[{"message":"the body of the request is not JSON: a value is expected, at line 1, column 1001"}]}"#);
    one.ask(repeated(1_001, " ")).await.says(413, LONG);
}
