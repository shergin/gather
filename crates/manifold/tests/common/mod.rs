//! What these tests share: a harness, futures the test controls, and a recording loader.

#![allow(dead_code)]

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Wake, Waker};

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

/// Runs a future that wakes itself whenever it suspends.
#[track_caller]
pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    match Task::new(future).settle() {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("the request hangs"),
    }
}

#[track_caller]
pub fn run<R: Send + Sync + 'static>(built: &Operation, at: At<R>, root: &R) -> Response {
    block_on(built.execute(at, root, Request::default()))
}

/// Runs with context values and conditions, given as bits.
#[track_caller]
pub fn run_with<R: Send + Sync + 'static>(built: &Operation, at: At<R>, root: &R, context: &Context, conditions: u64) -> Response {
    run_counted(built, at, root, context, conditions).0
}

/// The same, and the number of frames opened at each position.
#[track_caller]
pub fn run_counted<R: Send + Sync + 'static>(built: &Operation, at: At<R>, root: &R, context: &Context, conditions: u64) -> (Response, Vec<usize>) {
    let frames = Frames(Mutex::new(vec![0; built.plan().positions()]));
    let request = Request { conditions, ..Request::new(context).observer(&frames) };
    let response = block_on(built.execute(at, root, request));
    (response, frames.0.into_inner().unwrap())
}

/// Counts the frames opened at each position.
struct Frames(Mutex<Vec<usize>>);

impl Observer for Frames {
    fn frame(&self, pos: Pos, _: usize) {
        self.0.lock().unwrap()[pos.index()] += 1;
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
pub struct Task<'f, T> {
    future: Pin<Box<dyn Future<Output = T> + 'f>>,
    flag: Arc<Flag>,
}

impl<'f, T> Task<'f, T> {
    pub fn new(future: impl Future<Output = T> + 'f) -> Self {
        Task { future: Box::pin(future), flag: Arc::default() }
    }

    /// Polls once.
    pub fn poll(&mut self) -> Poll<T> {
        self.flag.0.store(false, SeqCst);
        let waker = Waker::from(Arc::clone(&self.flag));
        self.future.as_mut().poll(&mut TaskContext::from_waker(&waker))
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
/// At the start of a resolver, `Pause(1)` does not make the request return `Pending`: the
/// driver polls a future that is not ready a second time at once, and does not see a wake-up
/// from the first poll. `Pause(2)` does, once.
pub struct Pause(pub usize);

impl Future for Pause {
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
    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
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

/// A context value in which effects record the ids of the rows they ran for.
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
