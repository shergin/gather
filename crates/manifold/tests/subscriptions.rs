//! `EventStream` and `SchemaBuilder::subscribe`: how a stream of events is made and what it
//! promises, what opens a subscription, what an event may be, and what a schema with
//! subscriptions is refused for.

mod schema_kit;

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use futures::channel::mpsc;
use futures::stream::{Stream, StreamExt};
use manifold::*;
use schema_kit::*;

// ---- Streams ----------------------------------------------------------------------------

/// Everything that is left of a stream.
fn all<T: 'static>(mut stream: EventStream<T>) -> Vec<T> {
    std::iter::from_fn(|| block_on(stream.next())).collect()
}

fn poll<T: 'static>(stream: &mut EventStream<T>) -> Poll<Option<T>> {
    stream.poll_next(&mut TaskContext::from_waker(Waker::noop()))
}

#[test]
fn a_stream_of_events_that_are_there() {
    assert_eq!(all(EventStream::of([3, 1, 2])), [3, 1, 2]);
    assert_eq!(all(EventStream::of(Vec::<String>::new())), [""; 0]);
    assert_eq!(all(EventStream::of((1..4).map(|number| number * 10))), [10, 20, 30]);
    // They are taken one at a time, so there need be no end to them.
    let taken = Arc::new(AtomicUsize::new(0));
    let count = taken.clone();
    let mut stream = EventStream::of((0..).inspect(move |_: &i32| _ = count.fetch_add(1, SeqCst)));
    assert_eq!(taken.load(SeqCst), 0);
    assert_eq!((poll(&mut stream), poll(&mut stream)), (Poll::Ready(Some(0)), Poll::Ready(Some(1))));
    assert_eq!(taken.load(SeqCst), 2);
}

/// The function is called for an event when the one before it was handed over, and the future
/// that it returned is polled until it is ready.
#[test]
fn a_stream_of_futures() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let mut stream = EventStream::from_fn(move || {
        let number = count.fetch_add(1, SeqCst);
        async move {
            Pause(2).await;
            (number < 2).then(|| format!("event {number}"))
        }
    });
    for number in 0..2 {
        assert_eq!(calls.load(SeqCst), number);
        for _ in 0..2 {
            assert_eq!(poll(&mut stream), Poll::Pending);
            assert_eq!(calls.load(SeqCst), number + 1);
        }
        assert_eq!(poll(&mut stream), Poll::Ready(Some(format!("event {number}"))));
    }
    assert_eq!(block_on(stream.next()), None);
    assert_eq!(calls.load(SeqCst), 3);
}

/// A wait that is given up leaves the future where it is: no event is lost.
#[test]
fn a_wait_that_is_given_up() {
    let (send, receive) = mpsc::unbounded();
    let receive = Arc::new(futures::lock::Mutex::new(receive));
    let mut stream = EventStream::from_fn(move || {
        let receive = receive.clone();
        async move { receive.lock().await.next().await }
    });
    for _ in 0..2 {
        let mut next = std::pin::pin!(stream.next());
        assert!(next.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())).is_pending());
    }
    send.unbounded_send(1).unwrap();
    send.unbounded_send(2).unwrap();
    drop(send);
    assert_eq!(all(stream), [1, 2]);
}

/// A stream of another library, as the documentation says.
#[test]
fn a_stream_from_a_function_that_is_polled() {
    let (send, receive) = mpsc::unbounded();
    let mut stream = Box::pin(receive);
    let mut stream = EventStream::poll_fn(move |cx| stream.as_mut().poll_next(cx));
    assert_eq!(poll(&mut stream), Poll::Pending);
    send.unbounded_send("a").unwrap();
    assert_eq!(poll(&mut stream), Poll::Ready(Some("a")));
    drop(send);
    assert_eq!(poll(&mut stream), Poll::Ready(None));
}

/// A state that counts what becomes of it: how many there are, which is one at any time.
struct State {
    handed: usize,
    drops: Arc<AtomicUsize>,
}

impl Drop for State {
    fn drop(&mut self) {
        self.drops.fetch_add(1, SeqCst);
    }
}

fn state() -> (State, Arc<AtomicUsize>) {
    let drops = Arc::<AtomicUsize>::default();
    (State { handed: 0, drops: drops.clone() }, drops)
}

/// The state goes into the future of each event and comes back with it. The function is called
/// when an event is asked for and the one before it was handed over, and no more once the stream
/// has ended; the state that its last future kept is gone by then.
#[test]
fn a_stream_from_a_state() {
    let (calls, (state, drops)) = (Arc::new(AtomicUsize::new(0)), state());
    let mut stream = EventStream::unfold(state, {
        let calls = calls.clone();
        move |mut state: State| {
            calls.fetch_add(1, SeqCst);
            async move {
                state.handed += 1;
                (state.handed <= 3).then(|| (format!("event {}", state.handed), state))
            }
        }
    });
    assert_eq!(calls.load(SeqCst), 0, "nothing is done before an event is asked for");
    for number in 1..=3 {
        assert_eq!(poll(&mut stream), Poll::Ready(Some(format!("event {number}"))));
        assert_eq!((calls.load(SeqCst), drops.load(SeqCst)), (number, 0));
    }
    for _ in 0..3 {
        assert_eq!(poll(&mut stream), Poll::Ready(None));
        assert_eq!((calls.load(SeqCst), drops.load(SeqCst)), (4, 1));
    }
    drop(stream);
    assert_eq!(drops.load(SeqCst), 1);
}

/// One future is polled until its event is there, also where the wait for it is given up between,
/// and the next is made for the event after it.
#[test]
fn a_stream_from_a_state_that_waits() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut stream = EventStream::unfold(0, {
        let calls = calls.clone();
        move |number: usize| {
            calls.fetch_add(1, SeqCst);
            async move {
                Pause(2).await;
                (number < 2).then_some((number, number + 1))
            }
        }
    });
    for (made, event) in [(1, Some(0)), (2, Some(1)), (3, None)] {
        for _ in 0..2 {
            let mut next = std::pin::pin!(stream.next());
            assert!(next.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())).is_pending());
            assert_eq!(calls.load(SeqCst), made);
        }
        assert_eq!((poll(&mut stream), calls.load(SeqCst)), (Poll::Ready(event), made));
    }
    assert_eq!((poll(&mut stream), calls.load(SeqCst)), (Poll::Ready(None), 3));
}

/// The receiving end of a channel, which the future borrows while it waits, and from which it may
/// take more than one message for an event.
#[test]
fn a_stream_from_the_receiving_end_of_a_channel() {
    let (send, receive) = mpsc::unbounded::<Result<i32, ()>>();
    let stream = EventStream::unfold(receive, async |mut receive| {
        loop {
            match receive.next().await? {
                Ok(number) => return Some((number, receive)),
                Err(()) => continue,
            }
        }
    });
    let mut stream = stream;
    let mut next = Task::new(stream.next());
    assert!(next.settle().is_pending());
    send.unbounded_send(Err(())).unwrap();
    assert!(next.is_woken() && next.settle().is_pending());
    send.unbounded_send(Ok(1)).unwrap();
    assert!(next.is_woken(), "whoever waits for an event is woken by it");
    assert_eq!(next.expect_done(), Some(1));
    drop(next);
    [Ok(2), Err(()), Err(()), Ok(3)].into_iter().for_each(|message| send.unbounded_send(message).unwrap());
    drop(send);
    assert_eq!(all(stream), [2, 3]);
}

/// The state is dropped once, wherever it is when the stream is: not handed over yet, with a
/// future that waits for it, or between two events.
#[test]
fn a_stream_from_a_state_drops_it_once() {
    for polls in 0..3 {
        let (state, drops) = state();
        let mut stream = EventStream::unfold(state, async |mut state: State| {
            state.handed += 1;
            if state.handed == 2 {
                std::future::pending::<()>().await;
            }
            Some((state.handed, state))
        });
        for number in 1..=polls {
            assert_eq!(poll(&mut stream), if number == 1 { Poll::Ready(Some(1)) } else { Poll::Pending });
        }
        assert_eq!(drops.load(SeqCst), 0);
        drop(stream);
        assert_eq!(drops.load(SeqCst), 1, "after {polls} polls");
    }
}

/// What a stream does when it is dropped is up to what it holds: that is dropped with it.
#[test]
fn a_stream_drops_what_it_holds() {
    let held = Arc::new(());
    let [polled, called] = [held.clone(), held.clone()];
    let streams: [EventStream<i32>; 2] = [
        EventStream::poll_fn(move |_| if Arc::strong_count(&polled) > 0 { Poll::Pending } else { Poll::Ready(None) }),
        EventStream::from_fn(move || {
            let called = called.clone();
            async move {
                std::future::pending::<()>().await;
                drop(called);
                None
            }
        }),
    ];
    let streams = streams.map(|mut stream| {
        assert_eq!(poll(&mut stream), Poll::Pending);
        stream
    });
    assert_eq!(Arc::strong_count(&held), 4);
    drop(streams);
    assert_eq!(Arc::strong_count(&held), 1);
}

/// Who polls a stream by hand past its end asks again whatever it is made from: a stream does
/// not remember that it has ended. What comes of that is up to what is asked.
#[test]
fn a_stream_that_has_ended_is_asked_again_by_hand() {
    let every_other = || {
        let mut number = -1;
        move || {
            number += 1;
            (number % 2 == 0).then_some(number)
        }
    };
    let (mut polled, mut called) = (every_other(), every_other());
    let from_poll_fn = EventStream::poll_fn(move |_| Poll::Ready(polled()));
    let from_fn = EventStream::from_fn(move || std::future::ready(called()));
    for mut stream in [from_poll_fn, from_fn, EventStream::of(std::iter::from_fn(every_other()))] {
        let events = [(); 4].map(|()| poll(&mut stream));
        assert_eq!(events, [Some(0), None, Some(2), None].map(Poll::Ready));
    }
}

/// A subscription does not ask a stream again that said there are no more events.
#[test]
fn a_stream_that_has_ended_is_not_asked_by_a_subscription() {
    let asked = Arc::new(AtomicUsize::new(0));
    let service = one_field(INT, {
        let asked = asked.clone();
        move |_: &Root| {
            let asked = asked.clone();
            // It would go on after its end.
            EventStream::poll_fn(move |_| Poll::Ready(Some(asked.fetch_add(1, SeqCst) as i32).filter(|number| number % 2 == 0)))
        }
    });
    let mut subscription = started(&service, "subscription { x }", None, Request::default());
    assert_eq!(rest(&mut subscription), [r#"{"data":{"x":0}}"#]);
    assert!(block_on(subscription.next()).is_none());
    assert_eq!(asked.load(SeqCst), 2);
}

// ---- Services ---------------------------------------------------------------------------

/// The object that every operation starts at.
struct Root {
    base: i32,
}

#[derive(Debug, PartialEq)]
struct Post {
    id: i32,
}

fn post(id: i32) -> Post {
    Post { id }
}

/// A schema with a query, a subscription type without fields and a type `Post`.
fn start() -> (SchemaBuilder, Type<Object<Root>>, Type<Object<Post>>) {
    let mut b = Schema::builder();
    let (query, subscription, post) = (b.object::<Root>("Query"), b.object::<Root>("Subscription"), b.object::<Post>("Post"));
    b.field(query, "base", INT.non_null(), |root: &Root| root.base);
    b.field(post, "id", INT.non_null(), |post: &Post| post.id);
    (b, subscription, post)
}

#[track_caller]
fn finish(b: SchemaBuilder) -> Service {
    serve(built(b).serve().query(Root { base: 1 }).subscription(Root { base: 100 }))
}

/// A service whose subscription type has the one field `x`, which `open` opens.
#[track_caller]
fn one_field<K, Form>(ty: Type<K>, open: impl Opener<Root, K, Form>) -> Service {
    let (mut b, subscription, _) = start();
    b.subscribe(subscription, "x", ty, open);
    finish(b)
}

#[track_caller]
fn started<'a>(service: &'a Service, document: &str, variables: Option<&str>, request: Request<'a>) -> Subscription<'a> {
    block_on(service.subscribe(document, None, variables, request)).unwrap_or_else(|refusal| panic!("{refusal:?}\nfor {document}"))
}

fn rest(subscription: &mut Subscription<'_>) -> Vec<String> {
    std::iter::from_fn(|| block_on(subscription.next())).take(100).map(|reply| String::from_utf8(reply.to_json()).unwrap()).collect()
}

/// Checks the `data` of every reply to a subscription in which nothing fails.
#[track_caller]
fn answers(service: &Service, document: &str, data: &[&str]) {
    let expected: Vec<String> = data.iter().map(|data| format!(r#"{{"data":{data}}}"#)).collect();
    assert_eq!(rest(&mut started(service, document, None, Request::default())), expected, "{document}");
}

/// The step that refuses a subscription, and each reason as it prints.
#[track_caller]
fn refused(service: &Service, document: &str, variables: Option<&str>) -> (Step, Vec<String>) {
    let refusal = block_on(service.subscribe(document, None, variables, Request::default())).expect_err("the subscription is started");
    (refusal.step, refusal.errors.iter().map(ToString::to_string).collect())
}

// ---- What an event may be ---------------------------------------------------------------

/// Each event is lent to the field, which is of the type that the schema says. A wrapper that
/// may be null is null for `None`.
#[test]
fn events_of_every_kind() {
    let (mut b, on, posts) = start();
    let level = b.enumeration("Level", ["LOW", "HIGH"]);
    b.subscribe(on, "int", INT.non_null(), |_: &Root| EventStream::of([1, 2]));
    b.subscribe(on, "text", STRING.non_null(), |_: &Root| EventStream::of(["a".to_owned()]));
    b.subscribe(on, "literal", STRING, |_: &Root| EventStream::of(["a"]));
    b.subscribe(on, "maybe", FLOAT, |_: &Root| EventStream::of([Some(0.5), None]));
    b.subscribe(on, "list", BOOLEAN.list(), |_: &Root| EventStream::of([vec![Some(true), None], vec![]]));
    b.subscribe(on, "level", level, |_: &Root| EventStream::of(["HIGH", "NONE"]));
    b.subscribe(on, "post", posts.non_null(), |_: &Root| EventStream::of([post(1), post(2)]));
    b.subscribe(on, "maybePost", posts, |_: &Root| EventStream::of([None, Some(post(3))]));
    b.subscribe(on, "posts", posts.non_null().list().non_null(), |_: &Root| EventStream::of([vec![post(4), post(5)], vec![]]));
    b.subscribe(on, "shared", posts, |_: &Root| EventStream::of([Arc::new(post(6))]));
    b.subscribe(on, "boxed", posts, |_: &Root| EventStream::of([Box::new(post(7))]));
    let service = finish(b);
    let types = service.schema().to_string();
    let subscription = &types[types.find("type Subscription").unwrap()..];
    assert_eq!(
        &subscription[..=subscription.find('}').unwrap()],
        "type Subscription {\n  int: Int!\n  text: String!\n  literal: String\n  maybe: Float\n  list: [Boolean]\n  level: Level\n  post: Post!\n  maybePost: Post\n  posts: [Post!]!\n  shared: Post\n  boxed: Post\n}"
    );
    answers(&service, "subscription { int }", &[r#"{"int":1}"#, r#"{"int":2}"#]);
    answers(&service, "subscription { text }", &[r#"{"text":"a"}"#]);
    answers(&service, "subscription { literal }", &[r#"{"literal":"a"}"#]);
    answers(&service, "subscription { maybe }", &[r#"{"maybe":0.5}"#, r#"{"maybe":null}"#]);
    answers(&service, "subscription { list }", &[r#"{"list":[true,null]}"#, r#"{"list":[]}"#]);
    answers(&service, "subscription { post { id } }", &[r#"{"post":{"id":1}}"#, r#"{"post":{"id":2}}"#]);
    answers(&service, "subscription { maybePost { id } }", &[r#"{"maybePost":null}"#, r#"{"maybePost":{"id":3}}"#]);
    answers(&service, "subscription { posts { id } }", &[r#"{"posts":[{"id":4},{"id":5}]}"#, r#"{"posts":[]}"#]);
    answers(&service, "subscription { shared { id } }", &[r#"{"shared":{"id":6}}"#]);
    answers(&service, "subscription { boxed { id } }", &[r#"{"boxed":{"id":7}}"#]);
    // An event is held to the type as any value is.
    assert_eq!(
        rest(&mut started(&service, "subscription { level }", None, Request::default())),
        [r#"{"data":{"level":"HIGH"}}"#.to_owned(), failed(&[("the resolver returned `NONE`, and `Level` has no such value", 16, r#"["level"]"#)], r#"{"level":null}"#)]
    );
}

// ---- What opens a subscription ----------------------------------------------------------

struct Shelf(Mutex<Vec<String>>);

impl Resource for Shelf {}

struct PostById;

impl Loader for PostById {
    type Key = i32;
    type Value = Post;

    async fn load(&self, ids: &[i32]) -> Vec<Loaded<Post>> {
        ids.iter().map(|id| if *id > 0 { Loaded::Found(post(*id)) } else { Loaded::Missing }).collect()
    }
}

struct Count(AtomicUsize);

impl Resource for Count {}

/// It is given the object that subscriptions start at, and is called once for a subscription.
#[test]
fn an_opener_is_called_once() {
    fn now(root: &Root, count: &Count) -> EventStream<i32> {
        count.0.fetch_add(1, SeqCst);
        EventStream::of([root.base, root.base + 1])
    }
    async fn later(root: &Root, count: &Count) -> EventStream<i32> {
        Pause(3).await;
        now(root, count)
    }
    for service in [one_field(INT, now), one_field(INT, later)] {
        let context = Context::new().with(Count(AtomicUsize::new(0)));
        let calls = || context.get::<Count>().unwrap().0.load(SeqCst);
        let mut subscription = started(&service, "subscription { x }", None, Request::new(&context));
        assert_eq!(calls(), 1);
        assert_eq!(rest(&mut subscription), [r#"{"data":{"x":100}}"#, r#"{"data":{"x":101}}"#]);
        assert_eq!(calls(), 1);
    }
}

/// Context values, a loader, and the arguments by name or as one value.
#[test]
fn what_an_opener_is_handed() {
    struct Page {
        first: i32,
        after: Option<i32>,
    }
    impl Arguments for Page {
        fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
            arguments.argument_or("first", INT.non_null(), 2).argument("after", INT);
        }

        fn read(arguments: &ArgumentSet) -> Result<Page, String> {
            let page = Page { first: InputType::read(arguments.get("first"))?, after: InputType::read(arguments.get("after"))? };
            if page.first < 0 { Err(format!("`first` is {}", page.first)) } else { Ok(page) }
        }
    }
    fn by_page(root: &Root, Args(page): Args<Page>, shelf: &Shelf) -> EventStream<i32> {
        shelf.0.lock().unwrap().push(format!("{} after {:?}", page.first, page.after));
        let from = page.after.unwrap_or(root.base);
        EventStream::of(from + 1..=from + page.first)
    }
    fn by_name(_: &Root, Args(arguments): Args<ArgumentSet>) -> EventStream<String> {
        EventStream::of([arguments.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join(" ")])
    }
    async fn by_load(_: &Root, Args(arguments): Args<'_, ArgumentSet>, posts: Lookup<'_, PostById>) -> Result<EventStream<i32>, Failure> {
        let id = arguments.get("id").and_then(Value::as_i32).unwrap_or(0);
        let post = posts.get(id).await?.ok_or("there is no such post")?;
        Ok(EventStream::of([post.id, post.id * 2]))
    }

    let (mut b, on, _) = start();
    b.subscribe(on, "page", INT, by_page).args::<Page>().description("A page.").deprecated("Too short.");
    b.subscribe(on, "named", STRING, by_name).argument("a", INT).argument_or("b", STRING, "x");
    b.subscribe(on, "loaded", INT, by_load).argument("id", INT);
    let service = finish(b);
    let context = Context::new().with(Shelf(Mutex::default())).with(PostById);
    let ask = |document: &str, variables: Option<&str>| rest(&mut started(&service, document, variables, Request::new(&context)));

    assert_eq!(ask("subscription { page }", None), [r#"{"data":{"page":101}}"#, r#"{"data":{"page":102}}"#]);
    assert_eq!(ask("subscription ($n: Int!) { page(first: $n, after: 5) }", Some(r#"{"n": 1}"#)), [r#"{"data":{"page":6}}"#]);
    assert_eq!(*context.get::<Shelf>().unwrap().0.lock().unwrap(), ["2 after None", "1 after Some(5)"]);
    assert_eq!(ask("subscription { named }", None), [r#"{"data":{"named":"b=\"x\""}}"#]);
    assert_eq!(ask("subscription { named(b: null, a: 1) }", None), [r#"{"data":{"named":"a=1 b=null"}}"#]);
    assert_eq!(ask("subscription { loaded(id: 4) }", None), [r#"{"data":{"loaded":4}}"#, r#"{"data":{"loaded":8}}"#]);

    let refused = |document: &str| {
        let refusal = block_on(service.subscribe(document, None, None, Request::new(&context))).unwrap_err();
        (refusal.step, refusal.errors[0].to_string())
    };
    assert_eq!(refused("subscription { loaded }"), (Step::Source, "there is no such post, at line 1, column 16".to_owned()));
    assert_eq!(refused("subscription { page(first: -1) }"), (Step::Source, "`first` is -1, at line 1, column 16".to_owned()));
    let field = service.schema().type_named("Subscription").unwrap().field("page").unwrap();
    assert_eq!((field.description(), field.deprecation()), (Some("A page."), Some("Too short.")));
}

/// A `Result` in the place of the stream: what it fails with refuses the subscription.
#[test]
fn openers_that_fail() {
    #[derive(Debug)]
    struct Denied;
    impl std::fmt::Display for Denied {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("this is not yours to hear")
        }
    }
    let fails = |root: &Root| if root.base == 100 { Err("nobody is here") } else { Ok(EventStream::of([1])) };
    assert_eq!(refused(&one_field(INT, fails), "subscription { x }", None), (Step::Source, vec!["nobody is here, at line 1, column 16".to_owned()]));
    let kept = one_field(INT, async |_: &Root| Err::<EventStream<i32>, _>(Denied));
    assert_eq!(refused(&kept, "subscription { ... { x } }", None), (Step::Source, vec!["this is not yours to hear, at line 1, column 22".to_owned()]));
    let refusal = block_on(kept.subscribe("subscription { x }", None, None, Request::default())).unwrap_err();
    assert!(refusal.errors[0].failure().unwrap().source::<Denied>().is_some());
    let opens = |_: &Root| Ok::<_, Denied>(EventStream::of([1]));
    answers(&one_field(INT, opens), "subscription { x }", &[r#"{"x":1}"#]);
}

/// What the events come from is dropped with the subscription.
#[test]
fn a_subscription_that_is_dropped() {
    let (send, receive) = mpsc::unbounded::<i32>();
    let receive = Mutex::new(Some(receive));
    let service = one_field(INT, move |_: &Root| {
        let mut receive = receive.lock().unwrap().take().unwrap();
        EventStream::poll_fn(move |cx| receive.poll_next_unpin(cx))
    });
    let mut subscription = started(&service, "subscription { x }", None, Request::default());
    let mut next = Task::new(subscription.next());
    assert!(next.settle().is_pending());
    send.unbounded_send(5).unwrap();
    assert_eq!(next.expect_done().unwrap().to_json(), br#"{"data":{"x":5}}"#);
    drop(next);
    assert!(!send.is_closed());
    drop(subscription);
    assert!(send.is_closed());
}

// ---- The schema -------------------------------------------------------------------------

/// Subscriptions start at the type that is said, or at the one named `Subscription`. If one kind
/// of operation has its type said, the others are said too.
#[test]
fn the_type_that_subscriptions_start_at() {
    let mut b = Schema::builder();
    let (query, feed) = (b.object::<Root>("Query"), b.object::<Root>("Feed"));
    b.field(query, "base", INT, |root: &Root| root.base);
    b.subscribe(feed, "x", INT, |root: &Root| EventStream::of([root.base]));
    b.query(query).subscription(feed);
    let service = finish(b);
    assert_eq!(service.schema().to_string().trim(), "schema {\n  query: Query\n  subscription: Feed\n}\n\ntype Query {\n  base: Int\n}\n\ntype Feed {\n  x: Int\n}");
    answers(&service, "subscription { x }", &[r#"{"x":100}"#]);

    // Without being said it is an object type like any other, and takes no source.
    let mut b = Schema::builder();
    let (query, feed) = (b.object::<Root>("Query"), b.object::<Root>("Feed"));
    b.field(query, "base", INT, |root: &Root| root.base);
    b.subscribe(feed, "x", INT, |root: &Root| EventStream::of([root.base]));
    assert_eq!(code_errors(b), [NOT_ROOT]);

    let (mut b, subscription, _) = start();
    b.subscribe(subscription, "x", INT, |root: &Root| EventStream::of([root.base]));
    b.subscription(subscription);
    assert_eq!(schema_errors(b), ["the schema says its root types, and none of them is for queries: a schema needs a query type"]);
}

const NOT_ROOT: &str = "a source is given to something that is not a field of the schema's subscription type";

#[test]
fn fields_of_the_wrong_type() {
    let (mut b, subscription, post) = start();
    b.field(subscription, "plain", INT, |root: &Root| root.base);
    b.subscribe(subscription, "x", INT, |_: &Root| EventStream::of([1]));
    b.subscribe(post, "events", INT, |_: &Post| EventStream::of([1]));
    assert_eq!(code_errors(b), [NOT_ROOT, "field `Subscription.plain` is given no source: a field of the subscription type has a kernel that opens it"]);
}

/// Opening costs nothing that a budget counts, and neither does the value of an event, which
/// is never an effect: also where the opener is `async`.
#[test]
fn a_cost_of_a_subscription() {
    let (mut b, subscription, _) = start();
    b.subscribe(subscription, "x", INT, async |_: &Root| EventStream::of([1])).cost(5);
    assert_eq!(code_errors(b), ["field `Subscription.x` is not resolved by an effect, and only an effect has a cost"]);
}

/// It is refused as `field` refuses it, whichever of the types it is.
#[test]
fn a_subscription_type_of_another_builder() {
    let (mut b, ..) = start();
    let (_, other, post) = start();
    let subscription = b.object::<Root>("Feed");
    let of_field = |b: &mut SchemaBuilder| panic_of(|| _ = b.field(other, "x", INT, |_: &Root| 1)).unwrap();
    let expected = of_field(&mut b);
    assert_eq!(panic_of(|| _ = b.subscribe(other, "x", INT, |_: &Root| EventStream::of([1]))).as_ref(), Some(&expected));
    assert_eq!(panic_of(|| _ = b.subscribe(subscription, "x", post, |_: &Root| EventStream::of([self::post(1)]))).as_ref(), Some(&expected));
    assert_eq!(panic_of(|| _ = b.subscription(other)).as_ref(), Some(&expected));
}

/// What a service does itself, the event and where a source is put, is not for a context to
/// have. What an opener takes is.
#[test]
fn what_a_context_lacks() {
    let service = one_field(INT, |_: &Root, _: &Shelf| EventStream::of([1]));
    assert_eq!(service.lacking(&Context::new()), ["the context has no context value of type `subscriptions::Shelf`"]);
    assert_eq!(service.lacking(&Context::new().with(Shelf(Mutex::default()))), [""; 0]);
    let service = one_field(INT, async |_: &Root, posts: Lookup<'_, PostById>| {
        let _ = posts;
        EventStream::of([1])
    });
    assert_eq!(service.lacking(&Context::new()), ["the context has no loader `subscriptions::PostById`"]);
}
