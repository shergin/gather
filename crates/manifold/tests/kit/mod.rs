//! What the tests of loads, the driver and unwinding share: a harness, futures the test
//! controls, and a recording loader.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, mpsc};
use std::task::{self, Poll, Wake, Waker};
use std::thread::Thread;
use std::time::Duration;

use manifold::*;

// ---- Harness ----------------------------------------------------------------------------

/// The data, and each error as `message @ path`.
pub fn text(response: &Response) -> (String, Vec<String>) {
    let errors = response.errors.iter().map(|e| format!("{} @ {}", e.message, e.path_json())).collect();
    (String::from_utf8(response.data.clone()).unwrap(), errors)
}

#[track_caller]
pub fn check(response: &Response, data: &str, errors: &[&str]) {
    let (found, found_errors) = text(response);
    assert_eq!(found, data);
    assert_eq!(found_errors, errors);
}

/// An operation with its root position.
pub struct Op<R> {
    pub operation: Operation,
    pub at: At<R>,
}

impl<R: AnyRow> Op<R> {
    pub fn new(b: OperationBuilder, at: At<R>) -> Self {
        Op { operation: b.build(), at }
    }

    #[track_caller]
    pub fn start<'a>(&'a self, root: &'a R, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a {
        self.operation.execute(self.at, root, request)
    }

    #[track_caller]
    pub fn run(&self, root: &R) -> Response {
        block_on(self.start(root, Request::default()))
    }

    #[track_caller]
    pub fn run_with(&self, root: &R, context: &Context) -> Response {
        block_on(self.start(root, Request::new(context)))
    }

    /// Runs the operation as a mutation.
    #[track_caller]
    pub fn run_serial(&self, root: &R, request: Request<'_>) -> Response {
        block_on(self.operation.execute_serial(self.at, root, request))
    }

    /// The request as a task that the test polls.
    #[track_caller]
    pub fn task<'a>(&'a self, root: &'a R, context: &'a Context) -> Stepped<'a, Response> {
        Stepped::new(self.start(root, Request::new(context)))
    }
}

/// Counts the frames opened at each position, with their rows.
#[derive(Default)]
pub struct Frames(Mutex<Vec<(Pos, usize)>>);

impl Observer for Frames {
    fn frame(&self, pos: Pos, rows: usize) {
        self.0.lock().unwrap().push((pos, rows));
    }
}

impl Frames {
    /// The number of rows of each frame opened at `at`, in order.
    pub fn at<P>(&self, at: At<P>) -> Vec<usize> {
        self.0.lock().unwrap().iter().filter(|(pos, _)| *pos == at.pos()).map(|(_, rows)| *rows).collect()
    }
}

struct Unpark(Thread, AtomicBool);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.1.store(true, SeqCst);
        self.0.unpark();
    }
}

/// How long a request may wait for a wake-up before a test calls it lost. Under Miri time
/// runs differently.
const PATIENCE: Duration = Duration::from_secs(if cfg!(miri) { 600 } else { 5 });

/// Polls `future` when it is woken, and only then. A wake-up that never comes is a panic.
#[track_caller]
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let unpark = Arc::new(Unpark(std::thread::current(), AtomicBool::new(true)));
    let waker = Waker::from(unpark.clone());
    loop {
        while !unpark.1.swap(false, SeqCst) {
            let since = std::time::Instant::now();
            std::thread::park_timeout(PATIENCE);
            assert!(unpark.1.load(SeqCst) || since.elapsed() < PATIENCE, "the request hangs: nothing woke it");
        }
        if let Poll::Ready(value) = future.as_mut().poll(&mut task::Context::from_waker(&waker)) {
            return value;
        }
    }
}

/// Runs `test` on a thread of its own and fails if it takes too long: for a test that could
/// deadlock or spin inside one poll.
#[track_caller]
pub fn in_time(test: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        test();
        done.send(()).unwrap();
    });
    match finished.recv_timeout(PATIENCE * 2) {
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("the test hangs"),
        _ => {
            if let Err(panic) = thread.join() {
                std::panic::resume_unwind(panic);
            }
        }
    }
}

/// The task's waker: records that it was woken.
#[derive(Default)]
struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, SeqCst);
    }
}

/// An executor for one future, driven step by step by the test.
pub struct Stepped<'f, T> {
    future: Pin<Box<dyn Future<Output = T> + 'f>>,
    flag: Arc<Flag>,
}

impl<'f, T> Stepped<'f, T> {
    pub fn new(future: impl Future<Output = T> + 'f) -> Self {
        Stepped { future: Box::pin(future), flag: Arc::default() }
    }

    /// Polls once.
    pub fn poll(&mut self) -> Poll<T> {
        self.flag.0.store(false, SeqCst);
        let waker = Waker::from(Arc::clone(&self.flag));
        self.future.as_mut().poll(&mut task::Context::from_waker(&waker))
    }

    pub fn is_woken(&self) -> bool {
        self.flag.0.load(SeqCst)
    }

    /// Polls for as long as the task is woken: until it finishes or waits for an event.
    pub fn settle(&mut self) -> Poll<T> {
        loop {
            match self.poll() {
                Poll::Pending if self.is_woken() => {}
                poll => return poll,
            }
        }
    }

    /// Settles the task, which must be waiting for an event afterwards.
    #[track_caller]
    pub fn expect_parked(&mut self) {
        assert!(self.settle().is_pending(), "the request finished early");
    }

    /// Settles the task, which must have been woken and must finish.
    #[track_caller]
    pub fn expect_done(&mut self) -> T {
        assert!(self.is_woken(), "nothing woke the task");
        match self.settle() {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("the request hangs"),
        }
    }
}

// ---- Futures ----------------------------------------------------------------------------

/// Wakes itself and suspends, this many times.
///
/// At the start of a resolver, `WakeSelf(1)` does not make the request return `Pending`: the
/// driver polls a future that is not ready a second time at once, and does not see a wake-up
/// from the first poll. `WakeSelf(2)` does, once.
pub struct WakeSelf(pub usize);

impl Future for WakeSelf {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<()> {
        if self.0 == 0 {
            return Poll::Ready(());
        }
        self.0 -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// Polls its future on a new thread every time, with the waker it was given.
pub struct Elsewhere<F>(pub F);

impl<F> Future for Elsewhere<F>
where
    F: Future<Output: Send> + Send + Unpin,
{
    type Output = F::Output;
    fn poll(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<F::Output> {
        let (future, waker) = (Pin::new(&mut self.0), cx.waker());
        std::thread::scope(|scope| scope.spawn(|| future.poll(&mut task::Context::from_waker(waker))).join().unwrap())
    }
}

/// An external event source. Futures wait on it by name, until the test opens that name.
#[derive(Default)]
pub struct Gate(Mutex<GateState>);

#[derive(Default)]
struct GateState {
    open: Vec<i64>,
    waiting: Vec<(i64, Waker)>,
}

impl Gate {
    pub fn wait(self: &Arc<Self>, name: i64) -> Wait {
        Wait { gate: Arc::clone(self), name }
    }

    /// The names waited on, sorted.
    pub fn waiting(&self) -> Vec<i64> {
        let mut names: Vec<i64> = self.0.lock().unwrap().waiting.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Lets every future that waits on `name` go on, now and later.
    pub fn open(&self, name: i64) {
        let mut state = self.0.lock().unwrap();
        state.open.push(name);
        let (woken, waiting) = std::mem::take(&mut state.waiting).into_iter().partition(|(waiting, _)| *waiting == name);
        state.waiting = waiting;
        drop(state);
        let woken: Vec<(i64, Waker)> = woken;
        woken.into_iter().for_each(|(_, waker)| waker.wake());
    }
}

pub struct Wait {
    gate: Arc<Gate>,
    name: i64,
}

impl Future for Wait {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<()> {
        let mut state = self.gate.0.lock().unwrap();
        if state.open.contains(&self.name) {
            return Poll::Ready(());
        }
        state.waiting.push((self.name, cx.waker().clone()));
        Poll::Pending
    }
}

// ---- A recording loader -----------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct User {
    pub id: i64,
    pub name: String,
}

/// The calls a loader received, each as its keys.
#[derive(Clone, Default)]
pub struct Calls(Arc<Mutex<Vec<Vec<i64>>>>);

impl Calls {
    pub fn record(&self, keys: &[i64]) {
        self.0.lock().unwrap().push(keys.to_vec());
    }

    pub fn get(&self) -> Vec<Vec<i64>> {
        self.0.lock().unwrap().clone()
    }

    /// Everything recorded so far as one list.
    pub fn flat(&self) -> Vec<i64> {
        self.get().concat()
    }
}

/// User `k` is named `u<k>`. Key 0 is missing, negative keys fail.
#[derive(Clone, Default)]
pub struct UserById {
    pub calls: Calls,
    /// If set, the call whose first key is `k` waits on `k`.
    pub gate: Option<Arc<Gate>>,
}

pub fn find_user(key: i64) -> Loaded<User> {
    match key {
        0 => Loaded::Missing,
        ..0 => Loaded::Failed(format!("lookup of {key} failed").into()),
        _ => Loaded::Found(User { id: key, name: format!("u{key}") }),
    }
}

impl Loader for UserById {
    type Key = i64;
    type Value = User;
    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        self.calls.record(keys);
        if let Some(gate) = &self.gate {
            gate.wait(keys[0]).await;
        }
        keys.iter().map(|&key| find_user(key)).collect()
    }
}

/// Context data in which effects record the ids of the rows they ran for.
#[derive(Clone, Default)]
pub struct Ran(pub Calls);

pub fn user_id(u: &User) -> i64 {
    u.id
}

pub fn user_name(u: &User) -> &str {
    &u.name
}

/// An effect on a user. Its presence gives the user's position a stored column, so that pure
/// fields above it gather users into frames.
pub async fn hello(u: &User, cx: FieldCx<'_>) -> String {
    cx.context::<Ran>().0.record(&[u.id]);
    format!("hi {}", u.id)
}

pub fn sorted(mut keys: Vec<i64>) -> Vec<i64> {
    keys.sort_unstable();
    keys
}

// ---- Counted values ---------------------------------------------------------------------

/// Every value of a request that has a destructor, and how often each has been dropped.
#[derive(Clone, Default)]
pub struct Tally(Arc<Mutex<Vec<(&'static str, u32)>>>);

impl Tally {
    pub fn token(&self, what: &'static str) -> Token {
        let mut values = self.0.lock().unwrap();
        values.push((what, 0));
        Token { tally: self.clone(), index: values.len() - 1, _heap: Box::new(0) }
    }

    pub fn made(&self, what: &str) -> usize {
        self.0.lock().unwrap().iter().filter(|(made, _)| *made == what).count()
    }

    /// How often each value was dropped, in the order in which they were made.
    pub fn drops(&self) -> Vec<u32> {
        self.0.lock().unwrap().iter().map(|(_, drops)| *drops).collect()
    }

    #[track_caller]
    pub fn assert_each_dropped_once(&self) {
        let values = self.0.lock().unwrap().clone();
        assert!(!values.is_empty());
        for (index, (what, drops)) in values.iter().enumerate() {
            assert_eq!(*drops, 1, "value {index} ({what}) was dropped {drops} times");
        }
    }
}

/// One counted value. It owns memory, so that Miri sees a leak or a double drop too.
pub struct Token {
    pub tally: Tally,
    index: usize,
    _heap: Box<u64>,
}

impl Drop for Token {
    fn drop(&mut self) {
        self.tally.0.lock().unwrap()[self.index].1 += 1;
    }
}
