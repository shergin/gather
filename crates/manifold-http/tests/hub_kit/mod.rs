//! What the tests of the two ways to carry a subscription share: a service whose operations wait
//! for what a test sends them.

#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use manifold::{Error, ErrorKind, EventStream, Failure, Flow, Object, Resource, Scalar, ScalarType, Schema, ServiceBuilder, Sink, Value, resolvers};
use manifold_http::Endpoint;

use crate::http_kit::Turns;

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

/// What a resolver fails with that keeps more than its message.
#[derive(Debug, PartialEq)]
pub struct Denied {
    pub code: String,
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not for you")
    }
}

/// A value that is JSON text already, which a resolver hands over as it is.
#[derive(Scalar, Clone)]
struct Raw(String);

impl ScalarType for Raw {
    const NAME: &'static str = "Raw";

    /// From a string that has the text.
    fn read(value: &Value) -> Result<Raw, String> {
        value.as_str().map(|text| Raw(text.to_owned())).ok_or_else(|| "it is not a string".to_owned())
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.json(&self.0)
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

    fn deny(&self, code: String) -> Result<Option<i32>, Denied> {
        Err(Denied { code })
    }

    /// The number it is given, for 5 points.
    #[graphql(cost = 5)]
    async fn paid(&self, number: i32) -> i32 {
        number
    }

    fn raw(&self, json: Raw) -> Option<Raw> {
        Some(json)
    }

    fn viewer(&self, viewer: &Viewer) -> String {
        viewer.0.to_owned()
    }

    /// Panics after so many turns.
    async fn panics(&self, #[graphql(default = 0)] turns: i32) -> Option<i32> {
        Turns(turns as usize).await;
        panic!("{PANIC}")
    }

    /// Panics where nothing is waited for.
    fn broken(&self) -> Option<i32> {
        panic!("{PANIC}")
    }
}

/// What the resolvers that panic say.
const PANIC: &str = "a resolver of the tests panics";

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

    /// The number, after so many turns, which is not to be 13.
    async fn lucky(&self, #[graphql(default = 0)] turns: i32) -> i32 {
        Turns(turns as usize).await;
        assert_ne!(self.number, 13, "{PANIC}");
        self.number
    }

    /// The number, for 3 points.
    #[graphql(cost = 3)]
    async fn paid(&self) -> i32 {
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

    /// Panics after so many turns, in the place of opening.
    async fn panics(&self, #[graphql(default = 0)] turns: i32) -> EventStream<i32> {
        Turns(turns as usize).await;
        panic!("{PANIC}")
    }

    /// Opens, and its source panics behind the numbers from 1 to `after`.
    fn bursts(&self, after: i32) -> EventStream<i32> {
        EventStream::of((1..).inspect(move |number| assert!(*number <= after, "{PANIC}")))
    }

    /// Refused when the channel has a number, which the opening waits for.
    async fn deny(&self, code: String, after: Option<String>) -> Result<EventStream<i32>, Failure> {
        if let Some(name) = after {
            self.hub.listen(name).next().await;
        }
        Err(Failure::from(Denied { code }))
    }

    /// Each of these, as it is written.
    fn raws(&self, of: Vec<Raw>) -> EventStream<Option<Raw>> {
        EventStream::of(of.into_iter().map(Some))
    }
}

/// What an endpoint is asked of errors with where one resolver ran, which failed with `message`:
/// no extensions for that error, and it is asked about no other.
pub fn nothing_else_ran(message: &'static str) -> impl Fn(&Error) -> Option<Value> + Send + Sync + 'static {
    move |error| {
        assert_eq!((error.kind, &*error.message), (ErrorKind::Failed, message), "nothing else ran");
        None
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
        Kit::made(|service| service, more)
    }

    /// The same, with something more said of the service too.
    pub fn made(service: impl FnOnce(ServiceBuilder) -> ServiceBuilder, more: impl FnOnce(Endpoint) -> Endpoint) -> Kit {
        let (hub, sum) = (Hub::default(), Arc::new(AtomicI32::new(0)));
        let mut b = Schema::builder();
        b.register::<Query>();
        b.register::<Mutation>();
        b.register::<Subscription>();
        let service = service(b.build().unwrap_or_else(|error| panic!("{error}")).serve());
        let service = service.query(Query { hub: hub.clone() }).mutation(Mutation { sum: sum.clone() }).subscription(Subscription { hub: hub.clone() });
        Kit { endpoint: more(Endpoint::new(service.build().unwrap_or_else(|errors| panic!("{errors}")))), hub, sum }
    }

    /// What the mutations have added up to.
    pub fn sum(&self) -> i32 {
        self.sum.load(SeqCst)
    }

    /// Makes it what it was when it was new, for another test that is as quick as this.
    pub fn clear(&self) {
        self.sum.store(0, SeqCst);
        self.hub.0.lock().unwrap().clear();
    }
}
