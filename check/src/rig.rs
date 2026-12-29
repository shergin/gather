//! What kernels report to while a request runs: the events that futures wait for, the values
//! whose drops are counted, and what was called. One [`Run`] serves one request, and kernels
//! find it as a context value.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use crate::cover::{Point, hit};
use crate::model::{Model, Obj};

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
    /// A kernel of a field that is not included ran.
    CalledExcluded,
    /// A value was dropped twice or not at all.
    Drops,
    /// A frame does not have the rows that arrived, in the order in which they did, or it was
    /// not its turn.
    Frames,
    /// A frame was opened while something else could run.
    Early,
    /// A future was polled though nothing woke it.
    IdlePoll,
    /// A kernel was told something about its field that is not so.
    Told,
    /// A plan in which nothing is stored was not written on the first poll, or opened a frame.
    PurePlan,
}

/// Something found wrong while a request ran.
#[derive(Clone, Debug)]
pub struct Fault {
    pub class: Class,
    pub text: String,
}

// ---- Drops ------------------------------------------------------------------------------

/// How often each token was dropped, by the order in which they were made.
#[derive(Clone, Default)]
struct Drops(Arc<Mutex<Vec<u8>>>);

/// Part of a value that a kernel hands over, or of a future.
pub struct Token {
    index: usize,
    drops: Drops,
}

impl Drop for Token {
    fn drop(&mut self) {
        let mut drops = lock(&self.drops.0);
        drops[self.index] = drops[self.index].saturating_add(1);
    }
}

// ---- Events -----------------------------------------------------------------------------

enum Event {
    /// A future waits for it: its number and its waker.
    Waiting(usize, Waker),
    Happened,
    /// The future that waited is gone, or knows that the event happened.
    Over,
}

#[derive(Default)]
struct Reactor {
    events: Vec<Event>,
    /// The events that something waits for, by number, in the order in which they were made.
    waiting: Vec<usize>,
    /// Wakers of futures that have ended.
    late: Vec<Waker>,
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
    /// Brings about the first event that another future waits for, and then yields.
    Cross,
}

impl Wait {
    /// How many times it is pending, not counting polls that nothing woke it for.
    pub fn steps(self) -> u8 {
        self.0 & 3
    }

    fn step(self, at: u8) -> Step {
        match self.0 >> (2 + 2 * at) & 3 {
            0 | 1 => Step::Event,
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
                            reactor.events.push(Event::Waiting(self.id, cx.waker().clone()));
                            let event = reactor.events.len() - 1;
                            reactor.waiting.push(event);
                            drop(reactor);
                            self.event = Some(event);
                            return Poll::Pending;
                        }
                    };
                    if let Event::Waiting(_, waker) = &mut reactor.events[event] {
                        *waker = cx.waker().clone();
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
            }
        }
        // Whoever holds a clone of this waker may still call it.
        if self.own_waker && self.wait.steps() > 0 {
            lock(&self.run.reactor).late.push(cx.waker().clone());
        }
        Poll::Ready(self.token.take().expect("a future is not polled after it is ready"))
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.run.resting(self.id);
        let Some(event) = self.event else { return };
        let mut reactor = lock(&self.run.reactor);
        if let Event::Waiting(_, waker) = std::mem::replace(&mut reactor.events[event], Event::Over) {
            reactor.waiting.retain(|waiting| *waiting != event);
            reactor.late.push(waker);
        }
    }
}

// ---- Calls and frames -------------------------------------------------------------------

#[derive(Default)]
struct Calls {
    /// Counts arrivals and wake-ups, to tell which came first.
    clock: usize,
    /// The number of futures made.
    futures: usize,
    /// The futures that were woken and not polled since, each with the time of the wake-up.
    runnable: Vec<(usize, usize)>,
    /// When the first of the objects arrived that are in no frame yet, by position.
    waiting_since: Vec<Option<usize>>,
    /// How often the kernel of each field ran for each object.
    ran: Vec<u8>,
    /// The objects that were reported at each position, in order.
    arrived: Vec<Vec<usize>>,
    /// How many of them each frame took, by position.
    opened: Vec<Vec<usize>>,
    /// How many of them each effect was started with.
    started: Vec<Vec<usize>>,
}

pub struct Run {
    drops: Drops,
    reactor: Mutex<Reactor>,
    calls: Mutex<Calls>,
    faults: Mutex<Vec<Fault>>,
}

impl Run {
    pub fn new(model: &Model) -> Run {
        let positions = model.positions.len();
        let mut arrived = vec![Vec::new(); positions];
        arrived[model.root].push(model.data.node.id);
        let mut waiting_since = vec![None; positions];
        waiting_since[model.root] = Some(0);
        let calls = Calls {
            waiting_since,
            ran: vec![0; model.nodes * Model::MOST_FIELDS],
            arrived,
            opened: vec![Vec::new(); positions],
            started: model.positions.iter().map(|position| vec![0; position.fields.len()]).collect(),
            ..Calls::default()
        };
        Run { drops: Drops::default(), reactor: Mutex::default(), calls: Mutex::new(calls), faults: Mutex::default() }
    }

    pub fn fault(&self, class: Class, text: String) {
        lock(&self.faults).push(Fault { class, text });
    }

    /// The first thing found wrong.
    pub fn first_fault(&self) -> Option<Fault> {
        lock(&self.faults).first().cloned()
    }

    pub fn token(&self) -> Token {
        let mut drops = lock(&self.drops.0);
        drops.push(0);
        Token { index: drops.len() - 1, drops: self.drops.clone() }
    }

    /// `obj` by value: the same object, whose drop is counted.
    pub fn copy(&self, obj: &Obj) -> Obj {
        Obj { node: obj.node.clone(), token: Some(self.token()) }
    }

    /// Checks that every token was dropped once.
    pub fn check_drops(&self) -> Result<(), Fault> {
        let drops = lock(&self.drops.0);
        match drops.iter().position(|times| *times != 1) {
            None => Ok(()),
            Some(token) => Err(Fault { class: Class::Drops, text: format!("value {token} of {} was dropped {} times", drops.len(), drops[token]) }),
        }
    }

    pub fn wait(&self, wait: Wait) -> Waiting<'_> {
        let id = {
            let mut calls = lock(&self.calls);
            calls.futures += 1;
            calls.futures
        };
        Waiting { run: self, wait, id, at: 0, event: None, polls: 0, token: Some(self.token()), own_waker: true }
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

    /// Brings about events, named by their place among those that something waits for.
    pub fn bring_about(&self, places: &[usize], twice: bool) {
        let wakers: Vec<(usize, Waker)> = {
            let mut reactor = lock(&self.reactor);
            let events: Vec<usize> = places.iter().map(|place| reactor.waiting[*place]).collect();
            reactor.waiting.retain(|event| !events.contains(event));
            let happen = |event: usize| match std::mem::replace(&mut reactor.events[event], Event::Happened) {
                Event::Waiting(future, waker) => (future, waker),
                _ => unreachable!("only events that something waits for are in the list"),
            };
            events.into_iter().map(happen).collect()
        };
        // The lock is released: a waker may do anything.
        for (future, waker) in wakers {
            self.runnable(future);
            if twice {
                hit(Point::TwiceWoken);
                waker.wake_by_ref();
            }
            waker.wake();
        }
    }

    /// Calls the wakers of futures that have ended.
    pub fn wake_late(&self) {
        let late = std::mem::take(&mut lock(&self.reactor).late);
        if !late.is_empty() {
            hit(Point::LateWake);
        }
        late.into_iter().for_each(Waker::wake);
    }

    /// How many frames were opened at each position.
    pub fn frames(&self) -> Vec<usize> {
        lock(&self.calls).opened.iter().map(Vec::len).collect()
    }

    // ---- For kernels ---------------------------------------------------------------------

    /// The kernel of `field` runs for `obj`.
    pub fn called(&self, field: usize, obj: &Obj) {
        let ran = {
            let mut calls = lock(&self.calls);
            let ran = &mut calls.ran[obj.node.id * Model::MOST_FIELDS + field];
            *ran = ran.saturating_add(1);
            *ran
        };
        if ran == 2 {
            self.fault(Class::CalledTwice, format!("field {field} of position {} ran twice for object #{}", obj.node.position, obj.node.id));
        }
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
        let mut calls = lock(&self.calls);
        calls.clock += 1;
        let now = calls.clock;
        calls.arrived[obj.node.position].push(obj.node.id);
        calls.waiting_since[obj.node.position].get_or_insert(now);
    }

    /// The effect of `field` at `position` starts with the objects `rows`.
    pub fn started(&self, position: usize, field: usize, rows: &[usize]) {
        let mut calls = lock(&self.calls);
        let from = calls.started[position][field];
        let to = from + rows.len();
        calls.started[position][field] = to;
        let expected = calls.arrived[position].get(from..to);
        if expected != Some(rows) {
            let arrived = &calls.arrived[position];
            let text = format!("field {field} of position {position} started with objects {rows:?}, and {arrived:?} arrived there, {from} of them in earlier frames");
            drop(calls);
            self.fault(Class::Frames, text);
        }
    }
}

impl Run {
    /// A frame of `rows` objects was opened at `position`. A frame has all the objects that
    /// arrived since the last one.
    pub fn opened(&self, position: usize, rows: usize) {
        let mut calls = lock(&self.calls);
        let before: usize = calls.opened[position].iter().sum();
        let arrived = calls.arrived[position].len();
        calls.opened[position].push(rows);
        let since = calls.waiting_since[position].take();
        let earlier = calls.waiting_since.iter().position(|other| other.is_some() && *other < since);
        // Frames are opened together, so a future may have been woken by the start of another
        // one. What was woken before the first object arrived was woken before all of them.
        let overtaken = calls.runnable.iter().any(|(_, woken)| Some(*woken) < since);
        drop(calls);
        if rows == 0 || before + rows != arrived {
            self.fault(Class::Frames, format!("a frame of {rows} was opened at position {position}, where {arrived} objects arrived, {before} of them in earlier frames"));
        }
        if let Some(earlier) = earlier {
            self.fault(Class::Frames, format!("a frame was opened at position {position} before one at position {earlier}, where objects had waited for longer"));
        }
        if overtaken {
            self.fault(Class::Early, format!("a frame was opened at position {position} while a future that had been woken was not polled"));
        }
    }
}
