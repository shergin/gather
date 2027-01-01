//! What the tests of the WebSocket protocol share: a service whose operations wait for what a
//! test sends them, and the messages of the protocol as text.

#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::pin::pin;
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use manifold::{EventStream, Object, Resource, Schema, ServiceBuilder, resolvers};
use manifold_engine::Request;
use manifold_http::{Endpoint, Frame, Socket};

use crate::http_kit::{Turns, Woken, asking, quoted};

// ---- Channels ---------------------------------------------------------------------------

/// Channels of numbers, each with a name, that operations listen to and a test sends to.
#[derive(Clone, Default)]
pub struct Hub(Arc<Mutex<BTreeMap<String, Channel>>>);

#[derive(Default)]
struct Channel {
    numbers: VecDeque<i32>,
    ended: bool,
    waker: Option<Waker>,
    /// How many times somebody began to listen, and how many times one that did was dropped.
    opened: usize,
    dropped: usize,
}

impl Hub {
    fn with<T>(&self, name: &str, look: impl FnOnce(&mut Channel) -> T) -> T {
        look(self.0.lock().unwrap().entry(name.to_owned()).or_default())
    }

    fn change(&self, name: &str, change: impl FnOnce(&mut Channel)) {
        let waker = self.with(name, |channel| {
            change(channel);
            channel.waker.take()
        });
        // Outside the lock.
        waker.into_iter().for_each(Waker::wake);
    }

    /// A channel that has ended takes no more.
    pub fn send(&self, name: &str, number: i32) {
        self.change(name, |channel| channel.numbers.extend((!channel.ended).then_some(number)));
    }

    /// There is nothing more to come, after what was sent.
    pub fn end(&self, name: &str) {
        self.change(name, |channel| channel.ended = true);
    }

    /// How many times somebody began to listen to the channel.
    pub fn opened(&self, name: &str) -> usize {
        self.with(name, |channel| channel.opened)
    }

    /// How many listen to the channel now.
    pub fn listeners(&self, name: &str) -> usize {
        self.with(name, |channel| channel.opened - channel.dropped)
    }

    /// How many listen to any channel now.
    pub fn all_listeners(&self) -> usize {
        self.0.lock().unwrap().values().map(|channel| channel.opened - channel.dropped).sum()
    }

    fn listen(&self, name: String) -> Listener {
        self.with(&name, |channel| channel.opened += 1);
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
        self.hub.with(&self.name, |channel| match channel.numbers.pop_front() {
            Some(number) => Poll::Ready(Some(number)),
            None if channel.ended => Poll::Ready(None),
            None => {
                channel.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    }

    async fn next(&mut self) -> Option<i32> {
        std::future::poll_fn(|cx| self.poll(cx)).await
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.hub.with(&self.name, |channel| channel.dropped += 1);
    }
}

// ---- The service ------------------------------------------------------------------------

/// Who a connection is of, a context value.
pub struct Viewer(pub &'static str);

impl Resource for Viewer {}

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

    /// The next number of a channel, or null where the channel ends.
    async fn wait(&self, on: String) -> Option<i32> {
        self.hub.listen(on).next().await
    }

    fn fail(&self, with: String) -> Result<Option<i32>, String> {
        Err(with)
    }

    fn must(&self, with: String) -> Result<i32, String> {
        Err(with)
    }

    fn viewer(&self, viewer: &Viewer) -> String {
        viewer.0.to_owned()
    }
}

#[derive(Object)]
struct Mutation {
    #[graphql(skip)]
    sum: Arc<AtomicI32>,
}

#[resolvers]
impl Mutation {
    /// The sum with `by` added to it, after so many turns.
    async fn add(&self, by: i32, #[graphql(default = 0)] turns: i32) -> i32 {
        Turns(turns as usize).await;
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
    fn half(&self) -> Result<Option<i32>, String> {
        if self.number % 2 == 0 { Ok(Some(self.number / 2)) } else { Err(format!("{} is odd", self.number)) }
    }

    /// The number, which may not be odd.
    fn even(&self) -> Result<i32, String> {
        if self.number % 2 == 0 { Ok(self.number) } else { Err(format!("{} is odd", self.number)) }
    }

    /// The number, after so many turns.
    async fn slow(&self, turns: i32) -> i32 {
        Turns(turns as usize).await;
        self.number
    }

    /// The next number of another channel, which the answer to this event waits for.
    async fn held(&self, by: String) -> Option<i32> {
        self.hub.listen(by).next().await
    }

    fn viewer(&self, viewer: &Viewer) -> String {
        viewer.0.to_owned()
    }
}

#[derive(Object)]
struct Subscription {
    #[graphql(skip)]
    hub: Hub,
}

#[resolvers]
impl Subscription {
    /// The numbers from 1 to `to`, which are there already, and 20 of them at most.
    fn count(&self, to: i32) -> EventStream<i32> {
        EventStream::of((1..=to).take(20))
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
    async fn later(&self, to: String) -> Result<EventStream<i32>, String> {
        let mut listener = self.hub.listen(to);
        match listener.next().await {
            Some(_) => Ok(EventStream::poll_fn(move |cx| listener.poll(cx))),
            None => Err("there is nothing to hear".to_owned()),
        }
    }

    fn refuse(&self, with: String) -> Result<EventStream<i32>, String> {
        Err(with)
    }
}

/// An endpoint, and the channels that its operations listen to.
pub struct Kit {
    pub endpoint: Endpoint,
    pub hub: Hub,
    sum: Arc<AtomicI32>,
}

impl Kit {
    pub fn new() -> Kit {
        Kit::with(|endpoint| endpoint)
    }

    /// The same, with something more said of the endpoint.
    pub fn with(more: impl FnOnce(Endpoint) -> Endpoint) -> Kit {
        let (hub, sum) = (Hub::default(), Arc::new(AtomicI32::new(0)));
        let mut b = Schema::builder();
        b.register::<Query>();
        b.register::<Mutation>();
        b.register::<Subscription>();
        let service: ServiceBuilder = b.build().unwrap_or_else(|error| panic!("{error}")).serve();
        let service = service.query(Query { hub: hub.clone() }).mutation(Mutation { sum: sum.clone() }).subscription(Subscription { hub: hub.clone() });
        Kit { endpoint: more(Endpoint::new(service.build().unwrap_or_else(|errors| panic!("{errors}")))), hub, sum }
    }

    /// What the mutations have added up to.
    pub fn sum(&self) -> i32 {
        self.sum.load(SeqCst)
    }

    /// A connection that was acknowledged, and whose client knows.
    #[track_caller]
    pub fn connect(&self) -> Socket<'_> {
        self.connect_with(Request::default())
    }

    #[track_caller]
    pub fn connect_with<'a>(&'a self, request: Request<'a>) -> Socket<'a> {
        let mut socket = Socket::new(&self.endpoint, request);
        assert_eq!(said(&mut socket), [ACK]);
        socket
    }
}

// ---- Messages ---------------------------------------------------------------------------

pub const ACK: &str = r#"{"type":"connection_ack"}"#;
pub const PONG: &str = r#"{"type":"pong"}"#;

/// The client asks for an operation.
pub fn subscribe(id: &str, document: &str) -> String {
    subscribe_with(id, &asking(document))
}

/// The same with the payload as JSON.
pub fn subscribe_with(id: &str, payload: &str) -> String {
    format!(r#"{{"id":{},"type":"subscribe","payload":{payload}}}"#, quoted(id))
}

/// An operation is over, as either side says it.
pub fn complete(id: &str) -> String {
    format!(r#"{{"id":{},"type":"complete"}}"#, quoted(id))
}

/// An answer, of which this is the payload.
pub fn next(id: &str, payload: &str) -> String {
    format!(r#"{{"id":{},"type":"next","payload":{payload}}}"#, quoted(id))
}

/// An answer that has data and no errors.
pub fn data(id: &str, data: &str) -> String {
    next(id, &format!(r#"{{"data":{data}}}"#))
}

/// An operation is refused, for these reasons.
pub fn error(id: &str, errors: &str) -> String {
    format!(r#"{{"id":{},"type":"error","payload":{errors}}}"#, quoted(id))
}

/// One reason to refuse an operation, at a place in the first line of its document.
pub fn reason(message: &str, column: usize) -> String {
    format!(r#"[{{"message":{},"locations":[{{"line":1,"column":{column}}}]}}]"#, quoted(message))
}

// ---- Listening --------------------------------------------------------------------------

/// A frame as a line: the text of a message, or the code and the reason of a close.
pub fn line(frame: Frame) -> String {
    match frame {
        Frame::Text(text) => text,
        Frame::Close(close) => format!("{}: {}", close.code, close.reason),
    }
}

/// Everything that is to be sent, until there is nothing for now or the connection is closed.
#[track_caller]
pub fn said(socket: &mut Socket<'_>) -> Vec<String> {
    let (woken, mut said) = (Arc::new(Woken::default()), Vec::new());
    while let Poll::Ready(frame) = woken.poll(pin!(socket.next())) {
        let closes = matches!(frame, Frame::Close(_));
        said.push(line(frame));
        if closes {
            break;
        }
        assert!(said.len() < 1_000, "there is no end to it: {:?}", &said[..10]);
    }
    said
}

/// The next so many frames, of which each is there already.
#[track_caller]
pub fn said_first(socket: &mut Socket<'_>, count: usize) -> Vec<String> {
    let woken = Arc::new(Woken::default());
    let frame = |socket: &mut Socket<'_>| match woken.poll(pin!(socket.next())) {
        Poll::Ready(frame) => line(frame),
        Poll::Pending => panic!("there is nothing to say"),
    };
    (0..count).map(|_| frame(socket)).collect()
}
