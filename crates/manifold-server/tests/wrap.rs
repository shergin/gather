//! Layers of tower around the handler of a server.

mod serve_kit;
mod wire_kit;

use std::convert::Infallible;
use std::error::Error;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};

use http::{Request, Response};
use manifold_server::{Peer, Server};
use serve_kit::{COMPLETE, Kit, Pieces, events, listen, post, tick};
use tower_service::Service;
use wire_kit::{ACK, INIT, handshake, heard, one, open_with, serve_with, subscribe, two};

const HELLO: &str = r#"{"data":{"hello":"hello, world"}}"#;

type Later<T, E> = Pin<Box<dyn Future<Output = Result<T, E>> + Send>>;

/// The path and the peer of each request.
type Seen = Arc<Mutex<Vec<(String, Option<Peer>)>>>;

/// A layer that notes the path and the peer of each request, and adds a header to each response.
#[derive(Clone)]
struct Noted<S> {
    inner: S,
    seen: Seen,
}

impl<S, B, R> Service<Request<B>> for Noted<S>
where
    S: Service<Request<B>, Response = Response<R>, Error = Infallible, Future: Send + 'static>,
{
    type Response = Response<R>;
    type Error = Infallible;
    type Future = Later<Response<R>, Infallible>;

    fn poll_ready(&mut self, cx: &mut TaskContext<'_>) -> Poll<Result<(), Infallible>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        self.seen.lock().unwrap().push((request.uri().path().to_owned(), request.extensions().get().copied()));
        let answering = self.inner.call(request);
        Box::pin(async move {
            let mut response = answering.await?;
            response.headers_mut().insert("x-noted", "yes".parse().unwrap());
            Ok(response)
        })
    }
}

/// A layer that fails at `/fail`, and that is never ready once it has failed.
#[derive(Clone)]
struct Fails<S> {
    inner: S,
    failed: Arc<Mutex<bool>>,
}

impl<S, B> Service<Request<B>> for Fails<S>
where
    S: Service<Request<B>, Error = Infallible, Future: Send + 'static>,
{
    type Response = S::Response;
    type Error = Box<dyn Error + Send + Sync>;
    type Future = Later<S::Response, Self::Error>;

    fn poll_ready(&mut self, _cx: &mut TaskContext<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(if *self.failed.lock().unwrap() { Err("it is not ready".into()) } else { Ok(()) })
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        if request.uri().path() == "/fail" {
            return Box::pin(async { Err("it fails".into()) });
        }
        let answering = self.inner.call(request);
        Box::pin(async move { Ok(answering.await?) })
    }
}

fn at(path: &str) -> Request<http_body_util::Full<bytes::Bytes>> {
    let mut request = post("{ hello }");
    *request.uri_mut() = path.parse().unwrap();
    request
}

#[tokio::test]
async fn a_layer_sees_every_request_and_who_it_is_from() {
    let seen = Seen::default();
    let noting = seen.clone();
    let served = serve_with(&Kit::new().handler, |server| server.path("/api").wrap(|inner| Noted { inner, seen: noting })).await;
    let (mut one, two) = (one(served.address).await, two(served.address).await);
    let (here, elsewhere) = (one.ask(at("/api")).await, two.ask(at("/graphql")).await);
    here.is(200, HELLO);
    elsewhere.says(404, "there is nothing at this path");
    assert_eq!((here.header("x-noted"), elsewhere.header("x-noted")), (Some("yes"), Some("yes")));
    assert_eq!(*seen.lock().unwrap(), [("/api".to_owned(), Some(Peer(one.address))), ("/graphql".to_owned(), Some(Peer(two.address)))]);
}

#[tokio::test]
async fn events_and_websockets_go_through_a_layer() {
    let kit = Kit::new();
    let mut served = serve_with(&kit.handler, |server| server.wrap(|inner| Noted { inner, seen: Arc::default() })).await;
    let mut one = one(served.address).await;
    let response = one.send(events(&listen("a"))).await;
    assert_eq!(response.headers()["x-noted"], "yes");
    let mut pieces = Pieces(response.into_body());
    let (mut client, response) = open_with(served.address, handshake()).await;
    assert_eq!((response.status().as_u16(), &response.headers()["x-noted"]), (101, &"yes".parse().unwrap()));
    client.say(INIT).await;
    assert_eq!(client.hear().await, ACK);
    client.say(&subscribe("1", &listen("b"))).await;
    for number in 1..=2 {
        kit.hub.send("a", number);
        kit.hub.send("b", number);
        assert_eq!((pieces.next().await, client.hear().await), (tick(number), heard("1", number)));
    }
    // And the server winds down as it does without one.
    served.stop();
    assert_eq!(pieces.rest().await, [COMPLETE]);
    assert_eq!(client.hear_all(2).await[1], "1001: Going away");
    drop(client);
    served.ended().await;
}

#[tokio::test]
async fn a_layer_that_fails_has_the_connection_closed() {
    let failed = Arc::new(Mutex::new(false));
    let fails = failed.clone();
    let served = serve_with(&Kit::new().handler, |server| server.wrap(|inner| Fails { inner, failed: fails })).await;
    let (mut first, mut second) = (one(served.address).await, one(served.address).await);
    first.ask(at("/graphql")).await.is(200, HELLO);
    first.fail(at("/fail")).await;
    first.closed().await;
    second.ask(at("/graphql")).await.is(200, HELLO);
    *failed.lock().unwrap() = true;
    second.fail(at("/graphql")).await;
    second.closed().await;
    *failed.lock().unwrap() = false;
    one(served.address).await.ask(at("/graphql")).await.is(200, HELLO);
}

#[tokio::test]
async fn what_is_set_before_a_layer_is_put_on_stays() {
    let (handler, short) = (Kit::new().handler, std::time::Duration::from_millis(7));
    let set = |server: Server<_>| server.grace(short).idle(short);
    let (bare, wrapped) = (format!("{:?}", set(Server::new(handler.clone()))), format!("{:?}", set(Server::new(handler)).wrap(|route| route)));
    assert_eq!(bare, wrapped);
    assert!(wrapped.contains("7ms"), "{wrapped}");
}
