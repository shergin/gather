//! Subscriptions through a service: what opens one, the reply to each of its events, what is
//! an event's own, and what is refused. The kernels are written by hand against the engine.
//!
//! That the replies are what the specification says for any document is held in `differential`.

mod common;
mod observe_kit;
mod reference;
mod service_kit;

use std::any::type_name;
use std::collections::VecDeque;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Wake, Waker};

use manifold_engine::{
    Batcher, Budget as Points, Context, Cut, EffectKernel, ErrorKind, Failure, FieldCx, Flow, Frame, Kernel, Manifest, PureKernel, Request, Response, Row, RowType, Scope, Stop, Target,
    Yield,
};
use manifold_plan::*;
use manifold_schema::{FieldId, Schema};
use observe_kit::Seen;
use service_kit::{block_on, written};

// ---- Data -------------------------------------------------------------------------------

/// The object that every operation starts at.
struct Root {
    seat: &'static str,
}

struct User {
    id: i64,
}

/// What an event of these tests is: the value of the subscription's field.
enum Given {
    Null,
    Int(i64),
    User(User),
    /// A list, and `None` for a null in it.
    Users(Vec<Option<User>>),
    Fail(&'static str),
}

use Given::{Fail, Int, Null};

fn user(id: i64) -> Given {
    Given::User(User { id })
}

fn users(ids: &[i64]) -> Given {
    Given::Users(ids.iter().map(|id| Some(User { id: *id })).collect())
}

/// `slow` is an effect, and the others of a user are pure. `loaded` is asked of a batcher.
/// `mail` fails for user 2, and `must` for user 3.
const SCHEMA: &str = r#"
    type Query { seat: String! user: User }
    type Mutation { count: Int! }
    type Subscription {
        user(id: Int! = 1, note: String): User
        users: [User]
        strict: [User!]!
        number(from: Int! = 0, by: Int): Int
        must: Int!
    }
    type User { id: Int! mail: String must: Int! slow: Int loaded: Int viewer: String friend: User }
"#;

// ---- Kernels ----------------------------------------------------------------------------

type Resolve<R> = Box<dyn for<'a> Fn(&'a R, FieldCx<'a>, Yield<'_, 'a>) -> Flow + Send + Sync>;

/// A pure kernel that is a closure over rows of type `R`.
struct Pure<R>(Resolve<R>);

impl<R: 'static> PureKernel for Pure<R> {
    fn row_type(&self) -> RowType {
        RowType::of::<R>()
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        (self.0)(row.get(), cx, out)
    }
}

/// The same as an effect, which first waits for this many turns.
struct Effect<R>(usize, Resolve<R>);

impl<R: 'static> EffectKernel for Effect<R> {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<R>())
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        if self.0 == 0 {
            for row in 0..frame.len() {
                let _ = (self.1)(frame.row(row).get(), cx, frame.at(row));
            }
            return;
        }
        frame.each(
            move |_| Turns(self.0),
            move |frame, row, ()| {
                let _ = (self.1)(frame.row(row).get(), cx, frame.at(row));
            },
        );
    }
}

/// Is ready after it was polled this many times, and wakes itself until then.
struct Turns(usize);

impl Future for Turns {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        if self.0 == 0 {
            return Poll::Ready(());
        }
        self.0 -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

fn hand<'a>(given: &'a Given, out: Yield<'_, 'a>) -> Flow {
    match given {
        Null => out.null(),
        Int(number) => out.leaf(|sink| sink.int(*number)),
        Given::User(user) => out.one(user),
        Given::Users(users) => out.list(|items| {
            users.iter().try_for_each(|user| match user {
                Some(user) => items.item().one(user),
                None => items.item().null(),
            })
        }),
        Fail(message) => out.fail(*message),
    }
}

/// The keys of each call of the batcher, a context value.
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<Vec<i64>>>>);

/// Collects the users that ask for `loaded`, and answers them in one call.
#[derive(Default)]
struct Loads(Mutex<Vec<(i64, Target, usize)>>);

impl Batcher for Loads {
    fn waiting(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let waiting = std::mem::take(&mut *self.0.lock().unwrap());
        if waiting.is_empty() {
            return false;
        }
        scope.context::<Calls>().0.lock().unwrap().push(waiting.iter().map(|(id, ..)| *id).collect());
        for (id, target, row) in waiting {
            let _ = scope.frame(target).at(row).leaf(|sink| sink.int(100 + id));
        }
        true
    }
}

struct Loaded;

impl EffectKernel for Loaded {
    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Calls>();
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let loads = cx.batcher(Loads::default);
        for row in 0..frame.len() {
            loads.0.lock().unwrap().push((frame.row(row).get::<User>().id, frame.target(), row));
        }
    }
}

/// Who asks, a context value.
struct Viewer(&'static str);

// ---- Sources ----------------------------------------------------------------------------

/// A source of events that are there already.
fn events(given: impl IntoIterator<Item = Given, IntoIter: Send + 'static>) -> impl EventSource + 'static {
    let mut given = given.into_iter();
    move |_: &mut TaskContext<'_>| Poll::Ready(given.next().map(Event::new))
}

/// Events that a test sends while the subscription runs.
#[derive(Clone, Default)]
struct Channel(Arc<Mutex<Sent>>);

#[derive(Default)]
struct Sent {
    events: VecDeque<Given>,
    closed: bool,
    waker: Option<Waker>,
    /// How many sources there were, how many times one was asked for an event, and how many
    /// were dropped.
    opened: usize,
    asked: usize,
    dropped: usize,
}

impl Channel {
    fn send(&self, event: Given) {
        self.with(|sent| sent.events.push_back(event));
    }

    fn close(&self) {
        self.with(|sent| sent.closed = true);
    }

    fn with(&self, change: impl FnOnce(&mut Sent)) {
        let mut sent = self.0.lock().unwrap();
        change(&mut sent);
        let waker = sent.waker.take();
        drop(sent);
        waker.into_iter().for_each(Waker::wake);
    }

    fn asked(&self) -> usize {
        self.0.lock().unwrap().asked
    }

    fn dropped(&self) -> usize {
        self.0.lock().unwrap().dropped
    }

    fn opened(&self) -> usize {
        self.0.lock().unwrap().opened
    }

    fn receiver(&self) -> Receiver {
        self.0.lock().unwrap().opened += 1;
        Receiver(self.clone())
    }
}

/// What a channel's events are taken from: a source that is a type of its own.
struct Receiver(Channel);

impl EventSource for Receiver {
    fn poll_next(&mut self, cx: &mut TaskContext<'_>) -> Poll<Option<Event>> {
        let mut sent = self.0.0.lock().unwrap();
        sent.asked += 1;
        match sent.events.pop_front() {
            Some(event) => Poll::Ready(Some(Event::new(event))),
            None if sent.closed => Poll::Ready(None),
            None => {
                sent.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().dropped += 1;
    }
}

// ---- A service --------------------------------------------------------------------------

/// The kinds of kernel that a source can be: pure, an effect, an effect that waits.
#[derive(Clone, Copy, Debug)]
enum Way {
    Pure,
    Effect,
    Waits,
}

const WAYS: [Way; 3] = [Way::Pure, Way::Effect, Way::Waits];

fn kernel(way: Way, open: Resolve<Root>) -> Kernel {
    match way {
        Way::Pure => Kernel::Pure(Box::new(Pure(open))),
        Way::Effect => Kernel::Effect(Box::new(Effect(0, open))),
        Way::Waits => Kernel::Effect(Box::new(Effect(3, open))),
    }
}

/// The field that is written `Type.field`.
#[track_caller]
fn field(schema: &Schema, path: &str) -> FieldId {
    let (ty, field) = path.split_once('.').expect("a field is written `Type.field`");
    schema.type_named(ty).and_then(|ty| ty.field(field)).unwrap_or_else(|| panic!("no field `{path}`")).id()
}

/// The code of [`SCHEMA`] without the sources.
fn sourceless() -> KernelMapBuilder {
    let schema: Arc<Schema> = Arc::new(SCHEMA.parse().unwrap_or_else(|errors| panic!("{errors}")));
    let mut map = KernelMap::builder(schema.clone());
    let ty = |name: &str| schema.type_named(name).unwrap().id();
    map.rows::<Root>(ty("Query")).rows::<Root>(ty("Mutation")).rows::<Root>(ty("Subscription")).rows::<User>(ty("User"));
    let field = |path: &str| field(&schema, path);
    static ADA: User = User { id: 1 };
    map.pure(field("Query.seat"), Pure::<Root>(Box::new(|root, _, out| out.leaf(|sink| sink.str(root.seat)))));
    map.pure(field("Query.user"), Pure::<Root>(Box::new(|_, _, out| out.one(&ADA))));
    map.pure(field("Mutation.count"), Pure::<Root>(Box::new(|root, _, out| out.leaf(|sink| sink.int(root.seat.len() as i64)))));
    for of in schema.type_named("Subscription").unwrap().fields() {
        map.pure(of.id(), Pure::<Root>(Box::new(|_, cx, out| hand(cx.context::<Event>().get().expect("the source gives these"), out))));
    }
    map.pure(field("User.id"), Pure::<User>(Box::new(|user, _, out| out.leaf(|sink| sink.int(user.id)))));
    map.pure(
        field("User.mail"),
        Pure::<User>(Box::new(|user, _, out| match user.id {
            2 => out.fail("2 has no mail"),
            id => out.leaf(|sink| sink.str(&format!("{id}@example.com"))),
        })),
    );
    map.pure(
        field("User.must"),
        Pure::<User>(Box::new(|user, _, out| match user.id {
            3 => out.null(),
            id => out.leaf(|sink| sink.int(id)),
        })),
    );
    map.effect(field("User.slow"), Effect::<User>(2, Box::new(|user, _, out| out.leaf(|sink| sink.int(10 * user.id))))).cost(field("User.slow"), 5);
    map.effect(field("User.loaded"), Loaded);
    map.pure(field("User.viewer"), Pure::<User>(Box::new(|_, cx, out| out.leaf(|sink| sink.str(cx.context::<Viewer>().0)))));
    // Everyone is their own friend.
    map.pure(field("User.friend"), Pure::<User>(Box::new(|user, _, out| out.one(user))));
    map
}

#[track_caller]
fn served(map: KernelMapBuilder) -> Service {
    let service = Service::builder(map.build().unwrap_or_else(|errors| panic!("{errors}")));
    let service = service.query(Root { seat: "the query's" }).mutation(Root { seat: "the mutation's" }).subscription(Root { seat: "the subscription's" });
    service.build().unwrap_or_else(|errors| panic!("{errors}"))
}

/// A service in which every field of the subscription type is opened by `open`.
#[track_caller]
fn service<F>(way: Way, open: F) -> Service
where
    F: for<'a> Fn(&'a Root, FieldCx<'a>, Yield<'_, 'a>) -> Flow + Send + Sync + 'static,
{
    let mut map = sourceless();
    let open = Arc::new(open);
    let fields: Vec<FieldId> = map.schema().type_named("Subscription").unwrap().fields().iter().map(|field| field.id()).collect();
    for field in fields {
        let open = open.clone();
        map.source(field, kernel(way, Box::new(move |root, cx, out| open(root, cx, out))));
    }
    served(map)
}

/// A service whose sources all give what `given` makes.
#[track_caller]
fn giving(way: Way, given: fn() -> Vec<Given>) -> Service {
    service(way, move |_, cx, out| {
        cx.context::<Opening>().open(events(given()));
        out.null()
    })
}

/// A service whose sources all listen to `channel`.
#[track_caller]
fn listening(channel: &Channel) -> Service {
    listening_by(Way::Pure, channel)
}

#[track_caller]
fn listening_by(way: Way, channel: &Channel) -> Service {
    let channel = channel.clone();
    service(way, move |_, cx, out| {
        cx.context::<Opening>().open(channel.receiver());
        out.null()
    })
}

#[track_caller]
fn subscribed<'a>(service: &'a Service, document: &str, variables: Option<&str>, request: Request<'a>) -> Subscription<'a> {
    block_on(service.subscribe(document, None, variables, request)).unwrap_or_else(|refusal| panic!("{refusal:?}\nfor {document}"))
}

/// Every reply that is left, as text.
#[track_caller]
fn rest(subscription: &mut Subscription<'_>) -> Vec<String> {
    // No source here has a hundred events.
    let replies = std::iter::from_fn(|| block_on(subscription.next())).take(100).map(|reply| written(&reply)).collect();
    assert!(block_on(subscription.next()).is_none(), "a subscription that has ended has a reply");
    replies
}

/// Every reply to a subscription, as text.
#[track_caller]
fn replies(service: &Service, document: &str, variables: Option<&str>) -> Vec<String> {
    rest(&mut subscribed(service, document, variables, Request::default()))
}

#[track_caller]
fn next(subscription: &mut Subscription<'_>) -> Response {
    match block_on(subscription.next()) {
        Some(Reply::Answered(response)) => response,
        Some(Reply::Refused(refusal)) => panic!("an event is refused: {refusal:?}"),
        None => panic!("the subscription has ended"),
    }
}

/// The step that a subscription is refused at, and the reasons, each as it prints.
#[track_caller]
fn refused(service: &Service, document: &str, variables: Option<&str>, request: Request<'_>) -> (Step, Vec<String>) {
    match block_on(service.subscribe(document, None, variables, request)) {
        Ok(_) => panic!("this is not refused: {document}"),
        Err(refusal) => (refusal.step, refusal.errors.iter().map(ToString::to_string).collect()),
    }
}

/// A refusal at [`Step::Source`] for one reason, at a place in line 1.
fn at_source(message: &str, column: u32) -> (Step, Vec<String>) {
    (Step::Source, vec![format!("{message}, at line 1, column {column}")])
}

/// Remembers that it was woken.
#[derive(Default)]
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, SeqCst);
    }
}

impl Woken {
    /// Polls `future`, and then for as long as it wakes itself.
    fn poll<F: Future>(self: &Arc<Self>, mut future: Pin<&mut F>) -> Poll<F::Output> {
        let waker = Waker::from(self.clone());
        loop {
            self.0.store(false, SeqCst);
            match future.as_mut().poll(&mut TaskContext::from_waker(&waker)) {
                Poll::Pending if self.0.load(SeqCst) => {}
                polled => return polled,
            }
        }
    }
}

// ---- Events -----------------------------------------------------------------------------

#[test]
fn events_of_every_shape_are_answered_in_order() {
    for way in WAYS {
        let service = giving(way, || vec![user(1), Null, user(2)]);
        assert_eq!(
            replies(&service, "subscription { user { id friend { id slow } } }", None),
            [r#"{"data":{"user":{"id":1,"friend":{"id":1,"slow":10}}}}"#, r#"{"data":{"user":null}}"#, r#"{"data":{"user":{"id":2,"friend":{"id":2,"slow":20}}}}"#],
            "{way:?}"
        );

        let service = giving(way, || vec![Int(7), Null, Int(-1)]);
        assert_eq!(replies(&service, "subscription { number }", None), [r#"{"data":{"number":7}}"#, r#"{"data":{"number":null}}"#, r#"{"data":{"number":-1}}"#]);

        let service = giving(way, || vec![users(&[1, 2]), users(&[]), Null, Given::Users(vec![None, Some(User { id: 3 })])]);
        assert_eq!(
            replies(&service, "subscription { users { id } }", None),
            [r#"{"data":{"users":[{"id":1},{"id":2}]}}"#, r#"{"data":{"users":[]}}"#, r#"{"data":{"users":null}}"#, r#"{"data":{"users":[null,{"id":3}]}}"#]
        );
    }
}

#[test]
fn a_source_without_events() {
    let service = giving(Way::Pure, Vec::new);
    let mut subscription = subscribed(&service, "subscription { number }", None, Request::default());
    assert!(subscription.is_stream());
    for _ in 0..3 {
        assert!(block_on(subscription.next()).is_none());
    }
}

/// An event is waited for, and the task that waits is woken by it. The source is asked when
/// `next` is polled and not before.
#[test]
fn a_source_that_is_pending() {
    let channel = Channel::default();
    let service = listening(&channel);
    let mut subscription = subscribed(&service, "subscription { user { slow } }", None, Request::default());
    assert_eq!(channel.asked(), 0);

    let woken = Arc::new(Woken::default());
    {
        let mut next = pin!(subscription.next());
        assert_eq!(channel.asked(), 0);
        for asked in 1..4 {
            assert!(woken.poll(next.as_mut()).is_pending());
            assert_eq!(channel.asked(), asked);
        }
        channel.send(user(4));
        assert!(woken.0.load(SeqCst), "the event wakes who waits for it");
        let Poll::Ready(Some(reply)) = woken.poll(next.as_mut()) else { panic!("the event is not answered") };
        assert_eq!(written(&reply), r#"{"data":{"user":{"slow":40}}}"#);
    }
    // Two that are there already are answered one at a time.
    let asked = channel.asked();
    channel.send(user(5));
    channel.send(Null);
    assert_eq!(next(&mut subscription).data, br#"{"user":{"slow":50}}"#);
    assert_eq!(channel.asked(), asked + 1);
    assert_eq!(next(&mut subscription).data, br#"{"user":null}"#);

    {
        let mut next = pin!(subscription.next());
        assert!(woken.poll(next.as_mut()).is_pending());
        channel.close();
        assert!(woken.0.load(SeqCst), "the end wakes who waits for an event");
        assert!(matches!(woken.poll(next.as_mut()), Poll::Ready(None)));
    }
}

/// A source that has ended is let go of, and is not asked again.
#[test]
fn a_source_that_has_ended() {
    let channel = Channel::default();
    let service = listening(&channel);
    let mut subscription = subscribed(&service, "subscription { number }", None, Request::default());
    channel.send(Int(1));
    channel.close();
    assert_eq!(next(&mut subscription).data, br#"{"number":1}"#);
    assert_eq!((channel.asked(), channel.dropped()), (1, 0));
    assert!(block_on(subscription.next()).is_none());
    assert_eq!((channel.asked(), channel.dropped()), (2, 1));
    // It would have more to say.
    channel.send(Int(2));
    assert!(block_on(subscription.next()).is_none());
    assert_eq!((channel.asked(), channel.dropped()), (2, 1));
    drop(subscription);
    assert_eq!(channel.dropped(), 1);
}

#[test]
fn dropping_a_subscription_drops_its_source() {
    let channel = Channel::default();
    let service = listening(&channel);
    let document = "subscription { number }";
    let subscription = subscribed(&service, document, None, Request::default());
    assert_eq!(channel.dropped(), 0);
    drop(subscription);
    assert_eq!(channel.dropped(), 1);

    let mut subscription = subscribed(&service, document, None, Request::default());
    {
        // A wait that is given up loses nothing: the event that comes later is for the next.
        let mut next = pin!(subscription.next());
        assert!(Arc::new(Woken::default()).poll(next.as_mut()).is_pending());
    }
    assert_eq!(channel.dropped(), 1);
    channel.send(Int(3));
    assert_eq!(next(&mut subscription).data, br#"{"number":3}"#);
    drop(subscription);
    assert_eq!(channel.dropped(), 2);

    // One that was never polled opened nothing.
    drop(service.subscribe(document, None, None, Request::default()));
    assert_eq!(channel.dropped(), 2);
}

// ---- The document -----------------------------------------------------------------------

#[test]
fn the_ways_to_select_the_field() {
    let service = giving(Way::Pure, || vec![user(1), user(4)]);
    for (document, first, second) in [
        ("subscription { user { id } }", r#"{"user":{"id":1}}"#, r#"{"user":{"id":4}}"#),
        ("subscription { who: user { __typename id } }", r#"{"who":{"__typename":"User","id":1}}"#, r#"{"who":{"__typename":"User","id":4}}"#),
        ("subscription { ...F } fragment F on Subscription { user { id } }", r#"{"user":{"id":1}}"#, r#"{"user":{"id":4}}"#),
        ("subscription S { ... { who: user { id } } ... on Subscription { who: user { must id } } }", r#"{"who":{"id":1,"must":1}}"#, r#"{"who":{"id":4,"must":4}}"#),
    ] {
        assert_eq!(replies(&service, document, None), [first, second].map(|data| format!(r#"{{"data":{data}}}"#)), "{document}");
    }
}

/// The variables of a request are every event's: in a condition and in an argument.
#[test]
fn variables_below_the_field() {
    let service = giving(Way::Pure, || vec![user(1), user(2)]);
    let document = "subscription ($brief: Boolean!) { user { id mail @skip(if: $brief) } }";
    assert_eq!(replies(&service, document, Some(r#"{"brief": true}"#)), [r#"{"data":{"user":{"id":1}}}"#, r#"{"data":{"user":{"id":2}}}"#]);
    assert_eq!(
        replies(&service, document, Some(r#"{"brief": false}"#)),
        [
            r#"{"data":{"user":{"id":1,"mail":"1@example.com"}}}"#,
            r#"{"errors":[{"message":"2 has no mail","locations":[{"line":1,"column":45}],"path":["user","mail"]}],"data":{"user":{"id":2,"mail":null}}}"#
        ]
    );
}

#[test]
fn an_operation_is_chosen_by_its_name() {
    let service = giving(Way::Pure, || vec![Int(1)]);
    let document = "subscription A { a: number } subscription B { b: number } query Q { seat }";
    for (name, data) in [("A", r#"{"a":1}"#), ("B", r#"{"b":1}"#), ("Q", r#"{"seat":"the query's"}"#)] {
        let mut subscription = block_on(service.subscribe(document, Some(name), None, Request::default())).unwrap();
        assert_eq!(rest(&mut subscription), [format!(r#"{{"data":{data}}}"#)]);
    }
    assert_eq!(refused(&service, document, None, Request::default()).0, Step::Operation);
}

/// Two subscriptions of one document have one plan, and nothing else together.
#[test]
fn two_subscriptions_at_once() {
    let service = service(Way::Pure, |_, cx, out| {
        let from: i64 = cx.args::<ArgumentSet>().get("from").and_then(|from| from.as_i32()).unwrap().into();
        cx.context::<Opening>().open(events((from..).take(3).map(Int)));
        out.null()
    });
    let document = "subscription ($from: Int!) { number(from: $from) }";
    let plan = service.prepare(document, None).unwrap();
    let kept = Arc::strong_count(&plan);
    let mut one = subscribed(&service, document, Some(r#"{"from": 10}"#), Request::default());
    let mut other = subscribed(&service, document, Some(r#"{"from": 20}"#), Request::default());
    assert_eq!(Arc::strong_count(&plan), kept + 2);
    let mut data = Vec::new();
    for which in [0, 0, 1, 0, 1, 1] {
        data.push(String::from_utf8(next(if which == 0 { &mut one } else { &mut other }).data).unwrap());
    }
    assert_eq!(data, [10, 11, 20, 12, 21, 22].map(|number| format!(r#"{{"number":{number}}}"#)));
    assert!(block_on(one.next()).is_none() && block_on(other.next()).is_none());
}

// ---- Arguments --------------------------------------------------------------------------

/// The arguments that a source was given, as `name=value`.
fn noting(way: Way) -> (Service, Arc<Mutex<Vec<String>>>) {
    let noted: Arc<Mutex<Vec<String>>> = Arc::default();
    let into = noted.clone();
    let service = service(way, move |root, cx, out| {
        assert_eq!(root.seat, "the subscription's");
        let given: Vec<String> = cx.args::<ArgumentSet>().iter().map(|(name, value)| format!("{name}={value}")).collect();
        into.lock().unwrap().push(given.join(" "));
        cx.context::<Opening>().open(events([Null, Null]));
        out.null()
    });
    (service, noted)
}

/// A source is given the arguments of its field, once and not with every event.
#[test]
fn arguments_reach_the_source() {
    for way in WAYS {
        let (service, noted) = noting(way);
        let variables = "subscription ($id: Int = 7, $note: String) { user(id: $id, note: $note) { id } }";
        for (document, given, arguments) in [
            ("subscription { user { id } }", None, "id=1"),
            (r#"subscription { user(note: "n", id: 5) { id } }"#, None, r#"id=5 note="n""#),
            ("subscription { user(note: null) { id } }", None, "id=1 note=null"),
            // Of several selections of the field each has the same arguments.
            ("subscription { user(id: 3) { id } ... { user(id: 3) { must } } }", None, "id=3"),
            (variables, None, "id=7"),
            (variables, Some(r#"{"id": 9, "note": "x"}"#), r#"id=9 note="x""#),
            (variables, Some(r#"{"note": null}"#), "id=7 note=null"),
        ] {
            assert_eq!(replies(&service, document, given), [r#"{"data":{"user":null}}"#; 2], "{document}");
            assert_eq!(std::mem::take(&mut *noted.lock().unwrap()), [arguments], "{way:?}: {document}");
        }
    }
}

/// The document is right, and the variable may be null where the argument may not.
#[test]
fn arguments_that_cannot_be_made() {
    for way in WAYS {
        let (service, noted) = noting(way);
        let document = "subscription ($id: Int = 7) { who: user(id: $id) { id } }";
        let expected = at_source("argument `id`: variable `$id` is null, and `Int!` cannot be null", 31);
        assert_eq!(refused(&service, document, Some(r#"{"id": null}"#), Request::default()), expected);
        assert_eq!(*noted.lock().unwrap(), [""; 0], "{way:?}");
    }
}

/// The arguments of `Subscription.number` as one value.
struct Range {
    from: i64,
    by: i64,
}

fn range(arguments: &ArgumentSet) -> Result<Range, String> {
    let number = |name: &str| arguments.get(name).and_then(|value| value.as_i32()).map(i64::from);
    match (number("from").unwrap(), number("by").unwrap_or(1)) {
        (_, 0) => Err("`by` is a step, and 0 is none".to_owned()),
        (from, by) => Ok(Range { from, by }),
    }
}

/// Opens numbers of a [`Range`].
struct Numbers;

impl PureKernel for Numbers {
    fn row_type(&self) -> RowType {
        RowType::of::<Root>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.args::<Range>();
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        let Range { from, by } = *cx.args();
        cx.context::<Opening>().open(events((0..3).map(move |at| Int(from + at * by))));
        out.null()
    }
}

/// [`sourceless`] with a source for every field but those named: one that gives nothing.
fn without(names: &[&str]) -> KernelMapBuilder {
    let mut map = sourceless();
    let fields: Vec<_> = map.schema().type_named("Subscription").unwrap().fields().iter().filter(|field| !names.contains(&field.name())).map(|field| field.id()).collect();
    for field in fields {
        map.source(field, kernel(Way::Pure, Box::new(|_, _, out| out.null())));
    }
    map
}

#[test]
fn arguments_as_a_type_of_the_kernels_own() {
    let mut map = without(&["number"]);
    let number = field(map.schema(), "Subscription.number");
    map.source(number, Kernel::Pure(Box::new(Numbers))).arguments(number, range);
    let service = served(map);
    let numbers = |numbers: [i64; 3]| numbers.map(|number| format!(r#"{{"data":{{"number":{number}}}}}"#));
    assert_eq!(replies(&service, "subscription { number }", None), numbers([0, 1, 2]));
    assert_eq!(replies(&service, "subscription { number(from: 5, by: -2) }", None), numbers([5, 3, 1]));
    let document = "subscription ($by: Int) { number(by: $by) }";
    assert_eq!(replies(&service, document, Some(r#"{"by": 4}"#)), numbers([0, 4, 8]));
    // What the reader refuses, as a constant and from a variable.
    assert_eq!(refused(&service, "subscription { number(by: 0) }", None, Request::default()), at_source("`by` is a step, and 0 is none", 16));
    assert_eq!(refused(&service, document, Some(r#"{"by": 0}"#), Request::default()), at_source("`by` is a step, and 0 is none", 27));
}

// ---- A source that does not open --------------------------------------------------------

/// What is said of it is the kernel's message at the place of the field, and no more: neither the
/// kind of the failure nor the value that it was made of, which the refusal has for whoever is
/// handed it.
#[test]
fn a_source_that_fails() {
    /// Who may hear it instead.
    #[derive(Debug, PartialEq)]
    struct Private(i32);
    impl std::fmt::Display for Private {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("this is not yours to hear")
        }
    }
    for way in WAYS {
        let service = service(way, |_, cx, out| match cx.key() {
            "kept" => out.fail(Private(7)),
            "kind" => out.fail(Failure::from("this one is a mistake").of_kind(ErrorKind::Mistake)),
            "opened" => {
                cx.context::<Opening>().open(events([Int(1)]));
                out.fail("it was opened, and yet")
            }
            _ => out.fail("there is nothing to hear"),
        });
        for (key, message) in [("plain", "there is nothing to hear"), ("kept", "this is not yours to hear"), ("kind", "this one is a mistake"), ("opened", "it was opened, and yet")] {
            let document = format!("subscription {{ {key}: must }}");
            assert_eq!(refused(&service, &document, None, Request::default()), at_source(message, 16), "{way:?}");
            // The place is that of the field also where a fragment has it.
            let document = format!("subscription {{ ...F }} fragment F on Subscription {{ {key}: must }}");
            assert_eq!(refused(&service, &document, None, Request::default()), at_source(message, 52), "{way:?}");
        }
        let refusal = |document: &str| block_on(service.subscribe(document, None, None, Request::default())).unwrap_err();
        assert_eq!(written(&Reply::Refused(refusal("subscription { must }"))), r#"{"errors":[{"message":"there is nothing to hear","locations":[{"line":1,"column":16}]}]}"#);
        for (key, kind, kept) in [("plain", ErrorKind::Failed, None), ("kept", ErrorKind::Failed, Some(&Private(7))), ("kind", ErrorKind::Mistake, None)] {
            let refusal = refusal(&format!("subscription {{ {key}: must }}"));
            let failure = refusal.errors[0].failure().unwrap();
            assert_eq!((failure.kind, failure.source::<Private>(), failure.path_json()), (kind, kept, format!(r#"["{key}"]"#)), "{way:?}");
            // A failure of a text has nothing but its message.
            assert_eq!(failure.source.is_some(), kept.is_some(), "{way:?}");
        }
    }
}

#[test]
fn a_source_that_hands_nothing_over() {
    let message = "the kernel that opens the subscription handed over no source";
    for way in WAYS {
        let service = service(way, |_, _, out| out.null());
        assert_eq!(refused(&service, "subscription { number }", None, Request::default()), at_source(message, 16));
        // Neither does one that yields a value: it is opened for no value.
        let service = self::service(way, |_, _, out| out.leaf(|sink| sink.int(1)));
        assert_eq!(refused(&service, "subscription { number }", None, Request::default()), at_source(message, 16));
    }
}

/// The last source stands, and the one before it is dropped.
#[test]
fn a_source_that_is_handed_over_twice() {
    let channel = Channel::default();
    let first = channel.clone();
    let service = service(Way::Pure, move |_, cx, out| {
        let opening = cx.context::<Opening>();
        opening.open(first.receiver());
        opening.open(events([Int(2)]));
        out.null()
    });
    let mut subscription = subscribed(&service, "subscription { number }", None, Request::default());
    assert_eq!(channel.dropped(), 1);
    assert_eq!(rest(&mut subscription), [r#"{"data":{"number":2}}"#]);
    assert_eq!(channel.asked(), 0);
}

/// `subscribe` refuses what `execute` refuses, at the same step and in the same words, and
/// nothing is opened.
#[test]
fn a_request_that_is_wrong() {
    let (service, noted) = noting(Way::Pure);
    for (document, variables, step) in [
        ("subscription { number", None, Step::Syntax),
        ("subscription { number seat }", None, Step::Validation),
        ("subscription { number users { id } }", None, Step::Validation),
        ("subscription A { number } subscription B { number }", None, Step::Operation),
        ("subscription ($n: Int!) { number(from: $n) }", None, Step::Variables),
        ("subscription ($n: Int!) { number(from: $n) }", Some(r#"{"n": null}"#), Step::Variables),
        ("subscription { number }", Some("[]"), Step::Variables),
    ] {
        let Err(refusal) = block_on(service.subscribe(document, None, variables, Request::default())) else { panic!("this is not refused: {document}") };
        assert_eq!(refusal.step, step, "{document}");
        let Reply::Refused(executed) = block_on(service.execute(document, None, variables, Request::default())) else { panic!("this is executed: {document}") };
        assert_eq!(refusal, executed, "{document}");
    }
    assert_eq!(*noted.lock().unwrap(), [""; 0]);
}

// ---- What is an event's own -------------------------------------------------------------

/// The source and what is resolved for each event see the request's context values, and an
/// event is seen only where there is one.
#[test]
fn context_values() {
    for way in WAYS {
        let service = service(way, |_, cx, out| {
            assert!(cx.find::<Event>().is_none() && cx.find::<Viewer>().is_some());
            let source = if cx.context::<Viewer>().0 == "ada" { vec![user(1), user(2)] } else { vec![] };
            cx.context::<Opening>().open(events(source));
            out.null()
        });
        for (viewer, answers) in [("ada", 2), ("bob", 0)] {
            let context = Context::new().with(Viewer(viewer));
            let mut subscription = subscribed(&service, "subscription { user { viewer } }", None, Request::new(&context));
            assert_eq!(rest(&mut subscription), vec![r#"{"data":{"user":{"viewer":"ada"}}}"#; answers]);
        }
    }
}

/// A context value that a field of the events needs is missed before anything is opened, in the
/// words that the first event would panic with. The call itself looks at nothing.
#[test]
fn a_context_value_that_is_missing() {
    for way in WAYS {
        let opened = Arc::new(AtomicUsize::new(0));
        let service = service(way, {
            let opened = opened.clone();
            move |_, cx, out| {
                opened.fetch_add(1, SeqCst);
                cx.context::<Opening>().open(events([user(1)]));
                out.null()
            }
        });
        let document = "subscription { user { id loaded } }";
        let starting = service.subscribe(document, None, None, Request::default());
        let panic = catch_unwind(AssertUnwindSafe(|| block_on(starting).map(drop))).expect_err("nothing is missed");
        assert_eq!(panic.downcast_ref::<String>().unwrap(), "the request has no context value of type `subscriptions::Calls`, which field `loaded` needs");
        assert_eq!(opened.load(SeqCst), 0, "{way:?}");

        let context = Context::new().with(Calls::default());
        let mut subscription = subscribed(&service, document, None, Request::new(&context));
        assert_eq!(rest(&mut subscription), [r#"{"data":{"user":{"id":1,"loaded":101}}}"#]);
        // It is the operation that needs it, and not the schema.
        assert_eq!(replies(&service, "subscription { user { id } }", None), [r#"{"data":{"user":{"id":1}}}"#]);
    }
}

/// Yields the event, and says that it needs one.
struct Told;

impl PureKernel for Told {
    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Event>();
    }

    fn row_type(&self) -> RowType {
        RowType::of::<Root>()
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.leaf(|sink| sink.int(*cx.context::<Event>().get().expect("the source gives these")))
    }
}

/// The event is for the service to bring: a kernel that says it needs one is not missing it
/// while there is none yet.
#[test]
fn an_event_is_not_missed_before_there_is_one() {
    let mut map = KernelMap::builder(Arc::new("type Query { a: Int } type Subscription { x: Int }".parse().unwrap()));
    let [query, subscription] = ["Query", "Subscription"].map(|name| map.schema().type_named(name).unwrap().id());
    let [a, x] = ["Query.a", "Subscription.x"].map(|path| field(map.schema(), path));
    map.rows::<Root>(query).rows::<Root>(subscription).kernel(a, nothing::<Root>());
    map.pure(x, Told);
    map.source(
        x,
        kernel(
            Way::Pure,
            Box::new(|_, cx, out| {
                let mut numbers = 1..3_i64;
                cx.context::<Opening>().open(move |_: &mut TaskContext<'_>| Poll::Ready(numbers.next().map(Event::new)));
                out.null()
            }),
        ),
    );
    let service = Service::builder(map.build().unwrap()).query(Root { seat: "" }).subscription(Root { seat: "" }).build().unwrap();
    assert_eq!(replies(&service, "subscription { x }", None), [r#"{"data":{"x":1}}"#, r#"{"data":{"x":2}}"#]);
}

/// Below the field an event is seen as well, and nothing is there to open.
#[test]
fn an_event_has_no_opening() {
    let mut map = KernelMap::builder(Arc::new("type Query { a: Int } type Subscription { x: User } type User { y: Int }".parse().unwrap()));
    let ty = |map: &KernelMapBuilder, name: &str| map.schema().type_named(name).unwrap().id();
    let [query, subscription, user] = ["Query", "Subscription", "User"].map(|name| ty(&map, name));
    let [a, x, y] = ["Query.a", "Subscription.x", "User.y"].map(|path| field(map.schema(), path));
    map.rows::<Root>(query).rows::<Root>(subscription).rows::<Root>(user).kernel(a, nothing::<Root>());
    map.pure(x, Pure::<Root>(Box::new(|root, cx, out| if cx.find::<Opening>().is_none() { out.one(root) } else { out.null() })));
    map.pure(
        y,
        Pure::<Root>(Box::new(|_, cx, out| match (cx.context::<Event>().get(), cx.find::<Opening>().is_none()) {
            (Some(number), true) => out.leaf(|sink| sink.int(*number)),
            _ => out.null(),
        })),
    );
    map.source(
        x,
        kernel(
            Way::Pure,
            Box::new(|_, cx, out| {
                let mut numbers = 1..3_i64;
                cx.context::<Opening>().open(move |_: &mut TaskContext<'_>| Poll::Ready(numbers.next().map(Event::new)));
                out.null()
            }),
        ),
    );
    let service = Service::builder(map.build().unwrap()).query(Root { seat: "" }).subscription(Root { seat: "" }).build().unwrap();
    assert_eq!(replies(&service, "subscription { x { y } }", None), [r#"{"data":{"x":{"y":1}}}"#, r#"{"data":{"x":{"y":2}}}"#]);
}

/// A batcher is an event's own: what one event asked for is asked for again by the next.
#[test]
fn every_event_loads_for_itself() {
    let service = giving(Way::Pure, || vec![users(&[1, 2]), users(&[2, 1]), users(&[]), users(&[2])]);
    let calls = Calls::default();
    let context = Context::new().with(calls.clone());
    let mut subscription = subscribed(&service, "subscription { users { loaded friend { loaded } } }", None, Request::new(&context));
    assert_eq!(calls.0.lock().unwrap().len(), 0);
    assert_eq!(next(&mut subscription).data, br#"{"users":[{"loaded":101,"friend":{"loaded":101}},{"loaded":102,"friend":{"loaded":102}}]}"#);
    let sorted = || {
        let mut calls: Vec<i64> = std::mem::take(&mut *calls.0.lock().unwrap()).concat();
        calls.sort_unstable();
        calls
    };
    assert_eq!(sorted(), [1, 1, 2, 2]);
    next(&mut subscription);
    assert_eq!(sorted(), [1, 1, 2, 2]);
    next(&mut subscription);
    assert_eq!(sorted(), [0; 0]);
    next(&mut subscription);
    assert_eq!(sorted(), [2, 2]);
}

/// A field that fails for one event says nothing of the next, whether the failure stays where
/// it is or travels up to the whole of `data`.
#[test]
fn an_event_that_fails() {
    let service = giving(Way::Pure, || vec![user(2), user(1), user(3), Fail("lost"), user(4)]);
    let error = |message: &str, column: u32, path: &str| format!(r#""errors":[{{"message":"{message}","locations":[{{"line":1,"column":{column}}}],"path":{path}}}],"#);
    let null = "a non-null field resolved to null";
    let found = replies(&service, "subscription { user { must mail } }", None);
    assert_eq!(
        found,
        [
            format!(r#"{{{}"data":{{"user":{{"must":2,"mail":null}}}}}}"#, error("2 has no mail", 28, r#"["user","mail"]"#)),
            r#"{"data":{"user":{"must":1,"mail":"1@example.com"}}}"#.to_owned(),
            format!(r#"{{{}"data":{{"user":null}}}}"#, error(null, 23, r#"["user","must"]"#)),
            format!(r#"{{{}"data":{{"user":null}}}}"#, error("lost", 16, r#"["user"]"#)),
            r#"{"data":{"user":{"must":4,"mail":"4@example.com"}}}"#.to_owned(),
        ]
    );

    let service = giving(Way::Pure, || vec![users(&[1]), users(&[1, 3]), Null, users(&[4])]);
    assert_eq!(
        replies(&service, "subscription { strict { must } }", None),
        [
            r#"{"data":{"strict":[{"must":1}]}}"#.to_owned(),
            format!(r#"{{{}"data":null}}"#, error(null, 25, r#"["strict",1,"must"]"#)),
            format!(r#"{{{}"data":null}}"#, error(null, 16, r#"["strict"]"#)),
            r#"{"data":{"strict":[{"must":4}]}}"#.to_owned(),
        ]
    );
}

/// An error is at the first selection that the variables of the subscription include, for every event
/// of it. Another subscription to the same document has the same plan and other places.
#[test]
fn an_event_that_fails_at_a_field_that_is_selected_twice() {
    for way in WAYS {
        let service = giving(way, || vec![user(2), user(1), user(2)]);
        let document = "subscription ($brief: Boolean!) { user {\n mail @skip(if: $brief)\n mail } }";
        let subscribed = |brief: &str| subscribed(&service, document, Some(&format!(r#"{{"brief": {brief}}}"#)), Request::default());
        let (mut brief, mut whole) = (subscribed("true"), subscribed("false"));
        let failed =
            |line: u32| format!(r#"{{"errors":[{{"message":"2 has no mail","locations":[{{"line":{line},"column":2}}],"path":["user","mail"]}}],"data":{{"user":{{"mail":null}}}}}}"#);
        let mail = r#"{"data":{"user":{"mail":"1@example.com"}}}"#;
        assert_eq!(rest(&mut brief), [&failed(3), mail, &failed(3)]);
        assert_eq!(rest(&mut whole), [&failed(2), mail, &failed(2)]);
    }
}

// ---- Budgets and stops ------------------------------------------------------------------

#[test]
fn every_event_has_the_whole_budget() {
    let service = giving(Way::Effect, || vec![users(&[1, 2]), users(&[1, 2, 3]), users(&[4, 5])]);
    let of = |points: Points, document: &str| -> Vec<(String, Option<Cut>, u64)> {
        let mut subscription = subscribed(&service, document, None, Request::default().budget(points));
        (0..3).map(|_| next(&mut subscription)).map(|response| (String::from_utf8(response.data).unwrap(), response.cut, response.spent)).collect()
    };
    let slow = "subscription { users { slow } }";
    let short = |cut| (r#"{"users":[{"slow":null},{"slow":null},{"slow":null}]}"#.to_owned(), Some(cut), 0);
    let [first, last] = [r#"{"users":[{"slow":10},{"slow":20}]}"#, r#"{"users":[{"slow":40},{"slow":50}]}"#].map(|data| (data.to_owned(), None, 10));
    assert_eq!(of(Points { points: 10, ..Points::UNLIMITED }, slow), [first.clone(), short(Cut::Points), last.clone()]);
    // A list that does not fit is not gathered in part.
    let none = (r#"{"users":null}"#.to_owned(), Some(Cut::Objects), 0);
    assert_eq!(of(Points { objects: 2, ..Points::UNLIMITED }, slow), [first, none, last]);
    // Two of them take 29 bytes, and three 38.
    let [first, last] = [r#"{"users":[{"id":1},{"id":2}]}"#, r#"{"users":[{"id":4},{"id":5}]}"#].map(|data| (data.to_owned(), None, 0));
    assert_eq!(of(Points { bytes: 29, ..Points::UNLIMITED }, "subscription { users { id } }"), [first, ("null".to_owned(), Some(Cut::Bytes), 0), last]);
}

/// The errors that are listed are counted for each event.
#[test]
fn errors_that_are_not_listed() {
    let service = giving(Way::Pure, || vec![users(&[2, 2]), users(&[2])]);
    let mut subscription = subscribed(&service, "subscription { users { mail } }", None, Request::default().budget(Points { errors: 1, ..Points::UNLIMITED }));
    let counts = [(); 2].map(|()| next(&mut subscription)).map(|response| (response.errors.len(), response.unlisted));
    assert_eq!(counts, [(1, 1), (1, 0)]);
}

/// What a request may list and how long its answers may be is for its answers. An opening that
/// fails is refused, and in the kernel's words, whatever the request lists: also where a source
/// was handed over before the failure.
#[test]
fn an_opening_that_fails_with_no_errors_listed() {
    for way in WAYS {
        let service = service(way, |_, cx, out| {
            if cx.key() == "opened" {
                cx.context::<Opening>().open(events([Int(1)]));
            }
            out.fail("there is nothing to hear")
        });
        for key in ["plain", "opened"] {
            for errors in [0, 1] {
                let request = Request::default().budget(Points { errors, ..Points::UNLIMITED });
                let document = format!("subscription {{ {key}: number }}");
                assert_eq!(refused(&service, &document, None, request), at_source("there is nothing to hear", 16), "{way:?}, {key}, {errors} listed");
            }
        }
    }
}

/// The same of an opening that is stopped.
#[test]
fn an_opening_that_is_stopped_with_no_errors_listed() {
    let stop = Stop::new();
    stop.now();
    for way in WAYS {
        let service = giving(way, || vec![Int(1)]);
        let request = Request::default().stop(&stop).budget(Points { errors: 0, ..Points::UNLIMITED });
        assert_eq!(refused(&service, "subscription { number }", None, request), at_source(NOT_OPENED, 16), "{way:?}");
    }
}

/// An opening has no answer to measure: `{"number":1}` takes 12 bytes, and the `null` that an
/// opening comes to would take 15.
#[test]
fn an_opening_is_not_held_to_the_length_of_an_answer() {
    for way in WAYS {
        let service = giving(way, || vec![Int(1), Int(10)]);
        let request = Request::default().budget(Points { bytes: 12, ..Points::UNLIMITED });
        let mut subscription = subscribed(&service, "subscription { number }", None, request);
        let answers = [(); 2].map(|()| next(&mut subscription)).map(|response| (String::from_utf8(response.data).unwrap(), response.cut));
        assert_eq!(answers, [(r#"{"number":1}"#.to_owned(), None), ("null".to_owned(), Some(Cut::Bytes))], "{way:?}");
    }
}

/// A stop cuts short the event that is being answered, which still has its reply, and ends the
/// subscription: it is not taken back.
#[test]
fn a_stop() {
    let channel = Channel::default();
    let service = listening(&channel);
    let stop = Stop::new();
    let mut subscription = subscribed(&service, "subscription { user { id slow } }", None, Request::default().stop(&stop));
    channel.send(user(1));
    assert_eq!(next(&mut subscription).data, br#"{"user":{"id":1,"slow":10}}"#);

    channel.send(user(2));
    {
        // It has started on the event, and waits.
        let mut running = pin!(subscription.next());
        assert!(running.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())).is_pending());
        stop.now();
        let Poll::Ready(Some(Reply::Answered(response))) = running.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())) else { panic!("it is not stopped") };
        assert_eq!((&response.data[..], response.cut), (&br#"{"user":{"id":2,"slow":null}}"#[..], Some(Cut::Stop)));
    }
    let asked = channel.asked();
    channel.send(user(3));
    for _ in 0..2 {
        assert!(block_on(subscription.next()).is_none());
        assert_eq!((channel.asked(), channel.dropped()), (asked, 1));
    }
}

/// A stop ends the wait for an event: whoever waits is woken, and the source is let go of.
#[test]
fn a_stop_while_an_event_is_waited_for() {
    let channel = Channel::default();
    let service = listening(&channel);
    let stop = Stop::new();
    let mut subscription = subscribed(&service, "subscription { number }", None, Request::default().stop(&stop));
    channel.send(Int(1));
    assert_eq!(next(&mut subscription).data, br#"{"number":1}"#);

    let woken = Arc::new(Woken::default());
    {
        let mut next = pin!(subscription.next());
        assert!(woken.poll(next.as_mut()).is_pending());
        assert!(!woken.0.load(SeqCst));
        stop.now();
        assert!(woken.0.load(SeqCst), "the stop wakes who waits for an event");
        // One that comes as late as this is not taken any more.
        let asked = channel.asked();
        channel.send(Int(2));
        assert!(matches!(woken.poll(next.as_mut()), Poll::Ready(None)));
        assert_eq!((channel.asked(), channel.dropped()), (asked, 1));
    }
    assert!(block_on(subscription.next()).is_none());
}

/// A wait that was given up and taken up by another task is ended there.
#[test]
fn a_stop_wakes_the_task_that_waits_last() {
    let channel = Channel::default();
    let service = listening(&channel);
    let stop = Stop::new();
    let mut subscription = subscribed(&service, "subscription { number }", None, Request::default().stop(&stop));
    let [first, last] = [(); 2].map(|()| Arc::new(Woken::default()));
    assert!(first.poll(pin!(subscription.next())).is_pending());
    let mut next = pin!(subscription.next());
    assert!(last.poll(next.as_mut()).is_pending());
    stop.now();
    assert_eq!((first.0.load(SeqCst), last.0.load(SeqCst)), (false, true));
    assert!(matches!(last.poll(next.as_mut()), Poll::Ready(None)));
}

/// One that is stopped before its first event asks for none, also where there is one.
#[test]
fn a_stop_before_the_first_event() {
    let channel = Channel::default();
    let service = listening(&channel);
    let stop = Stop::new();
    let mut subscription = subscribed(&service, "subscription { number }", None, Request::default().stop(&stop));
    channel.send(Int(1));
    stop.now();
    assert!(block_on(subscription.next()).is_none());
    assert_eq!((channel.asked(), channel.dropped()), (0, 1));
}

/// What has one reply has it also when it is stopped, as it has from `execute`.
#[test]
fn a_stop_of_what_has_one_reply() {
    let service = giving(Way::Pure, Vec::new);
    let stop = Stop::new();
    stop.now();
    let mut subscription = subscribed(&service, "{ user { slow } }", None, Request::default().stop(&stop));
    let response = next(&mut subscription);
    assert_eq!((&response.data[..], response.cut), (&br#"{"user":null}"#[..], Some(Cut::Stop)));
    assert!(block_on(subscription.next()).is_none());
}

const NOT_OPENED: &str = "the subscription was not opened: the request was stopped";

/// A request that is stopped by the time its subscription would start is refused, and nothing is
/// asked to open: a subscription that ends without an event is one that had none. It makes no
/// difference whether the stop comes before `subscribe` or after it, nor whether the opening
/// would wait.
#[test]
fn a_stop_before_a_subscription_has_opened() {
    for way in WAYS {
        for stopped_first in [true, false] {
            let (channel, stop) = (Channel::default(), Stop::new());
            let service = listening_by(way, &channel);
            channel.send(Int(1));
            let request = Request::default().stop(&stop);
            let plan = service.prepare("subscription { number }", None).unwrap();
            if stopped_first {
                stop.now();
            }
            let (starting, prepared) = (service.subscribe("subscription { number }", None, None, request), service.subscribe_to(plan, None, request));
            stop.now();
            for refusal in [block_on(starting).map(drop), block_on(prepared).map(drop)] {
                let refusal = refusal.expect_err("it is stopped");
                assert_eq!((refusal.step, refusal.errors.iter().map(ToString::to_string).collect()), at_source(NOT_OPENED, 16), "{way:?}");
            }
            assert_eq!(channel.opened(), 0, "{way:?}");
        }
    }
}

/// Opens a source that it has already, and waits for what never comes before it hands it over.
struct Held(Channel);

impl EffectKernel for Held {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Root>())
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let channel = self.0.clone();
        frame.each(
            move |_| {
                let receiver = channel.receiver();
                async move {
                    std::future::pending::<()>().await;
                    receiver
                }
            },
            move |frame, row, receiver| {
                cx.context::<Opening>().open(receiver);
                let _ = frame.at(row).null();
            },
        );
    }
}

/// The stop comes while the opening waits: whoever waits for it is woken, it is given up, and what
/// it held is let go of.
#[test]
fn a_stop_while_an_opening_waits() {
    let (channel, stop, woken) = (Channel::default(), Stop::new(), Arc::new(Woken::default()));
    let mut map = without(&["number"]);
    let number = field(map.schema(), "Subscription.number");
    map.source(number, Kernel::Effect(Box::new(Held(channel.clone()))));
    let service = served(map);
    let mut starting = pin!(service.subscribe("subscription { number }", None, None, Request::default().stop(&stop)));
    for _ in 0..2 {
        assert!(woken.poll(starting.as_mut()).is_pending());
        assert!(!woken.0.load(SeqCst));
        assert_eq!((channel.opened(), channel.dropped()), (1, 0));
    }
    stop.now();
    assert!(woken.0.load(SeqCst), "the stop wakes who waits for the opening");
    let Poll::Ready(Err(refusal)) = woken.poll(starting.as_mut()) else { panic!("it is not given up") };
    assert_eq!((refusal.step, refusal.errors.iter().map(ToString::to_string).collect()), at_source(NOT_OPENED, 16));
    assert_eq!((channel.opened(), channel.dropped(), channel.asked()), (1, 1, 0));
}

/// The stop comes from within the kernel, before the source is handed over and after it: what
/// was opened is let go of, and no one is told that the subscription started.
#[test]
fn a_stop_in_the_middle_of_an_opening() {
    for way in WAYS {
        for before in [true, false] {
            let (channel, stop) = (Channel::default(), Arc::new(Stop::new()));
            let service = service(way, {
                let (channel, stop) = (channel.clone(), stop.clone());
                move |_, cx, out| {
                    if before {
                        stop.now();
                    }
                    cx.context::<Opening>().open(channel.receiver());
                    stop.now();
                    out.null()
                }
            });
            channel.send(Int(1));
            assert_eq!(refused(&service, "subscription { number }", None, Request::default().stop(&stop)), at_source(NOT_OPENED, 16), "{way:?}");
            assert_eq!((channel.opened(), channel.dropped(), channel.asked()), (1, 1, 0), "{way:?}");
        }
    }
}

/// From the moment that it has opened, a stop ends it, and what ends is not refused.
#[test]
fn a_stop_after_a_subscription_has_opened() {
    for way in WAYS {
        let (channel, stop) = (Channel::default(), Stop::new());
        let service = listening_by(way, &channel);
        let mut subscription = subscribed(&service, "subscription { number }", None, Request::default().stop(&stop));
        channel.send(Int(1));
        stop.now();
        for _ in 0..2 {
            assert!(block_on(subscription.next()).is_none(), "{way:?}");
            assert_eq!((channel.opened(), channel.dropped(), channel.asked()), (1, 1, 0), "{way:?}");
        }
    }
}

/// An opening that fails by itself is refused in its own words, also where the stop comes as it
/// fails. One that a stop has cut short has none: that is the kind of the error, and it is taken
/// for the stop's only if there was one.
#[test]
fn a_stop_of_an_opening_that_fails() {
    const OWN: &str = "there is nothing to hear";
    for way in WAYS {
        for (kind, stops, message) in
            [(ErrorKind::Mistake, false, OWN), (ErrorKind::Mistake, true, OWN), (ErrorKind::Failed, true, OWN), (ErrorKind::Cut, false, OWN), (ErrorKind::Cut, true, NOT_OPENED)]
        {
            let (channel, stop) = (Channel::default(), Arc::new(Stop::new()));
            let service = service(way, {
                let (channel, stop) = (channel.clone(), stop.clone());
                move |_, cx, out| {
                    cx.context::<Opening>().open(channel.receiver());
                    if stops {
                        stop.now();
                    }
                    out.fail(Failure::from(OWN).of_kind(kind))
                }
            });
            assert_eq!(refused(&service, "subscription { number }", None, Request::default().stop(&stop)), at_source(message, 16), "{way:?}, {kind:?}");
            assert_eq!((channel.opened(), channel.dropped()), (1, 1), "{way:?}, {kind:?}");
        }
    }
}

/// The refusal is at the field wherever the document has it, whatever its alias is and however
/// few errors the request lists. What is wrong with the request itself is said before.
#[test]
fn the_place_of_a_subscription_that_was_stopped() {
    let (service, stop) = (giving(Way::Pure, || vec![Int(1)]), Stop::new());
    stop.now();
    let request = Request::default().stop(&stop).budget(Points { errors: 0, ..Points::UNLIMITED });
    for (document, column) in [("subscription { a: number }", 16), ("subscription { ... { number } }", 22), ("subscription { ...F } fragment F on Subscription { number }", 52)] {
        assert_eq!(refused(&service, document, None, request), at_source(NOT_OPENED, column), "{document}");
    }
    let refusal = block_on(service.subscribe("subscription { number }", None, None, request)).unwrap_err();
    assert_eq!(written(&Reply::Refused(refusal)), format!(r#"{{"errors":[{{"message":"{NOT_OPENED}","locations":[{{"line":1,"column":16}}]}}]}}"#));
    assert_eq!(refused(&service, "subscription { nothing }", None, request).0, Step::Validation);
    assert_eq!(refused(&service, "subscription ($n: Int!) { number(from: $n) }", None, request).0, Step::Variables);
    // A request that has a stop which nobody sets is like any other.
    let stop = Stop::new();
    assert_eq!(rest(&mut subscribed(&service, "subscription { number }", None, Request::default().stop(&stop))), [r#"{"data":{"number":1}}"#]);
}

// ---- Operations with one answer ---------------------------------------------------------

#[test]
fn a_query_and_a_mutation_have_one_reply() {
    let service = giving(Way::Pure, Vec::new);
    for (document, data) in [("{ seat user { slow } }", r#"{"seat":"the query's","user":{"slow":10}}"#), ("mutation { count }", r#"{"count":14}"#)] {
        let mut subscription = subscribed(&service, document, None, Request::default());
        assert!(!subscription.is_stream());
        assert_eq!(rest(&mut subscription), [format!(r#"{{"data":{data}}}"#)]);
    }
    assert!(subscribed(&service, "subscription { number }", None, Request::default()).is_stream());
}

/// A plan that was prepared is started as its document is: with the variables of each start, as
/// often as it is asked for, and refused at the same steps.
#[test]
fn a_plan_that_is_subscribed_to() {
    let (service, heard) = noting(Way::Effect);
    let start = |document: &str, variables: Option<&str>| {
        let by_plan = block_on(service.subscribe_to(service.prepare(document, None).unwrap(), variables, Request::default()));
        let by_text = block_on(service.subscribe(document, None, variables, Request::default()));
        [by_plan, by_text].map(|started| match started {
            Ok(mut subscription) => (subscription.is_stream(), rest(&mut subscription)),
            Err(refusal) => (false, vec![format!("{:?}: {}", refusal.step, refusal.errors)]),
        })
    };
    for (document, variables) in [
        ("subscription ($from: Int!) { number(from: $from) }", Some(r#"{"from": 2}"#)),
        ("subscription ($from: Int!) { number(from: $from) }", Some(r#"{"from": 3}"#)),
        ("subscription ($from: Int!) { number(from: $from) }", Some(r#"{"from": "3"}"#)),
        ("subscription ($from: Int!) { number(from: $from) }", None),
        ("{ seat }", None),
        ("mutation { count }", None),
    ] {
        let [by_plan, by_text] = start(document, variables);
        assert_eq!(by_plan, by_text, "{document} with {variables:?}");
    }
    let heard = heard.lock().unwrap();
    assert!(!heard.is_empty() && heard.len().is_multiple_of(2), "{heard:?}");
}

/// Neither `execute` nor `run` starts one, and nothing is opened.
#[test]
fn a_subscription_that_is_executed() {
    let (service, noted) = noting(Way::Pure);
    let message = "a subscription is answered once for each event: it is started with `subscribe`, and not executed, at line 1, column 52";
    let document = "subscription { ...F } fragment F on Subscription { x: number }";
    let plan = service.prepare(document, None).unwrap();
    for reply in [block_on(service.execute(document, None, None, Request::default())), block_on(service.run(plan, None, Request::default()))] {
        written(&reply);
        let Reply::Refused(refusal) = reply else { panic!("a subscription is answered: {reply:?}") };
        assert_eq!((refusal.step, refusal.errors.len(), &*refusal.errors[0].to_string()), (Step::Operation, 1, message));
    }
    assert_eq!(*noted.lock().unwrap(), [""; 0]);
}

/// The plan of a query has nothing to open.
#[test]
#[should_panic(expected = "only a subscription is opened")]
fn a_query_that_is_opened() {
    let service = giving(Way::Pure, Vec::new);
    let plan = service.prepare("{ seat }", None).unwrap();
    let variables = VariableSet::read(service.schema(), plan.variables(), "null").unwrap();
    let root = Root { seat: "" };
    let _ = block_on(plan.open(service.kernels(), &root, variables, Request::default()));
}

// ---- Types ------------------------------------------------------------------------------

#[test]
fn an_event_is_of_one_type() {
    let event = Event::new(7_i32);
    assert_eq!((event.get::<i32>(), event.get::<i64>()), (Some(&7), None));
    assert!(event.get::<Event>().is_none() && event.get::<Box<i32>>().is_none());
}

/// What a server moves to another thread.
#[test]
fn the_futures_are_send() {
    fn is_send<T: Send>(value: T) -> T {
        value
    }
    let service = giving(Way::Waits, || vec![Int(1)]);
    let mut subscription = is_send(block_on(is_send(service.subscribe("subscription { number }", None, None, Request::default()))).unwrap());
    assert!(block_on(is_send(subscription.next())).is_some());
    let polls = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(block_on(subscription.next()).is_none());
            polls.fetch_add(1, SeqCst);
        });
    });
    assert_eq!(polls.load(SeqCst), 1);
}

// ---- An observer ------------------------------------------------------------------------

/// What opens a subscription is an operation of the same name as its events are.
#[test]
fn an_observer_is_told_of_the_opening_and_of_each_event() {
    for (document, name) in [("subscription { some: users { slow loaded } }", "subscription"), ("subscription Users { users { slow loaded } }", "subscription Users")] {
        for way in WAYS {
            let service = giving(way, || vec![users(&[1, 2, 3]), users(&[4]), Null]);
            let (context, seen) = (Context::new().with(Calls::default()), Seen::default());
            let mut subscription = subscribed(&service, document, None, Request::new(&context).observer(&seen));
            let operation = format!("Operation {name} 1");
            // The kernel of a source may be pure.
            let opens: &[&str] = if matches!(way, Way::Pure) { &[] } else { &["Effect Subscription.users 1"] };
            assert_eq!(seen.take(), [&[&*operation], opens].concat(), "{way:?}");
            for users in [3, 1] {
                let _ = next(&mut subscription);
                let works = [format!("Effect User.slow {users}"), format!("Effect User.loaded {users}"), format!("Batch {} {users}", type_name::<Loads>())];
                assert_eq!(seen.take(), [std::slice::from_ref(&operation), &works[..]].concat());
            }
            let _ = next(&mut subscription);
            assert_eq!(seen.take(), [&*operation]);
            // That there is no other event is none of the operation's work.
            assert!(block_on(subscription.next()).is_none());
            assert_eq!(seen.take(), [""; 0]);
        }
    }
}

#[test]
fn an_observer_is_told_of_one_reply_once() {
    let service = giving(Way::Pure, Vec::new);
    let seen = Seen::default();
    for (document, told) in [("query Q { user { slow } }", &["Operation query Q 1", "Effect User.slow 1"][..]), ("mutation { count }", &["Operation mutation 1"])] {
        let mut subscription = subscribed(&service, document, None, Request::default().observer(&seen));
        assert_eq!(seen.take(), [""; 0], "nothing has run");
        assert_eq!(rest(&mut subscription).len(), 1);
        assert_eq!(seen.take(), told);
    }
}

/// What was going on ends with it: the opening, or the answer to an event. Waiting for an event is
/// no work.
#[test]
fn work_ends_when_a_subscription_is_given_up() {
    let channel = Channel::default();
    let service = listening_by(Way::Waits, &channel);
    let seen = Seen::default();
    let request = Request::default().observer(&seen);
    let waker = Waker::noop();
    {
        let mut opening = pin!(service.subscribe("subscription S { user { slow } }", None, None, request));
        assert!(opening.as_mut().poll(&mut TaskContext::from_waker(waker)).is_pending());
        assert_eq!(seen.open(), ["Operation subscription S 1", "Effect Subscription.user 1"]);
    }
    assert_eq!(seen.take(), ["Operation subscription S 1", "Effect Subscription.user 1"]);

    let mut subscription = subscribed(&service, "subscription S { user { slow } }", None, request);
    seen.take();
    {
        let mut next = pin!(subscription.next());
        assert!(next.as_mut().poll(&mut TaskContext::from_waker(waker)).is_pending());
        assert_eq!(seen.take(), [""; 0]);
        channel.send(user(1));
        assert!(next.as_mut().poll(&mut TaskContext::from_waker(waker)).is_pending());
        assert_eq!(seen.open(), ["Operation subscription S 1", "Effect User.slow 1"]);
    }
    assert_eq!(seen.take(), ["Operation subscription S 1", "Effect User.slow 1"]);
}

/// One that is stopped before anything was asked to open has no opening.
#[test]
fn a_subscription_that_is_stopped_before_it_opens_is_no_work() {
    let service = giving(Way::Effect, Vec::new);
    let (seen, stop) = (Seen::default(), Stop::new());
    stop.now();
    assert!(block_on(service.subscribe("subscription { user { id } }", None, None, Request::default().stop(&stop).observer(&seen))).is_err());
    assert_eq!(seen.take(), [""; 0]);
}

// ---- What is not built ------------------------------------------------------------------

/// The map is refused, with these messages in this order.
#[track_caller]
fn not_built(map: KernelMapBuilder, messages: &[&str]) {
    let Err(errors) = map.build() else { panic!("the map is built, without {messages:?}") };
    assert_eq!(errors.iter().map(|error| error.message()).collect::<Vec<_>>(), messages);
}

fn nothing<R: 'static>() -> Kernel {
    Kernel::Pure(Box::new(Pure::<R>(Box::new(|_, _, out| out.null()))))
}

#[test]
fn every_field_of_the_subscription_type_needs_a_source() {
    let missing = |field: &str| format!("field `Subscription.{field}` is given no source: a field of the subscription type has a kernel that opens it");
    not_built(without(&["users", "must"]), &[&missing("users"), &missing("must")]);
    // The kernel that every field has is another matter.
    let schema: Arc<Schema> = Arc::new("schema { query: Q subscription: S } type Q { a: Int } type S { b: Int }".parse().unwrap());
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Root>(schema.type_named("Q").unwrap().id()).rows::<Root>(schema.type_named("S").unwrap().id());
    map.kernel(field(&schema, "Q.a"), nothing::<Root>()).source(field(&schema, "S.b"), nothing::<Root>());
    not_built(map, &["field `S.b` is given no kernel"]);
}

#[test]
fn a_source_is_given_once_and_to_a_field_of_the_subscription_type() {
    let mut map = without(&[]);
    let number = field(map.schema(), "Subscription.number");
    map.source(number, nothing::<Root>());
    // What one that is not taken reads does not matter.
    map.source(number, nothing::<User>());
    not_built(map, &["field `Subscription.number` is given a source twice"; 2]);

    let message = "a source is given to something that is not a field of the schema's subscription type";
    let mut map = without(&[]);
    let schema = map.schema();
    let typename = schema.meta_field(manifold_schema::MetaField::Typename).id();
    let larger: Schema = ((0..100).map(|n| format!("type T{n} {{ a: Int }}\n")).collect::<String>() + "type Query { a: Int }").parse().unwrap();
    let others = [field(schema, "Query.seat"), field(schema, "Mutation.count"), field(schema, "User.id"), field(schema, "__Type.name"), typename, field(&larger, "T99.a")];
    for other in others {
        map.source(other, nothing::<Root>());
    }
    not_built(map, &[message; 6]);

    // A schema without subscriptions has no field that takes one, whatever a type is named.
    let schema: Arc<Schema> = Arc::new("schema { query: Query } type Query { a: Subscription } type Subscription { b: Int }".parse().unwrap());
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Root>(schema.type_named("Query").unwrap().id()).rows::<User>(schema.type_named("Subscription").unwrap().id());
    map.kernel(field(&schema, "Query.a"), nothing::<Root>()).kernel(field(&schema, "Subscription.b"), nothing::<User>());
    map.source(field(&schema, "Subscription.b"), nothing::<User>());
    not_built(map, &[message]);
}

/// A source reads the object that subscriptions start at, and the arguments of its field.
#[test]
fn a_source_is_held_to_what_it_reads() {
    let mut map = without(&["number", "must"]);
    let (number, must) = (field(map.schema(), "Subscription.number"), field(map.schema(), "Subscription.must"));
    map.source(number, Kernel::Pure(Box::new(Numbers)));
    map.source(must, Kernel::Effect(Box::new(Effect::<User>(0, Box::new(|_, _, out| out.null())))));
    not_built(
        map,
        &[
            &format!("the kernel of field `Subscription.number` reads its arguments as `{}`, and the field's arguments are read as `{}`", type_name::<Range>(), type_name::<ArgumentSet>()),
            &format!("the kernel of field `Subscription.must` reads rows of type `{}`, and `Subscription` has rows of type `{}`", type_name::<User>(), type_name::<Root>()),
        ],
    );
}

#[test]
fn a_service_needs_the_object_that_subscriptions_start_at() {
    let not_built = |service: ServiceBuilder| -> Vec<String> { service.build().unwrap_err().iter().map(ToString::to_string).collect() };
    let built = || Service::builder(without(&[]).build().unwrap()).query(Root { seat: "" }).mutation(Root { seat: "" });
    assert_eq!(not_built(built()), ["the service is given no object for a subscription to start at, and its schema has the subscription type `Subscription`"]);
    let (user, root) = (type_name::<User>(), type_name::<Root>());
    assert_eq!(not_built(built().subscription(User { id: 1 })), [format!("the object that a subscription starts at is of type `{user}`, and `Subscription` has rows of type `{root}`")]);
    assert!(built().subscription(User { id: 1 }).subscription(Root { seat: "" }).build().is_ok());

    let schema: Arc<Schema> = Arc::new("type Query { a: Int }".parse().unwrap());
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Root>(schema.query_type().id()).kernel(field(&schema, "Query.a"), nothing::<Root>());
    assert_eq!(
        not_built(Service::builder(map.build().unwrap()).query(Root { seat: "" }).subscription(Root { seat: "" })),
        ["the service is given an object for a subscription to start at, and its schema has no subscription type"]
    );
}
