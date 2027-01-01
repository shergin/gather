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
use crate::limits::{Halt, Meter, Shape};
use crate::model::{Argument, Entry, Failing, Model, Obj, Work};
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
}

/// The key of an object for a loader.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Object(usize),
    /// A key under which there is nothing.
    Missing(usize),
    /// A key whose lookup fails with this.
    Failed(Failing),
}

/// A row that asked a loader: the key, the object, the field, and when.
#[derive(Clone)]
pub struct Ask {
    key: Key,
    /// What the key finds where the field's objects go, if it finds an object.
    arrives: Option<usize>,
    object: usize,
    field: usize,
    at: usize,
    /// The frame of the row: its position, and its number there. Nothing is told of the frame of one
    /// that awaits the answer.
    frame: (usize, usize),
    /// Whether a future awaits the answer.
    awaited: bool,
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
    /// The objects it has filed as rows.
    filed: HashSet<usize>,
    /// The same, when they have really been loaded.
    made: HashSet<usize>,
    /// The keys that have an answer, if it is shared.
    answered: HashSet<Key>,
    /// Loads as data that have no answer yet, if it is shared.
    pending: Vec<Ask>,
    /// The position where the first object became a row that it has loaded, if it is shared.
    first: Option<usize>,
    /// By key and position, if it is shared: the frame that asked first for the row that the key's
    /// object is there.
    landed: BTreeMap<(usize, usize), (usize, usize)>,
}

impl Blunder {
    /// Those that a case names. [`Blunder::Unmade`] is made in every case that lets it be.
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
            Blunder::Unmade => "could not be made: no arguments from",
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
        self.run.goes_on(!self.own_waker && self.polls == 1);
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
                let count = &mut lock(&self.run.calls).in_flight;
                *count = if in_flight { *count + 1 } else { *count - 1 };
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
    /// By loader: the one that is not shared, and the one that is.
    asks: [Asks; 2],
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
    /// What was done, in order, if another run is to be held against this one.
    trace: Option<Vec<Act>>,
}

/// Something that a request does. Two runs of it do the same in the same order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// An effect started, by position and field, on these objects.
    Starts(usize, usize, Vec<usize>),
    /// A kernel was called, by position and field, for this object.
    Calls(usize, usize, usize),
    /// A loader was called with these keys.
    Loads(bool, Vec<Key>),
    /// A batcher started so many rows.
    Releases(usize),
    /// The future with this number was polled.
    Polls(usize),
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
    /// The fields for which some were made, or could not be, in this scope and in all before.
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
}

/// The context value that holds the request's variables.
pub struct Variables(pub crate::model::Variables);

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
        };
        run.arrived(&model.data);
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
        if matches!(class, Class::Frames | Class::Early | Class::Around | Class::Idle | Class::Loads) && self.is_full() {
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
        let Some(number) = self.model.keeps(failing) else { return Failure::from(&failing.message).kind(kind) };
        hit(point);
        let new = || Failure::of(Kept { number, message: failing.message.clone(), token: self.token_with(true) }).kind(kind);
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

    /// Whether objects or points were refused.
    pub fn is_full(&self) -> bool {
        lock(&self.calls).meter.is_full()
    }

    /// Whether the request may have been cut short.
    pub fn may_be_cut(&self) -> bool {
        self.was_stopped() || self.elsewhere.load(Ordering::SeqCst) || self.with_meter(|meter, _| meter.is_stopped() || meter.is_full() || meter.has_stored_too_much())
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
    fn goes_on(&self, by_task: bool) {
        if self.between.load(Ordering::SeqCst) || (!by_task && self.is_full()) {
            self.fault(Class::AfterCut, "a future was polled after the request was cut short".to_owned());
        }
        self.steps(false);
    }

    /// Work starts that must not after the request was cut short.
    pub fn begins(&self, what: &str) {
        if self.between.load(Ordering::SeqCst) || self.is_full() {
            self.fault(Class::AfterCut, format!("{what} after the request was cut short"));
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
        let mut calls = lock(&self.calls);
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
        self.goes_past_a_cut(!woken);
        let mut calls = lock(&self.calls);
        if !calls.turns.yielded.is_empty() {
            drop(calls);
            if !woken {
                self.fault(Class::LostWake, "a future woke itself while it was polled, and the request was not woken".to_owned());
            }
            return;
        }
        let waits = calls.waits(&self.opaque);
        if !woken {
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
    pub fn is_over(&self) {
        self.settles();
        let turns = std::mem::take(&mut lock(&self.calls).turns);
        if turns.around && !self.threaded && !self.may_be_cut() {
            self.fault(Class::Around, "the request went around, and ended with nothing to start".to_owned());
        }
        if turns.count > 0 {
            hit(Point::AroundOver);
        }
    }

    /// Something that waited starts, of all that does: `what` is the first that is seen.
    pub fn starts_waiting(&self, what: &str) {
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
        self.acts(|| Act::Calls(position, field, id));
        if self.starts[position][field] == Starts::Unseen {
            self.with_ledger(|ledger| ledger.is_outside(|| format!("field {field} of position {position} was computed")));
        }
        self.runs_kernel(position, field);
        if stored {
            self.begins("a kernel was called");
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
            another && (calls.meter.is_stopped() || calls.meter.is_full())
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
            let takes = |other: &usize| planned.leader(*other) == leader && self.is_prepared(position, *other) && matches!(planned.fields[*other].argument, Some(Argument::Variable(_)));
            (0..planned.fields.len()).filter(takes).find(|other| !made.contains(&(position, *other)))
        };
        if let Some(other) = lacks {
            self.fault(Class::Arguments, format!("the arguments of field {other} of position {position} were not made when the kernel of field {leader} was called"));
        }
    }

    /// Something happens to the field `at` or to one that its effect provides, or its scope ends. If
    /// arguments were made last, they were for the same effect.
    fn follows(&self, at: Option<(usize, usize)>) {
        let (made, bound) = {
            let mut calls = lock(&self.calls);
            (calls.arguments.next.take(), calls.meter.bound)
        };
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
        let (at, fields) = ((position, field), &self.model.positions[position]);
        let leader = fields.leader(field);
        self.follows(Some((position, leader)));
        self.enters_scope(position, field);
        hit(Point::ArgumentMade);
        if leader != field {
            hit(Point::ArgumentProvided);
        }
        let prepared = self.is_prepared(position, field);
        if prepared && stored {
            self.begins("arguments were made");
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
                    calls.meter.fails(Some(field), self.model.data.node.id, field, true);
                } else if fields.fields[leader].links.needs.is_empty() && !self.opaque[position] {
                    // It is resolved on the first frame of its position.
                    let rows = calls.places[position].frames.first().map_or(&[][..], |(from, len)| &calls.places[position].arrived[*from..][..*len]);
                    for (row, other) in rows.iter().flat_map(|row| (0..fields.fields.len()).map(move |other| (*row, other))) {
                        if fields.leader(other) == leader {
                            calls.meter.fails(arguments.root, row, other, true);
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
        let frame = place.firsts.iter().position(|first| *first == place.called[field]);
        let rows = frame.map(|frame| place.firsts.get(frame + 1).unwrap_or(&place.framed) - place.firsts[frame]);
        if rows.is_some() {
            *tasks += 1;
            place.tasks[field] = *tasks;
        }
        let task = place.tasks[field];
        place.called[field] += 1;
        let expected = place.arrived.get(place.called[field] - 1).copied();
        drop(calls);
        // The engine charges for the frame before the first of its rows is resolved.
        if let Some(rows) = rows {
            self.with_ledger(|ledger| ledger.starts(WorkKind::Effect, &self.model.called(position, field), rows));
            self.paid(self.model.positions[position].fields[field].cost, rows, || format!("field {field} of position {position} started"));
        }
        if !self.opaque[position] && expected != Some(obj.node.id) {
            self.fault(Class::Frames, format!("field {field} of position {position} was resolved for object #{}, and it was the turn of {expected:?}", obj.node.id));
        }
        task
    }

    /// `obj` asks a loader for `key`, for its field `field`. A load as data makes the loaded
    /// object a row, once for every row that asks or, if the loader is shared, once.
    pub fn asks(&self, shared: bool, key: &Key, field: usize, obj: &Obj, as_data: bool) {
        let mut calls = lock(&self.calls);
        let calls = &mut *calls;
        calls.clock += 1;
        let position = obj.node.position;
        let arrives = match (key, &self.model.positions[position].fields[field].children[..]) {
            (Key::Object(id), [child]) => Some(self.model.found(*id, *child).unwrap_or(*id)),
            // The object says itself which of the positions is its own.
            (Key::Object(id), _) => Some(*id),
            _ => None,
        };
        // The resolver was called for the row just now.
        let place = &calls.places[position];
        let frame = if as_data { place.firsts.iter().rposition(|first| *first < place.called[field]).unwrap_or(0) } else { 0 };
        let ask = Ask { key: key.clone(), arrives, object: obj.node.id, field, at: calls.clock, frame: (position, frame), awaited: !as_data };
        let asks = &mut calls.asks[usize::from(shared)];
        if as_data && shared {
            asks.pending.push(ask.clone());
        }
        if let (Some(id), true) = (arrives, as_data)
            && (!shared || asks.filed.insert(id))
        {
            calls.rows[id] += 1;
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
    pub fn asked(&self, field: usize, obj: &Obj) {
        let calls = &mut *lock(&self.calls);
        let place = &calls.places[obj.node.position];
        let called = place.called[field];
        if called != place.framed && !place.firsts.contains(&called) {
            return;
        }
        let state = &mut calls.asks[1];
        let known: Vec<Ask> = state.pending.extract_if(.., |ask| state.answered.contains(&ask.key)).collect();
        calls.answer(&self.model, true, &known);
    }

    /// A loader is called with `keys`. Returns who asked for them.
    pub fn loads(&self, shared: bool, cost: u32, keys: &[Key]) -> Vec<Ask> {
        self.acts(|| Act::Loads(shared, keys.to_vec()));
        hit(Point::WorkLoad);
        self.with_ledger(|ledger| ledger.starts(WorkKind::Batch, typed::loader_name(shared, cost), keys.len()));
        self.starts_waiting("a loader was called");
        self.begins("a loader was called");
        self.paid(cost, keys.len(), || "a loader was called".to_owned());
        let mut calls = lock(&self.calls);
        let asks = &mut calls.asks[usize::from(shared)];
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
    pub fn answers(&self, shared: bool, keys: &[Key], asks: &[Ask]) {
        let calls = &mut *lock(&self.calls);
        let answered: Vec<Ask> = if shared {
            let state = &mut calls.asks[1];
            state.answered.extend(keys.iter().cloned());
            state.pending.extract_if(.., |ask| keys.contains(&ask.key)).collect()
        } else {
            asks.iter().filter(|ask| !ask.awaited).cloned().collect()
        };
        calls.answer(&self.model, shared, &answered);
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
    pub fn fail_load(&self, shared: bool, asks: Vec<Ask>, message: String) {
        let mut calls = lock(&self.calls);
        let calls = &mut *calls;
        let mut failed = asks;
        if shared {
            let keys: HashSet<Key> = failed.iter().map(|ask| ask.key.clone()).collect();
            let late = calls.asks[1].open.iter().filter(|ask| ask.at == 0 && keys.contains(&ask.key)).cloned();
            failed.extend(late.collect::<Vec<_>>());
            calls.asks[1].failed.extend(keys.into_iter().map(|key| (key, message.clone())));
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
        self.with_ledger(|ledger| ledger.starts(WorkKind::Effect, &self.model.called(position, field), rows.len()));
        self.paid(self.model.positions[position].fields[field].cost, rows.len(), || format!("field {field} of position {position} started"));
        let needs = &self.model.positions[position].fields[field].links.needs;
        let mut calls = lock(&self.calls);
        // Nobody sees the engine fail a field for want of arguments, but only that they could not be made.
        let (unmade, seen): (Vec<usize>, Vec<usize>) = needs.iter().copied().partition(|need| self.refusing[position][*need].is_some());
        let unmade = unmade.into_iter().find(|need| self.refusing[position][*need].is_some_and(|refusing| !calls.arguments.made.contains(&(position, refusing))));
        let missing: Vec<(usize, usize)> =
            rows.iter().flat_map(|row| seen.iter().map(|need| (*row, *need))).filter(|(row, field)| calls.reported[row * Model::MOST_FIELDS + field] == 0).collect();
        // What will still be reported is waited for.
        let early = missing.iter().find(|(row, field)| !reference::is_unreported(&self.model, &self.model.catalog[*row], *field)).copied();
        let busy = !calls.runnable.is_empty() || calls.places.iter().any(|place| place.waiting_since.is_some());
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

    /// The object of `key` became a row at `position`, where it was none, for a field of `frame`.
    fn lands(&mut self, key: usize, position: usize, frame: (usize, usize)) {
        let first = *self.first.get_or_insert(position);
        for (&(_, other), before) in self.landed.range((key, 0)..=(key, usize::MAX)) {
            hit(if position == first {
                Point::LoaderOtherFirst
            } else if other == first {
                Point::LoaderFirstOther
            } else {
                Point::LoaderOthers
            });
            hit(if *before == frame { Point::LoaderOneFrame } else { Point::LoaderTwoFrames });
        }
        self.landed.insert((key, position), frame);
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
    fn answer(&mut self, model: &Model, shared: bool, asks: &[Ask]) {
        for ask in asks {
            let children = &model.positions[model.catalog[ask.object].position].fields[ask.field].children;
            let (shape, fresh) = match ask.arrives {
                Some(id) if children.contains(&model.catalog[id].position) && !(shared && self.asks[1].made.contains(&id)) => (Shape::One, vec![id]),
                _ => (Shape::Plain, vec![]),
            };
            let (gathered, full) = (self.meter.gathered, self.meter.is_full());
            self.meter.hands(self.arguments.root, (ask.object, ask.field), shape, &fresh, || 0);
            if shared && self.meter.gathered > gathered {
                if let (Key::Object(key), [id]) = (&ask.key, &fresh[..]) {
                    self.asks[1].lands(*key, model.catalog[*id].position, ask.frame);
                }
                self.asks[1].made.extend(fresh);
            }
            if self.meter.is_full() && !full {
                hit(Point::ObjectsLoaded);
            }
        }
    }

    /// Forgets what the scope of one root field had: nothing of it is there for the next.
    fn forget(&mut self, model: &Model) {
        let root = model.data.node.id;
        for id in (0..model.nodes).filter(|id| *id != root) {
            self.rows[id] = 0;
            self.ran[id * Model::MOST_FIELDS..][..Model::MOST_FIELDS].fill(0);
        }
        self.reported.fill(0);
        self.filed.clear();
        self.delivered.clear();
        self.asks = Default::default();
        self.places.fill(Place::default());
        let place = &mut self.places[model.root];
        place.arrived.push(root);
        place.waiting_since = Some(0);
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
            self.begins("the observer was told of work");
        }
        let mut followed = None;
        self.with_ledger(|ledger| {
            let (number, calls, wrong) = ledger.tells(work, &self.title);
            followed = calls.map(|calls| (number, calls));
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
    /// by nobody, and the other only if the request is patient.
    pub fn asks_batcher(&self, for_name: bool) {
        if self.ledger.is_none() && (for_name || !self.patient) {
            self.fault(Class::Unwatched, format!("a batcher was asked {}, and nobody observes the request", if for_name { "for its name" } else { "how much waits" }));
        }
    }

    /// The request is over, and `done` says that it has its response: every piece of work has ended. Returns
    /// whether some was still going on then.
    pub fn check_work(&self, done: bool) -> bool {
        let refused = done && self.lacks_points_for_told();
        if refused {
            hit(Point::WorkRefused);
        }
        let cut = self.may_be_cut();
        self.with_ledger(|ledger| {
            if refused {
                ledger.is_refused();
            }
            if done { ledger.is_over(false, cut) } else { ledger.has_ended(false) }
        });
        self.ledger.as_ref().is_some_and(|ledger| lock(ledger).was_interrupted())
    }

    /// The request was dropped before it was polled.
    pub fn check_unpolled(&self) {
        self.with_ledger(|ledger| ledger.is_blank());
    }

    /// Whether the last thing that the observer was told of is the call of a loader, with all the keys that
    /// it was asked for, that the points do not cover.
    fn lacks_points_for_told(&self) -> bool {
        let Some((name, size)) = self.ledger.as_ref().and_then(|ledger| lock(ledger).not_started()) else { return false };
        let calls = lock(&self.calls);
        [false, true].into_iter().any(|shared| {
            let cost = self.model.loads[usize::from(shared)];
            name == typed::loader_name(shared, cost) && size == calls.asks[usize::from(shared)].wanted(shared).len() && !calls.meter.covers(u64::from(cost) * size as u64)
        })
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
        let before = self.with_meter(|meter, _| meter.refusal());
        if points == 0 {
            // It goes on whatever the answer is, and nothing it does then is taken.
            if before.is_some() && self.model.has_costs() {
                hit(if before == Some(Cut::Points) { Point::ScopeCharge } else { Point::PointsAfterCut });
                if scope.charge(0) {
                    self.fault(Class::Limits, "`Scope::charge` said yes to a request that was cut short".to_owned());
                }
            }
            return true;
        }
        hit(Point::ScopeCharge);
        let expected = self.with_meter(|meter, root| meter.charges(root, points));
        let charged = scope.charge(points);
        if charged != expected {
            self.fault(Class::Limits, format!("`Scope::charge` said {charged} of {points} points, where {expected} is right"));
        }
        if !charged {
            match before {
                None => self.refused(point),
                Some(Cut::Points) => {}
                Some(_) => hit(Point::PointsAfterCut),
            }
            // Nothing is charged from here on, not even nothing.
            if scope.charge(0) || scope.charge(1) {
                self.fault(Class::Limits, "`Scope::charge` said yes after it had said no".to_owned());
            }
        }
        charged
    }

    /// Points were refused at `point`, for the first time.
    fn refused(&self, point: Point) {
        hit(point);
        let calls = lock(&self.calls);
        if calls.in_flight > 0 {
            hit(Point::PointsInFlight);
        }
        if self.serial && calls.meter.spent > 0 && calls.arguments.scope > 0 {
            hit(Point::PointsSerial);
        }
    }

    /// The request returned to its executor. One that is cut short does not: it is ready in the same
    /// poll, whatever is in flight. `idle` says that nothing of it can run, so that it has got to all
    /// that waited.
    pub fn goes_past_a_cut(&self, idle: bool) {
        let cut = {
            let calls = lock(&self.calls);
            match (calls.meter.refusal(), self.refused_at_once(&calls)) {
                (Some(cut), _) => Some(cut.to_string()),
                (None, Err(text)) => Some(text),
                (None, Ok(Some(_))) => Some("an effect was refused the points for its frame".to_owned()),
                (None, Ok(None)) => self.refused_later(&calls, idle).filter(|_| idle).map(|point| format!("work was refused the points for it ({point:?})")),
            }
        };
        if let Some(cut) = cut {
            self.fault(Class::AfterCut, format!("the request is pending after it was cut short: {cut}"));
        }
    }

    /// The request, or the scope of a root field, is over. If the points did not cover an effect or
    /// the call of a loader, nobody was told, and it is found here from what did not start.
    fn settles(&self) {
        let mut fault = None;
        let found = {
            let calls = &mut *lock(&self.calls);
            if calls.meter.is_full() || self.between.load(Ordering::SeqCst) {
                return;
            }
            match self.refused_at_once(calls) {
                Ok(None) => {
                    let left = self.refused_later(calls, false);
                    if left.is_some() && (calls.meter.may_have_ended() || self.elsewhere.load(Ordering::SeqCst)) {
                        calls.meter.is_unsure();
                        return;
                    }
                    left.map(|point| (point, calls.arguments.root))
                }
                Ok(found) => found,
                Err(text) => {
                    fault = Some(text);
                    None
                }
            }
        };
        if let Some(text) = fault {
            self.fault(Class::Starts, text);
        }
        if let Some((point, root)) = found {
            if point == Point::PointsLoader {
                let told = |ledger: &mut Ledger| ledger.not_started().map(|_| ()).ok_or_else(|| "a loader was refused the points for a call, and the observer was not told of it".to_owned());
                self.with_ledger(told);
            }
            self.with_meter(|meter, _| meter.refuses_points(root));
            self.refused(point);
        }
    }

    /// The effect that was refused when its frame was opened. All that need nothing start then, in the
    /// order of the fields, and only a refusal keeps one from it: a stop is not looked at in between.
    fn refused_at_once(&self, calls: &Calls) -> Result<Option<(Point, Option<usize>)>, String> {
        for (position, place) in calls.places.iter().enumerate() {
            let fields = &self.model.positions[position].fields;
            let alone = self.serial && position == self.model.root;
            // A root field of a serial operation has the frame of the root to itself. If nothing was
            // seen of it, it is the next one that has an effect.
            let only = if !alone {
                None
            } else if calls.arguments.unseen {
                let next = |entry: &Entry| {
                    entry.when.is_some_and(|when| when.holds(self.model.conditions)) && self.starts[position][entry.field] != Starts::Unseen && !calls.meter.entered().contains(&entry.field)
                };
                self.model.positions[position].entries.iter().find(|entry| next(entry)).map(|entry| entry.field)
            } else {
                calls.arguments.root
            };
            for (frame, _) in place.frames.iter().enumerate() {
                let rows = place.firsts.get(frame + 1).unwrap_or(&place.framed) - place.firsts[frame];
                let mut refused = None;
                for (field, planned) in fields.iter().enumerate() {
                    let works = self.work[position].starts[field] && planned.links.needs.is_empty() && planned.links.provided_by.is_none();
                    if !works || self.starts[position][field] == Starts::Unseen || (alone && only != Some(field)) {
                        continue;
                    }
                    let started = match self.starts[position][field] {
                        Starts::Rows => place.called.get(field).is_some_and(|called| *called > place.firsts[frame]),
                        _ => place.started.get(field).is_some_and(|started| started.len() > frame),
                    };
                    let points = u64::from(planned.cost) * rows as u64;
                    match refused {
                        None if started => {}
                        None if calls.meter.covers(points) => {
                            return Err(format!("field {field} of position {position} did not start on frame {frame}, and the request had the {points} points for it"));
                        }
                        None => refused = Some(field),
                        Some(before) if started => return Err(format!("field {field} of position {position} started on frame {frame} after field {before} was refused")),
                        Some(_) => {}
                    }
                }
                if refused.is_some() {
                    let root = calls.arguments.root.filter(|_| !calls.arguments.unseen);
                    return Ok(Some((if alone { Point::PointsRoot } else { Point::PointsStart }, root)));
                }
            }
        }
        Ok(None)
    }

    /// Whether an effect that needs other fields or the call of a loader is left that the points do not
    /// cover. Such work starts when nothing else can run. Which of several is the first is not told: it
    /// makes no difference, as none of them started. `ready` asks for effects that have what they need.
    fn refused_later(&self, calls: &Calls, ready: bool) -> Option<Point> {
        for (position, place) in calls.places.iter().enumerate() {
            for (field, planned) in self.model.positions[position].fields.iter().enumerate() {
                if !self.work[position].starts[field] || planned.links.needs.is_empty() || self.starts[position][field] == Starts::Unseen {
                    continue;
                }
                let started = |frame: &usize| place.started.get(field).is_some_and(|started| started.contains(frame));
                let refused = |frame: usize| {
                    let rows = place.firsts.get(frame + 1).unwrap_or(&place.framed) - place.firsts[frame];
                    !calls.meter.covers(u64::from(planned.cost) * rows as u64)
                };
                let waits = |frame: usize| {
                    let (from, len) = place.frames[frame];
                    let there = |row: &usize| planned.links.needs.iter().all(|need| calls.reported[row * Model::MOST_FIELDS + need] > 0);
                    ready && (self.opaque[position] || !place.arrived[from..][..len].iter().all(there))
                };
                if (0..place.frames.len()).any(|frame| !started(&frame) && refused(frame) && !waits(frame)) {
                    return Some(Point::PointsDeferred);
                }
            }
        }
        for (shared, asks) in calls.asks.iter().enumerate() {
            if !calls.meter.covers(u64::from(self.model.loads[shared]) * asks.wanted(shared == 1).len() as u64) {
                return Some(Point::PointsLoader);
            }
        }
        None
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
        self.starts_waiting("a frame was opened");
        self.begins("a frame was opened");
        let mut calls = lock(&self.calls);
        if position != self.model.root {
            calls.meter.framed += rows;
        }
        let (framed, budget) = (calls.meter.framed, calls.meter.budget);
        if calls.meter.on && framed > budget {
            drop(calls);
            return self.fault(Class::Limits, format!("the frames have {framed} objects, and the budget is {budget}"));
        }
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
            let root = calls.arguments.root;
            for id in objects {
                for other in (0..planned.fields.len()).filter(|other| planned.leader(*other) == field) {
                    calls.meter.fails(root, id, other, false);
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
        self.is_over();
        self.with_ledger(|ledger| ledger.is_over(true, false));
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
        self.settles();
        let cut = self.may_be_cut();
        let calls = lock(&self.calls);
        let mut wrong = None;
        for (index, place) in calls.places.iter().enumerate() {
            // A root field of a serial operation has the frame of the root to itself.
            let alone = self.serial && index == self.model.root;
            let mut total = 0;
            for (field, seen) in self.starts[index].iter().enumerate() {
                let count = |by_field: &[usize]| by_field.get(field).copied().unwrap_or(0);
                let (found, expected) = match seen {
                    Starts::Unseen => continue,
                    Starts::Frames => (place.started.get(field).map_or(0, Vec::len), place.frames.len()),
                    Starts::Rows => (count(&place.called), place.framed),
                };
                let expected = if self.work[index].starts[field] { expected } else { 0 };
                total += found;
                if if alone || cut { found > expected } else { found != expected } {
                    wrong = Some(format!("the effect of field {field} at position {index} started {found} times ({seen:?}), where {expected} was right"));
                }
            }
            if alone && total > 1 {
                wrong = Some(format!("{total} root fields started in one scope"));
            }
        }
        drop(calls);
        if let Some(text) = wrong {
            self.fault(Class::Starts, text);
        }
    }

    /// A batcher starts what it was asked for, the last time at `asked`.
    pub fn released(&self, asked: usize) {
        let calls = lock(&self.calls);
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
