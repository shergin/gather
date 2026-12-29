//! What kernels report to while a request runs: the events that futures wait for, the values
//! whose drops are counted, and what was called. One [`Run`] serves one request, and kernels
//! find it as a context value.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use gather_engine::{ErrorKind, Failure, Response, RowId};

use crate::cover::{Point, hit};
use crate::model::{Failing, Model, Obj, Work};
use crate::reference;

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
    /// An effect started before what it needs was there, or read something else.
    Needs,
    /// An effect did not start exactly once on each frame of its position.
    Starts,
    /// A future was polled though nothing woke it.
    IdlePoll,
    /// A kernel was told something about its field that is not so.
    Told,
    /// A mistake that should panic did not, or not with its message.
    Blunder,
    /// A field's arguments are not the request's, or were made for nobody, or twice, or for another
    /// scope.
    Arguments,
    /// A loader was not called with the keys that were asked for, or twice with one.
    Loads,
    /// A plan in which nothing is stored was not written on the first poll, or opened a frame.
    PurePlan,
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
    /// An object for a field that was planned without a position.
    Homeless,
    /// A request without the variables that a field takes one of.
    Variables,
    /// A recipe that makes arguments of another type than the kernel reads. It is refused when
    /// the plan is finished.
    Recipe,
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
    object: usize,
    field: usize,
    at: usize,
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
}

impl Blunder {
    pub const ALL: [Blunder; 12] = [
        Blunder::File,
        Blunder::PastTheEnd,
        Blunder::Read,
        Blunder::Provided,
        Blunder::Kept,
        Blunder::Args,
        Blunder::Artifact,
        Blunder::Context,
        Blunder::Batcher,
        Blunder::Homeless,
        Blunder::Variables,
        Blunder::Recipe,
    ];

    /// What the panic says.
    pub fn message(self) -> &'static str {
        match self {
            Blunder::File => "rows do not match the position's type: the position holds `gather_check::model::Obj`, the rows are `gather_check::render::Stranger`",
            Blunder::PastTheEnd => "row out of range",
            Blunder::Read => "row type mismatch: the row is `gather_check::model::Obj`, read as `gather_check::render::Stranger`",
            Blunder::Provided => "fields besides its own: there is no field",
            Blunder::Kept => "no kept value of type `gather_check::render::Stranger` under that number",
            Blunder::Args => "has no arguments of type `gather_check::render::Stranger`",
            Blunder::Artifact => "has no artifact of type `gather_check::render::Stranger`",
            Blunder::Context => "no context value of type `gather_check::render::Stranger`",
            Blunder::Batcher => "a field the writer computes asked for something that needs the resolve phase",
            Blunder::Homeless => "yields objects but has no child position",
            Blunder::Variables => "the request has no context value of type `gather_check::rig::Variables`, which field",
            Blunder::Recipe => "takes arguments of type `gather_check::render::Given` and was given `gather_check::render::Stranger`",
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
    /// The number of the future.
    future: usize,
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
    at: u8,
    event: Option<usize>,
    /// The parts of the event, how many had happened at the last poll, and the waker of that.
    parts: Option<(Arc<Parts>, usize, Waker)>,
    polls: usize,
    token: Option<Token>,
    /// Whether nothing else is woken by the wakers it is given.
    own_waker: bool,
}

impl Future for Waiting<'_> {
    type Output = Token;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Token> {
        self.polls += 1;
        self.run.resting(self.id);
        while self.at < self.wait.steps() {
            match self.wait.step(self.at) {
                step @ (Step::Yield | Step::Cross) => {
                    self.at += 1;
                    if step == Step::Cross && self.run.waiting() > 0 {
                        hit(Point::CrossWake);
                        self.run.bring_about(&[0], false);
                    }
                    self.run.runnable(self.id);
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                Step::Event => {
                    let mut reactor = lock(&self.run.reactor);
                    let event = match self.event {
                        Some(event) => event,
                        None => {
                            reactor.events.push(Event::Waiting(Waiter { future: self.id, waker: cx.waker().clone(), parts: None }));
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
}

impl Waiting<'_> {
    /// Polls an event of two parts. Returns whether both have happened.
    fn poll_parts(&mut self, cx: &mut Context<'_>) -> bool {
        let Some((parts, seen, waker)) = &mut self.parts else {
            let parts = Arc::<Parts>::default();
            let mut reactor = lock(&self.run.reactor);
            reactor.events.push(Event::Waiting(Waiter { future: self.id, waker: cx.waker().clone(), parts: Some((parts.clone(), 0)) }));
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
    /// What the failure of a whole call made of fields, by object and field.
    overrides: HashMap<(usize, usize), String>,
}

/// What became of arguments. A scope has its own: those of a serial operation are told apart by
/// their root fields.
#[derive(Default)]
struct Arguments {
    /// The number of the scope, and its root field.
    scope: usize,
    root: Option<usize>,
    /// The fields whose kernels asked for them, by position and field.
    asked: HashSet<(usize, usize)>,
    /// The fields for which some were made, in this scope and in all before.
    made: HashSet<(usize, usize)>,
    before: HashSet<(usize, usize)>,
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
}

/// How a request runs, besides what its rendering says.
#[derive(Clone, Copy, Debug, Default)]
pub struct Manner {
    /// Whether events happen on other threads.
    pub threaded: bool,
    /// Whether it is a serial operation.
    pub serial: bool,
    pub blunder: Option<Blunder>,
    /// Whether a loader or a batch resolver returns a wrong number of results once.
    pub miscount: bool,
}

/// The context value that holds the request's variables.
pub struct Variables(pub crate::model::Variables);

/// The context value under which kernels find their run.
pub struct Shared(pub Arc<Run>);

impl Run {
    pub fn new(model: &Arc<Model>, meddles: bool, opaque: Vec<bool>, starts: Vec<Vec<Starts>>, manner: Manner) -> Run {
        let cells = model.nodes * Model::MOST_FIELDS;
        let calls = Calls { ran: vec![0; cells], rows: vec![0; model.nodes], reported: vec![0; cells], places: vec![Place::default(); model.positions.len()], ..Calls::default() };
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
            blunder: manner.blunder,
            made: AtomicBool::new(false),
            miscount: AtomicBool::new(manner.miscount),
            discards: AtomicBool::new(false),
            opaque,
            starts,
        };
        run.arrived(&model.data);
        run
    }

    pub fn model(&self) -> &Arc<Model> {
        &self.model
    }

    pub fn fault(&self, class: Class, text: String) {
        // These compare the times of things that happen on different threads.
        if self.threaded && matches!(class, Class::Early | Class::IdlePoll) {
            return;
        }
        lock(&self.faults).push(Fault { class, text });
    }

    /// The first thing found wrong.
    pub fn first_fault(&self) -> Option<Fault> {
        lock(&self.faults).first().cloned()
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

    pub fn wait(&self, wait: Wait) -> Waiting<'_> {
        let id = {
            let mut calls = lock(&self.calls);
            calls.futures += 1;
            calls.futures
        };
        Waiting { run: self, wait, id, at: 0, event: None, parts: None, polls: 0, token: Some(self.token()), own_waker: true }
    }

    /// Like [`wait`](Self::wait), for a task that waits for several things in turn: a late call
    /// of a waker given to one of them would wake the next.
    pub fn wait_in_task(&self, wait: Wait) -> Waiting<'_> {
        let mut waiting = self.wait(wait);
        waiting.own_waker = false;
        waiting
    }

    // ---- For the runner ------------------------------------------------------------------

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

    /// Brings about events, named by their place among those that something waits for. Places
    /// that are not there are passed over: another thread may have been faster.
    pub fn bring_about(&self, places: &[usize], twice: bool) {
        /// What is left to do for an event outside the lock.
        enum Then {
            Wake(Waiter),
            Part(usize, usize, Arc<Parts>, usize),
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
                    then.push(Then::Part(event, waiter.future, parts.clone(), *brought));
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
                    self.runnable(waiter.future);
                    waiter.waker
                }
                Then::Part(event, future, parts, part) => {
                    self.runnable(future);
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
        self.enters_scope(position, field);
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
        let arguments = &mut lock(&self.calls).arguments;
        if arguments.root.replace(field).is_some_and(|root| root != field) {
            let before = arguments.before.union(&arguments.made).copied().collect();
            *arguments = Arguments { scope: arguments.scope + 1, root: Some(field), before, ..Arguments::default() };
        }
    }

    /// The number of the scope that runs.
    pub fn scope(&self) -> usize {
        lock(&self.calls).arguments.scope
    }

    /// A kernel asks for the arguments of `field` of `position`.
    pub fn asks_for_arguments(&self, position: usize, field: usize) {
        self.enters_scope(position, field);
        let arguments = &mut lock(&self.calls).arguments;
        arguments.asked.insert((position, field));
        if arguments.made.contains(&(position, field)) {
            hit(Point::ArgumentAgain);
        }
    }

    /// The arguments of `field` of `position` are made: once in a scope, when a kernel of the field
    /// has asked for them. `unseen` says that its kernel is not seen asking. Returns the number of
    /// the scope.
    pub fn makes_arguments(&self, position: usize, field: usize, unseen: bool) -> usize {
        self.enters_scope(position, field);
        hit(Point::ArgumentMade);
        let at = (position, field);
        let fields = &self.model.positions[position];
        if fields.fields[field].links.provided_by.is_some() {
            hit(Point::ArgumentProvided);
        }
        let wrong = {
            let arguments = &mut lock(&self.calls).arguments;
            if arguments.before.contains(&at) {
                hit(Point::ArgumentAnew);
            }
            if !arguments.made.insert(at) {
                Some("made twice in one scope")
            } else if !self.work[position].starts[fields.leader(field)] {
                Some("made, and the field does not run")
            } else if !unseen && !arguments.asked.contains(&at) {
                Some("made, and no kernel asked for them")
            } else {
                None
            }
        };
        if let Some(what) = wrong {
            self.fault(Class::Arguments, format!("the arguments of field {field} of position {position} were {what}"));
        }
        self.scope()
    }

    /// The future with number `future` was woken.
    fn runnable(&self, future: usize) {
        let mut calls = lock(&self.calls);
        calls.clock += 1;
        let now = calls.clock;
        calls.runnable.push((future, now));
    }

    /// The future with number `future` is polled, or is gone.
    fn resting(&self, future: usize) {
        lock(&self.calls).runnable.retain(|(woken, _)| *woken != future);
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
        }
    }

    /// The row that `obj` was filed as, if it was.
    pub fn filed(&self, obj: &Obj) -> Option<RowId> {
        lock(&self.calls).filed.get(&obj.node.id).copied()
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
        let mut calls = lock(&self.calls);
        calls.clock += 1;
        let now = calls.clock;
        calls.reported[obj.node.id * Model::MOST_FIELDS + field] = now;
    }

    /// The time, for something that will be released.
    pub fn now(&self) -> usize {
        let mut calls = lock(&self.calls);
        calls.clock += 1;
        calls.clock
    }

    /// The number `id` stands for, by value.
    pub fn copy_of(&self, id: usize) -> Obj {
        Obj { node: self.model.catalog[id].clone(), token: Some(self.token()) }
    }

    /// A resolver of one object at a time is called for `obj`: for all of a frame, in order,
    /// before anything else happens.
    pub fn started_row(&self, position: usize, field: usize, obj: &Obj) {
        let mut calls = lock(&self.calls);
        let place = &mut calls.places[position];
        if place.called.is_empty() {
            place.called = vec![0; self.model.positions[position].fields.len()];
        }
        place.called[field] += 1;
        let expected = place.arrived.get(place.called[field] - 1).copied();
        drop(calls);
        if !self.opaque[position] && expected != Some(obj.node.id) {
            self.fault(Class::Frames, format!("field {field} of position {position} was resolved for object #{}, and it was the turn of {expected:?}", obj.node.id));
        }
    }

    /// `obj` asks a loader for `key`, for its field `field`. A load as data makes the loaded
    /// object a row, once for every row that asks or, if the loader is shared, once.
    pub fn asks(&self, shared: bool, key: &Key, field: usize, obj: &Obj, as_data: bool) {
        let mut calls = lock(&self.calls);
        let calls = &mut *calls;
        calls.clock += 1;
        let ask = Ask { key: key.clone(), object: obj.node.id, field, at: calls.clock };
        let asks = &mut calls.asks[usize::from(shared)];
        if let (Key::Object(id), true) = (key, as_data) && (!shared || asks.filed.insert(*id)) {
            calls.rows[*id] += 1;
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
    }

    /// A loader is called with `keys`. Returns who asked for them.
    pub fn loads(&self, shared: bool, keys: &[Key]) -> Vec<Ask> {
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
        let needs = &self.model.positions[position].fields[field].links.needs;
        let mut calls = lock(&self.calls);
        let missing: Vec<(usize, usize)> =
            rows.iter().flat_map(|row| needs.iter().map(|need| (*row, *need))).filter(|(row, field)| calls.reported[row * Model::MOST_FIELDS + field] == 0).collect();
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
            // Which objects a frame has is seen here first.
            Some(started.len())
        } else if needs.is_empty() { Some(started.len()).filter(|next| *next < place.frames.len() && fresh(next)) } else { (0..place.frames.len()).find(fresh) };
        if let Some(frame) = found {
            started.push(frame);
        }
        let text = found.is_none().then(|| format!("field {field} of position {position} started with objects {rows:?}. {:?} arrived there, in the frames {:?}", place.arrived, place.frames));
        drop(calls);
        if let Some(text) = text {
            self.fault(Class::Frames, text);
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

impl Calls {
    /// Something that the engine should have done before it starts what has waited since
    /// `since`. Things that wait are started together, so one of them may have brought about
    /// something else that can run; but not something that was there before the last of them
    /// began to wait.
    fn overtaken(&self, model: &Model, work: &[Work], opaque: &[bool], since: usize) -> Option<String> {
        if let Some((future, _)) = self.runnable.iter().find(|(_, woken)| *woken < since) {
            return Some(format!("future {future} had been woken and was not polled"));
        }
        for (index, (place, position)) in self.places.iter().zip(model.positions.iter()).enumerate() {
            if opaque[index] || place.frames.is_empty() || position.fields.iter().all(|field| field.links.needs.is_empty()) {
                continue;
            }
            let work = &work[index];
            for (number, field) in position.fields.iter().enumerate().filter(|(number, field)| work.starts[*number] && !field.links.needs.is_empty()) {
                for (frame, (from, len)) in place.frames.iter().enumerate() {
                    let there = |need: &usize| {
                        place.arrived[*from..][..*len].iter().all(|row| (1..since).contains(&self.reported[row * Model::MOST_FIELDS + *need]))
                    };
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

impl Run {
    /// A frame of `rows` objects was opened at `position`. A frame has all the objects that
    /// arrived since the last one.
    pub fn opened(&self, position: usize, rows: usize) {
        if self.serial && position == self.model.root {
            self.next_scope();
        }
        let mut calls = lock(&self.calls);
        let place = &mut calls.places[position];
        let arrived = place.arrived.len();
        let before = place.frames.last().map_or(0, |(from, len)| from + len);
        place.frames.push((before.min(arrived), rows.min(arrived - before.min(arrived))));
        // Then it is not known either how long this one waited.
        place.framed += rows;
        let since = place.waiting_since.take().filter(|_| !self.opaque[position]);
        let earlier = calls.places.iter().position(|other| other.waiting_since.is_some() && other.waiting_since < since);
        let overtaken = calls.overtaken(&self.model, &self.work, &self.opaque, since.unwrap_or(0));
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

    /// The next root field of a serial operation starts. Nothing of the one before is left but what
    /// its errors keep.
    fn next_scope(&self) {
        self.check_starts();
        let kept = lock(&self.drops.0).iter().filter(|fate| fate.drops == 0 && !fate.kept).count();
        if kept > 0 {
            self.fault(Class::Drops, format!("{kept} values were there when the next root field started"));
        }
        let mut calls = lock(&self.calls);
        let root = self.model.data.node.id;
        for id in (0..self.model.nodes).filter(|id| *id != root) {
            calls.rows[id] = 0;
            calls.ran[id * Model::MOST_FIELDS..][..Model::MOST_FIELDS].fill(0);
        }
        calls.reported.fill(0);
        calls.filed.clear();
        calls.delivered.clear();
        calls.asks = Default::default();
        calls.places.fill(Place::default());
        let place = &mut calls.places[self.model.root];
        place.arrived.push(root);
        place.waiting_since = Some(0);
    }

    /// Checks that every effect that the request wants was started once on every frame of its
    /// position: when a request has its response, or the scope of a root field ends.
    pub fn check_starts(&self) {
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
                if if alone { found > expected } else { found != expected } {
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
        let what = waiting.map(|position| format!("objects waited for a frame at position {position}")).or_else(|| calls.overtaken(&self.model, &self.work, &self.opaque, asked));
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
