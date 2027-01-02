//! The handler: an endpoint as an HTTP service, a request in and a response out.

use std::borrow::Cow;
use std::convert::Infallible;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use bytes::{Buf, Bytes};
use http::header::{ACCEPT, ACCEPT_ENCODING, ALLOW, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, EXPECT, HeaderName, HeaderValue};
use http::request::Parts;
use http::{HeaderMap, Request, Response, StatusCode, Version};
use hyper::ext::ReasonPhrase;
use manifold_engine::{Budget, Context, Request as EngineRequest, Stop};
use manifold_http::{Answer, Endpoint, EventBody, HttpRequest, HttpResponse};
use tokio::sync::watch;
use tokio::task::unconstrained;
use tokio::time::{Instant, sleep, timeout};

use crate::body::{Body, Outlet, Part, Running};
use crate::gate::Gate;
use crate::hold::{FAREWELL, after, at, contained, until, within, wound_down};
use crate::socket;

/// What one answer may use unless a handler or its gate says otherwise: 64 errors are listed,
/// and the rest are counted in one more that says how many there are. Points, objects and bytes
/// have no bound. A list of which every item fails would otherwise answer with an error for
/// each, and no client reads them all.
///
/// The router of a federated graph does: it gives each error to the object that it is of, and one
/// that only counts others to every object that it asked for. What answers a router lists them
/// all, with [`Budget::UNLIMITED`] or a bound of its own.
pub const BUDGET: Budget = Budget { errors: 64, ..Budget::UNLIMITED };

/// A GraphQL endpoint as an HTTP service: it takes an `http::Request` and gives the
/// `http::Response` that answers it, whole or as a stream of server-sent events, or takes the
/// connection over as a WebSocket.
///
/// It is what a server is made of, and what is mounted in a server that is there already. It
/// is a `tower_service::Service` and a `hyper::service::Service` for a request with any
/// body, so it goes wherever either is taken: into hyper, into a router of axum, under the
/// layers of tower. [`Server`](crate::Server) is the shortest way to have it listen.
///
/// Around the [`Endpoint`], which says what is answered and how, it adds what takes a
/// runtime:
///
/// - It asks the [`Gate`] who sends a request, and runs the request with what the gate gives.
/// - It reads the body, up to a bound. One that is compressed it does not read, and answers with
///   415, unless a layer around it did.
/// - It holds a request to its time. One that takes longer is stopped, and answers with what
///   it has.
/// - It writes a stream of events piece by piece, with a line to keep the connection alive
///   when there was nothing to say for a while, and ends a subscription whose client is gone.
/// - It speaks the frames of a WebSocket, closes one that does not say who it is in time,
///   and stops an operation on it that takes too long.
/// - It contains a panic: a request whose resolver panics is answered with 500, and the
///   server goes on.
///
/// A handler is cheap to clone, and its clones are one handler.
pub struct Handler<G = Context> {
    pub(crate) shared: Arc<Shared<G>>,
}

/// What the clones of a handler share, and what every request of it reads.
pub(crate) struct Shared<G> {
    pub(crate) endpoint: Endpoint,
    pub(crate) gate: G,
    pub(crate) body: usize,
    pub(crate) message: usize,
    pub(crate) operations: usize,
    pub(crate) time: Duration,
    pub(crate) budget: Budget,
    pub(crate) hello: Duration,
    pub(crate) keep_alive: Duration,
    /// Whether the handler was told to wind down.
    pub(crate) down: watch::Sender<bool>,
    /// How many WebSockets are open.
    pub(crate) sockets: watch::Sender<usize>,
}

/// A [`Handler`] while it is put together.
pub struct HandlerBuilder<G = Context> {
    endpoint: Endpoint,
    gate: G,
    body: usize,
    message: usize,
    operations: usize,
    time: Duration,
    budget: Budget,
    hello: Duration,
    keep_alive: Duration,
}

impl Handler {
    /// A handler for `endpoint`. Unless its builder is told otherwise it lets everyone in,
    /// with an empty context.
    pub fn builder(endpoint: Endpoint) -> HandlerBuilder {
        HandlerBuilder {
            endpoint,
            gate: Context::new(),
            body: 1 << 20,
            message: 1 << 20,
            operations: 100,
            time: Duration::from_secs(30),
            budget: BUDGET,
            hello: Duration::from_secs(3),
            keep_alive: Duration::from_secs(15),
        }
    }
}

impl<G: Gate> HandlerBuilder<G> {
    /// Says who is let in, and what their requests run with. A [`Context`] is a gate that
    /// lets everyone in with itself, which is what a handler has unless this says otherwise.
    pub fn gate<H: Gate>(self, gate: H) -> HandlerBuilder<H> {
        let HandlerBuilder { endpoint, gate: _, body, message, operations, time, budget, hello, keep_alive } = self;
        HandlerBuilder { endpoint, gate, body, message, operations, time, budget, hello, keep_alive }
    }

    /// How long the body of a request may be, in bytes. A longer one is answered with 413,
    /// and is not read to its end. Unless this says otherwise, 1 MiB, which is also what a
    /// service takes as the text of a document unless it is told otherwise.
    pub fn body(mut self, bytes: usize) -> Self {
        self.body = bytes;
        self
    }

    /// How long a message of a WebSocket may be, in bytes. A connection that sends a longer
    /// one is closed. Unless this says otherwise, 1 MiB.
    pub fn message(mut self, bytes: usize) -> Self {
        self.message = bytes;
        self
    }

    /// How many operations one WebSocket may run at once. One more is refused, and the
    /// others go on. Unless this says otherwise, 100.
    pub fn operations(mut self, most: usize) -> Self {
        self.operations = most;
        self
    }

    /// How long a request may take, from its head to its answer, unless the gate gives its
    /// caller another time. Unless this says otherwise, 30 seconds.
    ///
    /// The time is for the gate, the body and the operation together. A gate that has not
    /// answered in the handler's time is given up: 503. A body that is not there in time is
    /// not waited for: 408. An operation that is not done in time is stopped, and the request
    /// is answered with what it has by then: the fields that were not resolved are `null`,
    /// with errors that say so.
    ///
    /// A subscription is bounded until it has opened, and not after: it lasts for as long as
    /// its source has events and its client listens. On a WebSocket each operation has this
    /// time from the message that asks for it.
    pub fn time(mut self, time: Duration) -> Self {
        self.time = time;
        self
    }

    /// What the engine may use for one answer, unless the gate gives its caller another
    /// budget: points, objects, bytes, errors. Unless this says otherwise it is [`BUDGET`],
    /// which bounds the errors that are listed and nothing else: what a point is worth, and how
    /// much an honest answer has, is for the schema to say. A budget that is given replaces that
    /// one whole, so one that is to keep the rest of it says so:
    /// `Budget { points: 1_000, ..BUDGET }`.
    pub fn budget(mut self, budget: Budget) -> Self {
        self.budget = budget;
        self
    }

    /// How long a WebSocket may take to say who it is: to send `connection_init`, and for
    /// the gate to take it. One that takes longer is closed. Unless this says otherwise, 3
    /// seconds.
    pub fn hello(mut self, time: Duration) -> Self {
        self.hello = time;
        self
    }

    /// How often something is sent to keep a connection from being taken for dead, and to
    /// find out whether it is: a comment line on a stream of events that had nothing to say
    /// for so long, and a ping frame on a WebSocket. A WebSocket that has sent nothing since
    /// the ping before is taken for gone, and so is one that does not take what it is sent
    /// for so long. A [`Server`](crate::Server) asks the same of a connection of HTTP/2.
    /// Unless this says otherwise, 15 seconds.
    ///
    /// What counts as a sign of a WebSocket's client is a whole message or frame. One message
    /// that takes longer to arrive than two of these is taken for silence, and its connection
    /// for gone.
    pub fn keep_alive(mut self, every: Duration) -> Self {
        self.keep_alive = every;
        self
    }

    pub fn build(self) -> Handler<G> {
        let HandlerBuilder { endpoint, gate, body, message, operations, time, budget, hello, keep_alive } = self;
        let (down, sockets) = (watch::Sender::new(false), watch::Sender::new(0));
        Handler { shared: Arc::new(Shared { endpoint, gate, body, message, operations, time, budget, hello, keep_alive, down, sockets }) }
    }
}

impl<G> Clone for Handler<G> {
    fn clone(&self) -> Self {
        Handler { shared: self.shared.clone() }
    }
}

impl<G: Gate> Handler<G> {
    pub fn endpoint(&self) -> &Endpoint {
        &self.shared.endpoint
    }

    pub fn gate(&self) -> &G {
        &self.shared.gate
    }

    /// Answers one request.
    ///
    /// The response is there when its head can be sent. For a stream of events that is before
    /// the first event: the body goes on for as long as the stream does, and dropping it ends
    /// the stream. A request that asks for a WebSocket is answered with 101, and the
    /// connection is taken over when whatever serves it has sent that: this needs a server
    /// that lets a connection be upgraded, as hyper does over HTTP/1.1.
    ///
    /// The future borrows nothing of the handler. Dropping it drops the request: nothing of it
    /// runs on.
    pub fn handle<B>(&self, request: Request<B>) -> impl Future<Output = Response<Body>> + Send + use<G, B>
    where
        B: http_body::Body + Send + 'static,
        B::Data: Send,
    {
        let shared = self.shared.clone();
        async move {
            if socket::asked(&request) {
                return socket::upgrade(shared, request);
            }
            let outlet = Arc::new(Outlet::default());
            let mut running: Running = Box::pin(contained(run(shared, request, outlet.clone())));
            // Until the request has a whole response, or says that a stream begins.
            let begun = poll_fn(|cx| {
                let ended = running.as_mut().poll(cx);
                match (outlet.take(), ended) {
                    (Some(_), _) => Poll::Ready(None),
                    (None, Poll::Ready(ended)) => Poll::Ready(Some(ended)),
                    (None, Poll::Pending) => Poll::Pending,
                }
            });
            match begun.await {
                Some(Ok(Some(response))) => response,
                None => events(Body::events(running, outlet)),
                // It panicked. (A request ends with a response or after a stream.)
                Some(Ok(None) | Err(_)) => failed(),
            }
        }
    }

    /// Says that the server winds down. What has one answer is not touched, however it was asked
    /// for: it goes on to its answer, in the time that it has. What has no end of its own is let
    /// go: the stream of a subscription's events ends, and a WebSocket is closed with 1001 when
    /// its last query or mutation has its answer.
    ///
    /// A subscription gets no `complete`. That would say that it is over, and its client would
    /// not ask for it again. It is only this server that leaves: a client whose stream or
    /// connection ends under a subscription asks for it again, and is answered by whoever
    /// answers then. If the answer to an event is being made just now, it is sent whole first.
    ///
    /// New requests are answered as before: to stop them from coming is for whatever accepts
    /// connections. A subscription that is asked for from now on is not kept: as a stream of
    /// events it ends at once, and over a WebSocket it is not started.
    pub fn shutdown(&self) {
        self.shared.down.send_replace(true);
    }

    /// Waits until no WebSocket is open. A request and a stream of events are part of a
    /// connection, which whatever serves it knows of and waits for. A WebSocket was taken out
    /// of its connection, and only the handler knows of it.
    pub async fn idle(&self) {
        let mut sockets = self.shared.sockets.subscribe();
        // The count is the handler's, which is here.
        let _ = sockets.wait_for(|open| *open == 0).await;
    }
}

impl<G> std::fmt::Debug for Handler<G> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handler").field("endpoint", &self.shared.endpoint).finish_non_exhaustive()
    }
}

/// The future of [`Handler::handle`], where it has to have a name.
pub(crate) type Answering = Pin<Box<dyn Future<Output = Result<Response<Body>, Infallible>> + Send>>;

impl<G, B> tower_service::Service<Request<B>> for Handler<G>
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
        let answering = self.handle(request);
        Box::pin(async move { Ok(answering.await) })
    }
}

impl<G, B> hyper::service::Service<Request<B>> for Handler<G>
where
    G: Gate,
    B: http_body::Body + Send + 'static,
    B::Data: Send,
{
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Answering;

    fn call(&self, request: Request<B>) -> Answering {
        let answering = self.handle(request);
        Box::pin(async move { Ok(answering.await) })
    }
}

/// One request, from its head to its answer: to a whole response, which this returns, or to
/// the end of a stream of events, whose pieces it leaves in `outlet`.
async fn run<G, B>(shared: Arc<Shared<G>>, request: Request<B>, outlet: Arc<Outlet>) -> Option<Response<Body>>
where
    G: Gate,
    B: http_body::Body + Send,
    B::Data: Send,
{
    let start = Instant::now();
    let (head, body) = request.into_parts();
    let mut body = pin!(body);
    // A panic is contained here and not only around the request, so that the client hears of it
    // also if it sends a body.
    let refusal = match within(after(start, shared.time), contained(async { shared.gate.admit(&head).await })).await {
        Some(Ok(Ok(admission))) => Ok(admission),
        Some(Ok(Err(refusal))) => Err(refusal),
        Some(Err(_)) => Err(failed()),
        None => Err(plain(StatusCode::SERVICE_UNAVAILABLE, "the server could not say in time whether it takes this request")),
    };
    let admission = match refusal {
        Ok(admission) => admission,
        Err(refusal) => {
            pass_over(&head, body, false).await;
            return Some(refusal);
        }
    };
    if is_coded(&head.headers) && !body.is_end_stream() {
        pass_over(&head, body, false).await;
        let mut refusal = plain(StatusCode::UNSUPPORTED_MEDIA_TYPE, "the body of the request is compressed, and this server does not read such a body");
        refusal.headers_mut().insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        return Some(refusal);
    }
    let deadline = after(start, admission.time.unwrap_or(shared.time));
    let body = match within(deadline, collect(body.as_mut(), shared.body)).await {
        Some(Ok(body)) => body,
        Some(Err(Unread::Long { begun })) => {
            pass_over(&head, body, begun).await;
            return Some(plain(StatusCode::PAYLOAD_TOO_LARGE, "the body of the request is longer than this server takes"));
        }
        Some(Err(Unread::Broken)) => return Some(plain(StatusCode::BAD_REQUEST, "the body of the request could not be read to its end")),
        None => return Some(plain(StatusCode::REQUEST_TIMEOUT, "the body of the request did not come in time")),
    };
    let accept = joined(&head.headers, &ACCEPT);
    let http = HttpRequest {
        method: head.method.as_str(),
        query: head.uri.query().unwrap_or(""),
        content_type: head.headers.get(CONTENT_TYPE).and_then(|value| value.to_str().ok()),
        accept: accept.as_deref(),
        body: &body,
    };
    let context = admission.context;
    let stop = Stop::new();
    // Patient and unconstrained: what tokio asks of a request, so that loads that are ready
    // together go out together.
    let mut request = EngineRequest::new(&context).budget(admission.budget.unwrap_or(shared.budget)).stop(&stop).patient();
    request.observer = admission.observer.as_deref();
    match until(deadline, &stop, unconstrained(shared.endpoint.serve(http, request))).await {
        Answer::Whole(response, reply) => {
            if let Some(reply) = &reply {
                shared.gate.replied(&context, reply);
            }
            Some(whole(response))
        }
        Answer::Events(events) => {
            stream(&shared, events, &context, &stop, deadline, &outlet).await;
            None
        }
    }
}

/// Sends a stream of events to its end, a piece at a time: each is asked for when the one
/// before it was taken.
async fn stream<G: Gate>(shared: &Shared<G>, mut events: EventBody<'_>, context: &Context, stop: &Stop, deadline: Option<Instant>, outlet: &Outlet) {
    outlet.leave(Part::Events).await;
    let mut down = shared.down.subscribe();
    let mut winding_down = false;
    // What has one answer has the time of its request. A subscription that has opened goes
    // on for as long as its source and its client do.
    let mut timed = !events.is_stream();
    let mut quiet = pin!(sleep(shared.keep_alive));
    loop {
        tokio::select! {
            biased;
            // What has one answer goes on to it, as it does where it is answered whole.
            () = wound_down(&mut down), if !winding_down => {
                winding_down = true;
                events.wind_down();
            }
            () = at(deadline), if timed => {
                timed = false;
                stop.now();
            }
            piece = unconstrained(events.next()) => {
                let Some((bytes, reply)) = piece else { return };
                if let Some(reply) = &reply {
                    shared.gate.replied(context, reply);
                }
                outlet.leave(Part::Piece(bytes.into())).await;
                quiet.set(sleep(shared.keep_alive));
            }
            () = &mut quiet => {
                outlet.leave(Part::Piece(Bytes::from_static(EventBody::KEEP_ALIVE))).await;
                quiet.set(sleep(shared.keep_alive));
            }
        }
    }
}

/// Why the body of a request was not read.
enum Unread {
    /// It is longer than it may be, which was seen before any of it was read or after.
    Long { begun: bool },
    /// What carries it failed before its end.
    Broken,
}

/// Reads a body to its end, if it is at most `most` bytes long.
async fn collect<B: http_body::Body>(mut body: Pin<&mut B>, most: usize) -> Result<Vec<u8>, Unread> {
    // A body that says how long it is, and is too long, is not read at all.
    if body.size_hint().lower() > most as u64 {
        return Err(Unread::Long { begun: false });
    }
    let mut bytes = Vec::new();
    while let Some(frame) = poll_fn(|cx| body.as_mut().poll_frame(cx)).await {
        let Ok(frame) = frame else { return Err(Unread::Broken) };
        // What is no data is trailers, which say nothing here.
        let Ok(mut data) = frame.into_data() else { continue };
        if data.remaining() > most - bytes.len() {
            return Err(Unread::Long { begun: true });
        }
        while data.has_remaining() {
            let chunk = data.chunk();
            bytes.extend_from_slice(chunk);
            let read = chunk.len();
            data.advance(read);
        }
    }
    Ok(bytes)
}

/// What a request is answered with that something panicked for.
fn failed() -> Response<Body> {
    plain(StatusCode::INTERNAL_SERVER_ERROR, "the server failed to answer this request")
}

/// How much of a body is read that nobody wants, so that its client hears the answer.
const UNWANTED: u64 = 16 << 20;

/// Reads past what is left of a body, for a request that is answered without it. A connection of
/// HTTP/1.1 that is closed with bytes unread is reset, and a client that is still sending may
/// lose the answer with it: it sees a network that failed, and not a 401 or a 413. So the rest is
/// read, and kept nowhere, up to a bound and for a while. `begun` is whether any of the body was
/// read.
pub(crate) async fn pass_over<B: http_body::Body>(head: &Parts, mut body: Pin<&mut B>, begun: bool) {
    // Over HTTP/2 a request ends by itself, without its connection. And a client that asks first
    // whether it is to send the body has sent none of it, until somebody reads.
    if head.version > Version::HTTP_11 || !begun && head.headers.contains_key(EXPECT) {
        return;
    }
    let mut left = UNWANTED;
    // What is longer than that is not read to its end, and then there is nothing gained.
    if body.size_hint().lower() > left {
        return;
    }
    let _ = timeout(FAREWELL, async {
        while let Some(Ok(frame)) = poll_fn(|cx| body.as_mut().poll_frame(cx)).await {
            let read = frame.data_ref().map_or(0, |data| data.remaining() as u64);
            let Some(rest) = left.checked_sub(read) else { break };
            left = rest;
        }
    })
    .await;
}

/// Whether a body is coded, compressed most likely, and not as it is meant. A layer that decodes
/// one takes the header away, so what the header says here nobody has undone.
fn is_coded(headers: &HeaderMap) -> bool {
    let codings = joined(headers, &CONTENT_ENCODING);
    codings.is_some_and(|codings| codings.split(',').map(str::trim).any(|coding| !coding.is_empty() && !coding.eq_ignore_ascii_case("identity")))
}

/// The values of a header that may come in several lines, as the one value that means the
/// same: with commas between. A value that is not text is passed over.
fn joined<'h>(headers: &'h HeaderMap, name: &HeaderName) -> Option<Cow<'h, str>> {
    let mut values = headers.get_all(name).iter().filter_map(|value| value.to_str().ok());
    let first = values.next()?;
    Some(match values.next() {
        None => Cow::Borrowed(first),
        Some(second) => Cow::Owned(values.fold(format!("{first}, {second}"), |all, value| all + ", " + value)),
    })
}

/// What the endpoint answered, as a response of HTTP.
fn whole(answer: HttpResponse) -> Response<Body> {
    let mut response = Response::new(Body::from(answer.body));
    // An endpoint answers with a status that there is.
    *response.status_mut() = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    // The one status that GraphQL over HTTP adds, which nothing here has a name for.
    if answer.status == 294 {
        response.extensions_mut().insert(ReasonPhrase::from_static(b"Partial Success"));
    }
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static(answer.content_type));
    if let Some(allow) = answer.allow {
        response.headers_mut().insert(ALLOW, HeaderValue::from_static(allow));
    }
    response
}

/// The response that is a stream of events. Nothing between here and the client is to keep
/// the events back: not a cache, and not a proxy that collects a response before it passes it
/// on, which nginx is told by a header of its own.
fn events(body: Body) -> Response<Body> {
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(EventBody::CONTENT_TYPE));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(HeaderName::from_static("x-accel-buffering"), HeaderValue::from_static("no"));
    response
}

/// A response in plain text: a status and a sentence. It is what the server says for itself
/// where the endpoint was not asked, and what a [`Gate`] refuses a request with that has no
/// more to say than that. Whatever else the response is to have, a `WWW-Authenticate` with a
/// 401, is put into its headers.
pub fn plain(status: StatusCode, text: impl Into<Body>) -> Response<Body> {
    let mut response = Response::new(text.into());
    *response.status_mut() = status;
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    response
}
