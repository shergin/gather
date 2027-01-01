//! What the tests of this crate share: a schema whose fields wait, panic and read the context, a
//! gate that records what it is told, and requests and bodies that are in memory.

#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::Duration;

use bytes::Bytes;
use http::request::Parts;
use http::{HeaderMap, Request, Response};
use http_body::{Frame, SizeHint};
use http_body_util::{BodyExt, Full};
use manifold::{Context, EventStream, Failure, Loaded, Loader, Lookup, Object, Reply, Resource, Schema, Value, resolvers};
use manifold_server::{Admission, Body, Close, Endpoint, Gate, Handler, HandlerBuilder, Panic};
use tokio::sync::Notify;
use tokio::time::{Sleep, sleep, timeout};

/// How long a test waits for what is to come, before it fails.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// The media type of the specification, as a response says it.
pub const RESPONSE: &str = "application/graphql-response+json; charset=utf-8";
pub const TEXT: &str = "text/plain; charset=utf-8";
pub const COMPLETE: &str = "event: complete\ndata: \n\n";
pub const KEEP_ALIVE: &str = ":\n\n";

/// Awaits what is to come, and fails if it does not.
pub async fn soon<F: Future>(future: F) -> F::Output {
    timeout(PATIENCE, future).await.expect("what the test waits for did not come")
}

pub const fn ms(time: u64) -> Duration {
    Duration::from_millis(time)
}

// ---- Channels ---------------------------------------------------------------------------

/// Channels of numbers, each with a name, that operations listen to and a test sends to.
#[derive(Clone, Default)]
pub struct Hub(Arc<Inner>);

#[derive(Default)]
struct Inner {
    channels: Mutex<BTreeMap<String, Channel>>,
    changed: Notify,
}

#[derive(Default)]
pub struct Channel {
    numbers: VecDeque<i32>,
    ended: bool,
    wakers: Vec<Waker>,
    /// How many times somebody began to listen, and how many times one that did was dropped.
    pub opened: usize,
    pub dropped: usize,
    /// How many numbers were taken.
    pub taken: usize,
}

impl Hub {
    fn with<T>(&self, name: &str, look: impl FnOnce(&mut Channel) -> T) -> T {
        look(self.0.channels.lock().unwrap().entry(name.to_owned()).or_default())
    }

    fn change(&self, name: &str, change: impl FnOnce(&mut Channel)) {
        let wakers = self.with(name, |channel| {
            change(channel);
            std::mem::take(&mut channel.wakers)
        });
        // Outside the lock.
        wakers.into_iter().for_each(Waker::wake);
        self.0.changed.notify_waiters();
    }

    pub fn send(&self, name: &str, number: i32) {
        self.change(name, |channel| channel.numbers.push_back(number));
    }

    /// There is nothing more to come, after what was sent.
    pub fn end(&self, name: &str) {
        self.change(name, |channel| channel.ended = true);
    }

    pub fn opened(&self, name: &str) -> usize {
        self.with(name, |channel| channel.opened)
    }

    pub fn dropped(&self, name: &str) -> usize {
        self.with(name, |channel| channel.dropped)
    }

    pub fn taken(&self, name: &str) -> usize {
        self.with(name, |channel| channel.taken)
    }

    /// Waits until a channel is what a test waits for.
    pub async fn until(&self, name: &str, is: impl Fn(&Channel) -> bool) {
        let waiting = async {
            loop {
                let mut changed = std::pin::pin!(self.0.changed.notified());
                changed.as_mut().enable();
                if self.with(name, |channel| is(channel)) {
                    return;
                }
                changed.await;
            }
        };
        soon(waiting).await;
    }

    /// Waits for the next number of a channel, as an operation that listens to it does.
    pub async fn number(&self, name: &str) -> Option<i32> {
        self.listen(name.to_owned()).next().await
    }

    fn listen(&self, name: String) -> Listener {
        self.change(&name, |channel| channel.opened += 1);
        Listener { hub: self.clone(), name }
    }
}

/// Takes the numbers of a channel.
struct Listener {
    hub: Hub,
    name: String,
}

impl Listener {
    fn poll(&mut self, cx: &mut TaskContext<'_>) -> Poll<Option<i32>> {
        let polled = self.hub.with(&self.name, |channel| match channel.numbers.pop_front() {
            Some(number) => {
                channel.taken += 1;
                Poll::Ready(Some(number))
            }
            None if channel.ended => Poll::Ready(None),
            None => {
                channel.wakers.push(cx.waker().clone());
                Poll::Pending
            }
        });
        if polled.is_ready() {
            self.hub.0.changed.notify_waiters();
        }
        polled
    }

    async fn next(&mut self) -> Option<i32> {
        poll_fn(|cx| self.poll(cx)).await
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.hub.change(&self.name, |channel| channel.dropped += 1);
    }
}

// ---- The service ------------------------------------------------------------------------

/// Who a request is of, a context value.
pub struct Viewer(pub String);

impl Resource for Viewer {}

/// Loads the square of a number, and records the keys of each call.
#[derive(Clone, Default)]
pub struct Squares(pub Arc<Mutex<Vec<Vec<i32>>>>);

impl Loader for Squares {
    type Key = i32;
    type Value = i32;

    async fn load<'a>(&'a self, keys: &'a [i32]) -> Vec<Loaded<i32>> {
        self.0.lock().unwrap().push(keys.to_vec());
        keys.iter().map(|key| Loaded::Found(key * key)).collect()
    }
}

#[derive(Object)]
struct Query {
    #[graphql(skip)]
    hub: Hub,
}

#[resolvers]
impl Query {
    fn hello(&self, #[graphql(default = "world")] name: String) -> String {
        format!("hello, {name}")
    }

    fn viewer(&self, viewer: &Viewer) -> String {
        viewer.0.clone()
    }

    /// The next number of a channel, or null where the channel ends. Nobody sends to most.
    async fn wait(&self, on: String) -> Option<i32> {
        self.hub.listen(on).next().await
    }

    /// The milliseconds it took.
    async fn slow(&self, millis: i32) -> Option<i32> {
        sleep(ms(millis as u64)).await;
        Some(millis)
    }

    fn fail(&self, with: String) -> Result<Option<String>, String> {
        Err(with)
    }

    /// The square of the next number of a channel, which is loaded.
    async fn square(&self, on: String, squares: Lookup<'_, Squares>) -> Result<Option<i32>, Failure> {
        let Some(number) = self.hub.listen(on).next().await else { return Ok(None) };
        Ok(squares.get(number).await?.copied())
    }

    /// The square of a number, after a channel has ended and something of tokio's that is ready.
    async fn squared(&self, of: i32, after: String, squares: Lookup<'_, Squares>) -> Result<Option<i32>, Failure> {
        self.hub.listen(after).next().await;
        tokio::task::consume_budget().await;
        Ok(squares.get(of).await?.copied())
    }

    /// Panics, as soon as it is asked or when a channel has a number.
    async fn panics(&self, after: Option<String>) -> Option<i32> {
        if let Some(name) = after {
            self.hub.listen(name).next().await;
        }
        panic!("a resolver of the tests panics")
    }

    fn items(&self, count: i32) -> Vec<Item> {
        items(count)
    }
}

/// One of a list, whose field fails.
#[derive(Object)]
struct Item {
    number: i32,
}

#[resolvers]
impl Item {
    fn fail(&self) -> Result<Option<i32>, String> {
        Err(format!("failure {}", self.number))
    }
}

fn items(count: i32) -> Vec<Item> {
    (1..=count).map(|number| Item { number }).collect()
}

#[derive(Object)]
struct Mutation {
    #[graphql(skip)]
    sum: Arc<AtomicI32>,
}

#[resolvers]
impl Mutation {
    async fn add(&self, by: i32) -> i32 {
        self.sum.fetch_add(by, SeqCst) + by
    }
}

/// One event of a channel.
#[derive(Object)]
struct Tick {
    number: i32,
    #[graphql(skip)]
    hub: Hub,
}

#[resolvers]
impl Tick {
    fn viewer(&self, viewer: &Viewer) -> String {
        viewer.0.clone()
    }

    /// The number, which is not to be 13, as soon as it is asked for or when a channel has one.
    async fn lucky(&self, after: Option<String>) -> i32 {
        if let Some(name) = after {
            self.hub.listen(name).next().await;
        }
        assert_ne!(self.number, 13, "a resolver of the tests panics");
        self.number
    }

    fn items(&self, count: i32) -> Vec<Item> {
        items(count)
    }

    /// The next number of another channel, which the answer to this event waits for.
    async fn held(&self, by: String) -> Option<i32> {
        self.hub.listen(by).next().await
    }
}

#[derive(Object)]
struct Subscription {
    #[graphql(skip)]
    hub: Hub,
}

#[resolvers]
impl Subscription {
    /// The numbers from 1 to `to`, which are there already.
    fn count(&self, to: i32) -> EventStream<i32> {
        EventStream::of(1..=to)
    }

    /// The same number without an end: there is always another.
    fn always(&self, say: i32) -> EventStream<i32> {
        EventStream::of(std::iter::repeat(say))
    }

    /// The numbers of a channel.
    fn listen(&self, to: String) -> EventStream<Tick> {
        let (mut listener, hub) = (self.hub.listen(to), self.hub.clone());
        EventStream::poll_fn(move |cx| listener.poll(cx).map(|number| number.map(|number| Tick { number, hub: hub.clone() })))
    }

    /// The numbers of a channel but the first, which the opening waits for.
    async fn later(&self, to: String) -> EventStream<i32> {
        let mut listener = self.hub.listen(to);
        listener.next().await;
        EventStream::poll_fn(move |cx| listener.poll(cx))
    }

    /// Panics in the place of opening, as soon as it is asked or when a channel has a number.
    async fn panics(&self, after: Option<String>) -> EventStream<i32> {
        if let Some(name) = after {
            self.hub.listen(name).next().await;
        }
        panic!("a resolver of the tests panics")
    }
}

/// An endpoint for the schema, and the channels that its operations listen to.
pub fn endpoint() -> (Endpoint, Hub) {
    let hub = Hub::default();
    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<Mutation>();
    b.register::<Subscription>();
    let service = b.build().unwrap_or_else(|error| panic!("{error}")).serve();
    let service = service.query(Query { hub: hub.clone() }).mutation(Mutation { sum: Arc::default() }).subscription(Subscription { hub: hub.clone() });
    (Endpoint::new(service.build().unwrap_or_else(|errors| panic!("{errors}"))), hub)
}

// ---- The gate ---------------------------------------------------------------------------

type Later<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type Admit = Box<dyn Fn(&Parts) -> Later<Result<Admission, Response<Body>>> + Send + Sync>;
type Greet = Box<dyn Fn(&Parts, &Value) -> Later<Result<Admission, Close>> + Send + Sync>;

/// A gate that does as a test says, and records what it is told. Unless a test says otherwise it
/// lets everyone in, as the viewer that the header `Authorization` names.
pub struct Door {
    admit: Admit,
    greet: Greet,
    replied: Box<dyn Fn() + Send + Sync>,
    replies: Arc<Mutex<Vec<String>>>,
}

/// An admission of a viewer.
pub fn viewer(name: &str) -> Admission {
    Admission::new(Context::new().with(Viewer(name.to_owned())))
}

fn named(head: &Parts) -> Admission {
    viewer(head.headers.get("authorization").map_or("nobody", |value| value.to_str().unwrap()))
}

impl Door {
    pub fn new() -> Door {
        Door {
            admit: Box::new(|head| Box::pin(std::future::ready(Ok(named(head))))),
            greet: Box::new(|head, _| Box::pin(std::future::ready(Ok(named(head))))),
            replied: Box::new(|| {}),
            replies: Arc::default(),
        }
    }

    pub fn admitting<F: Future<Output = Result<Admission, Response<Body>>> + Send + 'static>(mut self, admit: impl Fn(&Parts) -> F + Send + Sync + 'static) -> Door {
        self.admit = Box::new(move |head| Box::pin(admit(head)));
        self
    }

    pub fn greeting<F: Future<Output = Result<Admission, Close>> + Send + 'static>(mut self, greet: impl Fn(&Parts, &Value) -> F + Send + Sync + 'static) -> Door {
        self.greet = Box::new(move |head, payload| Box::pin(greet(head, payload)));
        self
    }

    /// Does this too when it is told of a reply.
    pub fn replying(mut self, replied: impl Fn() + Send + Sync + 'static) -> Door {
        self.replied = Box::new(replied);
        self
    }

    /// The replies that it was told of, each behind the name of the viewer in its context.
    pub fn replies(&self) -> Vec<String> {
        self.replies.lock().unwrap().clone()
    }
}

impl Gate for Door {
    async fn admit(&self, head: &Parts) -> Result<Admission, Response<Body>> {
        (self.admit)(head).await
    }

    async fn admit_socket(&self, head: &Parts, payload: &Value) -> Result<Admission, Close> {
        (self.greet)(head, payload).await
    }

    fn replied(&self, context: &Context, reply: &Reply) {
        let name = context.get::<Viewer>().map_or("a stranger", |viewer| &viewer.0);
        self.replies.lock().unwrap().push(format!("{name}: {}", String::from_utf8(reply.to_json()).unwrap()));
        (self.replied)();
    }
}

/// A handler, and the channels that its operations listen to.
pub struct Kit {
    pub handler: Handler<Door>,
    pub hub: Hub,
}

impl Kit {
    pub fn new() -> Kit {
        Kit::with(Door::new(), |handler| handler)
    }

    pub fn built(more: impl FnOnce(HandlerBuilder<Door>) -> HandlerBuilder<Door>) -> Kit {
        Kit::with(Door::new(), more)
    }

    pub fn with(door: Door, more: impl FnOnce(HandlerBuilder<Door>) -> HandlerBuilder<Door>) -> Kit {
        let (endpoint, hub) = endpoint();
        Kit { handler: more(Handler::builder(endpoint).gate(door)).build(), hub }
    }

    pub fn replies(&self) -> Vec<String> {
        self.handler.gate().replies()
    }

    /// The whole response to a request.
    pub async fn ask<B>(&self, request: Request<B>) -> Whole
    where
        B: http_body::Body + Send + 'static,
        B::Data: Send,
    {
        Whole::of(soon(self.handler.handle(request)).await).await
    }

    /// The stream that answers a document.
    pub async fn stream(&self, document: &str) -> Pieces {
        Pieces::of(soon(self.handler.handle(events(document))).await)
    }
}

// ---- Requests ---------------------------------------------------------------------------

/// The body of a request for a document.
pub fn asking(document: &str) -> String {
    format!(r#"{{"query":"{}"}}"#, document.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A `POST` of JSON, with this body.
pub fn posted<B>(body: B) -> Request<B> {
    Request::post("/graphql").header("content-type", "application/json").body(body).unwrap()
}

/// Asks for a document, to be answered with one response.
pub fn post(document: &str) -> Request<Full<Bytes>> {
    posted(asking(document).into())
}

/// Asks for a document, to be answered with a stream of events.
pub fn events(document: &str) -> Request<Full<Bytes>> {
    let mut request = post(document);
    request.headers_mut().insert("accept", "text/event-stream".parse().unwrap());
    request
}

/// The same request, of this viewer.
pub fn by<B>(name: &str, mut request: Request<B>) -> Request<B> {
    request.headers_mut().insert("authorization", name.parse().unwrap());
    request
}

/// What a body does when it is its turn.
pub enum Step {
    Data(&'static str),
    Trailers,
    Wait(Duration),
    Fail,
    Never,
}

/// A body that goes by a script, and counts how often it is polled.
pub struct Script {
    steps: VecDeque<Step>,
    waiting: Option<Pin<Box<Sleep>>>,
    length: Option<u64>,
    polled: Arc<AtomicUsize>,
}

impl Script {
    pub fn new(steps: impl IntoIterator<Item = Step>) -> Script {
        Script { steps: steps.into_iter().collect(), waiting: None, length: None, polled: Arc::default() }
    }

    /// The body, which says that it is this long.
    pub fn saying(mut self, length: u64) -> Script {
        self.length = Some(length);
        self
    }

    pub fn polled(&self) -> Arc<AtomicUsize> {
        self.polled.clone()
    }
}

impl http_body::Body for Script {
    type Data = Bytes;
    type Error = &'static str;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Result<Frame<Bytes>, &'static str>>> {
        let script = self.get_mut();
        script.polled.fetch_add(1, SeqCst);
        loop {
            if let Some(waiting) = &mut script.waiting {
                std::task::ready!(waiting.as_mut().poll(cx));
                script.waiting = None;
            }
            return Poll::Ready(match script.steps.pop_front() {
                Some(Step::Data(data)) => Some(Ok(Frame::data(data.into()))),
                Some(Step::Trailers) => Some(Ok(Frame::trailers(HeaderMap::from_iter([("x-sum".parse().unwrap(), "1".parse().unwrap())])))),
                Some(Step::Wait(time)) => {
                    script.waiting = Some(Box::pin(sleep(time)));
                    continue;
                }
                Some(Step::Fail) => Some(Err("the connection broke")),
                Some(Step::Never) => {
                    script.steps.push_front(Step::Never);
                    return Poll::Pending;
                }
                None => None,
            });
        }
    }

    fn size_hint(&self) -> SizeHint {
        self.length.map_or_else(SizeHint::default, SizeHint::with_exact)
    }
}

// ---- Responses --------------------------------------------------------------------------

/// A response that was read to its end.
#[derive(Debug, PartialEq, Eq)]
pub struct Whole {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: String,
}

impl Whole {
    pub async fn of<B: http_body::Body<Error: std::fmt::Debug>>(response: Response<B>) -> Whole {
        let (head, body) = response.into_parts();
        let body = soon(body.collect()).await.unwrap().to_bytes();
        Whole { status: head.status.as_u16(), headers: head.headers, body: String::from_utf8(body.to_vec()).unwrap() }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|value| value.to_str().unwrap())
    }

    #[track_caller]
    pub fn is(&self, status: u16, body: &str) {
        assert_eq!((self.status, self.body.as_str()), (status, body));
    }

    /// It is this in plain text, which the server says for itself.
    #[track_caller]
    pub fn says(&self, status: u16, text: &str) {
        self.is(status, text);
        assert_eq!(self.header("content-type"), Some(TEXT));
    }
}

/// The body of a stream of events, of which a test takes piece by piece.
pub struct Pieces<B = Body>(pub B);

impl Pieces<Body> {
    #[track_caller]
    pub fn of(response: Response<Body>) -> Pieces {
        assert_eq!((response.status().as_u16(), &response.headers()["content-type"]), (200, &"text/event-stream".parse().unwrap()));
        Pieces(response.into_body())
    }

    /// The next piece, `None` at the end, and an error if the stream broke.
    pub async fn take(&mut self) -> Result<Option<String>, Panic> {
        soon(self.0.frame()).await.transpose().map(|frame| frame.map(text))
    }
}

impl<B: http_body::Body<Data = Bytes, Error: std::fmt::Debug> + Unpin> Pieces<B> {
    /// The next piece, which is to come.
    pub async fn next(&mut self) -> String {
        text(soon(self.0.frame()).await.expect("the stream ended").expect("the stream broke"))
    }

    /// Everything that is still to come.
    pub async fn rest(&mut self) -> Vec<String> {
        let reading = async {
            let mut rest = Vec::new();
            while let Some(frame) = self.0.frame().await {
                rest.push(text(frame.expect("the stream broke")));
                assert!(rest.len() < 10_000, "there is no end to it");
            }
            rest
        };
        soon(reading).await
    }
}

fn text(frame: Frame<Bytes>) -> String {
    String::from_utf8(frame.into_data().expect("there are no trailers").to_vec()).unwrap()
}

/// The event `next` with this answer.
pub fn next(json: &str) -> String {
    format!("event: next\ndata: {json}\n\n")
}

/// The event `next` for a number of a channel.
pub fn tick(number: i32) -> String {
    next(&format!(r#"{{"data":{{"listen":{{"number":{number}}}}}}}"#))
}

/// A document that listens to a channel.
pub fn listen(to: &str) -> String {
    format!(r#"subscription {{ listen(to: "{to}") {{ number }} }}"#)
}

/// What a field that was stopped is given as its error.
pub fn stopped(column: usize, field: &str) -> String {
    format!(r#"{{"message":"field `{field}` was not resolved: the request was stopped","locations":[{{"line":1,"column":{column}}}],"path":["{field}"]}}"#)
}
