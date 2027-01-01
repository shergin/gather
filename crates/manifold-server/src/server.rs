//! The server: a listener around a handler.

use std::convert::Infallible;
use std::error::Error;
use std::future::{Future, poll_fn};
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use http::{Request, Response, StatusCode};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::server::graceful::GracefulShutdown;
use manifold_engine::Context;
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{sleep, timeout};
use tower_service::Service;

use crate::body::Body;
use crate::gate::Gate;
use crate::handler::{Answering, Handler, pass_over, plain};

/// A GraphQL server: a [`Handler`] that listens. It speaks HTTP/1.1 and HTTP/2 on the
/// connections of a `TcpListener`, answers at one path, and winds down when it is told to.
///
/// ```no_run
/// use manifold_server::{Endpoint, Handler, Server};
/// # async fn serve(endpoint: Endpoint) -> std::io::Result<()> {
/// let handler = Handler::builder(endpoint).build();
/// let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
/// // Until the process is told to end.
/// let shutdown = async { tokio::signal::ctrl_c().await.expect("the process can be told to end") };
/// Server::new(handler).serve(listener, shutdown).await;
/// # Ok(())
/// # }
/// ```
///
/// It is the least that serves a handler, and has nothing of its own that is not about that:
/// no TLS, no CORS, no compression, no log. It listens in the clear, behind whatever ends
/// TLS. What a request passes through on its way to the handler and back is for layers of
/// tower, which are put around the handler with [`wrap`](Server::wrap). A server that is more
/// than one endpoint is one that mounts the handler itself: in a router of axum, in hyper.
pub struct Server<G = Context, S = Route<G>> {
    handler: Handler<G>,
    service: S,
    grace: Duration,
    idle: Duration,
    connections: Option<usize>,
}

/// The place that a connection has among those that a server takes at once. Each request of
/// the connection carries it along, so that a WebSocket, which is taken out of its
/// connection, keeps it for as long as it is open.
#[derive(Clone)]
struct Place {
    _permit: Arc<OwnedSemaphorePermit>,
}

/// Who a connection is from: the address that a [`Server`] accepted it from. A server leaves
/// it in the extensions of every request of the connection, where a [`Gate`] finds it
/// (`head.extensions.get::<Peer>()`), to bound what one address may ask or to say in a log
/// where a request came from. Behind a proxy it is the proxy's, and who the client is, is in
/// whatever header the proxy says it in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Peer(pub SocketAddr);

/// A handler at its path: what a [`Server`] serves before anything is put around it. A
/// request for the path is the handler's, and a request for any other is answered with 404.
/// It is a `tower_service::Service`, and is what [`Server::wrap`] hands over to be wrapped.
pub struct Route<G = Context> {
    handler: Handler<G>,
    path: Arc<str>,
}

impl<G> Clone for Route<G> {
    fn clone(&self) -> Self {
        Route { handler: self.handler.clone(), path: self.path.clone() }
    }
}

impl<G, B> Service<Request<B>> for Route<G>
where
    G: Gate,
    B: http_body::Body + Send + 'static,
    B::Data: Send,
{
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Answering;

    fn poll_ready(&mut self, _cx: &mut TaskContext<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request<B>) -> Answering {
        if request.uri().path() == &*self.path {
            return Service::call(&mut self.handler, request);
        }
        Box::pin(async move {
            let (head, body) = request.into_parts();
            pass_over(&head, pin!(body), false).await;
            Ok(plain(StatusCode::NOT_FOUND, "there is nothing at this path"))
        })
    }
}

impl<G> std::fmt::Debug for Route<G> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Route").field("path", &self.path).finish_non_exhaustive()
    }
}

impl<G: Gate> Server<G> {
    /// A server for `handler`, at the path `/graphql`.
    pub fn new(handler: Handler<G>) -> Self {
        // A request that came just before the server is to leave has its whole time, and its
        // answer is still to be sent then.
        let grace = handler.shared.time.saturating_add(Duration::from_secs(1));
        let service = Route { handler: handler.clone(), path: "/graphql".into() };
        Server { handler, service, grace, idle: Duration::from_secs(30), connections: None }
    }

    /// The path that the handler answers at. A request for any other is answered with 404.
    /// Unless this says otherwise, `/graphql`.
    pub fn path(mut self, path: &str) -> Self {
        self.service.path = path.into();
        self
    }

    /// Puts layers around what the server serves: `wrap` is handed the handler at its path,
    /// as a service of tower, and returns the service that the server is to call in its
    /// place. This is how a server gets what is about HTTP and not about GraphQL: CORS,
    /// compression, a log of requests, a bound on how many are in flight.
    ///
    /// ```ignore
    /// use tower::Layer;
    /// use tower_http::cors::CorsLayer;
    ///
    /// let server = Server::new(handler).wrap(|route| CorsLayer::permissive().layer(route));
    /// ```
    ///
    /// Every request of the server goes through the layers, also one for another path. A
    /// WebSocket goes through them as the request that it starts as, and a layer has to let
    /// a response with status 101 pass as it is.
    pub fn wrap<S>(self, wrap: impl FnOnce(Route<G>) -> S) -> Server<G, S> {
        let Server { handler, service, grace, idle, connections } = self;
        Server { handler, service: wrap(service), grace, idle, connections }
    }
}

impl<G: Gate, S> Server<G, S> {
    /// How long the server waits, when it winds down, for what still runs. Unless this says
    /// otherwise, the time that the handler gives a request
    /// ([`HandlerBuilder::time`](crate::HandlerBuilder::time)) and a second more: as long as
    /// the longest of them takes to its answer, and for that to be sent. A gate that gives
    /// a caller more time than the handler has gives it more than this waits for.
    pub fn grace(mut self, time: Duration) -> Self {
        self.grace = time;
        self
    }

    /// How long a connection may take to send the head of a request. It is also how long a
    /// connection of HTTP/1.1 that is kept for another request may wait for one: after that
    /// it is closed. Unless this says otherwise, 30 seconds. A day or more is no bound at all.
    pub fn idle(mut self, time: Duration) -> Self {
        self.idle = time;
        self
    }

    /// How many connections may be open at once, WebSockets among them. One more is not
    /// accepted until another has ended: it waits with the system, in the queue of the
    /// listener. Unless this is said, as many as come, and as the process has room for.
    ///
    /// # Panics
    ///
    /// If `most` is 0: such a server would answer nobody.
    #[track_caller]
    pub fn connections(mut self, most: usize) -> Self {
        assert!(most > 0, "a server with no connections answers nobody");
        self.connections = Some(most.min(Semaphore::MAX_PERMITS));
        self
    }

    /// Serves the connections that `listener` accepts, until `shutdown` completes. Then it
    /// winds down: it accepts no more, lets the requests that run go on to their answers, lets
    /// the subscriptions go ([`Handler::shutdown`]), and returns when every connection has
    /// ended, or when the time that [`grace`](Server::grace) gives them is over. What still
    /// runs then ends when the runtime does.
    ///
    /// A connection is a task of the runtime that this is awaited on.
    pub async fn serve<B>(self, listener: TcpListener, shutdown: impl Future<Output = ()>)
    where
        S: Service<Request<Incoming>, Response = Response<B>> + Clone + Send + 'static,
        S::Future: Send + 'static,
        S::Error: Into<Box<dyn Error + Send + Sync>>,
        B: http_body::Body + Send + 'static,
        B::Data: Send,
        B::Error: Into<Box<dyn Error + Send + Sync>>,
    {
        let Server { handler, service, grace, idle, connections: most } = self;
        let places = most.map(|most| Arc::new(Semaphore::new(most)));
        let mut connections = Builder::new(TokioExecutor::new());
        // A time that is no time to wait for bounds nothing: what keeps a clock cannot add it
        // to one.
        let waited = |time: Duration| Some(time).filter(|time| *time < Duration::from_secs(24 * 60 * 60));
        connections.http1().timer(TokioTimer::new()).header_read_timeout(waited(idle));
        // A connection of HTTP/2 is asked whether it is still there as often as the handler
        // keeps its streams alive, and dropped if it does not say so in that time again.
        let beat = waited(handler.shared.keep_alive);
        connections.http2().timer(TokioTimer::new()).keep_alive_interval(beat).keep_alive_timeout(beat.unwrap_or(Duration::from_secs(20)));
        // The bodies of a connection share its window. One that is not read yet, for a gate that
        // takes its time, fills its own and leaves room for the others.
        connections.http2().initial_stream_window_size(256 << 10).initial_connection_window_size(4 << 20);
        let graceful = GracefulShutdown::new();
        let mut shutdown = pin!(shutdown);
        loop {
            // First a place, and then a connection to have it.
            let accepted = tokio::select! {
                biased;
                () = &mut shutdown => break,
                accepted = async {
                    let place = match &places {
                        Some(places) => places.clone().acquire_owned().await.ok(),
                        None => None,
                    };
                    (listener.accept().await, place.map(|permit| Place { _permit: Arc::new(permit) }))
                } => accepted,
            };
            let (accepted, place) = accepted;
            let Ok((stream, peer)) = accepted else {
                // The process has no room for another connection now, and may have in a while.
                sleep(Duration::from_millis(50)).await;
                continue;
            };
            // Answers are written whole, and are not to wait for more to go with them.
            let _ = stream.set_nodelay(true);
            let service = service.clone();
            let answer = service_fn(move |mut request: Request<Incoming>| {
                request.extensions_mut().insert(Peer(peer));
                if let Some(place) = &place {
                    request.extensions_mut().insert(place.clone());
                }
                // A service of tower is asked whether it is ready, and then called once.
                let mut service = service.clone();
                async move {
                    poll_fn(|cx| service.poll_ready(cx)).await?;
                    service.call(request).await
                }
            });
            let connection = graceful.watch(connections.serve_connection_with_upgrades(TokioIo::new(stream), answer).into_owned());
            tokio::spawn(async move {
                // A connection that broke is one that is over.
                let _ = connection.await;
            });
        }
        drop(listener);
        handler.shutdown();
        let _ = timeout(grace, async {
            graceful.shutdown().await;
            handler.idle().await;
        })
        .await;
    }
}

impl<G, S> std::fmt::Debug for Server<G, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server").field("grace", &self.grace).field("idle", &self.idle).field("connections", &self.connections).finish_non_exhaustive()
    }
}
