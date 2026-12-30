//! Subscriptions, served from outside the engine: one operation, run once per event.
//!
//! The engine has no notion of a subscription. These tests hold the adapter that makes a stream
//! of responses from a stream of events ([`responses`]), and check that it needs nothing from
//! the engine: a scope per event, one plan for all subscribers, and cancelling by dropping.
//!
//! The streams are `futures::Stream`: it is the trait that event sources and transports
//! implement already, and its `try_unfold` holds the future of the running event in place.

mod kit;

use std::borrow::Borrow;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{self, Poll};

use futures::channel::mpsc;
use futures::stream::{self, Stream, StreamExt, TryStreamExt};
use gather::*;
use kit::*;

// ---- The adapter ------------------------------------------------------------------------

/// One response per event, in order. An event is asked for, and executed, when the consumer
/// asks for a response. An error of the source is the last item. An event is the root object,
/// or anything that lends one, such as an `Arc` that several subscribers share.
fn responses<'a, R: AnyRow, V: Borrow<R> + 'a, E: 'a>(
    operation: &'a Operation,
    at: At<R>,
    events: impl Stream<Item = Result<V, E>> + Unpin + 'a,
    request: Request<'a>,
) -> impl Stream<Item = Result<Response, E>> + 'a {
    stream::try_unfold(events, move |mut events| async move {
        let Some(event) = events.try_next().await? else { return Ok(None) };
        let response = operation.execute(at, event.borrow(), request).await;
        Ok(Some((response, events)))
    })
}

/// A subscription as a client starts it. What the request lacks is its error, before the source
/// is opened, and not a panic at the first event.
fn subscribe<'a, R: AnyRow, S: Stream<Item = Result<R, E>> + Unpin + 'a, E: 'a>(
    operation: &'a Operation,
    at: At<R>,
    open: impl FnOnce() -> S,
    request: Request<'a>,
) -> Result<impl Stream<Item = Result<Response, E>> + 'a, String> {
    operation.check(&request)?;
    Ok(responses(operation, at, open(), request))
}

/// The same as [`responses`], where every event also brings a context value of its own, which
/// `value` makes of it. The event's context is a copy of the shared one with that value on top.
fn responses_with<'a, R: AnyRow, E: 'a, T: Send + Sync + 'static>(
    operation: &'a Operation,
    at: At<R>,
    events: impl Stream<Item = Result<R, E>> + Unpin + 'a,
    shared: &'a Context,
    value: impl FnMut(&R) -> T + 'a,
) -> impl Stream<Item = Result<Response, E>> + 'a {
    stream::try_unfold((events, value), move |(mut events, mut value)| async move {
        let Some(event) = events.try_next().await? else { return Ok(None) };
        let context = shared.clone().with(value(&event));
        let response = operation.execute(at, &event, Request::new(&context)).await;
        Ok(Some((response, (events, value))))
    })
}

/// What a server keeps of one subscription field: its plan and the position of its events,
/// without their type.
struct Topic {
    operation: Operation,
    at: Pos,
}

/// The same as [`responses`] over events of any types, each with the topic it was sent to.
fn erased_responses<'a, E: Send + 'a>(
    events: impl Stream<Item = Result<(&'a Topic, Box<dyn AnyRow>), E>> + Unpin + Send + 'a,
    request: Request<'a>,
) -> impl Stream<Item = Result<Response, E>> + Send + 'a {
    stream::try_unfold(events, move |mut events| async move {
        let Some((topic, event)) = events.try_next().await? else { return Ok(None) };
        let response = engine::execute(topic.operation.kernels(), topic.operation.plan(), topic.at, &*event, request).await;
        Ok(Some((response, events)))
    })
}

/// The same with nothing borrowed, for a stream that is spawned. A `Request` borrows its
/// context, so its parts are passed and it is made again for each event.
fn owned_responses<R: AnyRow, V: Borrow<R> + 'static, E: 'static>(
    operation: Arc<Operation>,
    at: At<R>,
    events: impl Stream<Item = Result<V, E>> + Unpin + 'static,
    context: Arc<Context>,
    conditions: u64,
) -> impl Stream<Item = Result<Response, E>> + 'static {
    stream::try_unfold((events, operation, context), move |(mut events, operation, context)| async move {
        let Some(event) = events.try_next().await? else { return Ok(None) };
        let request = Request { conditions, ..Request::new(&context) };
        let response = operation.execute(at, event.borrow(), request).await;
        Ok(Some((response, (events, operation, context))))
    })
}

/// The same as a type written by hand, without a combinator. Without `unsafe` or a macro for
/// pinning, the running event's future needs a box: one per event.
struct Responses<'a, S, R> {
    operation: &'a Operation,
    at: At<R>,
    request: Request<'a>,
    /// Absent once the stream has ended.
    events: Option<S>,
    running: Option<Pin<Box<dyn Future<Output = Response> + Send + 'a>>>,
}

impl<R: AnyRow, E, S: Stream<Item = Result<R, E>> + Unpin> Stream for Responses<'_, S, R> {
    type Item = Result<Response, E>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        loop {
            if let Some(running) = &mut this.running {
                let response = std::task::ready!(running.as_mut().poll(cx));
                this.running = None;
                return Poll::Ready(Some(Ok(response)));
            }
            let Some(events) = &mut this.events else { return Poll::Ready(None) };
            match std::task::ready!(events.poll_next_unpin(cx)) {
                Some(Ok(event)) => {
                    let (operation, at, request) = (this.operation, this.at, this.request);
                    this.running = Some(Box::pin(async move { operation.execute(at, &event, request).await }));
                }
                last => {
                    this.events = None;
                    return Poll::Ready(last.and_then(Result::err).map(Err));
                }
            }
        }
    }
}

// ---- The schema -------------------------------------------------------------------------

/// What an execution can reach, and what the test sees of it.
#[derive(Clone, Default)]
struct World {
    name: &'static str,
    gate: Arc<Gate>,
    /// Whether a loader call waits on its first key.
    hold_loads: bool,
    calls: Calls,
    tally: Tally,
}

impl Resource for World {}

impl World {
    fn context(&self) -> Context {
        Context::new().with(self.clone()).with(Authors(self.clone()))
    }

    fn event(&self, id: i64, text: &str) -> Event {
        let tags = text.split_whitespace().map(|name| Tag { name: name.into() }).collect();
        Event { id, text: text.into(), author: id % 10, tags, slow: false, _token: self.tally.token("event") }
    }

    /// An event whose `shout` waits on `100 + id`.
    fn slow_event(&self, id: i64, text: &str) -> Event {
        Event { slow: true, ..self.event(id, text) }
    }
}

/// The root object of one execution.
struct Event {
    id: i64,
    text: String,
    author: i64,
    tags: Vec<Tag>,
    slow: bool,
    _token: Token,
}

struct Tag {
    name: String,
}

struct Author {
    name: String,
    _token: Token,
}

struct Stamp {
    at: i64,
    _token: Token,
}

struct Authors(World);

impl Loader for Authors {
    type Key = i64;
    type Value = Author;
    async fn load(&self, keys: &[i64]) -> Vec<Loaded<Author>> {
        let _token = self.0.tally.token("call");
        self.0.calls.record(keys);
        if self.0.hold_loads {
            self.0.gate.wait(keys[0]).await;
        }
        keys.iter().map(|key| Loaded::Found(Author { name: format!("a{key}"), _token: self.0.tally.token("author") })).collect()
    }
}

/// The root field's `resolve`: the event is the payload.
fn payload(event: &Event) -> &Event {
    event
}

async fn shout(event: &Event, world: &World) -> Result<String, String> {
    let _token = world.tally.token("future");
    if event.slow {
        world.gate.wait(100 + event.id).await;
    }
    if event.text.is_empty() { Err("nothing to shout".into()) } else { Ok(event.text.to_uppercase()) }
}

/// An object by value, which the scope keeps.
async fn stamp(event: &Event, world: &World) -> Stamp {
    Stamp { at: event.id * 1000, _token: world.tally.token("stamp") }
}

fn author(event: &Event, authors: Lookup<Authors>) -> Load<Authors> {
    authors.one(event.author)
}

async fn byline(event: &Event, authors: Lookup<'_, Authors>) -> Result<String, Failure> {
    Ok(format!("by {}", authors.get(event.author).await?.unwrap().name))
}

/// ```graphql
/// subscription {
///   messageAdded {
///     id text tags { name } shout stamp { at } author { name } byline
///     to @include(if: $c0)
///   }
/// }
/// ```
fn message_added() -> Op<Event> {
    let mut b = Operation::builder();
    let (root, message) = (b.position::<Event>(), b.position::<Event>());
    let (tag, stamped, by) = (b.position::<Tag>(), b.position::<Stamp>(), b.position::<Author>());
    b.field(root, "messageAdded", message.object(), payload);
    b.field(message, "id", Ty::INT, |e: &Event| e.id);
    b.field(message, "text", Ty::STRING, by_ref(|e: &Event| &e.text));
    b.field(message, "tags", tag.list(), by_ref(|e: &Event| &e.tags[..]));
    b.field(tag, "name", Ty::STRING, by_ref(|t: &Tag| &t.name));
    b.field(message, "shout", Ty::STRING, shout);
    b.field(message, "stamp", stamped.object(), stamp);
    b.field(stamped, "at", Ty::INT, |s: &Stamp| s.at);
    b.field(message, "author", by.object(), author);
    b.field(by, "name", Ty::STRING, by_ref(|a: &Author| &a.name));
    b.field(message, "byline", Ty::STRING, byline);
    b.field(message, "to", Ty::STRING, |_: &Event, world: &World| world.name.to_owned()).when(When::bit(0));
    Op::new(b, root)
}

/// The response to an event of [`message_added`], up to its last field.
fn json_open(id: i64, text: &str) -> String {
    let tags: Vec<String> = text.split_whitespace().map(|tag| format!(r#"{{"name":"{tag}"}}"#)).collect();
    let shout = if text.is_empty() { "null".into() } else { format!(r#""{}""#, text.to_uppercase()) };
    let (tags, at, by) = (tags.join(","), id * 1000, id % 10);
    format!(
        r#"{{"messageAdded":{{"id":{id},"text":"{text}","tags":[{tags}],"shout":{shout},"stamp":{{"at":{at}}},"author":{{"name":"a{by}"}},"byline":"by a{by}""#
    )
}

fn json(id: i64, text: &str) -> String {
    json_open(id, text) + "}}"
}

fn json_to(id: i64, text: &str, to: &str) -> String {
    json_open(id, text) + &format!(r#","to":"{to}"}}}}"#)
}

// ---- Sources and consumers --------------------------------------------------------------

/// An event source that counts the events it gave, and its own drop.
struct Source<S> {
    events: S,
    given: Arc<AtomicUsize>,
    _token: Token,
}

impl<S: Stream + Unpin> Stream for Source<S> {
    type Item = S::Item;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Option<S::Item>> {
        let poll = self.events.poll_next_unpin(cx);
        if let Poll::Ready(Some(_)) = &poll {
            self.given.fetch_add(1, SeqCst);
        }
        poll
    }
}

/// What the test keeps of a [`Source`].
#[derive(Clone, Default)]
struct Watch {
    given: Arc<AtomicUsize>,
    tally: Tally,
}

impl Watch {
    fn source<S: Stream>(&self, events: S) -> Source<S> {
        Source { events, given: self.given.clone(), _token: self.tally.token("source") }
    }

    fn given(&self) -> usize {
        self.given.load(SeqCst)
    }

    fn dropped(&self) -> bool {
        self.tally.drops() == [1]
    }
}

type Item = Result<Event, String>;

/// Events that are there already.
fn ready(events: impl IntoIterator<Item = Event, IntoIter: Send>) -> impl Stream<Item = Item> + Send + Unpin {
    stream::iter(events.into_iter().map(Ok))
}

/// The stream's next item, as a task that the test polls.
fn next<S: Stream + Unpin>(stream: &mut S) -> Stepped<'_, Option<S::Item>> {
    Stepped::new(stream.next())
}

#[track_caller]
fn expect_next<E: std::fmt::Debug>(stream: &mut (impl Stream<Item = Result<Response, E>> + Unpin)) -> Response {
    block_on(stream.next()).expect("the stream ended").expect("the source failed")
}

fn is_send<T: Send>(value: T) -> T {
    value
}

// ---- The basics -------------------------------------------------------------------------

#[test]
fn a_response_per_event_in_order() {
    let (op, world) = (message_added(), World::default());
    let context = world.context();
    let events = [world.event(1, "hello world"), world.event(12, "x"), world.event(3, "a b c")];
    let all = block_on(responses(&op.operation, op.at, ready(events), Request::new(&context)).try_collect::<Vec<_>>()).unwrap();
    assert_eq!(all.len(), 3);
    // One in full, so that the helper is not the only witness.
    let first = concat!(
        r#"{"messageAdded":{"id":1,"text":"hello world","tags":[{"name":"hello"},{"name":"world"}],"shout":"HELLO WORLD","#,
        r#""stamp":{"at":1000},"author":{"name":"a1"},"byline":"by a1"}}"#
    );
    check(&all[0], first, &[]);
    check(&all[1], &json(12, "x"), &[]);
    check(&all[2], &json(3, "a b c"), &[]);
}

/// A plan that stores nothing runs the writer alone.
#[test]
fn pure_fields_only() {
    let mut b = Operation::builder();
    let root = b.position::<i64>();
    b.field(root, "tick", Ty::INT, |n: &i64| *n);
    let op = Op::new(b, root);
    let events = stream::iter((1..4).map(Ok::<i64, String>));
    let mut stream = Box::pin(responses(&op.operation, op.at, events, Request::default()));
    for n in 1..4 {
        let Poll::Ready(Some(Ok(response))) = next(&mut stream).poll() else { panic!("not ready on the first poll") };
        check(&response, &format!(r#"{{"tick":{n}}}"#), &[]);
    }
    assert!(block_on(stream.next()).is_none());
}

#[test]
fn an_empty_stream_and_a_stream_of_one() {
    let (op, world) = (message_added(), World::default());
    let context = world.context();
    for count in [0, 1] {
        let events = (0..count).map(|_| world.event(1, "one"));
        let events = events.collect::<Vec<_>>();
        let mut stream = Box::pin(responses(&op.operation, op.at, ready(events), Request::new(&context)));
        for _ in 0..count {
            check(&expect_next(&mut stream), &json(1, "one"), &[]);
        }
        // And it stays ended.
        assert!(block_on(stream.next()).is_none());
        assert!(block_on(stream.next()).is_none());
    }
    assert_eq!(world.calls.get(), [[1]], "the empty stream executed nothing");
}

/// A source that cannot fail needs no adapter at all: `then` is one.
#[test]
fn a_source_that_cannot_fail() {
    let (op, world) = (message_added(), World::default());
    let context = world.context();
    let (operation, at, request) = (&op.operation, op.at, Request::new(&context));
    let events = stream::iter([world.event(1, "a"), world.event(2, "b")]);
    let stream = is_send(events.then(move |event| async move { operation.execute(at, &event, request).await }));
    let all = block_on(stream.collect::<Vec<_>>());
    check(&all[0], &json(1, "a"), &[]);
    check(&all[1], &json(2, "b"), &[]);
    world.tally.assert_each_dropped_once();
}

/// The stream written by hand: the same responses, the same end, the same cancelling.
#[test]
fn a_stream_written_by_hand() {
    let (op, world, watch) = (message_added(), World::default(), Watch::default());
    let context = world.context();
    let start = |events: Vec<Item>, watch: &Watch| {
        let events = Some(watch.source(stream::iter(events)));
        is_send(Responses { operation: &op.operation, at: op.at, request: Request::new(&context), events, running: None })
    };
    let mut stream = start(vec![Ok(world.event(1, "a")), Ok(world.event(2, "b")), Err("lost".into()), Ok(world.event(3, "c"))], &watch);
    check(&expect_next(&mut stream), &json(1, "a"), &[]);
    check(&expect_next(&mut stream), &json(2, "b"), &[]);
    assert_eq!(block_on(stream.next()).unwrap().err().unwrap(), "lost");
    assert!(watch.dropped());
    assert!(block_on(stream.next()).is_none());

    let watch = Watch::default();
    let mut stream = start(vec![Ok(world.slow_event(4, "d"))], &watch);
    next(&mut stream).expect_parked();
    drop(stream);
    assert!(watch.dropped());
    world.tally.assert_each_dropped_once();
}

// ---- A scope per event ------------------------------------------------------------------

/// Two fields ask for the same author, in one call; the next event asks again. When an event
/// is made, nothing of the events before it is left, though their responses are all held.
#[test]
fn nothing_is_shared_between_events() {
    let (op, world, watch) = (message_added(), World::default(), Watch::default());
    let context = world.context();
    let events = watch.source(stream::iter([1, 11, 2, 1]).map(|id| {
        assert!(world.tally.drops().iter().all(|drops| *drops == 1), "the event before is not over");
        Ok::<_, String>(world.event(id, "same"))
    }));
    let mut stream = Box::pin(responses(&op.operation, op.at, events, Request::new(&context)));
    let mut held = Vec::new();
    for (index, id) in [1, 11, 2, 1].into_iter().enumerate() {
        assert_eq!(watch.given(), index, "an event was taken before its response was asked for");
        held.push((id, expect_next(&mut stream)));
        for what in ["event", "future", "stamp", "call", "author"] {
            assert_eq!(world.tally.made(what), index + 1, "{what}");
        }
        world.tally.assert_each_dropped_once();
    }
    assert_eq!(world.calls.get(), [[1], [1], [2], [1]]);
    assert!(!watch.dropped());
    assert!(block_on(stream.next()).is_none());
    assert!(watch.dropped(), "a source that ended is dropped at once");
    for (id, response) in &held {
        check(response, &json(*id, "same"), &[]);
    }
}

// ---- One plan, many subscribers ---------------------------------------------------------

/// `Operation` can be shared between threads, and a response stream can be sent to another if
/// its events can.
#[test]
fn what_sharing_needs() {
    const fn shared<T: Send + Sync>() {}
    const {
        shared::<Operation>();
        shared::<Context>();
        shared::<Request<'static>>();
        shared::<At<Event>>();
    }
    // Generic over the source: this is checked for all of them, when the test is compiled.
    #[allow(dead_code)]
    fn sent<'a, S, V, E>(operation: &'a Operation, at: At<Event>, events: S, request: Request<'a>) -> impl Stream + Send + 'a
    where
        S: Stream<Item = Result<V, E>> + Unpin + Send + 'a,
        V: Borrow<Event> + Send + 'a,
        E: Send + 'a,
    {
        responses(operation, at, events, request)
    }

    // A source that must stay on its thread works too, and keeps its stream there.
    let (op, world, count) = (message_added(), World::default(), Rc::new(Cell::new(0)));
    let context = world.context();
    let events = stream::iter([1, 2]).map(|id| {
        count.set(count.get() + 1);
        Ok::<_, String>(world.event(id, "local"))
    });
    let all = block_on(responses(&op.operation, op.at, events, Request::new(&context)).try_collect::<Vec<_>>()).unwrap();
    assert_eq!((all.len(), count.get()), (2, 2));
}

/// Three subscribers on one thread. Each has a request of its own, and all are in the middle
/// of an event at the same time.
#[test]
fn subscribers_interleaved_on_one_thread() {
    let op = message_added();
    let worlds = ["ada", "bob", "cy"].map(|name| World { name, ..World::default() });
    let contexts = worlds.each_ref().map(World::context);
    let mut streams: Vec<_> = (0..3)
        .map(|n| {
            let events = [1, 2].map(|round| worlds[n].slow_event(round * 10 + n as i64, "hi"));
            let request = Request::new(&contexts[n]);
            let request = if n == 1 { request } else { request.condition(0) };
            Box::pin(responses(&op.operation, op.at, ready(events), request))
        })
        .collect();
    for round in [1, 2] {
        let mut tasks: Vec<_> = streams.iter_mut().map(next).collect();
        tasks.iter_mut().for_each(Stepped::expect_parked);
        // They finish in another order than they started in.
        for (done, n) in [2, 0, 1].into_iter().enumerate() {
            assert_eq!(tasks.iter().filter(|task| task.is_woken()).count(), 0, "woken by another subscriber's event, after {done}");
            let id = round * 10 + n as i64;
            worlds[n].gate.open(100 + id);
            let response = tasks[n].expect_done().unwrap().unwrap();
            let expected = if n == 1 { json(id, "hi") } else { json_to(id, "hi", worlds[n].name) };
            check(&response, &expected, &[]);
        }
    }
    for (n, world) in worlds.iter().enumerate() {
        assert_eq!(world.calls.get(), [[n as i64], [n as i64]]);
        world.tally.assert_each_dropped_once();
    }
}

/// One source sends to every subscriber: they share each event, and not its execution.
#[test]
fn one_event_for_several_subscribers() {
    let (op, world) = (message_added(), World::default());
    let context = world.context();
    let event = Arc::new(world.event(1, "all"));
    for bits in [0, 1] {
        let events = stream::iter([Ok::<_, String>(event.clone())]);
        let request = Request { conditions: bits, ..Request::new(&context) };
        let mut stream = Box::pin(responses(&op.operation, op.at, events, request));
        check(&expect_next(&mut stream), &if bits == 0 { json(1, "all") } else { json_to(1, "all", "") }, &[]);
    }
    assert_eq!(world.calls.get(), [[1], [1]]);
    drop(event);
    world.tally.assert_each_dropped_once();
}

/// Each round, every subscriber's event waits until those of all others are being executed.
#[test]
fn subscribers_on_several_threads_at_once() {
    const SUBSCRIBERS: i64 = 3;
    const ROUNDS: i64 = if cfg!(miri) { 3 } else { 50 };
    async fn meet(event: &Event, world: &World) -> i64 {
        world.gate.open(1000 + event.id);
        let round = event.id - event.id % 10;
        for n in 0..SUBSCRIBERS {
            world.gate.wait(1000 + round + n).await;
        }
        event.id
    }
    in_time(|| {
        let mut b = Operation::builder();
        let (root, by) = (b.position::<Event>(), b.position::<Author>());
        b.field(root, "met", Ty::INT, meet);
        b.field(root, "author", by.object(), author);
        b.field(by, "name", Ty::STRING, by_ref(|a: &Author| &a.name));
        b.field(root, "to", Ty::STRING, |_: &Event, world: &World| world.name.to_owned()).when(When::bit(0));
        let (op, gate) = (Op::new(b, root), Arc::<Gate>::default());
        std::thread::scope(|scope| {
            for n in 0..SUBSCRIBERS {
                let (op, gate) = (&op, gate.clone());
                scope.spawn(move || {
                    let name = ["ada", "bob", "cy"][n as usize];
                    let world = World { name, gate, ..World::default() };
                    let context = world.context();
                    let request = Request { conditions: u64::from(n != 1), ..Request::new(&context) };
                    let events: Vec<_> = (0..ROUNDS).map(|round| world.event(round * 10 + n, "")).collect();
                    let mut stream = Box::pin(responses(&op.operation, op.at, ready(events), request));
                    for round in 0..ROUNDS {
                        let to = if n == 1 { String::new() } else { format!(r#","to":"{name}""#) };
                        let expected = format!(r#"{{"met":{},"author":{{"name":"a{n}"}}{to}}}"#, round * 10 + n);
                        check(&expect_next(&mut stream), &expected, &[]);
                    }
                    assert!(block_on(stream.next()).is_none());
                    assert_eq!(world.calls.get(), vec![[n]; ROUNDS as usize]);
                    world.tally.assert_each_dropped_once();
                });
            }
        });
    });
}

/// A stream that borrows nothing, handed to a thread that outlives its maker, as a runtime's
/// `spawn` requires.
#[test]
fn a_stream_that_is_spawned() {
    let (op, world) = (message_added(), World { name: "ada", ..World::default() });
    let (send, events) = mpsc::unbounded::<Item>();
    let stream = {
        let (operation, context) = (Arc::new(op.operation), Arc::new(world.context()));
        is_send(owned_responses(operation, op.at, events, context, 1))
    };
    let consumer = std::thread::spawn(move || block_on(stream.try_collect::<Vec<_>>()));
    for id in [1, 2] {
        send.unbounded_send(Ok(world.event(id, "far"))).unwrap();
    }
    drop(send);
    let all = consumer.join().unwrap().unwrap();
    assert_eq!(all.len(), 2);
    check(&all[0], &json_to(1, "far", "ada"), &[]);
    check(&all[1], &json_to(2, "far", "ada"), &[]);
    world.tally.assert_each_dropped_once();
}

// ---- Events that arrive later -----------------------------------------------------------

#[test]
fn an_event_from_another_thread_wakes_the_consumer() {
    let (op, world) = (message_added(), World::default());
    let context = world.context();
    let (send, events) = mpsc::unbounded::<Item>();
    let mut stream = Box::pin(responses(&op.operation, op.at, events, Request::new(&context)));
    for id in [1, 2] {
        let mut task = next(&mut stream);
        task.expect_parked();
        assert!(!task.is_woken());
        std::thread::scope(|scope| scope.spawn(|| send.unbounded_send(Ok(world.event(id, "late"))).unwrap()).join().unwrap());
        check(&task.expect_done().unwrap().unwrap(), &json(id, "late"), &[]);
    }
    // The end is an event too.
    let mut task = next(&mut stream);
    task.expect_parked();
    std::thread::spawn(move || drop(send)).join().unwrap();
    assert!(task.expect_done().is_none());
}

/// The same without steps: a wake-up that is lost hangs the consumer, which gives up in time.
#[test]
fn events_and_resolvers_woken_while_the_consumer_runs() {
    let (op, world) = (message_added(), World { hold_loads: true, ..World::default() });
    let context = world.context();
    let (send, events) = mpsc::unbounded::<Item>();
    let count = if cfg!(miri) { 3 } else { 100 };
    let mut stream = Box::pin(responses(&op.operation, op.at, events, Request::new(&context)));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for id in 1..=count {
                send.unbounded_send(Ok(world.slow_event(id, "race"))).unwrap();
                world.gate.open(id % 10);
                world.gate.open(100 + id);
            }
        });
        for id in 1..=count {
            check(&expect_next(&mut stream), &json(id, "race"), &[]);
        }
    });
    world.tally.assert_each_dropped_once();
}

/// The response before a slow one is out already, and the one after it is late by the
/// adapter's rule only: its event waits at the source.
#[test]
fn a_slow_resolver_delays_the_response_of_its_event() {
    let (op, world, watch) = (message_added(), World::default(), Watch::default());
    let context = world.context();
    let events = [world.event(1, "a"), world.slow_event(2, "b"), world.event(3, "c")];
    let mut stream = Box::pin(responses(&op.operation, op.at, watch.source(ready(events)), Request::new(&context)));
    let Poll::Ready(Some(Ok(first))) = next(&mut stream).settle() else { panic!("the first event waits for the second") };
    check(&first, &json(1, "a"), &[]);
    let mut task = next(&mut stream);
    task.expect_parked();
    assert_eq!((world.gate.waiting(), watch.given()), (vec![102], 2));
    world.gate.open(102);
    check(&task.expect_done().unwrap().unwrap(), &json(2, "b"), &[]);
    drop(task);
    let Poll::Ready(Some(Ok(third))) = next(&mut stream).settle() else { panic!("the third event has nothing to wait for") };
    check(&third, &json(3, "c"), &[]);
}

/// The consumer gives up waiting for an item and asks again, as `select!` does: the execution
/// belongs to the stream, so it goes on, and the new consumer is the one that is woken.
#[test]
fn a_consumer_that_asks_again() {
    let (op, world) = (message_added(), World::default());
    let context = world.context();
    let mut stream = Box::pin(responses(&op.operation, op.at, ready([world.slow_event(1, "again")]), Request::new(&context)));
    next(&mut stream).expect_parked();
    let mut task = next(&mut stream);
    task.expect_parked();
    world.gate.open(101);
    check(&task.expect_done().unwrap().unwrap(), &json(1, "again"), &[]);
    assert_eq!(world.tally.made("future"), 1);
    assert_eq!(world.calls.get(), [[1]]);
}

// ---- Ends and failures ------------------------------------------------------------------

#[test]
fn a_source_that_fails_ends_the_stream_with_its_error() {
    let (op, world, watch) = (message_added(), World::default(), Watch::default());
    let context = world.context();
    let events = stream::iter(vec![Ok(world.event(1, "a")), Err("broker lost".to_owned()), Ok(world.event(2, "b"))]);
    let mut stream = Box::pin(responses(&op.operation, op.at, watch.source(events), Request::new(&context)));
    check(&expect_next(&mut stream), &json(1, "a"), &[]);
    assert_eq!(block_on(stream.next()).unwrap().err().unwrap(), "broker lost");
    assert!(watch.dropped(), "a source that failed is dropped at once");
    assert!(block_on(stream.next()).is_none());
    assert_eq!((watch.given(), world.calls.get()), (2, vec![vec![1]]), "nothing is executed after the failure");
    world.tally.assert_each_dropped_once();
}

/// `subscribe` runs once, before there is a stream. Its failure is the request's.
#[test]
fn subscribe_that_fails_makes_no_stream() {
    async fn subscribe(world: &World, room: i64) -> Result<impl Stream<Item = Item> + Unpin + use<>, String> {
        world.gate.wait(room).await;
        if room < 0 {
            return Err(format!("no room {room}"));
        }
        Ok(ready([world.event(room, "welcome")]))
    }
    async fn serve<'a>(op: &'a Op<Event>, room: i64, context: &'a Context) -> Result<impl Stream<Item = Result<Response, String>> + 'a, String> {
        let events = subscribe(context.get().unwrap(), room).await?;
        Ok(responses(&op.operation, op.at, events, Request::new(context)))
    }
    let (op, world) = (message_added(), World::default());
    let context = world.context();
    [-1, 5].into_iter().for_each(|room| world.gate.open(room));
    assert_eq!(block_on(serve(&op, -1, &context)).err().unwrap(), "no room -1");
    assert!(world.tally.drops().is_empty() && world.calls.get().is_empty(), "nothing was executed");
    let mut stream = Box::pin(block_on(serve(&op, 5, &context)).unwrap());
    check(&expect_next(&mut stream), &json(5, "welcome"), &[]);
    assert!(block_on(stream.next()).is_none());
}

#[test]
fn an_event_whose_resolver_fails_does_not_end_the_stream() {
    let (op, world) = (message_added(), World::default());
    let context = world.context();
    let events = [world.event(1, "a"), world.event(2, ""), world.event(3, "c")];
    let mut stream = Box::pin(responses(&op.operation, op.at, ready(events), Request::new(&context)));
    check(&expect_next(&mut stream), &json(1, "a"), &[]);
    check(&expect_next(&mut stream), &json(2, ""), &[r#"nothing to shout @ ["messageAdded","shout"]"#]);
    check(&expect_next(&mut stream), &json(3, "c"), &[]);
    world.tally.assert_each_dropped_once();
}

/// The failure takes the whole payload with it, up to `data`.
#[test]
fn an_event_without_data_does_not_end_the_stream() {
    let mut b = Operation::builder();
    let (root, message) = (b.position::<Event>(), b.position::<Event>());
    b.field(root, "messageAdded", message.object().non_null(), payload);
    b.field(message, "shout", Ty::STRING.non_null(), shout);
    let (op, world) = (Op::new(b, root), World::default());
    let context = world.context();
    let mut stream = Box::pin(responses(&op.operation, op.at, ready([world.event(1, ""), world.event(2, "b")]), Request::new(&context)));
    check(&expect_next(&mut stream), "null", &[r#"nothing to shout @ ["messageAdded","shout"]"#]);
    check(&expect_next(&mut stream), r#"{"messageAdded":{"shout":"B"}}"#, &[]);
}

/// What the request must bring is checked by `execute`. An adapter that does not ask before, as
/// [`subscribe`] does, starts a subscription that panics at its first event.
#[test]
fn a_missing_loader_is_noticed_at_the_first_event() {
    let (op, world, watch) = (message_added(), World::default(), Watch::default());
    let context = Context::new().with(world.clone());
    let (send, events) = mpsc::unbounded::<Item>();
    let mut stream = Box::pin(responses(&op.operation, op.at, watch.source(events), Request::new(&context)));
    next(&mut stream).expect_parked();
    send.unbounded_send(Ok(world.event(1, "a"))).unwrap();
    let panic = catch_unwind(AssertUnwindSafe(|| next(&mut stream).poll().is_ready())).unwrap_err();
    let message = panic.downcast_ref::<String>().unwrap();
    assert!(message.starts_with("the request has no loader"), "{message}");
    // The panic took the event and the source with it, before the stream is dropped.
    assert!(watch.dropped());
    world.tally.assert_each_dropped_once();
}

/// The same mistake with the check: the message of that panic, and the source is not opened.
#[test]
fn a_subscription_that_lacks_something_is_refused_before_its_source_is_opened() {
    let (op, world) = (message_added(), World::default());
    let opened = Cell::new(0);
    let open = || {
        opened.set(opened.get() + 1);
        ready([world.event(1, "a")])
    };
    let world_type = std::any::type_name::<World>();
    let loader_type = std::any::type_name::<Authors>();
    let cases = [
        (Context::new().with(world.clone()), format!("the request has no loader `{loader_type}`, which field `author` needs")),
        (Context::new().with(Authors(world.clone())), format!("the request has no context value of type `{world_type}`, which field `shout` needs")),
    ];
    for (context, message) in &cases {
        let request = Request::new(context);
        assert_eq!(subscribe(&op.operation, op.at, open, request).err().unwrap(), *message);
        let event = World::default().event(1, "a");
        let panic = catch_unwind(AssertUnwindSafe(|| drop(op.start(&event, request)))).unwrap_err();
        assert_eq!(panic.downcast_ref::<String>(), Some(message), "what executing says");
    }
    assert_eq!((opened.get(), world.tally.made("event")), (0, 0));

    let context = world.context();
    let mut stream = Box::pin(subscribe(&op.operation, op.at, open, Request::new(&context)).unwrap());
    assert_eq!(opened.get(), 1);
    check(&expect_next(&mut stream), &json(1, "a"), &[]);
    assert!(block_on(stream.next()).is_none());
}

// ---- A context per event ----------------------------------------------------------------

/// The place of an event in its subscription.
struct Sequence {
    number: i64,
    _token: Token,
}

impl Resource for Sequence {}

/// Where the shared context has its `World`.
struct Home(AtomicUsize);

/// Pure and async resolvers see the event's own value, a shared one of the same type is hidden,
/// and everything else is the shared context's, not a copy.
#[test]
fn an_event_has_context_values_of_its_own() {
    async fn later(event: &Event, sequence: &Sequence, world: &World) -> i64 {
        world.gate.wait(100 + event.id).await;
        sequence.number
    }
    let mut b = Operation::builder();
    let (root, by) = (b.position::<Event>(), b.position::<Author>());
    b.field(root, "id", Ty::INT, |e: &Event| e.id);
    b.field(root, "sequence", Ty::INT, |_: &Event, sequence: &Sequence| sequence.number);
    b.field(root, "later", Ty::INT, later);
    b.field(root, "author", by.object(), author);
    b.field(by, "name", Ty::STRING, by_ref(|a: &Author| &a.name));
    b.field(root, "shared", Ty::BOOLEAN, |_: &Event, cx: FieldCx<'_>| {
        std::ptr::from_ref(cx.context::<World>()).addr() == cx.context::<Home>().0.load(SeqCst)
    });
    let (op, world, own) = (Op::new(b, root), World::default(), Tally::default());

    let sequence = |number| Sequence { number, _token: own.token("sequence") };
    let services = world.context().with(Home(AtomicUsize::new(0)));
    // The value that each event replaces must be there for the check: it knows the context's
    // types and nothing of what the adapter will add.
    let lacking = op.operation.check(&Request::new(&services)).unwrap_err();
    assert!(lacking.contains("Sequence`, which field `sequence` needs"), "{lacking}");
    let shared = services.with(sequence(-1));
    assert_eq!(op.operation.check(&Request::new(&shared)), Ok(()));
    shared.get::<Home>().unwrap().0.store(std::ptr::from_ref(shared.get::<World>().unwrap()).addr(), SeqCst);

    let mut count = 0;
    let number = |_: &Event| {
        count += 1;
        sequence(count)
    };
    let events = ready([7, 5, 7].map(|id| world.event(id, "")));
    let mut stream = Box::pin(is_send(responses_with(&op.operation, op.at, events, &shared, number)));
    for (index, id) in [7, 5, 7].into_iter().enumerate() {
        if index < 2 {
            next(&mut stream).expect_parked();
            world.gate.open(100 + id);
        }
        let n = index + 1;
        check(&expect_next(&mut stream), &format!(r#"{{"id":{id},"sequence":{n},"later":{n},"author":{{"name":"a{id}"}},"shared":true}}"#), &[]);
        let drops: Vec<u32> = (0..=n).map(|made| u32::from(made > 0)).collect();
        assert_eq!(own.drops(), drops, "an event's value goes with the event, the shared one stays");
    }
    drop(stream);
    assert_eq!(shared.get::<Sequence>().unwrap().number, -1);
    let event = world.event(7, "");
    check(&op.run_with(&event, &shared), r#"{"id":7,"sequence":-1,"later":-1,"author":{"name":"a7"},"shared":true}"#, &[]);
    drop(shared);
    own.assert_each_dropped_once();
}

// ---- Events of several types ------------------------------------------------------------

struct Removed {
    id: i64,
    _token: Token,
}

fn topics() -> [Topic; 2] {
    let added = message_added();
    let mut b = Operation::builder();
    let (root, by) = (b.position::<Removed>(), b.position::<Author>());
    b.field(root, "messageRemoved", Ty::INT, |removed: &Removed| removed.id);
    b.field(root, "author", by.object(), |removed: &Removed, authors: Lookup<Authors>| -> Load<Authors> { authors.one(removed.id % 10) });
    b.field(by, "name", Ty::STRING, by_ref(|a: &Author| &a.name));
    [Topic { operation: added.operation, at: added.at.pos() }, Topic { operation: b.build(), at: root.pos() }]
}

/// One stream of responses from events of two types, each executed with the plan of its topic.
#[test]
fn events_of_several_types_in_one_stream() {
    let ([added, removed], world) = (topics(), World::default());
    let context = world.context();
    let gone = |id| -> Box<dyn AnyRow> { Box::new(Removed { id, _token: world.tally.token("event") }) };
    let events: [(&Topic, Box<dyn AnyRow>); 4] =
        [(&added, Box::new(world.event(1, "a"))), (&removed, gone(1)), (&added, Box::new(world.slow_event(2, "b"))), (&removed, gone(2))];
    let mut stream = Box::pin(is_send(erased_responses(stream::iter(events.map(Ok::<_, String>)), Request::new(&context))));
    check(&expect_next(&mut stream), &json(1, "a"), &[]);
    check(&expect_next(&mut stream), r#"{"messageRemoved":1,"author":{"name":"a1"}}"#, &[]);
    next(&mut stream).expect_parked();
    world.gate.open(102);
    check(&expect_next(&mut stream), &json(2, "b"), &[]);
    check(&expect_next(&mut stream), r#"{"messageRemoved":2,"author":{"name":"a2"}}"#, &[]);
    assert!(block_on(stream.next()).is_none());
    assert_eq!(world.calls.get(), [[1], [1], [2], [2]]);
    world.tally.assert_each_dropped_once();
}

/// An erased root in each form that is taken, in parallel and serially.
#[test]
fn an_erased_event_as_a_reference_and_as_a_row() {
    let ([_, removed], world) = (topics(), World::default());
    let (context, expected) = (world.context(), r#"{"messageRemoved":3,"author":{"name":"a3"}}"#);
    let event: Box<dyn AnyRow> = Box::new(Removed { id: 3, _token: world.tally.token("event") });
    let (kernels, plan, request) = (removed.operation.kernels(), removed.operation.plan(), Request::new(&context));
    let row = Row::from(&*event);
    assert!(row.row_type() == RowType::of::<Removed>(), "a topic can be found by the type of an event");
    check(&block_on(engine::execute(kernels, plan, removed.at, &*event, request)), expected, &[]);
    check(&block_on(engine::execute(kernels, plan, removed.at, row, request)), expected, &[]);
    check(&block_on(engine::execute_serial(kernels, plan, removed.at, &*event, request)), expected, &[]);
    check(&block_on(engine::execute_serial(kernels, plan, removed.at, row, request)), expected, &[]);
}

/// An event sent to the topic of another type, and a box passed where its content was meant:
/// `&event` is a reference to a typed value too, and that type is the box.
#[test]
fn an_erased_event_of_the_wrong_type_names_both_types() {
    let ([added, removed], world) = (topics(), World::default());
    let context = world.context();
    let message = |holds: &str, found: &str| format!("rows do not match the position's type: the position holds `{holds}`, the rows are `{found}`");
    let (event_type, removed_type) = (std::any::type_name::<Event>(), std::any::type_name::<Removed>());

    let event: Box<dyn AnyRow> = Box::new(world.event(1, "a"));
    let mut stream = Box::pin(erased_responses(stream::iter([Ok::<_, String>((&removed, event))]), Request::new(&context)));
    let panic = catch_unwind(AssertUnwindSafe(|| next(&mut stream).poll().is_ready())).unwrap_err();
    assert_eq!(*panic.downcast_ref::<String>().unwrap(), message(removed_type, event_type));
    assert!(world.calls.get().is_empty());

    let event: Box<dyn AnyRow> = Box::new(world.event(1, "a"));
    let boxed = || drop(engine::execute(added.operation.kernels(), added.operation.plan(), added.at, &event, Request::new(&context)));
    let panic = catch_unwind(AssertUnwindSafe(boxed)).unwrap_err();
    assert_eq!(*panic.downcast_ref::<String>().unwrap(), message(event_type, std::any::type_name::<Box<dyn AnyRow>>()));
    drop((stream, event));
    world.tally.assert_each_dropped_once();
}

// ---- Cancelling -------------------------------------------------------------------------

/// Dropped before the first poll, while its source is waited for, in the middle of an event
/// (with a loader's call out, or returned and its values kept), and between two events.
#[test]
fn dropping_the_stream_drops_the_execution_and_the_source() {
    let op = message_added();
    for stage in 0..5 {
        let (world, watch) = (World { hold_loads: true, ..World::default() }, Watch::default());
        let context = world.context();
        let (send, events) = mpsc::unbounded::<Item>();
        let mut stream = Box::pin(responses(&op.operation, op.at, watch.source(events), Request::new(&context)));
        let made = |what| world.tally.made(what);
        if stage >= 1 {
            next(&mut stream).expect_parked();
            assert_eq!(watch.given(), 0);
        }
        if stage >= 2 {
            send.unbounded_send(Ok(world.slow_event(1, "a"))).unwrap();
            next(&mut stream).expect_parked();
            // The future of `shout`, the loader's call and a kept stamp, all alive or kept.
            assert_eq!((made("future"), made("call"), made("stamp"), made("author")), (1, 1, 1, 0));
            assert_eq!(world.gate.waiting(), [1, 101]);
            assert!(world.tally.drops().iter().all(|drops| *drops == 0));
        }
        if stage >= 3 {
            world.gate.open(1);
            next(&mut stream).expect_parked();
            assert_eq!((made("author"), world.gate.waiting()), (1, vec![101]));
            // Event, future, call, stamp and author: only the call is over.
            assert_eq!(world.tally.drops().iter().sum::<u32>(), 1);
        }
        if stage >= 4 {
            world.gate.open(101);
            check(&expect_next(&mut stream), &json(1, "a"), &[]);
            world.tally.assert_each_dropped_once();
        }
        assert!(!watch.dropped() && !send.is_closed());
        drop(stream);
        assert!(watch.dropped(), "stage {stage}");
        assert!(send.is_closed(), "the sender learns that nobody listens");
        if stage >= 2 {
            world.tally.assert_each_dropped_once();
        }
        assert_eq!(world.calls.get().len(), usize::from(stage >= 2));
        // Late events find nothing to wake.
        [1, 101].into_iter().for_each(|name| world.gate.open(name));
    }
}

/// The execution goes before the source it came from.
#[test]
fn an_execution_in_flight_is_dropped_before_its_source() {
    struct Logs(&'static str, Arc<Mutex<Vec<&'static str>>>);
    impl Drop for Logs {
        fn drop(&mut self) {
            self.1.lock().unwrap().push(self.0);
        }
    }
    async fn wait(root: &Logs) -> i64 {
        let _held = Logs("future", root.1.clone());
        std::future::pending().await
    }
    let mut b = Operation::builder();
    let root = b.position::<Logs>();
    b.field(root, "wait", Ty::INT, wait);
    let (op, log) = (Op::new(b, root), Arc::<Mutex<Vec<_>>>::default());
    let (source, made) = (Logs("source", log.clone()), log.clone());
    let events = stream::iter([()]).map(move |()| {
        let _ = &source;
        Ok::<_, String>(Logs("event", made.clone()))
    });
    let mut stream = Box::pin(responses(&op.operation, op.at, events, Request::default()));
    next(&mut stream).expect_parked();
    drop(stream);
    assert_eq!(*log.lock().unwrap(), ["future", "event", "source"]);
}

// ---- Serial -----------------------------------------------------------------------------

/// `execute_serial` composes the same way: a scope per root field, for every event.
#[test]
fn a_serial_execution_per_event() {
    let mut b = Operation::builder();
    let (root, first, second) = (b.position::<Event>(), b.position::<Author>(), b.position::<Author>());
    for (key, at) in [("first", first), ("second", second)] {
        b.field(root, key, at.object(), author);
        b.field(at, "name", Ty::STRING, by_ref(|a: &Author| &a.name));
    }
    let (op, world) = (Op::new(b, root), World::default());
    let context = world.context();
    let (operation, at, request) = (&op.operation, op.at, Request::new(&context));
    let events = stream::iter([world.event(1, ""), world.event(2, "")]);
    let mut stream = Box::pin(is_send(events.then(move |event| async move { operation.execute_serial(at, &event, request).await })));
    for id in [1, 2] {
        let expected = format!(r#"{{"first":{{"name":"a{id}"}},"second":{{"name":"a{id}"}}}}"#);
        check(&block_on(stream.next()).unwrap(), &expected, &[]);
    }
    assert_eq!(world.calls.get(), [[1], [1], [2], [2]], "a call per root field and event");
    drop(stream);
    world.tally.assert_each_dropped_once();
}
