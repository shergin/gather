//! What kernels report to while a request runs: the events that futures wait for, the values
//! whose drops are counted, and what was called. One [`Run`] serves one request, and kernels
//! find it as a context value.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use manifold_engine::{Budget, Cut, ErrorKind, Failure, Response, RowId, Scope, Stop, Work as Told, WorkKind};

use crate::cover::{Point, hit};
use crate::ledger::{Attention, Ledger, Wrong};
use crate::limits::{Halt, Lent, Meter, Shape, Unmade};
use crate::model::{About, Entry, Failing, Model, Obj, Work};
use crate::reference::{self, Quiet};
use crate::typed;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What is wrong with a run. A failing case is shrunk while it fails in the same class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// The engine panicked.
    Panic,
    /// The request is pending and nothing will wake it, or it never ends.
    Hang,
    /// An event happened to a future that waits, and the request was not woken.
    LostWake,
    /// The response is not JSON.
    NotJson,
    /// `data` is not what the reference executor gives.
    Data,
    /// The errors are not what the reference executor gives.
    Errors,
    /// Two renderings of one model gave different responses.
    Renderings,
    /// A kernel ran twice for one object.
    CalledTwice,
    /// A kernel ran for an object that nothing reported.
    CalledUnasked,
    /// A kernel of a field that is not included ran.
    CalledExcluded,
    /// A value was dropped twice or not at all.
    Drops,
    /// A frame does not have the rows that arrived, in the order in which they did, or it was
    /// not its turn.
    Frames,
    /// A frame was opened, or a batcher was released, while something else could run.
    Early,
    /// The request went around when it had no reason to, or started what waited when it had one.
    Around,
    /// The request waits for an event, and something that could start does not.
    Idle,
    /// An effect started before what it needs was there, or read something else.
    Needs,
    /// An effect did not start exactly once on each frame of its position.
    Starts,
    /// A future was polled though nothing woke it.
    IdlePoll,
    /// A future that yielded was polled again before the request had returned to its executor, or
    /// not in the next poll of the request.
    Yield,
    /// A kernel was told something about its field that is not so.
    Told,
    /// A mistake that should panic did not, or not with its message.
    Blunder,
    /// A field's arguments are not the request's, or were made for nobody, or twice, or for another
    /// scope, or not just before its kernel was called; or the kernel was called without them.
    Arguments,
    /// A rule was asked out of its turn, or about something that there was no reason to ask about, or it
    /// was not asked; or something went on for an object that one had said no to.
    Rules,
    /// A loader was not called with the keys that were asked for, or twice with one.
    Loads,
    /// A plan in which nothing is stored was not written on the first poll, or opened a frame.
    PurePlan,
    /// A request took more than its budget, or `cut` is not what the response says.
    Limits,
    /// Something went on after the request was cut short.
    AfterCut,
    /// The observer was told of work that is not there, or not of some that is, or something ran outside
    /// of the work that it is a part of, or a piece of work did not end when it was done.
    Work,
    /// A request without an observer did something else than the same request with one.
    Unwatched,
    /// A request that had run out of points started something all the same, or did not finish what it had
    /// started, or a batcher was not told that what it holds will not start, or was told so without reason.
    Closed,
}

/// Something found wrong while a request ran.
#[derive(Clone, Debug)]
pub struct Fault {
    pub class: Class,
    pub text: String,
}

/// A mistake of a kernel that is a panic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blunder {
    /// An object of another Rust type than the position holds.
    File,
    /// A row that the frame does not have.
    PastTheEnd,
    /// A row read as another type.
    Read,
    /// A provided field that is not there.
    Provided,
    /// A kept value read as another type.
    Kept,
    Args,
    Artifact,
    Context,
    /// A batcher asked for by a field that the writer computes.
    Batcher,
    /// A request without the variables that a field takes one of.
    Variables,
    /// A recipe that makes arguments of another type than the kernel reads. It is refused when
    /// the plan is built.
    Recipe,
    /// Arguments asked for that cannot be made, of a provided field that the request does not want.
    Unmade,
    /// A request without the viewer that rules ask about.
    Viewer,
}

/// The key of an object for a loader.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Object(usize),
    /// What finds the objects with these numbers, as a list.
    Objects(Vec<usize>),
    /// A key under which there is nothing.
    Missing(usize),
    /// A key whose lookup fails with this.
    Failed(Failing),
}

/// A row that asked a loader: the key, the object, the field, and when.
#[derive(Clone)]
pub struct Ask {
    key: Key,
    /// What the key finds where the field's objects go: none if it finds nothing, or if the lookup fails.
    arrives: Vec<usize>,
    /// Which of the loader's clients the field is, if the loader is shared and the answer is not awaited.
    client: usize,
    object: usize,
    field: usize,
    at: usize,
    /// The frame of the row: its position, and its number there. Nothing is told of the frame of one
    /// that awaits the answer.
    frame: (usize, usize),
    /// Whether a future awaits the answer.
    awaited: bool,
}

/// One of the loaders of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Desk {
    /// Whether what is found under a key is shared by all who ask for it.
    pub shared: bool,
    /// Whether a list is found under a key, and not one object.
    pub many: bool,
}

impl Desk {
    pub const ALL: [Desk; 4] = [Desk { shared: false, many: false }, Desk { shared: true, many: false }, Desk { shared: false, many: true }, Desk { shared: true, many: true }];

    fn index(self) -> usize {
        usize::from(self.shared) + 2 * usize::from(self.many)
    }
}

/// What one loader was asked for.
#[derive(Default)]
struct Asks {
    /// Since its last call.
    open: Vec<Ask>,
    /// The keys it was called with, if it is shared.
    sent: HashSet<Key>,
    /// The keys whose call failed as a whole, and with what message.
    failed: HashMap<Key, String>,
    /// The fields that loads as data resolve, if it is shared: one of those that are alike, by position and
    /// field. Under one key they have one result together, and others have another one.
    clients: Vec<(usize, usize)>,
    /// The results whose objects are rows, by client and key.
    filed: HashSet<(usize, Key)>,
    /// The same, when they have really been loaded.
    made: HashSet<(usize, Key)>,
    /// The keys that have an answer, if it is shared.
    answered: HashSet<Key>,
    /// The keys that will have none, because the request ran out of points, if it is shared.
    refused: HashSet<Key>,
    /// Loads as data that have no answer yet, if it is shared.
    pending: Vec<Ask>,
    /// By key and client, if it is shared: the frame that asked first for the row that the key's object is
    /// for the client.
    landed: BTreeMap<(usize, usize), (usize, usize)>,
}

impl Blunder {
    /// Those that a case names. [`Blunder::Unmade`] and [`Blunder::Viewer`] are made in every case that lets them
    /// be.
    pub const ALL: [Blunder; 11] = [
        Blunder::File,
        Blunder::PastTheEnd,
        Blunder::Read,
        Blunder::Provided,
        Blunder::Kept,
        Blunder::Args,
        Blunder::Artifact,
        Blunder::Context,
        Blunder::Batcher,
        Blunder::Variables,
        Blunder::Recipe,
    ];

    /// What the panic says.
    pub fn message(self) -> &'static str {
        match self {
            Blunder::File => "rows do not match the position's type: the position holds `manifold_check::model::Obj`, the rows are `manifold_check::render::Stranger`",
            Blunder::PastTheEnd => "row out of range",
            Blunder::Read => "row type mismatch: the row is `manifold_check::model::Obj`, read as `manifold_check::render::Stranger`",
            Blunder::Provided => "fields besides its own: there is no field",
            Blunder::Kept => "no kept value of type `manifold_check::render::Stranger` under that number",
            Blunder::Args => "has no arguments of type `manifold_check::render::Stranger`",
            Blunder::Artifact => "has no artifact of type `manifold_check::render::Stranger`",
            Blunder::Context => "no context value of type `manifold_check::render::Stranger`",
            Blunder::Batcher => "a field the writer computes asked for something that needs the resolve phase",
            Blunder::Variables => "the request has no context value of type `manifold_check::rig::Variables`, which field",
            Blunder::Recipe => "takes arguments of type `manifold_check::render::Given` and was given `manifold_check::render::Stranger`",
            Blunder::Unmade => "could not be made: ",
            Blunder::Viewer => "the request has no context value of type `manifold_check::rig::Viewer`, which",
        }
    }
}

// ---- Drops ------------------------------------------------------------------------------

/// What became of a token.
struct Fate {
    drops: u8,
    /// Whether it is part of a value for an error to keep, which may outlive its scope.
    kept: bool,
}

/// What became of each token, by the order in which they were made.
#[derive(Clone, Default)]
struct Drops(Arc<Mutex<Vec<Fate>>>);

/// Part of a value that a kernel hands over, or of a future.
pub struct Token {
    index: usize,
    drops: Drops,
}

impl Drop for Token {
    fn drop(&mut self) {
        let drops = &mut lock(&self.drops.0)[self.index].drops;
        *drops = drops.saturating_add(1);
    }
}

/// A value that a kernel hands over with a failure, for the error to keep.
pub struct Kept {
    /// The number of the failure.
    pub number: usize,
    message: String,
    token: Token,
}

impl fmt::Display for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

// ---- Events -----------------------------------------------------------------------------

enum Event {
    /// A future waits for it.
    Waiting(Waiter),
    Happened,
    /// The future that waited is gone, or knows that the event happened.
    Over,
}

struct Waiter {
    /// The number of the future, and that of its task.
    future: usize,
    task: usize,
    waker: Waker,
    /// For an event of two parts, and how many of them were brought about.
    parts: Option<(Arc<Parts>, usize)>,
}

/// An event of two parts. Its future looks at them without a lock, as a future that polls a
/// channel does, so nothing but the engine's own synchronization makes it see on a poll what was
/// done before the wake-up that led to the poll.
#[derive(Default)]
struct Parts {
    happened: [AtomicBool; 2],
}

impl Parts {
    fn count(&self) -> usize {
        self.happened.iter().filter(|part| part.load(Ordering::Acquire)).count()
    }
}

#[derive(Default)]
struct Reactor {
    events: Vec<Event>,
    /// The events that something waits for, by number, in the order in which they were made. One
    /// of two parts is there twice.
    waiting: Vec<usize>,
    /// Wakers of futures that have ended.
    late: Vec<Waker>,
    /// How many calls of [`Run::bring_about`] and [`Run::wake_late`] have not returned.
    firing: usize,
}

/// What one future does before it is ready.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wait(pub u8);

/// One step of a [`Wait`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Wakes itself while it is polled.
    Yield,
    /// Waits for an event that the runner brings about.
    Event,
    /// Waits for an event that happens in two parts, and is woken for each.
    Parts,
    /// Brings about the first event that another future waits for, and then yields.
    Cross,
}

impl Wait {
    /// For an event of two parts, and then ready.
    pub const PARTS: Wait = Wait(0b0101);

    /// How many times it is pending, not counting polls that nothing woke it for.
    pub fn steps(self) -> u8 {
        self.0 & 3
    }

    fn step(self, at: u8) -> Step {
        match self.0 >> (2 + 2 * at) & 3 {
            0 => Step::Event,
            1 => Step::Parts,
            2 => Step::Yield,
            _ => Step::Cross,
        }
    }
}

/// The future of a [`Wait`]. It is ready with a token that it had from the start.
pub struct Waiting<'r> {
    run: &'r Run,
    wait: Wait,
    /// The number of the future in its run.
    id: usize,
    /// The number of the task that polls it.
    task: usize,
    /// The piece of work that it was made in.
    within: Option<usize>,
    at: u8,
    event: Option<usize>,
    /// The parts of the event, how many had happened at the last poll, and the waker of that.
    parts: Option<(Arc<Parts>, usize, Waker)>,
    polls: usize,
    token: Option<Token>,
    /// Whether nothing else is woken by the wakers it is given.
    own_waker: bool,
    /// Whether it was pending and is not ready yet.
    in_flight: bool,
}

impl Future for Waiting<'_> {
    type Output = Token;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Token> {
        self.run.polled_within(self.id, self.within);
        let poll = self.go_on(cx);
        self.flies(poll.is_pending(), false);
        poll
    }
}

impl Waiting<'_> {
    fn go_on(&mut self, cx: &mut Context<'_>) -> Poll<Token> {
        self.polls += 1;
        self.run.polled(self.id);
        self.run.polls(!self.own_waker && self.polls == 1);
        while self.at < self.wait.steps() {
            match self.wait.step(self.at) {
                step @ (Step::Yield | Step::Cross) => {
                    self.at += 1;
                    if step == Step::Cross && self.run.waiting() > 0 {
                        hit(Point::CrossWake);
                        self.run.bring_about(&[0], false);
                    }
                    self.run.runnable(self.id, self.task);
                    // The first poll of a future may be with a waker that wakes nobody.
                    if cx.waker().data() != Waker::noop().data() {
                        self.run.yields(self.id, self.task, cx.waker());
                    }
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                Step::Event => {
                    let mut reactor = lock(&self.run.reactor);
                    let event = match self.event {
                        Some(event) => event,
                        None => {
                            reactor.events.push(Event::Waiting(Waiter { future: self.id, task: self.task, waker: cx.waker().clone(), parts: None }));
                            let event = reactor.events.len() - 1;
                            reactor.waiting.push(event);
                            drop(reactor);
                            self.event = Some(event);
                            return Poll::Pending;
                        }
                    };
                    if let Event::Waiting(waiter) = &mut reactor.events[event] {
                        waiter.waker = cx.waker().clone();
                        drop(reactor);
                        // The first poll of a future may be with a waker that wakes nobody, and
                        // then a second one follows at once.
                        if self.polls != 2 {
                            self.run.fault(Class::IdlePoll, format!("a future was polled {} times and nothing had woken it", self.polls));
                        }
                        return Poll::Pending;
                    }
                    reactor.events[event] = Event::Over;
                    drop(reactor);
                    self.event = None;
                    self.at += 1;
                }
                Step::Parts => {
                    if !self.poll_parts(cx) {
                        return Poll::Pending;
                    }
                    self.event = None;
                    self.at += 1;
                }
            }
        }
        // Whoever holds a clone of this waker may still call it.
        if self.own_waker && self.wait.steps() > 0 {
            lock(&self.run.reactor).late.push(cx.waker().clone());
        }
        Poll::Ready(self.token.take().expect("a future is not polled after it is ready"))
    }

    /// Counts the future among those in flight, or no longer: because it is ready, or was `dropped`.
    fn flies(&mut self, in_flight: bool, dropped: bool) {
        if in_flight != std::mem::replace(&mut self.in_flight, in_flight) {
            {
                let calls = &mut *lock(&self.run.calls);
                calls.in_flight = if in_flight { calls.in_flight + 1 } else { calls.in_flight - 1 };
                calls.meter.interrupted |= dropped;
            }
            self.run.flies_within(self.within, in_flight, dropped);
        }
    }

    /// Polls an event of two parts. Returns whether both have happened.
    fn poll_parts(&mut self, cx: &mut Context<'_>) -> bool {
        let Some((parts, seen, waker)) = &mut self.parts else {
            let parts = Arc::<Parts>::default();
            let mut reactor = lock(&self.run.reactor);
            reactor.events.push(Event::Waiting(Waiter { future: self.id, task: self.task, waker: cx.waker().clone(), parts: Some((parts.clone(), 0)) }));
            let event = reactor.events.len() - 1;
            reactor.waiting.extend([event, event]);
            drop(reactor);
            self.event = Some(event);
            self.parts = Some((parts, 0, cx.waker().clone()));
            return false;
        };
        // Whoever brings about a part does it before looking for the waker, so the waker is put
        // in place before the parts are looked at.
        if waker.data() != cx.waker().data() {
            *waker = cx.waker().clone();
            let event = self.event.expect("a future that waits has an event");
            if let Event::Waiting(waiter) = &mut lock(&self.run.reactor).events[event] {
                waiter.waker = waker.clone();
            }
        }
        let count = parts.count();
        if count == *seen && self.polls != 2 {
            self.run.fault(Class::IdlePoll, format!("a future was polled {} times and nothing had woken it", self.polls));
        }
        *seen = count;
        if count == 2 {
            self.parts = None;
        }
        count == 2
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.flies(false, true);
        self.run.resting(self.id);
        let Some(event) = self.event else { return };
        let mut reactor = lock(&self.run.reactor);
        if let Event::Waiting(waiter) = std::mem::replace(&mut reactor.events[event], Event::Over) {
            reactor.waiting.retain(|waiting| *waiting != event);
            reactor.late.push(waiter.waker);
        }
    }
}

// ---- Calls and frames -------------------------------------------------------------------

#[derive(Default)]
struct Calls {
    /// Counts what happens, to tell which came first.
    clock: usize,
    /// The number of futures made.
    futures: usize,
    /// The number of tasks that futures were made for.
    tasks: usize,
    /// The futures that were woken and not polled since, each with the time of the wake-up.
    runnable: Vec<(usize, usize)>,
    /// How often the kernel of each field ran for each object.
    ran: Vec<u8>,
    /// As how many rows each object was reported.
    rows: Vec<u32>,
    /// When each field of each object was reported by an effect. 0 if it was not.
    reported: Vec<usize>,
    /// By position.
    places: Vec<Place>,
    /// The objects that were filed to be shared.
    filed: HashMap<usize, RowId>,
    /// The fields that were delivered as text, by object and field.
    delivered: HashSet<(usize, usize)>,
    arguments: Arguments,
    /// By loader ([`Desk::index`]).
    asks: [Asks; 4],
    meter: Meter,
    /// How many kernels were called and futures polled.
    steps: usize,
    /// What the failure of a whole call made of fields, by object and field.
    overrides: HashMap<(usize, usize), String>,
    /// How many futures of [`Wait`]s are pending.
    in_flight: usize,
    /// How many rows the checker's own batchers were asked for and have not released.
    queued: usize,
    turns: Turns,
    /// The frame that was opened last, and how far the engine is seen to have got with it.
    opening: Option<Opening>,
    /// The lull in which it was opened, unless that is over: then the next one is the first of another.
    lull: Option<Lull>,
    /// The effects of objects that have no result and are right not to, by object and field: their kernel had
    /// not the points to go on, or what they waited for was not started.
    excused: HashSet<(usize, usize)>,
    /// How often a batcher was told that what it holds will not start.
    refusals: usize,
    /// Whether the response is being written, or what the scope's root field comes to: nothing is resolved any
    /// more, and what kernels report then is no row.
    writing: bool,
    /// Whether loads as data were left when the request ran out of points. Nobody sees when the loader is
    /// told that it will not be called for them.
    unseen: bool,
    /// What was done, in order, if another run is to be held against this one.
    trace: Option<Vec<Act>>,
    /// The rule that was asked last, if it said yes and there is another one before the same thing.
    asking: Option<Asking>,
    /// The objects that the rules of a field were asked about last, if its results are stored.
    pass: Option<Pass>,
    /// The frame that was opened last: its position, its number there, and its rows.
    open: Option<(usize, usize, usize)>,
    /// By object and field: how often the rules of the field let the object in, and its kernel was not called
    /// for it since.
    let_in: HashMap<(usize, usize), usize>,
    /// By position: how many objects were handed to the writer for it that no rule was asked about since. Only
    /// for positions that have rules.
    shown: Vec<usize>,
}

/// A rule that is to be asked next.
#[derive(Debug)]
struct Asking {
    stands: Stands,
    number: usize,
    /// What it is asked about, if that is an object and known.
    object: Option<usize>,
}

/// The objects of one frame that the rules of a field are asked about before its kernel is called.
struct Pass {
    position: usize,
    field: usize,
    /// The number of the frame, and how many rows it has. None if nobody knows which one it is.
    frame: Option<(usize, usize)>,
    asked: Vec<usize>,
    let_in: Vec<usize>,
    /// Whether the effect of the field is to start on the objects that were let in, as far as is seen. If
    /// something else happens, it was refused the points.
    due: bool,
    /// Whether it has started.
    started: bool,
}

/// Something that a request does. Two runs of it do the same in the same order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// An effect started, by position and field, on these objects.
    Starts(usize, usize, Vec<usize>),
    /// A kernel was called, by position and field, for this object.
    Calls(usize, usize, usize),
    /// A loader was called with these keys.
    Loads(Desk, Vec<Key>),
    /// A batcher started so many rows.
    Releases(usize),
    /// A batcher was told that so many rows will not be started.
    Refuses(usize),
    /// The answer that a resolver awaited will not come, by object and field.
    Lost(usize, usize),
    /// The future with this number was polled.
    Polls(usize),
    /// A rule was asked: what it stands before, its number there, and the object that it was asked about.
    Asks(Stands, usize, Option<usize>),
}

/// What a rule stands before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stands {
    /// A field, by position and number, and it asks about the request.
    Before(usize, usize),
    /// A field, and it asks about the object that the field is of.
    Of(usize, usize),
    /// A position.
    At(usize),
}

/// A frame that was just opened. The engine goes through the fields that start with it, in order, and does
/// nothing else before it is done with them but what comes of it.
#[derive(Clone, Copy, Debug)]
struct Opening {
    position: usize,
    /// Its number at the position, and its rows.
    frame: usize,
    rows: usize,
    /// The first field that the engine is not seen to have got past.
    next: usize,
    /// Whether the request had run out of points before.
    closed: bool,
    /// Whether it may have, and nobody saw it.
    unsure: bool,
}

/// A time when nothing of the request could run, and it came to start what waited. Every effect that had what
/// it needs by then had started, or was refused the points, of which nobody is told. The engine opens a frame
/// then at every position where objects wait, one after the other, and looks at the effects that wait only
/// when it is done with all of them. So what the first of these frames brings may be all that an effect needs,
/// and the effect has still not had its turn when the others are opened.
#[derive(Clone, Copy, Debug)]
struct Lull {
    /// When it began, if it is `exact`. Otherwise it was then or later.
    since: usize,
    exact: bool,
    /// When its last frame was opened.
    last: usize,
}

/// What the rig knows of the polls of the request, to tell when it goes around and when a future
/// that yielded runs again. The first is only known where the runner knows when events happen: on
/// one thread.
#[derive(Default)]
struct Turns {
    /// Events are being brought about between two polls.
    between: bool,
    /// One of them woke a future, for the poll that comes. A future that had been woken already is
    /// not woken again, nor is one of a task that has yielded: the task runs anyway.
    outside: bool,
    /// One of them would have, but for that its task has yielded.
    absorbed: bool,
    /// That was so for this poll, and nothing that waited has started since.
    woken: bool,
    /// The futures that woke themselves in this poll, each with its task and its waker. The request
    /// returns to its executor for them, and polls them in its next poll.
    yielded: Vec<(usize, usize, Waker)>,
    /// Those of the poll before that were not polled since.
    due: Vec<usize>,
    /// This poll was for futures that yielded, and an event that woke one of their tasks.
    only_absorbed: bool,
    /// The request has gone around since it last started something.
    around: bool,
    /// Something began to wait since then.
    joined: bool,
    /// How often it went around.
    count: usize,
}

/// What became of arguments. A scope has its own: those of a serial operation are told apart by
/// their root fields.
#[derive(Default)]
struct Arguments {
    /// The number of the scope, and its root field.
    scope: usize,
    root: Option<usize>,
    /// Whether the scope is that of a root field of which nothing was seen yet.
    unseen: bool,
    /// The fields whose kernels asked for them, by position and field.
    asked: HashSet<(usize, usize)>,
    /// The rules about the request that were asked, each by the field that it stands before and its number.
    rules: HashSet<(usize, usize, usize)>,
    /// The fields for which some were made, or could not be, in this scope and in all before. So are those of a
    /// field that takes none, once all its rules about the request have said yes, or one of them no.
    made: HashSet<(usize, usize)>,
    before: HashSet<(usize, usize)>,
    /// The field for which some were just made: its kernel is called next.
    next: Option<(usize, usize)>,
}

/// How the rig sees that the effect of a field starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Starts {
    /// The field has no effect, or a pure one.
    Unseen,
    /// Once per frame.
    Frames,
    /// Row by row: a resolver is called for one object at a time.
    Rows,
}

/// What happened at one position.
#[derive(Default, Clone)]
struct Place {
    /// The objects that were reported there, in order.
    arrived: Vec<usize>,
    /// When the first of them arrived that are in no frame yet.
    waiting_since: Option<usize>,
    /// Its frames: where each starts among the objects, and how many it has.
    frames: Vec<(usize, usize)>,
    /// By field: the frames that its effect was started on.
    started: Vec<Vec<usize>>,
    /// By field: how many objects a resolver of one object at a time was called for.
    called: Vec<usize>,
    /// By field: the number of the task for the frame that it was called for last.
    tasks: Vec<usize>,
    /// How many rows were in frames before each of its frames.
    firsts: Vec<usize>,
    /// How many rows its frames have together.
    framed: usize,
    /// By field, if rules ask about its object: the objects that they let in, over all its frames.
    entered: HashMap<usize, Entered>,
    /// By field and frame: how many objects of the frame the rules of the field let in, once they were asked
    /// about all of them.
    passes: HashMap<(usize, usize), usize>,
}

/// The objects that the rules of a field let in, in order, and where those of each frame start among them.
#[derive(Default, Clone)]
struct Entered {
    rows: Vec<usize>,
    firsts: Vec<usize>,
}

impl Place {
    /// What the kernel of `field` is called for: where the objects of each frame start among all of them, and
    /// how many there are.
    fn frames_of(&self, field: usize) -> (&[usize], usize) {
        self.entered.get(&field).map_or((&self.firsts, self.framed), |entered| (&entered.firsts, entered.rows.len()))
    }

    /// The objects themselves.
    fn rows_of(&self, field: usize) -> &[usize] {
        self.entered.get(&field).map_or(&self.arrived, |entered| &entered.rows)
    }
}

pub struct Run {
    model: Arc<Model>,
    /// What each position works on for this request.
    pub work: Vec<Work>,
    drops: Drops,
    /// The failures that kept a value, if clones of them are given again.
    failures: Mutex<HashMap<Failing, Failure>>,
    reactor: Mutex<Reactor>,
    calls: Mutex<Calls>,
    faults: Mutex<Vec<Fault>>,
    /// Whether an event happens each time a batcher has nothing to release.
    pub meddles: bool,
    /// Whether events happen on other threads.
    threaded: bool,
    /// Whether each root field has a scope of its own.
    serial: bool,
    /// Whether the request goes around at all.
    patient: bool,
    /// The mistake that a kernel makes in this run, and whether it made it.
    pub blunder: Option<Blunder>,
    made: AtomicBool,
    /// Whether the first call of a loader or of a batch resolver has a wrong number of results.
    miscount: AtomicBool,
    /// Whether what kernels make is thrown away unseen.
    discards: AtomicBool,
    /// The positions where what arrives, and when, is not known here.
    opaque: Vec<bool>,
    starts: Vec<Vec<Starts>>,
    /// By position and field: the field whose recipe fails it, if one does, and whether it is an effect
    /// that fails so. The engine calls nobody for such a field, so `starts` says that nothing is seen of it.
    refusing: Vec<Vec<Option<usize>>>,
    unmade_effects: Vec<Vec<bool>>,
    /// What stops the request, when, and whether it was done from outside of its polls: between
    /// two of them, or by another thread. `stopped` is set when that call has returned.
    pub stop: Stop,
    halt: Option<Halt>,
    between: AtomicBool,
    elsewhere: AtomicBool,
    stopped: AtomicBool,
    /// What the observer was told of work. There is none for a request without an observer, of whose
    /// frames nobody hears either: most of what is checked here cannot be then.
    ledger: Option<Mutex<Ledger>>,
    /// What the plan is called.
    title: String,
    refusals: [u8; 8],
    /// See [`Manner::smuggles`].
    pub smuggles: bool,
}

/// How a request runs, besides what its rendering says.
#[derive(Clone, Copy, Debug, Default)]
pub struct Manner {
    /// Whether events happen on other threads.
    pub threaded: bool,
    /// Whether it is a serial operation.
    pub serial: bool,
    /// Whether it is patient. The rendering says so.
    pub patient: bool,
    pub blunder: Option<Blunder>,
    /// Whether a loader or a batch resolver returns a wrong number of results once.
    pub miscount: bool,
    pub budget: Budget,
    pub halt: Option<Halt>,
    /// How its observer takes what it is told.
    pub attention: Attention,
    /// Whether it has no observer.
    pub unwatched: bool,
    /// Whether notes are taken of what it does, for another run to be held against.
    pub traced: bool,
    /// What batchers and resolvers do when the points run out. The rendering says so.
    pub refusals: [u8; 8],
    /// Whether kernels that deliver a field whole as text do so where rules are to be asked about what is in it.
    pub smuggles: bool,
}

/// What a batcher does when it is told that what it holds will not be started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// It lets go of its rows, and leaves them as they are.
    Leaves,
    /// It answers them itself, with what it would have been told.
    Answers,
    /// It fails them, with an error of its own.
    Fails,
    /// It does nothing, and holds them still.
    Holds,
    /// It lets go of some of them, and holds the others.
    HoldsSome,
}

/// The context value that holds the request's variables.
pub struct Variables(pub crate::model::Variables);

/// The context value that says who sent the request.
pub struct Viewer(pub usize);

/// The context value under which kernels find their run.
pub struct Shared(pub Arc<Run>);

impl Run {
    pub fn new(model: &Arc<Model>, title: String, meddles: bool, opaque: Vec<bool>, starts: Vec<Vec<Starts>>, manner: Manner) -> Run {
        let cells = model.nodes * Model::MOST_FIELDS;
        let mut starts = starts;
        let refusing = model.all_refusing();
        let unmade_effects =
            starts.iter().zip(&refusing).map(|(starts, refusing)| starts.iter().zip(refusing).map(|(seen, refusing)| refusing.is_some() && *seen != Starts::Unseen).collect()).collect();
        for (seen, _) in starts.iter_mut().flatten().zip(refusing.iter().flatten()).filter(|(_, refusing)| refusing.is_some()) {
            *seen = Starts::Unseen;
        }
        let calls = Calls {
            ran: vec![0; cells],
            rows: vec![0; model.nodes],
            reported: vec![0; cells],
            places: vec![Place::default(); model.positions.len()],
            meter: Meter::new(manner.budget != Budget::UNLIMITED || manner.halt.is_some(), manner.budget),
            trace: manner.traced.then(Vec::new),
            shown: vec![0; model.positions.len()],
            ..Calls::default()
        };
        let run = Run {
            work: model.positions.iter().map(|position| position.work(|when| when.holds(model.conditions))).collect(),
            model: model.clone(),
            drops: Drops::default(),
            failures: Mutex::default(),
            reactor: Mutex::default(),
            calls: Mutex::new(calls),
            faults: Mutex::default(),
            meddles,
            threaded: manner.threaded,
            serial: manner.serial,
            patient: manner.patient,
            blunder: manner.blunder,
            made: AtomicBool::new(false),
            miscount: AtomicBool::new(manner.miscount),
            discards: AtomicBool::new(false),
            opaque,
            starts,
            refusing,
            unmade_effects,
            stop: Stop::new(),
            halt: manner.halt,
            between: AtomicBool::new(false),
            elsewhere: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            ledger: (!manner.unwatched).then(|| Mutex::new(Ledger::new(manner.attention))),
            title,
            refusals: manner.refusals,
            smuggles: manner.smuggles,
        };
        run.with_meter(|meter, _| meter.expects(&[Lent::new(model, &model.data.node)]));
        if model.barred(&model.data.node).is_none() {
            run.arrived(&model.data);
        }
        run
    }

    pub fn model(&self) -> &Arc<Model> {
        &self.model
    }

    pub fn fault(&self, class: Class, text: String) {
        // What is found out from frames is not so where nobody hears of any.
        if self.ledger.is_none() && class != Class::Unwatched {
            return;
        }
        // These compare the times of things that happen on different threads.
        if self.threaded && matches!(class, Class::Early | Class::IdlePoll) {
            return;
        }
        // What was refused never arrived, and what waited never starts.
        if matches!(class, Class::Frames | Class::Early | Class::Around | Class::Idle | Class::Loads) && self.is_over() {
            return;
        }
        if class == Class::Around && lock(&self.calls).unseen {
            return;
        }
        lock(&self.faults).push(Fault { class, text });
    }

    /// The first thing found wrong.
    pub fn first_fault(&self) -> Option<Fault> {
        lock(&self.faults).first().cloned()
    }

    /// The first thing found wrong with what the observer was told of work.
    pub fn first_work_fault(&self) -> Option<Fault> {
        lock(&self.faults).iter().find(|fault| fault.class == Class::Work).cloned()
    }

    pub fn token(&self) -> Token {
        self.token_with(false)
    }

    fn token_with(&self, kept: bool) -> Token {
        let mut fates = lock(&self.drops.0);
        fates.push(Fate { drops: 0, kept });
        Token { index: fates.len() - 1, drops: self.drops.clone() }
    }

    /// `obj` by value: the same object, whose drop is counted.
    pub fn copy(&self, obj: &Obj) -> Obj {
        Obj { node: obj.node.clone(), token: Some(self.token()) }
    }

    /// What a kernel fails with. It keeps a value if the model says so, and `point` is hit then.
    pub fn failure(&self, failing: &Failing, point: Point) -> Failure {
        let kind = self.model.kind(failing);
        if kind != ErrorKind::Failed {
            hit(if point == Point::KeptRaw { Point::RawKind } else { Point::FailureKind });
        }
        let Some(number) = self.model.keeps(failing) else { return Failure::from(failing.message.clone()).of_kind(kind) };
        hit(point);
        let new = || Failure::from(Kept { number, message: failing.message.clone(), token: self.token_with(true) }).of_kind(kind);
        if !self.model.repeats {
            return new();
        }
        let mut failures = lock(&self.failures);
        if failures.contains_key(failing) {
            hit(Point::KeptAgain);
        }
        failures.entry(failing.clone()).or_insert_with(new).clone()
    }

    /// Checks, when a request is over, that every token was dropped once, but for those of the
    /// values that the errors of `response` keep: they are there.
    pub fn check_drops(&self, response: Option<&Response>) -> Result<(), Fault> {
        lock(&self.failures).clear();
        let kept: Vec<&Kept> = response.iter().flat_map(|response| &response.errors).filter_map(|error| error.source()).collect();
        let held: HashSet<usize> = kept.iter().map(|kept| kept.token.index).collect();
        if held.len() < kept.len() {
            hit(Point::ErrorsShare);
        }
        let fates = lock(&self.drops.0);
        match fates.iter().enumerate().position(|(token, fate)| fate.drops != u8::from(!held.contains(&token))) {
            None => Ok(()),
            Some(token) => {
                let whose = if held.contains(&token) { ", and an error keeps it" } else { "" };
                Err(Fault { class: Class::Drops, text: format!("value {token} of {} was dropped {} times{whose}", fates.len(), fates[token].drops) })
            }
        }
    }

    /// The number of a new task.
    pub fn task(&self) -> usize {
        let mut calls = lock(&self.calls);
        calls.tasks += 1;
        calls.tasks
    }

    /// The future of a `wait` that has a task to itself.
    pub fn wait(&self, wait: Wait) -> Waiting<'_> {
        self.wait_with(self.task(), wait)
    }

    /// Like [`wait`](Self::wait), for a future that is one of several of `task`.
    pub fn wait_with(&self, task: usize, wait: Wait) -> Waiting<'_> {
        let id = {
            let mut calls = lock(&self.calls);
            calls.futures += 1;
            calls.futures
        };
        Waiting { run: self, wait, id, task, within: self.within(), at: 0, event: None, parts: None, polls: 0, token: Some(self.token()), own_waker: true, in_flight: false }
    }

    /// Like [`wait`](Self::wait), for a task that waits for several things in turn: a late call
    /// of a waker given to one of them would wake the next.
    pub fn wait_in_task(&self, wait: Wait) -> Waiting<'_> {
        let mut waiting = self.wait(wait);
        waiting.own_waker = false;
        waiting
    }

    // ---- For the runner ------------------------------------------------------------------

    /// Calls `f` with the meter and the root field that is being resolved.
    pub fn with_meter<T>(&self, f: impl FnOnce(&mut Meter, Option<usize>) -> T) -> T {
        let calls = &mut *lock(&self.calls);
        f(&mut calls.meter, calls.arguments.root)
    }

    /// Whether the request ended where it was, for something that is seen here.
    fn is_over(&self) -> bool {
        lock(&self.calls).meter.is_over()
    }

    /// Whether the request may have been cut short.
    pub fn may_be_cut(&self) -> bool {
        self.was_stopped() || self.elsewhere.load(Ordering::SeqCst) || self.with_meter(|meter, _| meter.is_stopped() || meter.is_closed() || meter.has_stored_too_much())
    }

    /// How many objects were taken.
    pub fn gathered(&self) -> usize {
        lock(&self.calls).meter.gathered
    }

    /// Whether the request is to be stopped before poll number `polls`.
    pub fn stops_before(&self, polls: usize) -> bool {
        !self.threaded && self.halt == Some(Halt::Poll(polls))
    }

    /// After how long another thread stops the request, if one does.
    pub fn stops_elsewhere(&self) -> Option<usize> {
        match self.halt {
            Some(Halt::Poll(polls)) if self.threaded => Some(polls),
            _ => None,
        }
    }

    /// Stops the request between two polls.
    pub fn stop_between(&self) {
        self.with_meter(|meter, root| meter.stops(root, false));
        self.between.store(true, Ordering::SeqCst);
        self.stop.now();
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// Stops the request from another thread.
    pub fn stop_elsewhere(&self) {
        self.elsewhere.store(true, Ordering::SeqCst);
        self.stop.now();
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// Whether the call that stopped the request has returned.
    pub fn was_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Whether another thread was to stop the request, whatever came of it.
    pub fn is_stopped_elsewhere(&self) -> bool {
        self.elsewhere.load(Ordering::SeqCst)
    }

    /// How many futures are in flight.
    pub fn in_flight(&self) -> usize {
        lock(&self.calls).in_flight
    }

    /// A kernel is called or a future is polled. Stops the request if it is time. `writing` says
    /// that the response is being written.
    fn steps(&self, writing: bool) {
        let halts = {
            let mut calls = lock(&self.calls);
            calls.steps += 1;
            self.halt == Some(Halt::Event(calls.steps - 1))
        };
        if halts {
            hit(if writing { Point::StopWriting } else { Point::StopInside });
            self.with_meter(|meter, root| meter.stops(root, writing));
            self.stop.now();
            self.stopped.store(true, Ordering::SeqCst);
        }
    }

    /// A future is polled. After an object was refused none is, not even where it is given to the
    /// engine. `by_task` says that a task written by hand polls it for the first time: such a task
    /// goes on until it returns, and the engine has no part in that.
    fn polls(&self, by_task: bool) {
        if !by_task {
            self.goes_on("a future was polled");
        }
        self.steps(false);
    }

    /// Something happens that does not once the request is over.
    pub fn goes_on(&self, what: &str) {
        let (closed, over) = self.with_meter(|meter, _| (meter.is_closed(), meter.is_over()));
        if over || self.between.load(Ordering::SeqCst) {
            self.fault(Class::AfterCut, format!("{what} after the request was over"));
        } else if closed {
            hit(Point::ClosedGoesOn);
        }
    }

    /// Work starts, which none does once the request has run out of points.
    pub fn starts_work(&self, what: impl FnOnce() -> String) {
        let (closed, over) = self.with_meter(|meter, _| (meter.is_closed(), meter.is_over()));
        if over || self.between.load(Ordering::SeqCst) {
            self.fault(Class::AfterCut, format!("{} after the request was over", what()));
        } else if closed {
            self.fault(Class::Closed, format!("{} after the request had run out of points", what()));
        }
    }

    /// How many events something waits for.
    pub fn waiting(&self) -> usize {
        lock(&self.reactor).waiting.len()
    }

    /// Whether something waits for an event, or an event is being brought about by another
    /// thread.
    pub fn has_events(&self) -> bool {
        let reactor = lock(&self.reactor);
        !reactor.waiting.is_empty() || reactor.firing > 0
    }

    /// Like [`bring_about`](Self::bring_about), between two polls of the request.
    pub fn bring_about_between(&self, places: &[usize], twice: bool) {
        lock(&self.calls).turns.between = true;
        self.bring_about(places, twice);
        lock(&self.calls).turns.between = false;
    }

    /// Calls the wakers of the futures that yielded in the last poll of the request, between two
    /// polls. They are polled in the next one, and this must not change anything.
    pub fn wake_yielded(&self) {
        let wakers: Vec<Waker> = lock(&self.calls).turns.yielded.iter().map(|(_, _, waker)| waker.clone()).collect();
        if !wakers.is_empty() {
            hit(Point::YieldAgain);
            lock(&self.calls).turns.absorbed = true;
        }
        wakers.into_iter().for_each(Waker::wake);
    }

    /// A future wakes itself while it is polled.
    fn yields(&self, future: usize, task: usize, waker: &Waker) {
        lock(&self.calls).turns.yielded.push((future, task, waker.clone()));
    }

    /// The future with number `future`, which was made in the piece of work `within`, is polled.
    fn polled_within(&self, future: usize, within: Option<usize>) {
        self.acts(|| Act::Polls(future));
        self.with_ledger(|ledger| ledger.polled(within));
    }

    /// The future with number `future` is polled.
    fn polled(&self, future: usize) {
        if lock(&self.calls).turns.yielded.iter().any(|(yielded, ..)| *yielded == future) {
            self.fault(Class::Yield, format!("future {future} yielded, and was polled again in the same poll of the request"));
        }
        self.resting(future);
    }

    /// A poll of the request begins.
    pub fn begins_poll(&self) {
        self.gets_past_the_frame();
        let mut calls = lock(&self.calls);
        // A request does not return between the frames of a lull.
        calls.lull = None;
        let turns = &mut calls.turns;
        turns.woken = std::mem::take(&mut turns.outside);
        turns.only_absorbed = std::mem::take(&mut turns.absorbed) && !turns.woken;
        let yielded = std::mem::take(&mut turns.yielded);
        let late = std::mem::replace(&mut turns.due, yielded.iter().map(|(future, ..)| *future).collect());
        if turns.around {
            hit(if turns.woken { Point::AroundWoken } else { Point::AroundQuiet });
        }
        drop(calls);
        if !late.is_empty() {
            self.fault(Class::Yield, format!("futures {late:?} yielded, and were not polled in the next poll of the request"));
        }
    }

    /// A poll of the request ended and left it pending. `woken` says whether it woke itself.
    pub fn pauses(&self, woken: bool) {
        self.goes_past_the_end();
        self.gets_past_the_frame();
        let calls = lock(&self.calls);
        if !calls.turns.yielded.is_empty() {
            drop(calls);
            if !woken {
                self.fault(Class::LostWake, "a future woke itself while it was polled, and the request was not woken".to_owned());
            }
            return;
        }
        drop(calls);
        // Every effect has started that has what it needs, or was refused the points.
        self.settles(usize::MAX);
        let mut calls = lock(&self.calls);
        let waits = calls.waits(&self.opaque);
        if !woken {
            // That something still waits tells that an effect was refused, of which nobody knew.
            if waits.is_some() && !calls.meter.is_closed() && self.may_be_closed(&calls) {
                self.closes(&mut calls, Point::PointsDeferred);
            }
            let waits = if calls.meter.is_closed() && calls.leaves_loads() { calls.waits(&self.opaque) } else { waits };
            let around = calls.turns.around;
            drop(calls);
            if let Some(what) = waits {
                self.fault(Class::Idle, format!("the request waits for an event, and {what}"));
            } else if around {
                self.fault(Class::Around, "the request went around, and there was nothing to start".to_owned());
            }
            return;
        }
        // What loaders file is not seen here. If it was not there, nothing will start.
        let quiet = Quiet { waits: waits.is_some() || self.opaque.contains(&true), ..calls.quiet(self.patient) };
        calls.turns.around = true;
        calls.turns.joined = false;
        calls.turns.count += 1;
        let count = calls.turns.count;
        drop(calls);
        hit(Point::WentAround);
        if count == 2 {
            hit(Point::AroundTwice);
        }
        if !reference::goes_around(quiet) {
            self.fault(Class::Around, format!("the request went around, and it was {quiet:?}"));
        }
    }

    /// Whether the request has gone around and not started anything since.
    pub fn goes_around(&self) -> bool {
        lock(&self.calls).turns.around
    }

    /// The request, or the scope of a root field, is over.
    pub fn ends_scope(&self) {
        self.ends_work();
        let turns = std::mem::take(&mut lock(&self.calls).turns);
        if turns.around && !self.threaded && !self.may_be_cut() {
            self.fault(Class::Around, "the request went around, and ended with nothing to start".to_owned());
        }
        if turns.count > 0 {
            hit(Point::AroundOver);
        }
    }

    /// Something that waited starts, of all that does: `what` is the first that is seen. The request came to
    /// start it no earlier than at the time `before`.
    pub fn starts_waiting(&self, what: &str, before: usize) {
        self.settles(before);
        if self.threaded {
            return;
        }
        let mut calls = lock(&self.calls);
        let quiet = calls.quiet(self.patient);
        // Whether it would go around if that were so.
        let would = |quiet| reference::goes_around(quiet);
        if std::mem::take(&mut calls.turns.only_absorbed) && would(Quiet { woken: true, ..quiet }) {
            hit(Point::YieldNoNews);
        }
        if !self.patient && would(Quiet { patient: true, ..quiet }) {
            hit(Point::NotPatient);
        }
        calls.turns.woken = false;
        let went = std::mem::take(&mut calls.turns.around);
        let joined = calls.turns.joined;
        drop(calls);
        if went {
            hit(if joined { Point::AroundJoined } else { Point::AroundAlone });
        }
        if reference::goes_around(quiet) {
            self.fault(Class::Around, format!("{what} before the request went around, and it was {quiet:?}"));
        }
    }

    /// Brings about events, named by their place among those that something waits for. Places
    /// that are not there are passed over: another thread may have been faster.
    pub fn bring_about(&self, places: &[usize], twice: bool) {
        /// What is left to do for an event outside the lock.
        enum Then {
            Wake(Waiter),
            Part(usize, (usize, usize), Arc<Parts>, usize),
        }
        let mut then = Vec::with_capacity(places.len());
        {
            let mut reactor = lock(&self.reactor);
            reactor.firing += 1;
            let mut taken: Vec<usize> = places.iter().copied().filter(|place| *place < reactor.waiting.len()).collect();
            let events: Vec<usize> = taken.iter().map(|place| reactor.waiting[*place]).collect();
            taken.sort_unstable();
            for place in taken.into_iter().rev() {
                reactor.waiting.remove(place);
            }
            for event in events {
                let Event::Waiting(waiter) = &mut reactor.events[event] else { unreachable!("only events that something waits for are in the list") };
                if let Some((parts, brought)) = &mut waiter.parts {
                    then.push(Then::Part(event, (waiter.future, waiter.task), parts.clone(), *brought));
                    *brought += 1;
                    continue;
                }
                let Event::Waiting(waiter) = std::mem::replace(&mut reactor.events[event], Event::Happened) else { unreachable!("matched above") };
                then.push(Then::Wake(waiter));
            }
        }
        // The lock is released: a waker may do anything.
        for then in then {
            let waker = match then {
                Then::Wake(waiter) => {
                    self.runnable(waiter.future, waiter.task);
                    waiter.waker
                }
                Then::Part(event, (future, task), parts, part) => {
                    self.runnable(future, task);
                    parts.happened[part].store(true, Ordering::Release);
                    // The future may have seen both parts already, and be gone.
                    let Event::Waiting(waiter) = &lock(&self.reactor).events[event] else { continue };
                    waiter.waker.clone()
                }
            };
            if twice {
                hit(Point::TwiceWoken);
                waker.wake_by_ref();
            }
            waker.wake();
        }
        lock(&self.reactor).firing -= 1;
    }

    /// Calls the wakers of futures that have ended. This counts as bringing about an event: a late
    /// wake-up may be the one that wakes the request, on behalf of another of the same task that
    /// found the task queued.
    pub fn wake_late(&self) {
        let late = {
            let mut reactor = lock(&self.reactor);
            reactor.firing += 1;
            std::mem::take(&mut reactor.late)
        };
        if !late.is_empty() {
            hit(Point::LateWake);
        }
        late.into_iter().for_each(Waker::wake);
        lock(&self.reactor).firing -= 1;
    }

    /// How many frames were opened at each position.
    pub fn frames(&self) -> Vec<usize> {
        lock(&self.calls).places.iter().map(|place| place.frames.len()).collect()
    }

    // ---- For kernels ---------------------------------------------------------------------

    /// The kernel of `field` runs for `obj`. One that is `stored` runs once per row. One that
    /// writes in place runs wherever the row is written.
    pub fn called(&self, field: usize, obj: &Obj, stored: bool) {
        let (id, position) = (obj.node.id, obj.node.position);
        if !stored {
            self.ends_work();
        }
        self.acts(|| Act::Calls(position, field, id));
        if self.starts[position][field] == Starts::Unseen {
            self.with_ledger(|ledger| ledger.is_outside(|| format!("field {field} of position {position} was computed")));
        }
        self.runs_kernel(position, field);
        if stored {
            self.goes_on("a kernel was called");
        } else if self.in_flight() > 0 {
            self.fault(Class::AfterCut, "the response is being written, and a future is still there".to_owned());
        }
        self.steps(!stored);
        let (ran, rows) = {
            let mut calls = lock(&self.calls);
            let ran = &mut calls.ran[id * Model::MOST_FIELDS + field];
            *ran = ran.saturating_add(1);
            (u32::from(*ran), calls.rows[id])
        };
        if rows == 0 {
            self.fault(Class::CalledUnasked, format!("field {field} of position {position} ran for object #{id}, which nothing reported"));
        }
        if ran > rows && (stored || !self.model.shares) {
            self.fault(Class::CalledTwice, format!("field {field} of position {position} ran {ran} times for object #{id}, which is {rows} rows"));
        }
        self.is_let_in(position, field, obj);
    }

    /// Something happens to `field` of `position`. If it is another root field of a serial operation
    /// than the last one, its scope has begun.
    fn enters_scope(&self, position: usize, field: usize) {
        if !self.serial || position != self.model.root {
            return;
        }
        let late = {
            let calls = &mut *lock(&self.calls);
            let arguments = &mut calls.arguments;
            let another = arguments.root != Some(field);
            // Where nobody hears of frames, this is what tells that the scope before is over.
            let forgets = self.ledger.is_none() && another && arguments.root.is_some();
            arguments.unseen = false;
            if arguments.root.replace(field).is_some_and(|root| root != field) {
                let before = arguments.before.union(&arguments.made).copied().collect();
                *arguments = Arguments { scope: arguments.scope + 1, root: Some(field), before, ..Arguments::default() };
            }
            if forgets {
                calls.forget(&self.model);
            }
            calls.meter.enters(field);
            another && (calls.meter.is_stopped() || calls.meter.is_closed())
        };
        if late {
            self.fault(Class::AfterCut, format!("root field {field} was run after the request was cut short"));
        }
    }

    /// The effect of `field` of `position` starts. Where nobody hears of frames, this is the first that is
    /// seen of a root field of a serial operation.
    fn enters_unwatched(&self, position: usize, field: usize) {
        if self.ledger.is_none() {
            self.enters_scope(position, field);
        }
    }

    /// The number of the scope that runs.
    pub fn scope(&self) -> usize {
        lock(&self.calls).arguments.scope
    }

    /// The fields for which arguments were made, or could not be, in the scope that runs.
    pub fn made_arguments(&self) -> HashSet<(usize, usize)> {
        lock(&self.calls).arguments.made.clone()
    }

    /// Whether the arguments of a field are made before a kernel is called: not if it is provided by an
    /// effect and the request does not want it.
    fn is_prepared(&self, position: usize, field: usize) -> bool {
        self.model.positions[position].fields[field].links.provided_by.is_none() || self.work[position].runs[field]
    }

    /// A kernel does something for `field` of `position`. The arguments are there of all fields that it
    /// answers: they were made before it was called.
    fn runs_kernel(&self, position: usize, field: usize) {
        let planned = &self.model.positions[position];
        let leader = planned.leader(field);
        self.follows(Some((position, leader)));
        self.enters_scope(position, field);
        if self.refusing[position][field].is_some() {
            return self.fault(Class::Arguments, format!("the arguments of field {field} of position {position} could not be made, and a kernel ran for it"));
        }
        let lacks = {
            let made = &lock(&self.calls).arguments.made;
            let takes = |other: &usize| planned.leader(*other) == leader && self.is_prepared(position, *other) && planned.fields[*other].is_prepared();
            (0..planned.fields.len()).filter(takes).find(|other| !made.contains(&(position, *other)))
        };
        if let Some(other) = lacks {
            self.fault(Class::Arguments, format!("the arguments of field {other} of position {position} were not made when the kernel of field {leader} was called"));
        }
    }

    /// Something happens to the field `at` or to one that its effect provides, or its scope ends. If
    /// arguments were made last, they were for the same effect.
    fn follows(&self, at: Option<(usize, usize)>) {
        let (made, bound, passed) = {
            let calls = &mut *lock(&self.calls);
            let passed = self.passes_over(calls, at);
            (calls.arguments.next.take(), calls.meter.bound, passed)
        };
        if let Err(text) = passed {
            self.fault(Class::Starts, text);
        }
        let Some((position, field)) = made.filter(|made| Some(*made) != at) else { return };
        // The points for its effect may have been refused after that.
        if self.model.positions[position].fields[field].cost == 0 || bound == u64::MAX {
            self.fault(Class::Arguments, format!("arguments were made for field {field} of position {position}, and its kernel was not called then"));
        }
    }

    /// A kernel asks for the arguments of `field` of `position`.
    pub fn asks_for_arguments(&self, position: usize, field: usize) {
        self.runs_kernel(position, field);
        if !lock(&self.calls).arguments.asked.insert((position, field)) {
            hit(Point::ArgumentAgain);
        }
    }

    /// The arguments of `field` of `position` are made: once in a scope, when the field is first
    /// resolved there, just before the kernel is called that answers it. Those of a provided field that
    /// the request does not want are made when the effect asks for them. `stored` says that the results
    /// of the field are, and `fails` that no arguments can be made. Returns the number of the scope.
    pub fn makes_arguments(&self, position: usize, field: usize, stored: bool, fails: bool) -> usize {
        hit(Point::ArgumentMade);
        let planned = &self.model.positions[position].fields[field];
        if planned.links.provided_by.is_some() {
            hit(Point::ArgumentProvided);
        }
        let asked = |number| lock(&self.calls).arguments.rules.contains(&(position, field, number));
        if !(0..planned.rules_about(About::Request).count()).all(asked) {
            self.fault(Class::Rules, format!("the arguments of field {field} of position {position} were made before its rules were asked"));
        }
        self.prepares(position, field, stored, fails)
    }

    /// All is asked and made that the kernel of `field` of `position` waits for on behalf of that field, or it
    /// `fails`: its arguments were made or could not be, or there are none and its rules about the request were
    /// asked. What is said of arguments holds for the one as for the other.
    fn prepares(&self, position: usize, field: usize, stored: bool, fails: bool) -> usize {
        let (at, fields) = ((position, field), &self.model.positions[position]);
        let leader = fields.leader(field);
        self.follows(Some((position, leader)));
        self.enters_scope(position, field);
        let prepared = self.is_prepared(position, field);
        if prepared && stored {
            // They are made for a field when the engine gets to it.
            let is_effect = self.is_effect(position, leader);
            if is_effect && fields.fields[leader].links.needs.is_empty() {
                self.gets_to(position, leader);
            }
            if is_effect {
                self.starts_work(|| format!("the arguments of field {field} of position {position} were made"));
            } else {
                self.goes_on("arguments were made");
            }
        }
        let wrong = {
            let calls = &mut *lock(&self.calls);
            let arguments = &mut calls.arguments;
            if arguments.before.contains(&at) {
                hit(Point::ArgumentAnew);
            }
            arguments.next = (prepared && !fails).then_some((position, leader));
            if prepared && fails {
                if self.serial && position == self.model.root {
                    hit(Point::RefusedSerial);
                    calls.meter.is_unmade(Some(field), self.model.data.node.id, field, Unmade::Reached);
                } else if fields.fields[leader].links.needs.is_empty() && !self.opaque[position] {
                    // It is resolved on the first frame of its position.
                    let rows = calls.places[position].frames.first().map_or(&[][..], |(from, len)| &calls.places[position].arrived[*from..][..*len]);
                    for (row, other) in rows.iter().flat_map(|row| (0..fields.fields.len()).map(move |other| (*row, other))) {
                        if fields.leader(other) == leader {
                            calls.meter.is_unmade(arguments.root, row, other, Unmade::Reached);
                        }
                    }
                }
            }
            let failed = self.refusing[position][field].is_some_and(|refusing| arguments.made.contains(&(position, refusing)));
            if !arguments.made.insert(at) {
                Some("made twice in one scope")
            } else if !self.work[position].starts[leader] {
                Some("made, and the field does not run")
            } else if failed {
                Some("made, and those of another field of its effect could not be")
            } else if !prepared && !arguments.asked.contains(&at) {
                Some("made, and no kernel asked for them")
            } else if !self.model.catalog.iter().any(|node| node.position == position && calls.rows[node.id] > 0) {
                Some("made, and there is no object to resolve the field for")
            } else {
                None
            }
        };
        if let Some(what) = wrong {
            self.fault(Class::Arguments, format!("the arguments of field {field} of position {position} were {what}"));
        }
        self.scope()
    }

    /// The future with number `future`, of the task with number `task`, was woken.
    fn runnable(&self, future: usize, task: usize) {
        let mut calls = lock(&self.calls);
        calls.clock += 1;
        let now = calls.clock;
        if calls.turns.between && calls.runnable.iter().all(|(woken, _)| *woken != future) {
            if calls.turns.yielded.iter().any(|(_, yielded, _)| *yielded == task) {
                hit(Point::YieldCompany);
                calls.turns.absorbed = true;
            } else {
                calls.turns.outside = true;
            }
        }
        calls.runnable.push((future, now));
    }

    /// The future with number `future` is polled, or is gone.
    fn resting(&self, future: usize) {
        let mut calls = lock(&self.calls);
        calls.runnable.retain(|(woken, _)| *woken != future);
        calls.turns.due.retain(|due| *due != future);
        let at = calls.turns.yielded.iter().position(|(yielded, ..)| *yielded == future);
        let _waker = at.map(|at| calls.turns.yielded.remove(at));
        // The waker is dropped after the lock is released.
        drop(calls);
    }

    /// `obj` is reported: it is part of the next frame at its position, if one is opened there.
    pub fn arrived(&self, obj: &Obj) {
        if self.discards.load(Ordering::SeqCst) {
            return;
        }
        let mut calls = lock(&self.calls);
        calls.clock += 1;
        let now = calls.clock;
        calls.rows[obj.node.id] += 1;
        // An object of a type that its field was not planned for arrives nowhere.
        if let Some(place) = calls.places.get_mut(obj.node.position) {
            place.arrived.push(obj.node.id);
            place.waiting_since.get_or_insert(now);
            calls.turns.joined = true;
        }
    }

    /// The row that `obj` was filed as, if it was.
    pub fn filed(&self, obj: &Obj) -> Option<RowId> {
        lock(&self.calls).filed.get(&obj.node.id).copied()
    }

    /// Some row that was filed in this scope, if there is one.
    pub fn any_filed(&self) -> Option<RowId> {
        lock(&self.calls).filed.iter().min_by_key(|(id, _)| **id).map(|(_, row)| *row)
    }

    /// `obj` was filed as `row`, for whoever refers to it.
    pub fn file(&self, obj: &Obj, row: RowId) {
        lock(&self.calls).filed.insert(obj.node.id, row);
    }

    /// `field` of `obj` was delivered as text, with everything below it.
    pub fn delivered(&self, field: usize, obj: &Obj) {
        lock(&self.calls).delivered.insert((obj.node.id, field));
    }

    pub fn is_delivered(&self, field: usize, id: usize) -> bool {
        lock(&self.calls).delivered.contains(&(id, field))
    }

    /// Whether a kernel makes the mistake `blunder` now: once in a run.
    pub fn makes(&self, blunder: Blunder) -> bool {
        self.blunder == Some(blunder) && !self.made.swap(true, Ordering::SeqCst)
    }

    /// Whether the mistake of this run was made.
    pub fn made(&self) -> bool {
        self.made.load(Ordering::SeqCst)
    }

    /// An effect reported `field` of `obj`.
    pub fn reported(&self, field: usize, obj: &Obj) {
        lock(&self.calls).reports(&self.model, &self.refusing, obj.node.position, obj.node.id, field);
    }

    /// A batcher is asked for a row. Returns the time.
    pub fn queued(&self) -> usize {
        let mut calls = lock(&self.calls);
        calls.queued += 1;
        calls.turns.joined = true;
        calls.clock += 1;
        calls.clock
    }

    /// A batcher releases `rows` that it was asked for.
    pub fn unqueued(&self, rows: usize) {
        self.acts(|| Act::Releases(rows));
        lock(&self.calls).queued -= rows;
    }

    /// A batcher holds on to `rows` that it was about to release.
    pub fn queued_again(&self, rows: usize) {
        lock(&self.calls).queued += rows;
    }

    /// The number `id` stands for, by value.
    pub fn copy_of(&self, id: usize) -> Obj {
        Obj { node: self.model.catalog[id].clone(), token: Some(self.token()) }
    }

    /// A resolver of one object at a time is called for `obj`: for all of a frame, in order,
    /// before anything else happens. Returns the number of the task that the futures of the frame
    /// share.
    pub fn started_row(&self, position: usize, field: usize, obj: &Obj) -> usize {
        self.enters_unwatched(position, field);
        let mut calls = lock(&self.calls);
        let Calls { places, tasks, .. } = &mut *calls;
        let place = &mut places[position];
        if place.called.is_empty() {
            place.called = vec![0; self.model.positions[position].fields.len()];
            place.tasks = place.called.clone();
        }
        let (firsts, all) = place.frames_of(field);
        let frame = firsts.iter().position(|first| *first == place.called[field]);
        let rows = frame.map(|frame| firsts.get(frame + 1).copied().unwrap_or(all) - firsts[frame]);
        if rows.is_some() {
            *tasks += 1;
            place.tasks[field] = *tasks;
        }
        let task = place.tasks[field];
        place.called[field] += 1;
        let expected = place.rows_of(field).get(place.called[field] - 1).copied();
        // What its rules let in is known wherever it is from.
        let opaque = self.opaque[position] && !place.entered.contains_key(&field);
        if let Some(pass) = calls.pass.as_mut().filter(|pass| (pass.position, pass.field) == (position, field)) {
            (pass.due, pass.started) = (false, true);
        }
        drop(calls);
        // The engine charges for the frame before the first of its rows is resolved.
        if let Some(rows) = rows {
            self.starts_effect(position, field);
            self.with_ledger(|ledger| ledger.starts(WorkKind::Effect, &self.model.called(position, field), rows));
            self.paid(self.model.positions[position].fields[field].cost, rows, || format!("field {field} of position {position} started"));
        }
        if !opaque && expected != Some(obj.node.id) {
            self.fault(Class::Frames, format!("field {field} of position {position} was resolved for object #{}, and it was the turn of {expected:?}", obj.node.id));
        }
        task
    }

    /// `obj` asks a loader for `key`, for its field `field`. A load as data makes the loaded
    /// object a row, once for every row that asks or, if the loader is shared, once.
    pub fn asks(&self, desk: Desk, key: &Key, field: usize, obj: &Obj, as_data: bool) {
        let shared = desk.shared;
        let mut calls = lock(&self.calls);
        let calls = &mut *calls;
        calls.clock += 1;
        let position = obj.node.position;
        let children = &self.model.positions[position].fields[field].children;
        let arrives = match (key, &children[..]) {
            (Key::Object(id), [child]) => vec![self.model.found(*id, *child).unwrap_or(*id)],
            // The object says itself which of the positions is its own.
            (Key::Object(id), _) => vec![*id],
            (Key::Objects(ids), _) => ids.clone(),
            _ => vec![],
        };
        // The resolver was called for the row just now.
        let place = &calls.places[position];
        let frame = if as_data { place.frames_of(field).0.iter().rposition(|first| *first < place.called[field]).unwrap_or(0) } else { 0 };
        let asks = &mut calls.asks[desk.index()];
        let client = if as_data && shared { asks.client(&self.model, (position, field)) } else { 0 };
        let ask = Ask { key: key.clone(), arrives: arrives.clone(), client, object: obj.node.id, field, at: calls.clock, frame: (position, frame), awaited: !as_data };
        if as_data && shared {
            asks.pending.push(ask.clone());
        }
        if as_data && (!shared || asks.filed.insert((client, key.clone()))) {
            arrives.into_iter().filter(|id| self.model.barred(&self.model.catalog[*id]).is_none()).for_each(|id| calls.rows[id] += 1);
        }
        if shared && asks.sent.contains(key) {
            hit(Point::LoaderKnown);
            if let Some(message) = asks.failed.get(key) {
                calls.overrides.insert((obj.node.id, field), message.clone());
            }
            // The call may not have returned. If it fails, this row fails with it.
            asks.open.push(Ask { at: 0, ..ask });
            return;
        }
        asks.open.push(ask);
        calls.turns.joined = true;
    }

    /// A resolver has returned a load as data for its field `field` of `obj`. The loader takes in the
    /// keys of a frame when the resolver was called for all of it. Those that are answered already
    /// are reported then, in order.
    pub fn asked(&self, desk: Desk, field: usize, obj: &Obj) {
        let calls = &mut *lock(&self.calls);
        let place = &calls.places[obj.node.position];
        let (called, (firsts, all)) = (place.called[field], place.frames_of(field));
        if called != all && !firsts.contains(&called) {
            return;
        }
        let state = &mut calls.asks[desk.index()];
        let known: Vec<Ask> = state.pending.extract_if(.., |ask| state.answered.contains(&ask.key)).collect();
        calls.answer(&self.model, desk, &known);
    }

    /// A loader is called with `keys`. Returns who asked for them.
    pub fn loads(&self, desk: Desk, cost: u32, keys: &[Key]) -> Vec<Ask> {
        let shared = desk.shared;
        self.acts(|| Act::Loads(desk, keys.to_vec()));
        hit(Point::WorkLoad);
        self.with_ledger(|ledger| ledger.starts(WorkKind::Batch, typed::loader_name(desk, cost), keys.len()));
        let waited = lock(&self.calls).asks[desk.index()].open.iter().map(|ask| ask.at).max().unwrap_or(0);
        self.starts_waiting("a loader was called", waited);
        self.starts_work(|| "a loader was called".to_owned());
        self.paid(cost, keys.len(), || "a loader was called".to_owned());
        let mut calls = lock(&self.calls);
        let asks = &mut calls.asks[desk.index()];
        let known: Vec<Ask> = asks.open.extract_if(.., |ask| ask.at == 0).collect();
        let open = std::mem::take(&mut asks.open);
        asks.open = known;
        let mut wanted: Vec<&Key> = Vec::new();
        for ask in &open {
            if !(shared && wanted.contains(&&ask.key)) {
                wanted.push(&ask.key);
            }
        }
        let again = shared && keys.iter().any(|key| asks.sent.contains(key));
        let text = (wanted != keys.iter().collect::<Vec<_>>() || again).then(|| format!("a loader was called with {keys:?}, and {wanted:?} was asked for since its last call"));
        if shared {
            asks.sent.extend(keys.iter().cloned());
        }
        let last = open.iter().map(|ask| ask.at).max();
        if open.iter().any(|ask| ask.field != open[0].field) {
            hit(Point::LoaderJoined);
        }
        drop(calls);
        if let Some(text) = text {
            self.fault(Class::Loads, text);
        }
        if let Some(last) = last {
            self.released(last);
        }
        open
    }

    /// The call that `asks` waited for returns what it was asked for. Loads as data report what was
    /// found now, in the order in which they were asked for.
    pub fn answers(&self, desk: Desk, keys: &[Key], asks: &[Ask]) {
        let calls = &mut *lock(&self.calls);
        let answered: Vec<Ask> = if desk.shared {
            let state = &mut calls.asks[desk.index()];
            state.answered.extend(keys.iter().cloned());
            state.pending.extract_if(.., |ask| keys.contains(&ask.key)).collect()
        } else {
            asks.iter().filter(|ask| !ask.awaited).cloned().collect()
        };
        calls.answer(&self.model, desk, &answered);
    }

    /// Whether a call returns a wrong number of results now: once, in a run that is there for it.
    pub fn miscounts(&self) -> bool {
        self.miscount.swap(false, Ordering::SeqCst)
    }

    /// Runs `make`, whose objects never get to the engine.
    pub fn discarding<T>(&self, make: impl FnOnce() -> T) -> T {
        self.discards.store(true, Ordering::SeqCst);
        let made = make();
        self.discards.store(false, Ordering::SeqCst);
        made
    }

    /// The call of a batch resolver for `field` of `objects` failed as a whole.
    pub fn fail_batch(&self, field: usize, objects: &[&Obj], message: &str) {
        let failed = objects.iter().map(|obj| ((obj.node.id, field), message.to_owned()));
        lock(&self.calls).overrides.extend(failed);
    }

    /// The call that `asks` waited for failed as a whole.
    pub fn fail_load(&self, desk: Desk, asks: Vec<Ask>, message: String) {
        let mut calls = lock(&self.calls);
        let calls = &mut *calls;
        let mut failed = asks;
        if desk.shared {
            let keys: HashSet<Key> = failed.iter().map(|ask| ask.key.clone()).collect();
            let late = calls.asks[desk.index()].open.iter().filter(|ask| ask.at == 0 && keys.contains(&ask.key)).cloned();
            failed.extend(late.collect::<Vec<_>>());
            calls.asks[desk.index()].failed.extend(keys.into_iter().map(|key| (key, message.clone())));
        }
        for ask in failed {
            calls.overrides.insert((ask.object, ask.field), message.clone());
        }
    }

    /// What failures of whole calls made of fields.
    pub fn overrides(&self) -> HashMap<(usize, usize), String> {
        lock(&self.calls).overrides.clone()
    }

    /// The effect of `field` at `position` starts with the objects `rows`.
    pub fn started(&self, position: usize, field: usize, rows: &[usize]) {
        self.enters_unwatched(position, field);
        self.acts(|| Act::Starts(position, field, rows.to_vec()));
        self.starts_effect(position, field);
        self.with_ledger(|ledger| ledger.starts(WorkKind::Effect, &self.model.called(position, field), rows.len()));
        self.paid(self.model.positions[position].fields[field].cost, rows.len(), || format!("field {field} of position {position} started"));
        self.has_what_it_needs(position, field, rows);
        if self.is_ruled(position, field) {
            return self.started_on(position, field, rows);
        }
        let needs = &self.model.positions[position].fields[field].links.needs;
        let mut calls = lock(&self.calls);
        let place = &mut calls.places[position];
        if place.started.is_empty() {
            place.started = vec![Vec::new(); self.model.positions[position].fields.len()];
        }
        let started = &mut place.started[field];
        let fresh = |frame: &usize| !started.contains(frame) && place.arrived[place.frames[*frame].0..][..place.frames[*frame].1] == *rows;
        // An effect that needs nothing starts as soon as its frame is opened.
        let found = if self.opaque[position] {
            // Which objects a frame has is seen here first, and only how many is known before.
            let size = |frame: usize| place.firsts.get(frame + 1).unwrap_or(&place.framed) - place.firsts[frame];
            (0..place.firsts.len()).find(|frame| !started.contains(frame) && size(*frame) == rows.len())
        } else if needs.is_empty() {
            Some(started.len()).filter(|next| *next < place.frames.len() && fresh(next))
        } else {
            (0..place.frames.len()).find(fresh)
        };
        if let Some(frame) = found {
            started.push(frame);
        }
        let text =
            found.is_none().then(|| format!("field {field} of position {position} started with objects {rows:?}. {:?} arrived there, in the frames {:?}", place.arrived, place.frames));
        drop(calls);
        if let Some(text) = text {
            self.fault(Class::Frames, text);
        }
    }

    /// The engine has got to work on `field` of `position` for the objects `rows`: what an effect needs was
    /// reported for each of them.
    fn has_what_it_needs(&self, position: usize, field: usize, rows: &[usize]) {
        let needs = &self.model.positions[position].fields[field].links.needs;
        let calls = lock(&self.calls);
        // Nobody sees the engine fail a field for want of arguments, but only that they could not be made.
        let (unmade, seen): (Vec<usize>, Vec<usize>) = needs.iter().copied().partition(|need| self.refusing[position][*need].is_some());
        let unmade = unmade.into_iter().find(|need| self.refusing[position][*need].is_some_and(|refusing| !calls.arguments.made.contains(&(position, refusing))));
        let missing: Vec<(usize, usize)> =
            rows.iter().flat_map(|row| seen.iter().map(|need| (*row, *need))).filter(|(row, field)| calls.reported[row * Model::MOST_FIELDS + field] == 0).collect();
        // What will still be reported is waited for.
        let early = missing.iter().find(|(row, field)| !reference::is_unreported(&self.model, &self.model.catalog[*row], *field)).copied();
        let busy = !calls.runnable.is_empty() || calls.places.iter().any(|place| place.waiting_since.is_some());
        drop(calls);
        if let Some(needed) = unmade {
            self.fault(Class::Needs, format!("field {field} of position {position} started before field {needed}, which it needs, had failed for want of arguments"));
        }
        if let Some((row, needed)) = early {
            self.fault(Class::Needs, format!("field {field} of position {position} started before field {needed} of object #{row}, which it needs, was reported"));
        } else if !missing.is_empty() {
            hit(Point::StartedAnyway);
            if busy || self.waiting() > 0 {
                self.fault(Class::Early, format!("field {field} of position {position} started without all that it needs, and something else could run or was waited for"));
            }
        }
    }
}

impl Asks {
    /// The number of the client that `field`, a position and a field, is.
    fn client(&mut self, model: &Model, field: (usize, usize)) -> usize {
        self.clients.iter().position(|client| model.is_alike(*client, field)).unwrap_or_else(|| {
            self.clients.push(field);
            self.clients.len() - 1
        })
    }

    /// The keys that were asked for since the last call: each once, if the loader is `shared`.
    fn wanted(&self, shared: bool) -> Vec<&Key> {
        let mut keys: Vec<&Key> = Vec::new();
        for ask in self.open.iter().filter(|ask| ask.at > 0) {
            if !shared || !keys.contains(&&ask.key) {
                keys.push(&ask.key);
            }
        }
        keys
    }

    /// The object of `key` became a row for `client`, where it was none, for a field of `frame`.
    fn lands(&mut self, key: usize, client: usize, frame: (usize, usize)) {
        for (&(_, other), before) in self.landed.range((key, 0)..=(key, usize::MAX)) {
            hit(if client == 0 {
                Point::LoaderOtherFirst
            } else if other == 0 {
                Point::LoaderFirstOther
            } else {
                Point::LoaderOthers
            });
            hit(if *before == frame { Point::LoaderOneFrame } else { Point::LoaderTwoFrames });
        }
        self.landed.insert((key, client), frame);
    }
}

impl Calls {
    /// `field` of the object with number `id` was reported. With that an effect may have all that it
    /// needs, and if its arguments cannot be made the engine fails its fields next.
    fn reports(&mut self, model: &Model, refusing: &[Vec<Option<usize>>], position: usize, id: usize, field: usize) {
        self.clock += 1;
        self.reported[id * Model::MOST_FIELDS + field] = self.clock;
        let planned = &model.positions[position];
        for effect in (0..planned.fields.len()).filter(|effect| refusing[position][*effect].is_some() && planned.leader(*effect) == *effect) {
            let there = |field: usize| self.reported[id * Model::MOST_FIELDS + field] > 0;
            let needs = &planned.fields[effect].links.needs;
            if needs.contains(&field) && !there(effect) && needs.iter().all(|need| there(*need)) {
                self.fails(model, refusing, position, id, effect);
            }
        }
    }

    /// The engine fails the fields of `effect` for the object with number `id`, for want of arguments.
    fn fails(&mut self, model: &Model, refusing: &[Vec<Option<usize>>], position: usize, id: usize, effect: usize) {
        let planned = &model.positions[position];
        for field in (0..planned.fields.len()).filter(|field| planned.leader(*field) == effect) {
            self.reports(model, refusing, position, id, field);
        }
    }

    /// What was asked for in `asks` is there, and is reported.
    fn answer(&mut self, model: &Model, desk: Desk, asks: &[Ask]) {
        for ask in asks {
            let position = model.catalog[ask.object].position;
            let children = &model.positions[position].fields[ask.field].children;
            let result = (ask.client, ask.key.clone());
            let planned: Vec<Lent> = ask.arrives.iter().map(|id| &model.catalog[*id]).filter(|node| children.contains(&node.position)).map(|node| Lent::new(model, node)).collect();
            if ask.arrives.iter().any(|id| model.barred(&model.catalog[*id]).is_some()) {
                hit(Point::RuleLoaded);
            }
            let known = desk.shared && self.asks[desk.index()].made.contains(&result);
            // What another row was given already is no object more, and takes no room.
            let (shape, fresh) = match (&ask.key, &planned[..]) {
                (Key::Failed(_), _) => (Shape::Plain, vec![]),
                _ if known => (Shape::Plain, vec![]),
                _ if desk.many => (Shape::List, planned),
                (_, []) => (Shape::Plain, vec![]),
                _ => (Shape::One, planned),
            };
            if known {
                let asks = &self.asks[desk.index()];
                hit(match asks.clients[ask.client] == (position, ask.field) {
                    _ if !desk.many => Point::LoaderSharedOne,
                    true => Point::LoaderSharedList,
                    false => Point::LoaderSharedAlike,
                });
            }
            let over = self.meter.is_over();
            self.meter.hands(self.arguments.root, (ask.object, ask.field), shape, &fresh, || 0);
            if desk.shared && shape != Shape::Plain && !self.meter.is_over() {
                let asks = &mut self.asks[desk.index()];
                match ask.key {
                    Key::Object(key) => asks.lands(key, ask.client, ask.frame),
                    _ if asks.made.iter().any(|(client, key)| *client != ask.client && *key == ask.key) => hit(Point::LoaderListTwice),
                    _ => {}
                }
                asks.made.insert(result);
            }
            if self.meter.is_over() && !over {
                hit(Point::ObjectsLoaded);
            }
        }
    }

    /// Forgets what the scope of one root field had: nothing of it is there for the next.
    fn forget(&mut self, model: &Model) {
        let root = model.data.node.id;
        self.writing = false;
        self.lull = None;
        for id in (0..model.nodes).filter(|id| *id != root) {
            self.rows[id] = 0;
            self.ran[id * Model::MOST_FIELDS..][..Model::MOST_FIELDS].fill(0);
        }
        self.reported.fill(0);
        self.filed.clear();
        self.delivered.clear();
        self.asks = Default::default();
        self.places.fill(Place::default());
        (self.asking, self.pass, self.open) = (None, None, None);
        self.let_in.clear();
        self.shown.fill(0);
        self.meter.expected.clear();
        let place = &mut self.places[model.root];
        place.arrived.push(root);
        place.waiting_since = Some(0);
    }

    /// The request has run out of points, and nothing of it can run. So every loader was told that it will not
    /// be called, and what awaits no answer heard nothing. Returns whether there was any.
    fn leaves_loads(&mut self) -> bool {
        let mut any = false;
        for asks in &mut self.asks {
            for ask in asks.open.extract_if(.., |ask| ask.at > 0 && !ask.awaited) {
                hit(Point::LoadRefused);
                self.excused.insert((ask.object, ask.field));
                asks.refused.insert(ask.key);
                any = true;
            }
        }
        any
    }

    /// A frame is opened at a position whose objects have waited since `waited`, if that is known. Returns the
    /// lull in which it is.
    fn comes_to_a_frame(&mut self, waited: Option<usize>) -> Lull {
        let now = self.clock;
        let lull = match (self.lull, waited) {
            // All objects that waited when a lull began have their frames in it, and these began to wait after
            // that. So this is the first frame of another lull, and nothing has happened in that yet.
            (Some(lull), Some(waited)) if waited > lull.last || lull.exact && waited > lull.since => Lull { since: now, exact: true, last: now },
            // These waited then, and it is the same lull, or nobody knows. Whichever it is, it began after the
            // objects did to wait.
            (Some(lull), _) => Lull { since: lull.since.max(waited.unwrap_or(0)), exact: lull.exact && waited.is_some(), last: now },
            (None, _) => Lull { since: now, exact: true, last: now },
        };
        *self.lull.insert(lull)
    }

    /// Every object that was taken is a row of some frame when a request ends by itself, and there is no other
    /// row: what several objects have together is taken once. It is not known what is taken of a call that
    /// failed as a whole.
    fn lost_rows(&self) -> Option<String> {
        let (framed, gathered) = (self.meter.framed, self.meter.gathered);
        (framed != gathered && self.overrides.is_empty()).then(|| format!("the frames of the request have {framed} objects, and {gathered} were taken"))
    }

    /// What waits to start, if something does. Rows that arrive at `opaque` positions are not known.
    fn waits(&self, opaque: &[bool]) -> Option<String> {
        let place = self.places.iter().zip(opaque).position(|(place, opaque)| place.waiting_since.is_some() && !opaque);
        let asked = || self.asks.iter().flat_map(|asks| &asks.open).any(|ask| ask.at > 0);
        place
            .map(|position| format!("objects wait for a frame at position {position}"))
            .or_else(|| (self.queued > 0).then(|| "a batcher holds rows".to_owned()))
            .or_else(|| asked().then(|| "a loader was asked for keys".to_owned()))
    }

    /// The request, of which nothing can run and something waits to start.
    fn quiet(&self, patient: bool) -> Quiet {
        let awaited = || self.asks.iter().flat_map(|asks| &asks.open).any(|ask| ask.at > 0 && ask.awaited);
        Quiet { patient, woken: self.turns.woken, around: self.turns.around, in_flight: self.in_flight > 0 || awaited(), waits: true }
    }

    /// Something that the engine should have done before it starts what has waited since
    /// `since`. Things that wait are started together, so one of them may have brought about
    /// something else that can run; but not something that was there before the last of them
    /// began to wait.
    fn overtaken(&self, model: &Model, work: &[Work], opaque: &[bool], refusing: &[Vec<Option<usize>>], since: usize) -> Option<String> {
        if let Some((future, _)) = self.runnable.iter().find(|(_, woken)| *woken < since) {
            return Some(format!("future {future} had been woken and was not polled"));
        }
        // None starts once the request has run out of points.
        if self.meter.is_closed() { None } else { self.overdue(model, work, opaque, refusing, since) }
    }

    /// An effect that had what it needs before `since`, and has not started.
    fn overdue(&self, model: &Model, work: &[Work], opaque: &[bool], refusing: &[Vec<Option<usize>>], since: usize) -> Option<String> {
        for (index, (place, position)) in self.places.iter().zip(model.positions.iter()).enumerate() {
            if opaque[index] || place.frames.is_empty() || position.fields.iter().all(|field| field.links.needs.is_empty()) {
                continue;
            }
            let work = &work[index];
            for (number, field) in position.fields.iter().enumerate().filter(|(number, field)| work.starts[*number] && refusing[index][*number].is_none() && !field.links.needs.is_empty()) {
                for (frame, (from, len)) in place.frames.iter().enumerate() {
                    let there = |need: &usize| place.arrived[*from..][..*len].iter().all(|row| (1..since).contains(&self.reported[row * Model::MOST_FIELDS + *need]));
                    let started = place.started.get(number).is_some_and(|started| started.contains(&frame));
                    if !started && field.links.needs.iter().all(there) {
                        return Some(format!("field {number} of position {index} had what it needs and was not started on frame {frame}"));
                    }
                }
            }
        }
        None
    }
}

// ---- Work --------------------------------------------------------------------------------

impl Run {
    /// Holds something against what the observer was told, if there is one.
    fn with_ledger(&self, holds: impl FnOnce(&mut Ledger) -> Wrong) {
        let Some(ledger) = &self.ledger else { return };
        let wrong = holds(&mut lock(ledger));
        if let Err(text) = wrong {
            self.fault(Class::Work, text);
        }
    }

    /// The observer is told of a piece of work. Returns its number, and how often each part of it is to be
    /// run, if it is followed.
    pub fn tells(&self, work: Told<'_>) -> Option<(usize, usize)> {
        if work.kind != WorkKind::Operation {
            self.starts_work(|| format!("the observer was told of {:?} {:?}", work.kind, work.name));
        }
        let refused = work.kind == WorkKind::Batch && self.refuses_call(work.name, work.size);
        let mut followed = None;
        self.with_ledger(|ledger| {
            let (number, calls, wrong) = ledger.tells((work.kind, work.name, work.size), &self.title);
            followed = calls.map(|calls| (number, calls));
            if refused {
                ledger.is_refused();
            }
            wrong
        });
        followed
    }

    /// The observer runs a part of piece number `number`.
    pub fn enters(&self, number: usize) {
        self.with_ledger(|ledger| ledger.enters(number));
    }

    /// The part is over.
    pub fn leaves(&self, number: usize) {
        self.with_ledger(|ledger| ledger.leaves(number));
    }

    /// Piece number `number` has ended.
    pub fn ends(&self, number: usize) {
        self.with_ledger(|ledger| ledger.ends(number));
    }

    /// The batch of the batcher called `name` starts, with `size` rows.
    pub fn starts_batch(&self, name: &str, size: usize) {
        hit(Point::WorkBatch);
        self.with_ledger(|ledger| ledger.starts(WorkKind::Batch, name, size));
    }

    /// A part of the batch of the batcher called `name` runs.
    pub fn is_in_batch(&self, name: &str) {
        self.with_ledger(|ledger| ledger.goes_on(WorkKind::Batch, name));
    }

    /// A part of the effect of `field` of `position` runs.
    pub fn is_in_effect(&self, position: usize, field: usize) {
        self.with_ledger(|ledger| ledger.goes_on(WorkKind::Effect, &self.model.called(position, field)));
    }

    /// The piece of work that is seen to run.
    fn within(&self) -> Option<usize> {
        self.ledger.as_ref().and_then(|ledger| lock(ledger).innermost())
    }

    fn flies_within(&self, within: Option<usize>, in_flight: bool, dropped: bool) {
        self.with_ledger(|ledger| {
            ledger.flies(within, in_flight, dropped);
            Ok(())
        });
    }

    /// A future awaits something that is none of the rig's, until what this returns is told that it
    /// [is there](Awaiting::is_there).
    pub fn awaits(&self) -> Awaiting<'_> {
        let within = self.within();
        self.flies_within(within, true, false);
        Awaiting { run: self, within, there: false }
    }

    /// A batcher is asked for its name, or how much waits. If nobody observes the request, the one is asked
    /// by nobody, and the other only if the request is patient, or may have run out of points.
    pub fn asks_batcher(&self, for_name: bool) {
        let has_reason = self.patient || self.with_meter(|meter, _| meter.bound != u64::MAX);
        if self.ledger.is_none() && (for_name || !has_reason) {
            self.fault(Class::Unwatched, format!("a batcher was asked {}, and nobody observes the request", if for_name { "for its name" } else { "how much waits" }));
        }
    }

    /// The request is over, and `done` says that it has its response: every piece of work has ended. Returns
    /// whether some was still going on then.
    pub fn check_work(&self, done: bool) -> bool {
        self.with_ledger(|ledger| if done { ledger.is_over(false) } else { ledger.has_ended(false) });
        self.ledger.as_ref().is_some_and(|ledger| lock(ledger).was_interrupted())
    }

    /// The request was dropped before it was polled.
    pub fn check_unpolled(&self) {
        self.with_ledger(|ledger| ledger.is_blank());
    }

    /// The observer is told of the batch called `name`, for `size` things. If it is the call of a loader that
    /// the points do not cover, the loader is not called, and nobody else is told. Returns whether it is.
    fn refuses_call(&self, name: &str, size: usize) -> bool {
        let cost = |desk: Desk| self.model.loads[usize::from(desk.shared)];
        let Some(desk) = Desk::ALL.into_iter().find(|desk| name == typed::loader_name(*desk, cost(*desk))) else { return false };
        let (wanted, waited) = {
            let asks = &lock(&self.calls).asks[desk.index()];
            (asks.wanted(desk.shared).len(), asks.open.iter().map(|ask| ask.at).max().unwrap_or(0))
        };
        if wanted != size {
            self.fault(Class::Loads, format!("the observer was told of a call of a loader with {size} keys, and {wanted} were asked for since its last call"));
        }
        // Also if it is refused: what waited has had its turn, and the request may go around again.
        self.starts_waiting("the observer was told of the call of a loader", waited);
        let calls = &mut *lock(&self.calls);
        calls.lull = None;
        let refused = !calls.meter.is_closed() && !calls.meter.covers(u64::from(cost(desk)) * size as u64);
        if refused {
            hit(Point::WorkRefused);
            self.closes(calls, Point::PointsLoader);
        }
        refused
    }

    /// Takes a note of what the request does, if another run is to be held against it.
    fn acts(&self, act: impl FnOnce() -> Act) {
        if let Some(trace) = &mut lock(&self.calls).trace {
            trace.push(act());
        }
    }

    /// What the request did, in order, if notes were taken.
    pub fn trace(&self) -> Vec<Act> {
        lock(&self.calls).trace.clone().unwrap_or_default()
    }
}

/// A future that awaits something which is none of the rig's.
pub struct Awaiting<'r> {
    run: &'r Run,
    within: Option<usize>,
    there: bool,
}

impl Awaiting<'_> {
    pub fn is_there(mut self) {
        self.there = true;
    }
}

impl Drop for Awaiting<'_> {
    fn drop(&mut self) {
        self.run.flies_within(self.within, false, !self.there);
        lock(&self.run.calls).meter.interrupted |= !self.there;
    }
}

// ---- Points ------------------------------------------------------------------------------

impl Run {
    /// Work started that costs `cost` for each of `count` things. The engine has charged for it.
    fn paid(&self, cost: u32, count: usize, what: impl FnOnce() -> String) {
        let points = u64::from(cost) * count as u64;
        if points > 0 && !self.with_meter(|meter, _| meter.pays(points)) {
            self.fault(Class::Limits, format!("{}, and the request had not the {points} points for it", what()));
        }
    }

    /// Charges the request `points` for what a kernel or a batcher is about to do, and holds the
    /// answer against what is known of the request. `point` is hit if they are refused.
    pub fn charge(&self, scope: &mut Scope<'_, '_>, points: u64, point: Point) -> bool {
        if let Err(text) = self.passes_over(&mut lock(&self.calls), None) {
            self.fault(Class::Starts, text);
        }
        let (before, covered) = self.with_meter(|meter, _| (meter.refusal(), meter.covers(points)));
        if points == 0 {
            // It goes on whatever the answer is.
            if before.is_some() && self.model.has_costs() {
                hit(if before == Some(Cut::Points) { Point::ScopeCharge } else { Point::PointsAfterCut });
                if scope.charge(0) {
                    self.fault(Class::Limits, "`Scope::charge` said yes to a request that was cut short".to_owned());
                }
            }
            return true;
        }
        hit(Point::ScopeCharge);
        let charged = scope.charge(points);
        let wrong = {
            let calls = &mut *lock(&self.calls);
            // The engine may have refused an effect its points since, and nobody was told.
            let wrong = charged != (before.is_none() && covered) && (charged || before.is_some() || !self.may_be_closed(calls));
            if charged {
                calls.meter.pays(points);
            } else if before.is_none() {
                self.closes(calls, if covered { Point::PointsStart } else { point });
            } else if before != Some(Cut::Points) {
                hit(Point::PointsAfterCut);
            }
            wrong
        };
        let left = if covered { "were" } else { "were not" };
        if wrong {
            self.fault(Class::Limits, format!("`Scope::charge` said {charged} of {points} points, which {left} there, and the request was cut short before that for {before:?}"));
        }
        // Nothing is charged from here on, not even nothing.
        if !charged && (scope.charge(0) || scope.charge(1)) {
            self.fault(Class::Limits, "`Scope::charge` said yes after it had said no".to_owned());
        }
        charged
    }

    /// The request runs out of points: work was refused them at `point`. Nothing starts from here on.
    fn closes(&self, calls: &mut Calls, point: Point) {
        hit(point);
        if calls.in_flight > 0 {
            hit(Point::PointsInFlight);
        }
        if self.serial && calls.meter.spent > 0 && calls.arguments.scope > 0 {
            hit(Point::PointsSerial);
        }
        calls.unseen |= calls.asks.iter().flat_map(|asks| &asks.open).any(|ask| ask.at > 0 && !ask.awaited);
        // Nothing was seen of a root field whose own effect is refused.
        let root = calls.arguments.root.filter(|_| !calls.arguments.unseen);
        calls.meter.closes(root);
    }

    /// The request returned to its executor. One that is over does not: it is ready in the same
    /// poll, whatever is in flight.
    pub fn goes_past_the_end(&self) {
        if let Some(cut) = self.with_meter(|meter, _| meter.refusal().filter(|_| meter.is_over())) {
            self.fault(Class::AfterCut, format!("the request is pending after it was over: {cut}"));
        }
    }

    /// Whether the effect of `field` of `position` starts when a frame is opened there: it runs for the
    /// request, and needs no others. `alone` is the field that a scope of a serial operation is for.
    fn starts_at_once(&self, position: usize, field: usize, alone: Option<usize>) -> bool {
        let links = &self.model.positions[position].fields[field].links;
        let is_in_scope = !self.serial || position != self.model.root || alone == Some(field);
        self.work[position].starts[field] && links.needs.is_empty() && links.provided_by.is_none() && is_in_scope && self.is_effect(position, field)
    }

    /// Whether an effect resolves `field` of `position`.
    fn is_effect(&self, position: usize, field: usize) -> bool {
        self.starts[position][field] != Starts::Unseen || self.unmade_effects[position][field]
    }

    /// What the effect of `field` of `position` costs for `rows` objects.
    fn costs(&self, position: usize, field: usize, rows: usize) -> u64 {
        u64::from(self.model.positions[position].fields[field].cost) * rows as u64
    }

    /// The root field of a serial operation whose scope this is. If nothing was seen of it, it is the next
    /// one that has an effect.
    fn root_field(&self, calls: &Calls) -> Option<usize> {
        if !calls.arguments.unseen {
            return calls.arguments.root;
        }
        let root = self.model.root;
        let next = |entry: &Entry| entry.when.is_some_and(|when| when.holds(self.model.conditions)) && self.is_effect(root, entry.field) && !calls.meter.entered().contains(&entry.field);
        self.model.positions[root].entries.iter().find(|entry| next(entry)).map(|entry| entry.field)
    }

    /// The engine has gone through the fields that start with the frame that was opened last, up to the field
    /// `to`. Those of them that did not start were refused the points, and the first of them closed the
    /// request.
    fn goes_through(&self, calls: &mut Calls, to: Option<usize>) -> Wrong {
        let Some(opening) = calls.opening else { return Ok(()) };
        let Opening { position, frame, rows, next, closed, unsure } = opening;
        let fields = &self.model.positions[position].fields;
        let (alone, end) = (self.root_field(calls), to.unwrap_or(fields.len()));
        // That the effect of `to` has its turn tells that no points were refused before.
        let unsure = unsure && to.is_none();
        // If the request ran out of points since it was seen to get to a field, nobody knows if that was
        // before it got to the next.
        let sure = !calls.meter.is_closed();
        let mut wrong = Ok(());
        for field in (next..end).filter(|field| self.starts_at_once(position, *field, alone)) {
            if self.unmade_effects[position][field] {
                // It fails for want of arguments, if the engine gets to it.
                let root = calls.arguments.root;
                let (from, len) = calls.places[position].frames[frame];
                let unmade = match (calls.meter.is_over(), calls.meter.is_closed()) {
                    // An effect that waited may have been refused the points, and nobody was told.
                    (_, false) if unsure => Unmade::Unknown,
                    (_, false) => Unmade::Reached,
                    _ if closed || sure => Unmade::Passed,
                    // A pure field after it may have ended the request since.
                    (true, _) => Unmade::Opened(calls.meter.frames()),
                    (false, _) => Unmade::Unknown,
                };
                if !self.opaque[position] && (!self.serial || position != self.model.root) {
                    let objects = calls.places[position].arrived[from..][..len].to_vec();
                    for id in objects {
                        let all = (0..fields.len()).filter(|other| self.model.positions[position].leader(*other) == field);
                        all.for_each(|other| calls.meter.is_unmade(root, id, other, unmade));
                    }
                }
                continue;
            }
            let points = self.costs(position, field, rows);
            if calls.meter.is_closed() {
                continue;
            }
            if self.is_ruled(position, field) {
                // Whoever got to it has seen its rules asked.
                if !unsure {
                    wrong = Err(format!("the rules of field {field} of position {position} were not asked on frame {frame}"));
                }
                self.closes(calls, Point::PointsStart);
                continue;
            }
            if calls.meter.covers(points) && !unsure {
                wrong = Err(format!("field {field} of position {position} did not start on frame {frame}, and the request had the {points} points for it"));
            }
            self.closes(calls, if self.serial && position == self.model.root { Point::PointsRoot } else { Point::PointsStart });
        }
        calls.opening = to.map(|to| Opening { next: next.max(to), unsure, ..opening });
        wrong
    }

    /// The engine has got to `field` of the frame that was opened last, whose effect needs no others.
    fn gets_to(&self, position: usize, field: usize) {
        let wrong = {
            let calls = &mut *lock(&self.calls);
            let there = calls.opening.is_some_and(|opening| opening.position == position && opening.next <= field);
            let passed = self.passes_over(calls, Some((position, field)));
            passed.and(self.goes_through(calls, there.then_some(field)))
        };
        if let Err(text) = wrong {
            self.fault(Class::Starts, text);
        }
    }

    /// The engine is done with the frame that was opened last.
    fn gets_past_the_frame(&self) {
        self.gets_past_it_for(None);
    }

    /// The same, where the engine has got to the effect of the field `at`, which needs others.
    fn gets_past_it_for(&self, at: Option<(usize, usize)>) {
        let wrong = {
            let calls = &mut *lock(&self.calls);
            let passed = self.passes_over(calls, at);
            passed.and(self.goes_through(calls, None))
        };
        if let Err(text) = wrong {
            self.fault(Class::Starts, text);
        }
    }

    /// The effect of `field` of `position` starts.
    fn starts_effect(&self, position: usize, field: usize) {
        if self.model.positions[position].fields[field].links.needs.is_empty() {
            self.gets_to(position, field);
            if let Some(opening) = &mut lock(&self.calls).opening {
                opening.next = opening.next.max(field + 1);
            }
        } else {
            self.gets_past_it_for(Some((position, field)));
        }
        self.starts_work(|| format!("field {field} of position {position} was started"));
    }

    /// The effects that need others, have not started, and cost more points than are left: the time since when
    /// each has had what it needs, `usize::MAX` if it has not, and `None` if nobody knows.
    fn left_deferred(&self, calls: &Calls) -> Vec<Option<usize>> {
        let mut left = Vec::new();
        for (position, place) in calls.places.iter().enumerate().filter(|(_, place)| !place.frames.is_empty()) {
            for (field, planned) in self.model.positions[position].fields.iter().enumerate() {
                if planned.links.needs.is_empty() || planned.cost == 0 || !self.work[position].starts[field] || self.starts[position][field] == Starts::Unseen {
                    continue;
                }
                // Its rules are asked first, and then it is known at once.
                if self.is_ruled(position, field) {
                    continue;
                }
                let started = |frame: &usize| place.started.get(field).is_some_and(|started| started.contains(frame));
                for frame in (0..place.frames.len()).filter(|frame| !started(frame)) {
                    let rows = place.firsts.get(frame + 1).unwrap_or(&place.framed) - place.firsts[frame];
                    if calls.meter.covers(self.costs(position, field, rows)) {
                        continue;
                    }
                    let (from, len) = place.frames[frame];
                    let reported = |row: &usize, need: &usize| match calls.reported[row * Model::MOST_FIELDS + need] {
                        0 => usize::MAX,
                        time => time,
                    };
                    let complete = || place.arrived[from..][..len].iter().flat_map(|row| planned.links.needs.iter().map(|need| reported(row, need))).max().unwrap_or(0);
                    left.push((!self.opaque[position]).then(complete));
                }
            }
        }
        left
    }

    /// Whether an effect that needs others is left that the points do not cover, and was refused them if it
    /// had what it needs before the time `before`. `Some(false)` if it may still wait for that, or if
    /// nobody knows.
    fn refused_deferred(&self, calls: &Calls, before: usize) -> Option<bool> {
        let left = self.left_deferred(calls);
        let refused = left.iter().flatten().any(|since| *since < before);
        (!left.is_empty()).then_some(refused)
    }

    /// Whether an effect that needs others may have been refused the points before a frame is opened in `lull`,
    /// and the request [settled](Self::settles) without a sign of it. One that had not what it needs when the
    /// lull began was not refused: without that, effects have their turn only when no objects wait for a frame.
    fn may_have_refused(&self, calls: &Calls, lull: Lull) -> bool {
        let may_be = |since: Option<usize>| since.is_none_or(|since| !lull.exact && since > lull.since && since != usize::MAX);
        self.left_deferred(calls).into_iter().any(may_be)
    }

    /// Whether the engine may have refused an effect its points, as far as is seen here.
    fn may_be_closed(&self, calls: &Calls) -> bool {
        let refused = |opening: Opening| {
            let alone = self.root_field(calls);
            let mut fields = opening.next..self.model.positions[opening.position].fields.len();
            fields.any(|field| {
                let starts = self.starts_at_once(opening.position, field, alone) && !self.unmade_effects[opening.position][field] && !self.is_ruled(opening.position, field);
                starts && !calls.meter.covers(self.costs(opening.position, field, opening.rows))
            })
        };
        calls.opening.is_some_and(refused) || self.refused_deferred(calls, 0).is_some()
    }

    /// The request has come to start what waits, no earlier than at the time `before`. Before that it has gone
    /// through the fields of every frame, and has started every effect that had what it needs by then. If one
    /// did not start, it was refused the points.
    fn settles(&self, before: usize) {
        self.gets_past_the_frame();
        let calls = &mut *lock(&self.calls);
        if calls.meter.is_closed() {
            return;
        }
        let refused = match self.refused_deferred(calls, before) {
            None => false,
            Some(true) => true,
            // Another one that should have started tells that it was.
            Some(false) => calls.overdue(&self.model, &self.work, &self.opaque, &self.refusing, before).is_some(),
        };
        if refused {
            self.closes(calls, Point::PointsDeferred);
        }
    }

    /// A batcher is told that what it holds will not be started: `rows`, the last of which it was asked for at
    /// `asked`. It lets go of all but `held` of them.
    pub fn refuses(&self, rows: usize, asked: usize, held: usize) {
        self.acts(|| Act::Refuses(rows));
        self.is_told("a batcher was told that what it holds will not start", asked);
        self.released(asked);
        if rows == 0 {
            self.fault(Class::Closed, "a batcher that held nothing was told that it will not start".to_owned());
        }
        let calls = &mut *lock(&self.calls);
        calls.refusals += 1;
        if calls.refusals == 3 {
            // There are two batchers.
            hit(Point::RefusedAgain);
        }
        calls.queued -= rows - held;
        if held > 0 {
            if calls.in_flight > 0 {
                hit(Point::RefusedInFlight);
            }
            let root = calls.arguments.root;
            calls.meter.holds(root);
        }
    }

    /// Somebody is told that something will not start, which has waited since `waited`. That is so only once
    /// the request has run out of points.
    fn is_told(&self, what: &str, waited: usize) {
        self.starts_waiting(what, waited);
        self.goes_on(what);
        let wrong = {
            let calls = &mut *lock(&self.calls);
            let (closed, may_be) = (calls.meter.is_closed(), self.may_be_closed(calls));
            if !closed {
                self.closes(calls, Point::PointsDeferred);
            }
            !closed && !may_be
        };
        if wrong {
            self.fault(Class::Closed, format!("{what}, and the request had not run out of points"));
        }
    }

    /// A resolver that awaited `key` for its field `field` of `obj` is told that it will not be loaded.
    pub fn loses(&self, desk: Desk, key: &Key, field: usize, obj: &Obj) {
        self.acts(|| Act::Lost(obj.node.id, field));
        hit(Point::GetRefused);
        let (known, sent, waited) = {
            let asks = &mut lock(&self.calls).asks[desk.index()];
            let own = asks.open.iter().position(|ask| ask.awaited && ask.object == obj.node.id && ask.field == field && ask.key == *key);
            let waited = own.map_or(0, |own| asks.open.remove(own).at);
            (desk.shared && !asks.refused.insert(key.clone()), desk.shared && asks.sent.contains(key), waited)
        };
        if known {
            // It is told at once, or with the one before it.
            hit(Point::GetRefusedAgain);
            self.goes_on("a resolver was told that a key will not be loaded");
        } else {
            self.is_told("a loader was told that it will not be called", waited);
        }
        if sent {
            self.fault(Class::Loads, format!("field {field} of object #{} was told that {key:?} will not be loaded, and the loader was called with it", obj.node.id));
        }
    }

    /// The field `field` of `obj` failed with `message`, because what it waited for was not started.
    pub fn fails_unstarted(&self, field: usize, obj: &Obj, message: &str) {
        self.with_meter(|meter, root| meter.fails(root, obj.node.id, field, message));
    }

    /// The effect of `field` has no result for `obj`, and is right not to.
    pub fn excuses(&self, field: usize, obj: &Obj) {
        lock(&self.calls).excused.insert((obj.node.id, field));
    }

    /// What the batcher with number `queue` does when what it holds will not be started.
    pub fn refusal(&self, queue: usize) -> Refusal {
        match self.refusals[queue] % 8 {
            0 | 1 => Refusal::Leaves,
            2 | 3 => Refusal::Answers,
            4 => Refusal::Fails,
            5 | 6 => Refusal::Holds,
            _ => Refusal::HoldsSome,
        }
    }

    /// Whether the resolver of `field` of `position` goes on without what it awaited when that will not be
    /// loaded, and does not fail with it.
    pub fn does_without(&self, position: usize, field: usize) -> bool {
        self.refusals[(position + field) % 8] >> 4 & 1 == 1
    }

    /// The request, or the scope of a root field, is over. What it did last is found here from what did not
    /// start.
    fn ends_work(&self) {
        if std::mem::replace(&mut lock(&self.calls).writing, true) {
            return;
        }
        self.gets_past_the_frame();
        let wrong = {
            let calls = &mut *lock(&self.calls);
            let ended = calls.meter.may_have_ended() || self.between.load(Ordering::SeqCst) || self.elsewhere.load(Ordering::SeqCst);
            if !calls.meter.is_closed() && self.refused_deferred(calls, usize::MAX).is_some() {
                if ended && !self.between.load(Ordering::SeqCst) {
                    calls.meter.is_unsure();
                } else if !ended {
                    self.closes(calls, Point::PointsDeferred);
                }
            }
            if ended || calls.meter.is_over() { None } else { calls.lost_rows().or_else(|| self.left_undone(calls)) }
        };
        if let Some(text) = wrong {
            self.fault(Class::Closed, text);
        }
    }

    /// What a request has left undone that ended by itself.
    fn left_undone(&self, calls: &mut Calls) -> Option<String> {
        if calls.meter.on && calls.meter.interrupted {
            return Some("the request ended by itself, and a future was dropped that was not ready".to_owned());
        }
        if !calls.meter.is_closed() {
            return None;
        }
        calls.leaves_loads();
        if let Some(what) = calls.waits(&self.opaque) {
            return Some(format!("the request ended by itself, and {what}"));
        }
        let root = calls.arguments.root;
        for (position, place) in calls.places.iter().enumerate().filter(|(position, _)| !self.opaque[*position]) {
            let fields = &self.model.positions[position];
            for field in (0..fields.fields.len()).filter(|field| self.work[position].runs[*field] && self.refusing[position][*field].is_none()) {
                let leader = fields.leader(field);
                let rows = match self.starts[position][leader] {
                    Starts::Unseen => continue,
                    Starts::Rows => &place.rows_of(leader)[..place.called.get(leader).copied().unwrap_or(0)],
                    Starts::Frames => {
                        let frames = place.started.get(leader).into_iter().flatten().map(|frame| place.frames[*frame]);
                        let mut rows = frames.flat_map(|(from, len)| &place.arrived[from..][..len]);
                        let lost = |id: &&usize| !self.is_done(calls, root, **id, field, leader);
                        if let Some(id) = rows.find(lost) {
                            return Some(format!("the effect of field {field} of position {position} started for object #{id}, and has no result"));
                        }
                        continue;
                    }
                };
                if let Some(id) = rows.iter().find(|id| !self.is_done(calls, root, **id, field, leader)) {
                    return Some(format!("the resolver of field {field} of position {position} was called for object #{id}, and has no result"));
                }
            }
        }
        None
    }

    /// Whether `field` of the object with number `id` has a result, or is right to have none.
    fn is_done(&self, calls: &Calls, root: Option<usize>, id: usize, field: usize, leader: usize) -> bool {
        calls.meter.is_answered(root, id, field) || calls.excused.contains(&(id, leader)) || reference::is_unreported(&self.model, &self.model.catalog[id], field)
    }

    /// How many points were charged for all that was seen.
    pub fn spent(&self) -> u64 {
        lock(&self.calls).meter.spent
    }

    /// Checks what the response says of points.
    pub fn check_spent(&self, response: &Response) {
        let (spent, bound) = self.with_meter(|meter, _| (meter.spent, meter.bound));
        if response.spent != spent || spent > bound {
            self.fault(Class::Limits, format!("the response says that {} points were spent, and {spent} were charged, of {bound}", response.spent));
        } else if spent > 0 {
            hit(Point::PointsSpent);
        }
    }
}

impl Run {
    /// A frame of `rows` objects was opened at `position`. A frame has all the objects that
    /// arrived since the last one.
    pub fn opened(&self, position: usize, rows: usize) {
        if self.serial && position == self.model.root {
            self.next_scope();
        }
        self.with_ledger(|ledger| ledger.is_outside(|| "a frame was opened".to_owned()));
        let lull = {
            let calls = &mut *lock(&self.calls);
            let waited = calls.places[position].waiting_since.filter(|_| !self.opaque[position]);
            calls.comes_to_a_frame(waited)
        };
        self.starts_waiting("a frame was opened", lull.since + 1);
        self.goes_on("a frame was opened");
        let mut calls = lock(&self.calls);
        if position != self.model.root {
            calls.meter.framed += rows;
        }
        let (framed, budget) = (calls.meter.framed, calls.meter.budget);
        if calls.meter.on && framed > budget {
            drop(calls);
            return self.fault(Class::Limits, format!("the frames have {framed} objects, and the budget is {budget}"));
        }
        let unsure = !calls.meter.is_closed() && self.may_have_refused(&calls, lull);
        let place = &mut calls.places[position];
        let arrived = place.arrived.len();
        let before = place.frames.last().map_or(0, |(from, len)| from + len);
        place.frames.push((before.min(arrived), rows.min(arrived - before.min(arrived))));
        // Then it is not known either how long this one waited.
        place.firsts.push(place.framed);
        place.framed += rows;
        let since = place.waiting_since.take().filter(|_| !self.opaque[position]);
        let earlier = calls.places.iter().position(|other| other.waiting_since.is_some() && other.waiting_since < since);
        self.opens(&mut calls, position, rows);
        let frame = calls.places[position].frames.len() - 1;
        calls.open = Some((position, frame, rows));
        calls.opening = Some(Opening { position, frame, rows, next: 0, closed: calls.meter.is_closed(), unsure });
        if calls.meter.is_closed() {
            hit(Point::ClosedFrame);
        }
        let overtaken = calls.overtaken(&self.model, &self.work, &self.opaque, &self.refusing, since.unwrap_or(0));
        drop(calls);
        if rows == 0 || (!self.opaque[position] && before + rows != arrived) {
            self.fault(Class::Frames, format!("a frame of {rows} was opened at position {position}, where {arrived} objects arrived, {before} of them in earlier frames"));
        }
        if let Some(earlier) = earlier {
            self.fault(Class::Frames, format!("a frame was opened at position {position} before one at position {earlier}, where objects had waited for longer"));
        }
        if let Some(what) = overtaken {
            self.fault(Class::Early, format!("a frame was opened at position {position}, and {what}"));
        }
    }

    /// The engine is about to start the fields of the frame that was just opened at `position`. Those
    /// whose arguments cannot be made fail, and it calls nobody.
    fn opens(&self, calls: &mut Calls, position: usize, rows: usize) {
        calls.meter.opens();
        let planned = &self.model.positions[position];
        // Which root field of a serial operation it is shows when its recipe is called.
        let alone = self.serial && position == self.model.root;
        for field in (0..planned.fields.len()).filter(|field| self.refusing[position][*field].is_some() && planned.leader(*field) == *field && self.work[position].starts[*field]) {
            if self.unmade_effects[position][field] {
                if rows > 1 {
                    hit(Point::RefusedRows);
                }
                if calls.arguments.made.contains(&(position, field)) {
                    hit(Point::RefusedLater);
                }
            }
            if alone || self.opaque[position] {
                continue;
            }
            let (from, len) = *calls.places[position].frames.last().expect("a frame was just opened");
            let objects = calls.places[position].arrived[from..][..len].to_vec();
            let (root, opened) = (calls.arguments.root, Unmade::Opened(calls.meter.frames()));
            for id in objects {
                for other in (0..planned.fields.len()).filter(|other| planned.leader(*other) == field) {
                    calls.meter.is_unmade(root, id, other, opened);
                }
                if planned.fields[field].links.needs.is_empty() {
                    calls.fails(&self.model, &self.refusing, position, id, field);
                }
            }
        }
    }

    /// The next root field of a serial operation starts. Nothing of the one before is left but what
    /// its errors keep.
    fn next_scope(&self) {
        self.check_starts();
        self.ends_scope();
        self.with_ledger(|ledger| ledger.is_over(true));
        let kept = lock(&self.drops.0).iter().filter(|fate| fate.drops == 0 && !fate.kept).count();
        if kept > 0 {
            self.fault(Class::Drops, format!("{kept} values were there when the next root field started"));
        }
        let mut calls = lock(&self.calls);
        calls.forget(&self.model);
        calls.arguments.unseen = true;
    }

    /// Checks that every effect that the request wants was started once on every frame of its
    /// position: when a request has its response, or the scope of a root field ends.
    pub fn check_starts(&self) {
        self.follows(None);
        self.ends_work();
        let cut = self.may_be_cut();
        let calls = lock(&self.calls);
        let mut wrong = None;
        for (index, place) in calls.places.iter().enumerate() {
            // A root field of a serial operation has the frame of the root to itself.
            let alone = self.serial && index == self.model.root;
            let mut total = 0;
            for (field, seen) in self.starts[index].iter().enumerate() {
                let count = |by_field: &[usize]| by_field.get(field).copied().unwrap_or(0);
                let ruled = self.is_ruled(index, field);
                let (found, expected) = match seen {
                    Starts::Unseen => continue,
                    Starts::Frames => (place.started.get(field).map_or(0, Vec::len), place.frames.len()),
                    Starts::Rows if ruled => (count(&place.called), place.entered.get(&field).map_or(0, |entered| entered.rows.len())),
                    Starts::Rows => (count(&place.called), place.framed),
                };
                let expected = if self.work[index].starts[field] { expected } else { 0 };
                total += found;
                // Where nobody knows which frames the rules were asked about, nobody knows either of which no
                // object was left.
                let vague = ruled && self.opaque[index] && !self.model.positions[index].fields[field].links.needs.is_empty();
                let passes = place.passes.keys().filter(|(passed, _)| *passed == field).count();
                if ruled && !vague && !alone && !cut && self.work[index].starts[field] && passes != place.frames.len() {
                    wrong = Some(format!("the rules of field {field} at position {index} were asked on {passes} frames, and there are {}", place.frames.len()));
                }
                if if alone || cut || vague { found > expected } else { found != expected } {
                    wrong = Some(format!("the effect of field {field} at position {index} started {found} times ({seen:?}), where {expected} was right"));
                }
            }
            if alone && total > 1 {
                wrong = Some(format!("{total} root fields started in one scope"));
            }
        }
        let unasked = if cut { None } else { calls.meter.expected.front().copied() };
        drop(calls);
        if let Some((position, id)) = unasked {
            self.fault(Class::Rules, format!("object #{id} arrived at position {position}, and no rule was asked about it"));
        }
        if let Some(text) = wrong {
            self.fault(Class::Starts, text);
        }
    }

    /// A batcher starts what it was asked for, the last time at `asked`.
    pub fn released(&self, asked: usize) {
        let mut calls = lock(&self.calls);
        // Batchers have their turn when no objects wait for a frame: in a lull without one.
        calls.lull = None;
        let waiting = calls.places.iter().position(|place| place.waiting_since.is_some_and(|since| since < asked));
        let what =
            waiting.map(|position| format!("objects waited for a frame at position {position}")).or_else(|| calls.overtaken(&self.model, &self.work, &self.opaque, &self.refusing, asked));
        drop(calls);
        if let Some(what) = what {
            self.fault(Class::Early, format!("a batcher was released, and {what}"));
        }
    }

    /// A batcher had nothing to release.
    pub fn idle(&self) {
        hit(Point::IdleRelease);
        if self.meddles && self.waiting() > 0 {
            hit(Point::Meddle);
            self.bring_about(&[0], false);
        }
    }
}

// ---- Rules -------------------------------------------------------------------------------

impl Run {
    /// Whether rules ask about the object that `field` of `position` is of, before its kernel is called.
    fn is_ruled(&self, position: usize, field: usize) -> bool {
        self.model.positions[position].fields[field].rules_about(About::Object).next().is_some()
    }

    /// Rule `number` of those before `stands` is asked, about `object` if that is known. They are asked one after
    /// another, and no more once one has said no. `goes_on` says that there is another one to ask.
    fn takes_its_turn(&self, stands: Stands, number: usize, object: Option<usize>, goes_on: bool) {
        let before = {
            let asking = &mut lock(&self.calls).asking;
            let known = object.or(asking.as_ref().and_then(|asking| asking.object));
            std::mem::replace(asking, goes_on.then_some(Asking { stands, number: number + 1, object: known }))
        };
        let right = match &before {
            None => number == 0,
            Some(asking) => (asking.stands, asking.number) == (stands, number) && (asking.object.is_none() || object.is_none() || asking.object == object),
        };
        if !right {
            self.fault(Class::Rules, format!("rule {number} of {stands:?} was asked about {object:?}, and the one to ask was {before:?}"));
        }
    }

    /// Rule `number` of `position` is asked: about `obj`, or about the request on account of an object that arrives.
    /// `says_no` is its answer.
    pub fn asks_at(&self, position: usize, number: usize, obj: Option<&Obj>, says_no: bool) {
        let mut object = obj.map(|obj| obj.node.id);
        self.acts(|| Act::Asks(Stands::At(position), number, object));
        let writing = lock(&self.calls).writing;
        self.steps(writing);
        let wrong = if number > 0 {
            None
        } else if writing {
            let shown = &mut lock(&self.calls).shown[position];
            let known = *shown > 0;
            *shown = shown.saturating_sub(1);
            (!known).then(|| (Class::Rules, format!("the rules of position {position} were asked while the response was written, and no object was handed over for it")))
        } else {
            let (next, over) = self.with_meter(|meter, _| (meter.expected.pop_front(), meter.is_over()));
            match next {
                Some((at, id)) if at == position && object.is_none_or(|object| object == id) => {
                    object = Some(id);
                    None
                }
                None if over => Some((Class::AfterCut, format!("the rules of position {position} were asked about {object:?} after the request was over"))),
                next => Some((Class::Rules, format!("the rules of position {position} were asked about {object:?}, and it was the turn of {next:?}"))),
            }
        };
        if let Some((class, text)) = wrong {
            self.fault(class, text);
        }
        let last = number + 1 == self.model.positions[position].rules.len();
        self.takes_its_turn(Stands::At(position), number, object, !says_no && !last);
        if last && !says_no && !writing {
            // It is about to be a row, if there is room for it.
            self.passes(1, Point::ObjectsRuled);
        }
    }

    /// An object is handed to the writer for `position`, which asks its rules if it has any.
    pub fn shows(&self, position: usize) {
        if !self.model.positions[position].rules.is_empty() {
            lock(&self.calls).shown[position] += 1;
        }
    }

    /// Rule `number` of those about the request before `field` of `position` is asked: once in a scope, when the
    /// field is first resolved there, before its arguments are made. `says_no` is its answer. `stored` says that
    /// the results of the field are.
    pub fn asks_before(&self, position: usize, field: usize, number: usize, stored: bool, says_no: bool) {
        let stands = Stands::Before(position, field);
        self.acts(|| Act::Asks(stands, number, None));
        let planned = &self.model.positions[position];
        self.follows(Some((position, planned.leader(field))));
        self.enters_scope(position, field);
        self.steps(!stored);
        let last = number + 1 == planned.fields[field].rules_about(About::Request).count();
        self.takes_its_turn(stands, number, None, !says_no && !last);
        if !lock(&self.calls).arguments.rules.insert((position, field, number)) {
            self.fault(Class::Rules, format!("rule {number} before field {field} of position {position} was asked twice in one scope"));
        }
        if says_no || last && !planned.fields[field].takes_variable() {
            self.prepares(position, field, stored, says_no);
        }
    }

    /// Rule `number` of those before `field` of `position` that ask about its object is asked about `obj`.
    /// `says_no` is its answer. Where the results of the field are `stored`, the rules are asked about every
    /// object of a frame, in order, before the kernel is called for those that were let in.
    pub fn asks_of(&self, position: usize, field: usize, number: usize, obj: &Obj, stored: bool, says_no: bool) {
        let (id, stands) = (obj.node.id, Stands::Of(position, field));
        if !stored {
            self.ends_work();
        }
        self.acts(|| Act::Asks(stands, number, Some(id)));
        self.with_ledger(|ledger| ledger.is_outside(|| format!("the rules of field {field} of position {position} were asked")));
        // The rules about the request and the arguments come first, for every field that the kernel answers.
        self.runs_kernel(position, field);
        if stored && number == 0 {
            self.comes_to(position, field, id);
        }
        self.steps(!stored);
        let last = number + 1 == self.model.positions[position].fields[field].rules_about(About::Object).count();
        self.takes_its_turn(stands, number, Some(id), !says_no && !last);
        if lock(&self.calls).rows[id] == 0 {
            self.fault(Class::Rules, format!("the rules of field {field} of position {position} were asked about object #{id}, which nothing reported"));
        }
        if says_no || last {
            self.decides(position, field, id, stored, !says_no);
        }
    }

    /// The rules of `field` of `position` are asked about the object with number `id` of a frame: the next one
    /// of the frame that they are being asked about, or the first of another.
    fn comes_to(&self, position: usize, field: usize, id: usize) {
        let is_open = |pass: &Pass| (pass.position, pass.field) == (position, field) && !pass.started && pass.frame.is_none_or(|(_, rows)| pass.asked.len() < rows);
        if !lock(&self.calls).pass.as_ref().is_some_and(is_open) {
            let waits = !self.model.positions[position].fields[field].links.needs.is_empty();
            if !self.is_effect(position, field) {
                self.goes_on("the rules of a field were asked");
            } else {
                if waits {
                    self.gets_past_it_for(None);
                } else {
                    self.gets_to(position, field);
                }
                self.starts_work(|| format!("the rules of field {field} of position {position} were asked"));
            }
            let calls = &mut *lock(&self.calls);
            let place = &calls.places[position];
            let size = |frame: usize| place.firsts.get(frame + 1).unwrap_or(&place.framed) - place.firsts[frame];
            let frame = if !waits {
                // It has its turn when the frame is opened.
                calls.open.filter(|(at, ..)| *at == position).map(|(_, frame, _)| frame)
            } else if self.opaque[position] {
                hit(Point::RuleOfVague);
                None
            } else {
                (0..place.frames.len()).find(|frame| place.arrived.get(place.frames[*frame].0) == Some(&id) && !place.passes.contains_key(&(field, *frame)))
            };
            let again = frame.is_some_and(|frame| place.passes.contains_key(&(field, frame)));
            let lost = frame.is_none() && !(waits && self.opaque[position]);
            calls.pass = Some(Pass { position, field, frame: frame.map(|frame| (frame, size(frame))), asked: Vec::new(), let_in: Vec::new(), due: false, started: false });
            if (lost || again) && self.ledger.is_some() {
                let text =
                    format!("the rules of field {field} of position {position} were asked about object #{id}, and {}", if again { "it was done with its frame" } else { "no frame has it" });
                lock(&self.faults).push(Fault { class: Class::Rules, text });
            }
        }
        // Which objects a frame has is known, but for some positions.
        let wrong = {
            let calls = &*lock(&self.calls);
            let pass = calls.pass.as_ref().expect("there is one now");
            let place = &calls.places[position];
            let expected = pass.frame.and_then(|(frame, _)| place.arrived.get(place.frames[frame].0 + pass.asked.len())).copied();
            (!self.opaque[position] && expected != Some(id))
                .then(|| format!("the rules of field {field} of position {position} were asked about object #{id}, and it was the turn of {expected:?}"))
        };
        if let Some(text) = wrong {
            self.fault(Class::Rules, text);
        }
        self.has_what_it_needs(position, field, &[id]);
    }

    /// The rules of `field` of `position` were asked about the object with number `id`, and `let_in` says what came
    /// of it. One that is told no has failed, at every field that the effect would have reported.
    fn decides(&self, position: usize, field: usize, id: usize, stored: bool, let_in: bool) {
        let planned = &self.model.positions[position];
        let calls = &mut *lock(&self.calls);
        if let_in {
            *calls.let_in.entry((id, field)).or_default() += 1;
        }
        if !stored {
            return;
        }
        if !let_in {
            let root = calls.arguments.root;
            for other in (0..planned.fields.len()).filter(|other| planned.leader(*other) == field && self.work[position].runs[*other]) {
                calls.meter.hands(root, (id, other), Shape::Plain, &[], || 0);
            }
            calls.fails(&self.model, &self.refusing, position, id, field);
        }
        let (is_effect, waits) = (self.is_effect(position, field), !planned.fields[field].links.needs.is_empty());
        let Some(pass) = calls.pass.as_mut() else { return };
        pass.asked.push(id);
        let place = &mut calls.places[position];
        if let_in {
            let entered = place.entered.entry(field).or_default();
            if pass.let_in.is_empty() {
                entered.firsts.push(entered.rows.len());
            }
            entered.rows.push(id);
            pass.let_in.push(id);
        }
        pass.due = is_effect && !pass.let_in.is_empty();
        let Some((frame, _)) = pass.frame.filter(|(_, rows)| pass.asked.len() == *rows) else { return };
        place.passes.insert((field, frame), pass.let_in.len());
        if pass.let_in.len() < pass.asked.len() {
            hit(if pass.let_in.is_empty() { Point::RuleNoneLeft } else { Point::RuleSomeLeft });
        }
        if is_effect && pass.let_in.is_empty() {
            // The effect is done with the frame.
            if place.started.is_empty() {
                place.started = vec![Vec::new(); planned.fields.len()];
            }
            place.started[field].push(frame);
            if let Some(opening) = calls.opening.as_mut().filter(|opening| opening.position == position && !waits) {
                opening.next = opening.next.max(field + 1);
            }
        }
    }

    /// The effect of `field` of `position` starts with the objects `rows`: those of a frame that its rules let in.
    fn started_on(&self, position: usize, field: usize, rows: &[usize]) {
        let wrong = {
            let calls = &mut *lock(&self.calls);
            let pass = calls.pass.as_mut().filter(|pass| (pass.position, pass.field) == (position, field) && !pass.started);
            match pass {
                None => Some(format!("field {field} of position {position} started with objects {rows:?}, and its rules had not been asked")),
                Some(pass) => {
                    (pass.due, pass.started) = (false, true);
                    let place = &mut calls.places[position];
                    if place.started.is_empty() {
                        place.started = vec![Vec::new(); self.model.positions[position].fields.len()];
                    }
                    let started = &mut place.started[field];
                    // Where it is not known which frame it was, it is another one than before.
                    let frame = pass.frame.map(|(frame, _)| frame).or_else(|| (0..place.frames.len()).find(|frame| !started.contains(frame)));
                    started.extend(frame);
                    let whole = pass.frame.is_none_or(|(_, rows)| pass.asked.len() == rows);
                    (pass.let_in != rows || !whole || frame.is_none()).then(|| {
                        format!("field {field} of position {position} started with objects {rows:?}. Its rules let in {:?} of {:?}, of frame {:?}", pass.let_in, pass.asked, pass.frame)
                    })
                }
            }
        };
        if let Some(text) = wrong {
            self.fault(Class::Rules, text);
        }
    }

    /// Something else happens than that the effect of the field `at` starts. If rules had just let objects in to
    /// the effect of another, that one was refused the points.
    fn passes_over(&self, calls: &mut Calls, at: Option<(usize, usize)>) -> Wrong {
        let Some(pass) = calls.pass.as_mut().filter(|pass| pass.due && Some((pass.position, pass.field)) != at) else { return Ok(()) };
        pass.due = false;
        let (position, field, rows) = (pass.position, pass.field, pass.let_in.len());
        if calls.meter.is_closed() {
            return Ok(());
        }
        let points = self.costs(position, field, rows);
        let covered = calls.meter.covers(points);
        hit(Point::RuleNoPoints);
        let point = match self.model.positions[position].fields[field].links.needs.is_empty() {
            _ if self.serial && position == self.model.root => Point::PointsRoot,
            true => Point::PointsStart,
            false => Point::PointsDeferred,
        };
        self.closes(calls, point);
        if covered {
            Err(format!("the rules of field {field} of position {position} let in {rows} objects, and it did not start, and the request had the {points} points for it"))
        } else {
            Ok(())
        }
    }

    /// The kernel of `field` of `position` is called for `obj`, which no rule has said no to.
    fn is_let_in(&self, position: usize, field: usize, obj: &Obj) {
        let id = obj.node.id;
        if let Some(failing) = self.model.barred(&obj.node).or_else(|| self.model.denied(&obj.node, field)) {
            self.fault(Class::Rules, format!("field {field} of position {position} ran for object #{id}, and {:?}", failing.message));
        }
        if !self.is_ruled(position, field) {
            return;
        }
        let known = {
            let calls = &mut *lock(&self.calls);
            calls.let_in.get_mut(&(id, field)).filter(|times| **times > 0).map(|times| *times -= 1).is_some()
        };
        if !known {
            self.fault(Class::Rules, format!("field {field} of position {position} ran for object #{id}, and its rules had not been asked"));
        }
    }

    /// `field` of `obj` was delivered as text where rules are to be asked about what is in it.
    pub fn smuggled(&self, field: usize, obj: &Obj) {
        lock(&self.calls).overrides.insert((obj.node.id, field), reference::UNASKED.to_owned());
    }
}
