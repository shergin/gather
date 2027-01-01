//! Requests for a tokio runtime: many objects whose resolvers wait for something, each in its own
//! future, and then load by key. A log says what the loaders were asked and when.
//!
//! Used by the tests in `check/tests/runtime.rs` and by `check/examples/runtime.rs`.

// The tests and the example use a part of this each.
#![allow(dead_code)]

use std::future::{Future, poll_fn, ready};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Wake, Waker};
use std::time::Duration;

use manifold::engine::Context;
use manifold::{Failure, Load, Loaded, Loader, Lookup, Operation, Request, Resource, Response, Ty};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{unconstrained, yield_now};
use tokio::time::{Instant, sleep, sleep_until};

/// What a parent's resolver waits for before it loads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Before {
    /// A future that is ready at once.
    Ready,
    /// A timer: parent `n` sleeps `(n % kinds + 1) * unit`.
    Sleep { unit: Duration, kinds: u32 },
    /// `yield_now`, this many times.
    Yield(usize),
    /// Every other parent yields this many times, and the rest load at once.
    HalfYield(usize),
    /// A `oneshot` whose value was sent before.
    Oneshot,
    /// A `sleep` whose deadline has passed.
    Elapsed,
    /// An `mpsc` channel with a message waiting.
    Mpsc,
    /// A service in a task of its own, which answers all it was asked after one delay.
    Together(Duration),
    /// The same service, which has every answer sent by a task of its own.
    Spread(Duration),
    /// The same service on a thread outside the runtime.
    Outside(Duration),
    /// A service that answers each request after a delay of its own, of 1 to 5 of the unit.
    Jittered(Duration),
    /// A service in a task of its own, which answers all parents at once as soon as the last of
    /// them has asked.
    Served,
}

/// How the loads reach the loader.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Through {
    /// `Lookup::get(key).await`.
    Get,
    /// `Lookup::one(key)`: no future per parent, and nothing is waited for before.
    One,
    /// The parent waits and is an object then, whose field is `Lookup::one(key)`. While the load waits
    /// for its call nothing of it is in flight, as `Lookup::get` is.
    Below,
    /// A resolver that takes every parent of the frame, and nothing is waited for before.
    Batch,
}

/// A field beside the parents that waits for something too, so that a request that a wake has
/// brought to the point of loading has more in flight, or not.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Beside {
    Nothing,
    /// It is answered with the parents.
    Early,
    /// It is answered when the loader is called.
    Late,
}

/// What else the runtime runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Busy {
    Idle,
    /// Tasks that do nothing but `yield_now`, two for each worker.
    Yielding,
    /// Tasks that work for this long and start another one like them, this many for each worker.
    Short(usize, Duration),
}

#[derive(Clone, Copy, Debug)]
pub struct Scenario {
    pub before: Before,
    pub through: Through,
    pub rows: usize,
    /// 1, or 2: every loaded object waits and loads again.
    pub levels: usize,
    /// How long a call of the loader takes. Zero: it is ready at once.
    pub call: Duration,
    pub beside: Beside,
    /// Whether the request lets company arrive before it starts what waits.
    pub patient: bool,
    /// Whether the request runs without tokio's cooperative budget.
    pub unconstrained: bool,
}

impl Scenario {
    pub fn new(before: Before, rows: usize) -> Self {
        Scenario { before, through: Through::Get, rows, levels: 1, call: Duration::ZERO, beside: Beside::Nothing, patient: false, unconstrained: false }
    }

    pub fn through(self, through: Through) -> Self {
        Scenario { through, ..self }
    }

    pub fn beside(self, beside: Beside) -> Self {
        Scenario { beside, ..self }
    }

    pub fn levels(self, levels: usize) -> Self {
        Scenario { levels, ..self }
    }

    pub fn patient(self) -> Self {
        Scenario { patient: true, ..self }
    }

    pub fn unconstrained(self) -> Self {
        Scenario { unconstrained: true, ..self }
    }
}

/// One call of a loader.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Call {
    pub level: usize,
    pub keys: usize,
    /// The poll of the request that made the call, counted from 1.
    pub poll: usize,
    /// How many waits had ended when the call was made, in all levels.
    pub passed: usize,
    /// How many answers the service had sent.
    pub sent: usize,
}

#[derive(Default)]
struct Log {
    polls: AtomicUsize,
    waits: AtomicUsize,
    passed: AtomicUsize,
    sent: AtomicUsize,
    calls: Mutex<Vec<Call>>,
}

impl Log {
    fn call(&self, level: usize, keys: usize) {
        let call = Call { level, keys, poll: self.polls.load(Relaxed), passed: self.passed.load(Relaxed), sent: self.sent.load(Relaxed) };
        self.calls.lock().unwrap().push(call);
    }
}

pub struct Outcome {
    pub calls: Vec<Call>,
    /// How often the request was polled.
    pub polls: usize,
    /// How often the parents' waits were polled, all together.
    pub waits: usize,
    /// How many polls left the request pending and woken: by itself, or by another thread at that
    /// very time.
    pub turns: usize,
    /// How long it took, together, until it was polled again after those.
    pub turning: Duration,
    /// From the first poll of the request to its response.
    pub took: Duration,
}

// ---------------------------------------------------------------------------------------
// The data, the loader and the resolvers.
// ---------------------------------------------------------------------------------------

struct Root(Vec<Item>);

impl Root {
    fn items(&self) -> &[Item] {
        &self.0
    }
}

/// Waits beside the parents.
async fn beside(_: &Root, bed: &Bed) -> i64 {
    let receiver = bed.beside.lock().unwrap().take().expect("the field is resolved once");
    receiver.await.expect("somebody answers")
}

/// What the field beside the parents is.
const BESIDE: i64 = -1;

struct Item {
    id: i64,
}

type Ask = (i64, oneshot::Sender<i64>);

/// What the resolvers of one request share.
struct Bed {
    before: Before,
    call: Duration,
    log: Arc<Log>,
    beside: Mutex<Option<oneshot::Receiver<i64>>>,
    service: Option<mpsc::UnboundedSender<Ask>>,
}

impl Resource for Bed {}

impl Bed {
    async fn load(&self, level: usize, keys: usize) {
        self.log.call(level, keys);
        if !self.call.is_zero() {
            sleep(self.call).await;
        }
    }

    async fn wait(&self, id: i64) {
        let mut wait = pin!(self.wait_for(id));
        let counted = poll_fn(|cx| {
            self.log.waits.fetch_add(1, Relaxed);
            wait.as_mut().poll(cx)
        });
        counted.await;
        self.log.passed.fetch_add(1, Relaxed);
    }

    async fn wait_for(&self, id: i64) {
        match self.before {
            Before::Ready => ready(()).await,
            Before::Sleep { unit, kinds } => sleep(unit * (id as u32 % kinds + 1)).await,
            Before::Yield(times) => yields(times).await,
            Before::HalfYield(times) => yields(if id % 2 == 0 { 0 } else { times }).await,
            Before::Oneshot => {
                let (sender, receiver) = oneshot::channel();
                sender.send(id).expect("the receiver is here");
                receiver.await.expect("the value was sent");
            }
            Before::Elapsed => sleep_until(Instant::now() - Duration::from_millis(5)).await,
            Before::Mpsc => {
                let (sender, mut receiver) = mpsc::channel(1);
                sender.try_send(id).expect("there is room for one");
                receiver.recv().await.expect("the message was sent");
            }
            Before::Together(_) | Before::Spread(_) | Before::Outside(_) | Before::Jittered(_) | Before::Served => {
                let (sender, receiver) = oneshot::channel();
                self.service.as_ref().expect("the service runs").send((id, sender)).expect("the service listens");
                receiver.await.expect("the service answers");
            }
        }
    }
}

async fn yields(times: usize) {
    for _ in 0..times {
        yield_now().await;
    }
}

/// The loader of one level: the log, how long a call takes, and what its first call answers.
struct ItemList<const LEVEL: usize>(Arc<Log>, Duration, Mutex<Option<oneshot::Sender<i64>>>);

impl<const LEVEL: usize> Loader for ItemList<LEVEL> {
    type Key = i64;
    type Value = Item;

    async fn load(&self, ids: &[i64]) -> Vec<Loaded<Item>> {
        self.0.call(LEVEL, ids.len());
        if let Some(sender) = self.2.lock().unwrap().take() {
            let _ = sender.send(BESIDE);
        }
        if !self.1.is_zero() {
            sleep(self.1).await;
        }
        ids.iter().map(|&id| Loaded::Found(Item { id })).collect()
    }
}

/// Waits, then loads.
async fn item<const LEVEL: usize>(parent: &Item, bed: &Bed, items: Lookup<'_, ItemList<LEVEL>>) -> Result<Item, Failure> {
    bed.wait(parent.id).await;
    Ok(Item { id: items.get(parent.id).await?.map_or(0, |item| item.id) })
}

async fn id<const LEVEL: usize>(parent: &Item, bed: &Bed, items: Lookup<'_, ItemList<LEVEL>>) -> Result<i64, Failure> {
    Ok(item(parent, bed, items).await?.id)
}

async fn below(parent: &Item, bed: &Bed) -> Item {
    bed.wait(parent.id).await;
    Item { id: parent.id }
}

fn one(parent: &Item, items: Lookup<ItemList<1>>) -> Load<ItemList<1>> {
    items.load(parent.id)
}

async fn batch(parents: Vec<&Item>, bed: &Bed) -> Vec<i64> {
    bed.load(1, parents.len()).await;
    parents.iter().map(|parent| parent.id).collect()
}

// ---------------------------------------------------------------------------------------
// The service.
// ---------------------------------------------------------------------------------------

fn answer(asked: Vec<Ask>, log: &Log) {
    for (id, sender) in asked {
        log.sent.fetch_add(1, Relaxed);
        let _ = sender.send(id);
    }
}

fn drain(first: Ask, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Vec<Ask> {
    let mut asked = vec![first];
    asked.extend(std::iter::from_fn(|| asks.try_recv().ok()));
    asked
}

/// Starts the service that `before` asks for, for this many parents. It ends when the request has
/// dropped the sender. `Before::Served` answers `beside` with the parents.
fn serve(before: Before, rows: usize, mut beside: Option<oneshot::Sender<i64>>, log: Arc<Log>) -> Option<mpsc::UnboundedSender<Ask>> {
    let (sender, mut asks) = mpsc::unbounded_channel::<Ask>();
    match before {
        Before::Together(delay) => drop(tokio::spawn(async move {
            while let Some(first) = asks.recv().await {
                sleep(delay).await;
                answer(drain(first, &mut asks), &log);
            }
        })),
        Before::Spread(delay) => drop(tokio::spawn(async move {
            while let Some(first) = asks.recv().await {
                sleep(delay).await;
                for ask in drain(first, &mut asks) {
                    let log = Arc::clone(&log);
                    tokio::spawn(async move { answer(vec![ask], &log) });
                }
            }
        })),
        Before::Outside(delay) => drop(std::thread::spawn(move || {
            while let Some(first) = asks.blocking_recv() {
                std::thread::sleep(delay);
                answer(drain(first, &mut asks), &log);
            }
        })),
        Before::Jittered(unit) => drop(tokio::spawn(async move {
            while let Some(ask) = asks.recv().await {
                let log = Arc::clone(&log);
                tokio::spawn(async move {
                    sleep(unit * (ask.0 as u32 * 7 % 5 + 1)).await;
                    answer(vec![ask], &log);
                });
            }
        })),
        Before::Served => drop(tokio::spawn(async move {
            let mut asked = Vec::with_capacity(rows);
            while let Some(ask) = asks.recv().await {
                asked.push(ask);
                if asked.len() == rows {
                    asked.extend(beside.take().map(|sender| (BESIDE, sender)));
                    answer(std::mem::take(&mut asked), &log);
                }
            }
        })),
        _ => return None,
    }
    Some(sender)
}

// ---------------------------------------------------------------------------------------
// Other work.
// ---------------------------------------------------------------------------------------

/// Other work of a runtime, until it is dropped.
pub struct Work(Arc<AtomicBool>);

impl Drop for Work {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

/// Keeps `runtime`, which has this many workers, `busy`.
pub fn keep_busy(runtime: &Runtime, workers: usize, busy: Busy) -> Work {
    fn short(over: Arc<AtomicBool>, time: Duration) {
        tokio::spawn(async move {
            let start = std::time::Instant::now();
            while start.elapsed() < time {
                std::hint::spin_loop();
            }
            if !over.load(Relaxed) {
                short(over, time);
            }
        });
    }
    let over = Arc::<AtomicBool>::default();
    let _guard = runtime.enter();
    match busy {
        Busy::Idle => {}
        Busy::Yielding => (0..2 * workers).for_each(|_| {
            let over = over.clone();
            tokio::spawn(async move {
                while !over.load(Relaxed) {
                    yield_now().await;
                }
            });
        }),
        Busy::Short(tasks, time) => (0..tasks * workers).for_each(|_| short(over.clone(), time)),
    }
    Work(over)
}

// ---------------------------------------------------------------------------------------
// Polls that end with a wake-up.
// ---------------------------------------------------------------------------------------

/// Passes wake-ups on, and remembers them.
struct Watch {
    woken: AtomicBool,
    task: Waker,
}

impl Wake for Watch {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Relaxed);
        self.task.wake_by_ref();
    }
}

// ---------------------------------------------------------------------------------------
// One request.
// ---------------------------------------------------------------------------------------

/// Runs the request as a task of `runtime` and checks its answer.
pub fn run(runtime: &Runtime, scenario: Scenario) -> Outcome {
    let Scenario { before, through, rows, levels, call, beside: company, patient, unconstrained: free } = scenario;
    let mut b = Operation::builder();
    let (root, parent, leaf) = (b.position::<Root>(), b.position::<Item>(), b.position::<Item>());
    b.field(root, "items", parent.list(), Root::items);
    match through {
        Through::One => drop(b.field(parent, "a", leaf.object(), one)),
        Through::Below => {
            let last = b.position::<Item>();
            b.field(parent, "a", leaf.object(), below);
            b.field(leaf, "b", last.object(), one);
            b.field(last, "c", Ty::INT, |item: &Item| item.id);
        }
        Through::Batch => drop(b.field(parent, "a", Ty::INT, batch)),
        Through::Get if levels == 1 => drop(b.field(parent, "a", Ty::INT, id::<1>)),
        Through::Get => {
            b.field(parent, "a", leaf.object(), item::<1>);
            b.field(leaf, "b", Ty::INT, id::<2>);
        }
    }
    if company != Beside::Nothing {
        b.field(root, "beside", Ty::INT, beside);
    }
    if through == Through::One {
        b.field(leaf, "b", Ty::INT, |item: &Item| item.id);
    }
    let operation = b.build();
    let nested = levels == 2 || through == Through::One;
    let parent = |id: usize| match through {
        Through::Below => format!(r#"{{"a":{{"b":{{"c":{id}}}}}}}"#),
        _ if nested => format!(r#"{{"a":{{"b":{id}}}}}"#),
        _ => format!(r#"{{"a":{id}}}"#),
    };
    let expected: Vec<String> = (0..rows).map(parent).collect();
    let last = if company == Beside::Nothing { String::new() } else { format!(r#","beside":{BESIDE}"#) };
    let expected = format!(r#"{{"items":[{}]{last}}}"#, expected.join(","));

    let log = Arc::new(Log::default());
    let data = Root((0..rows as i64).map(|id| Item { id }).collect());
    let (response, took, turns, turning) = runtime.block_on(async {
        let (sender, receiver) = oneshot::channel();
        let (early, late) = if company == Beside::Early { (Some(sender), None) } else { (None, Some(sender)) };
        let service = serve(before, rows, early, Arc::clone(&log));
        let bed = Bed { before, call, log: Arc::clone(&log), beside: Mutex::new(Some(receiver)), service };
        let first = ItemList::<1>(Arc::clone(&log), call, Mutex::new(late));
        let context = Context::new().with(bed).with(first).with(ItemList::<2>(Arc::clone(&log), call, Mutex::default()));
        let log = Arc::clone(&log);
        let request = async move {
            let start = std::time::Instant::now();
            let mut request = pin!(operation.execute(root, &data, if patient { Request::new(&context).patient() } else { Request::new(&context) }));
            let (mut turns, mut turning, mut left) = (0, Duration::ZERO, None::<std::time::Instant>);
            let mut watch: Option<(Arc<Watch>, Waker)> = None;
            let response = poll_fn(|cx| {
                turning += left.take().map_or(Duration::ZERO, |left| left.elapsed());
                log.polls.fetch_add(1, Relaxed);
                if !watch.as_ref().is_some_and(|(watch, _)| watch.task.will_wake(cx.waker())) {
                    let new = Arc::new(Watch { woken: AtomicBool::new(false), task: cx.waker().clone() });
                    watch = Some((Arc::clone(&new), Waker::from(new)));
                }
                let (watch, waker) = watch.as_ref().expect("it was just made");
                watch.woken.store(false, Relaxed);
                let poll = request.as_mut().poll(&mut TaskContext::from_waker(waker));
                if poll.is_pending() && watch.woken.load(Relaxed) {
                    turns += 1;
                    left = Some(std::time::Instant::now());
                }
                poll
            });
            let response: Response = response.await;
            (response, start.elapsed(), turns, turning)
        };
        let request = if free { tokio::spawn(unconstrained(request)) } else { tokio::spawn(request) };
        request.await.expect("the request does not panic")
    });
    assert!(response.errors.is_empty(), "{scenario:?}: {:?}", response.errors);
    assert!(response.data == expected.as_bytes(), "{scenario:?}: a wrong answer");
    let calls = log.calls.lock().unwrap().clone();
    let asked: usize = calls.iter().map(|call| call.keys).sum();
    assert_eq!(asked, rows * levels, "{scenario:?}: each key is sent once");
    Outcome { calls, polls: log.polls.load(Relaxed), waits: log.waits.load(Relaxed), turns, turning, took }
}
