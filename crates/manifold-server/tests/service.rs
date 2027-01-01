//! A handler as a service, of tower and of hyper.

mod serve_kit;

use std::convert::Infallible;
use std::future::{Future, poll_fn};

use bytes::Bytes;
use http::{Request, Response};
use http_body_util::Full;
use manifold_server::Body;
use serve_kit::{COMPLETE, Kit, Pieces, Whole, events, listen, post, tick};

type Asked = Request<Full<Bytes>>;

async fn by_tower<S: tower_service::Service<Asked, Response = Response<Body>, Error = Infallible>>(mut service: S, request: Asked) -> Response<Body> {
    poll_fn(|cx| service.poll_ready(cx)).await.unwrap();
    service.call(request).await.unwrap()
}

/// As hyper serves it, on a task of its own.
async fn by_hyper<S>(service: S, request: Asked) -> Response<Body>
where
    S: hyper::service::Service<Asked, Response = Response<Body>, Error = Infallible, Future: Future + Send + 'static>,
{
    tokio::spawn(service.call(request)).await.unwrap().unwrap()
}

#[tokio::test]
async fn a_service_gives_what_the_handler_gives() {
    let kit = Kit::new();
    for document in ["{ hello }", "{ nothing }", "{ hello panics }", "mutation { add(by: 0) }"] {
        let wanted = kit.ask(post(document)).await;
        assert_eq!(Whole::of(by_tower(kit.handler.clone(), post(document)).await).await, wanted);
        assert_eq!(Whole::of(by_hyper(kit.handler.clone(), post(document)).await).await, wanted);
    }
}

#[tokio::test]
async fn a_service_gives_streams() {
    let kit = Kit::new();
    let mut streams = [Pieces::of(by_tower(kit.handler.clone(), events(&listen("a"))).await), Pieces::of(by_hyper(kit.handler.clone(), events(&listen("a"))).await)];
    for (number, stream) in (1..).zip(&mut streams) {
        kit.hub.send("a", number);
        assert_eq!(stream.next().await, tick(number));
    }
    kit.hub.end("a");
    for mut stream in streams {
        assert_eq!(stream.rest().await, [COMPLETE]);
    }
}
