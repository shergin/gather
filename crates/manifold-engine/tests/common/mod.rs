//! Shared by the integration tests: a small schema builder, kernels made from closures,
//! futures that wait for the test, and ways to poll a request.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

use std::any::Any;
use std::future::{Future, poll_fn};
use std::marker::PhantomData;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context as TaskContext, Poll, Wake, Waker};
use std::thread::Thread;
use std::time::Duration;

use manifold_engine::*;

// ---- Running a future -------------------------------------------------------------------

/// Polls `future` until it is ready, whether or not anything woke it.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())) {
            return value;
        }
        std::thread::yield_now();
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Polls `future` only when it was woken. A lost wake-up hangs.
pub fn block_on_woken<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut TaskContext::from_waker(&waker)) {
            return value;
        }
        std::thread::park();
    }
}

/// How long a test may take that could spin. Under Miri time runs differently.
const PATIENCE: Duration = Duration::from_secs(if cfg!(miri) { 1_200 } else { 10 });

/// Runs `test` on a thread of its own and fails if it takes too long: for a test whose request could
/// spin inside one poll, which nothing ends from outside.
#[track_caller]
pub fn in_time(test: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        test();
        done.send(()).unwrap();
    });
    match finished.recv_timeout(PATIENCE) {
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("the test hangs"),
        _ => {
            if let Err(panic) = thread.join() {
                std::panic::resume_unwind(panic);
            }
        }
    }
}

#[derive(Default)]
struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, SeqCst);
    }
}

/// A future that a test polls step by step, with a waker that remembers being woken.
pub struct Stepped<'f, T> {
    future: Pin<Box<dyn Future<Output = T> + Send + 'f>>,
    flag: Arc<Flag>,
    waker: Waker,
}

impl<'f, T> Stepped<'f, T> {
    pub fn new(future: impl Future<Output = T> + Send + 'f) -> Self {
        let flag = Arc::<Flag>::default();
        Stepped { future: Box::pin(future), waker: Waker::from(flag.clone()), flag }
    }

    /// Polls once.
    pub fn poll(&mut self) -> Poll<T> {
        self.flag.0.store(false, SeqCst);
        self.future.as_mut().poll(&mut TaskContext::from_waker(&self.waker))
    }

    pub fn is_woken(&self) -> bool {
        self.flag.0.load(SeqCst)
    }

    /// Replaces the waker, as an executor that moves the task does.
    pub fn change_waker(&mut self) {
        self.flag = Arc::default();
        self.waker = Waker::from(self.flag.clone());
    }

    /// Polls until the future is ready or waits for an event.
    fn settle(&mut self) -> Poll<T> {
        loop {
            match self.poll() {
                Poll::Pending if self.is_woken() => {}
                poll => return poll,
            }
        }
    }

    #[track_caller]
    pub fn expect_parked(&mut self) {
        assert!(self.settle().is_pending(), "the request finished early");
    }

    /// The result, after an event that must have woken the future.
    #[track_caller]
    pub fn expect_done(&mut self) -> T {
        assert!(self.is_woken(), "nothing woke the request");
        match self.settle() {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("the request is still waiting"),
        }
    }
}

// ---- Futures ----------------------------------------------------------------------------

#[derive(Default)]
struct GateState {
    open: Vec<i64>,
    waiting: Vec<(i64, Waker)>,
}

/// Named events. A future waits for one until the test opens it.
#[derive(Default)]
pub struct Gate(Mutex<GateState>);

impl Gate {
    pub fn new() -> Arc<Gate> {
        Arc::default()
    }

    /// Pending until `name` is opened.
    pub async fn wait(&self, name: i64) {
        poll_fn(|cx| {
            let mut state = self.0.lock().unwrap();
            if state.open.contains(&name) {
                return Poll::Ready(());
            }
            state.waiting.push((name, cx.waker().clone()));
            Poll::Pending
        })
        .await
    }

    /// Opens `name` and wakes what waited for it.
    pub fn open(&self, name: i64) {
        let woken: Vec<(i64, Waker)>;
        {
            let mut state = self.0.lock().unwrap();
            state.open.push(name);
            (woken, state.waiting) = std::mem::take(&mut state.waiting).into_iter().partition(|(waits, _)| *waits == name);
        }
        woken.into_iter().for_each(|(_, waker)| waker.wake());
    }
}

/// Wakes itself and returns `Pending`, `times` times.
pub async fn yield_times(times: usize) {
    let mut left = times;
    poll_fn(|cx| {
        if left == 0 {
            return Poll::Ready(());
        }
        left -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

// ---- Recording --------------------------------------------------------------------------

/// What ran, in order.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Vec<i64>>>);

impl Log {
    pub fn push(&self, value: i64) {
        self.0.lock().unwrap().push(value);
    }

    pub fn get(&self) -> Vec<i64> {
        self.0.lock().unwrap().clone()
    }
}

/// Records the frames that were opened: position and number of rows.
#[derive(Default)]
pub struct Frames(Mutex<Vec<(Pos, usize)>>);

impl Observer for Frames {
    fn frame(&self, pos: Pos, rows: usize) {
        self.0.lock().unwrap().push((pos, rows));
    }
}

impl Frames {
    /// The sizes of the frames opened at `pos`, in order.
    pub fn at(&self, pos: Pos) -> Vec<usize> {
        self.0.lock().unwrap().iter().filter(|(at, _)| *at == pos).map(|(_, rows)| *rows).collect()
    }

    pub fn total(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

// ---- Kernels from closures ----------------------------------------------------------------

pub struct PureFn<P, F> {
    child: Option<RowType>,
    f: F,
    row: PhantomData<fn(&P)>,
}

impl<P: Any, F> PureKernel for PureFn<P, F>
where
    F: for<'y, 'a> Fn(&'a P, FieldCx<'a>, Yield<'y, 'a>) -> Flow + Send + Sync,
{
    fn row_type(&self) -> RowType {
        RowType::of::<P>()
    }

    fn child_type(&self) -> Option<RowType> {
        self.child
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        (self.f)(row.get(), cx, out)
    }
}

/// A pure field that does what it likes with its `Yield`. It declares no child type.
pub fn pure_fn<P: Any, F>(f: F) -> PureFn<P, F>
where
    F: for<'y, 'a> Fn(&'a P, FieldCx<'a>, Yield<'y, 'a>) -> Flow + Send + Sync,
{
    PureFn { child: None, f, row: PhantomData }
}

fn pure_objects<P: Any, C: Any, F>(f: F) -> PureFn<P, F>
where
    F: for<'y, 'a> Fn(&'a P, FieldCx<'a>, Yield<'y, 'a>) -> Flow + Send + Sync,
{
    PureFn { child: Some(RowType::of::<C>()), f, row: PhantomData }
}

/// Yields a list of the objects of a slice.
pub fn all<'a, C: AnyRow>(out: Yield<'_, 'a>, objects: &'a [C]) -> Flow {
    out.list(|items| objects.iter().try_for_each(|object| items.item().one(object)))
}

/// Yields one object by value.
pub fn owned<C: AnyRow>(out: Yield<'_, '_>, object: C) -> Flow {
    out.keep(object, |kept, out| out.one(kept))
}

/// Yields a list of objects by value.
pub fn all_owned<C: AnyRow>(out: Yield<'_, '_>, objects: Vec<C>) -> Flow {
    out.keep(objects, |kept, out| all(out, kept))
}

/// A pure leaf.
pub fn leaf<P: Any>(f: impl Fn(&P, &mut Sink) -> Flow + Send + Sync + 'static) -> impl PureKernel {
    pure_fn(move |parent: &P, _, out| out.leaf(|sink| f(parent, sink)))
}

/// A pure field of one object.
pub fn object<P: Any, C: AnyRow>(f: impl Fn(&P) -> &C + Send + Sync + 'static) -> impl PureKernel {
    pure_objects::<P, C, _>(move |parent, _, out| out.one(f(parent)))
}

/// A pure field of one object or null.
pub fn maybe<P: Any, C: AnyRow>(f: impl Fn(&P) -> Option<&C> + Send + Sync + 'static) -> impl PureKernel {
    pure_objects::<P, C, _>(move |parent, _, out| match f(parent) {
        Some(child) => out.one(child),
        None => out.null(),
    })
}

/// A pure list of objects.
pub fn list<P: Any, C: AnyRow>(f: impl Fn(&P) -> &[C] + Send + Sync + 'static) -> impl PureKernel {
    pure_objects::<P, C, _>(move |parent, _, out| all(out, f(parent)))
}

pub struct EffectFn<F> {
    parent: Option<RowType>,
    child: Option<RowType>,
    f: F,
}

impl<F> EffectFn<F> {
    /// Declares the row type.
    pub fn on<P: Any>(mut self) -> Self {
        self.parent = Some(RowType::of::<P>());
        self
    }

    /// Declares the type of the objects it yields.
    pub fn yields<C: Any>(mut self) -> Self {
        self.child = Some(RowType::of::<C>());
        self
    }
}

impl<F> EffectKernel for EffectFn<F>
where
    F: for<'d, 's> Fn(&mut Frame<'d, 's>, FieldCx<'s>) + Send + Sync,
{
    fn parent(&self) -> Option<RowType> {
        self.parent
    }

    fn child(&self) -> Option<RowType> {
        self.child
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        (self.f)(frame, cx)
    }
}

/// An effect that declares no types.
pub fn effect<F>(f: F) -> EffectFn<F>
where
    F: for<'d, 's> Fn(&mut Frame<'d, 's>, FieldCx<'s>) + Send + Sync,
{
    EffectFn { parent: None, child: None, f }
}

/// An effect that writes a leaf for each row at once.
pub fn effect_leaf<P: Any>(f: impl Fn(&P, &mut Sink) -> Flow + Send + Sync + 'static) -> impl EffectKernel {
    effect(move |frame, _| {
        for row in 0..frame.len() {
            let parent = frame.row(row).get::<P>();
            let _ = frame.at(row).leaf(|sink| f(parent, sink));
        }
    })
    .on::<P>()
}

// ---- Plans ------------------------------------------------------------------------------

/// A kernel set and a plan, built together.
#[derive(Default)]
pub struct Schema {
    pub kernels: KernelSet,
    pub plan: PlanBuilder,
    objects: u32,
}

impl Schema {
    pub fn new() -> Self {
        Self::default()
    }

    /// A position for rows of type `T`, with an object type of its own: the number of
    /// positions before it.
    pub fn position<T: Any>(&mut self) -> Pos {
        let object = ObjectId(self.objects);
        self.objects += 1;
        self.plan.position(object, RowType::of::<T>())
    }

    pub fn pure(&mut self, at: Pos, key: &str, ty: Ty, kernel: impl PureKernel + 'static) -> FieldRef<'_> {
        let kernel = self.kernels.pure(kernel);
        self.plan.field(&self.kernels, at, key, ty, kernel)
    }

    pub fn effect(&mut self, at: Pos, key: &str, ty: Ty, kernel: impl EffectKernel + 'static) -> FieldRef<'_> {
        let kernel = self.kernels.effect(kernel);
        self.plan.field(&self.kernels, at, key, ty, kernel)
    }

    pub fn build(self) -> Ready {
        Ready { plan: self.plan.build(), kernels: self.kernels }
    }
}

pub struct Ready {
    pub kernels: KernelSet,
    pub plan: Plan,
}

impl Ready {
    pub fn execute<'a, R: AnyRow>(&'a self, at: Pos, root: &'a R, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a {
        execute(&self.kernels, &self.plan, at, root, request)
    }

    pub fn execute_serial<'a, R: AnyRow>(&'a self, at: Pos, root: &'a R, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a {
        execute_serial(&self.kernels, &self.plan, at, root, request)
    }

    pub fn run<R: AnyRow>(&self, at: Pos, root: &R) -> Response {
        self.run_with(at, root, Request::default())
    }

    pub fn run_with<R: AnyRow>(&self, at: Pos, root: &R, request: Request<'_>) -> Response {
        block_on(self.execute(at, root, request))
    }

    /// Runs the plan and says which frames were opened.
    pub fn run_observed<R: AnyRow>(&self, at: Pos, root: &R) -> (Response, Frames) {
        let frames = Frames::default();
        let response = self.run_with(at, root, Request::default().observer(&frames));
        (response, frames)
    }
}

/// Compares the data and the errors, each as `message @ [path]`.
#[track_caller]
pub fn check(response: &Response, data: &str, errors: &[&str]) {
    let found: Vec<String> = response.errors.iter().map(|error| format!("{} @ {}", error.message, error.path_json())).collect();
    assert_eq!(std::str::from_utf8(&response.data).unwrap(), data);
    assert_eq!(found, errors);
}

// ---- Drop counts ------------------------------------------------------------------------

/// How often each token was dropped, by the order in which they were made.
#[derive(Clone, Default)]
pub struct Drops(Arc<Mutex<Vec<u32>>>);

impl Drops {
    pub fn token(&self) -> Token {
        let mut drops = self.0.lock().unwrap();
        drops.push(0);
        Token { index: drops.len() - 1, drops: self.clone() }
    }

    pub fn get(&self) -> Vec<u32> {
        self.0.lock().unwrap().clone()
    }
}

pub struct Token {
    index: usize,
    drops: Drops,
}

impl Drop for Token {
    fn drop(&mut self) {
        self.drops.0.lock().unwrap()[self.index] += 1;
    }
}

// ---- JSON -------------------------------------------------------------------------------

/// Whether `text` is one JSON value and nothing else.
pub fn is_json(text: &[u8]) -> bool {
    matches!(json_value(text.trim_ascii_start()), Some(rest) if rest.trim_ascii().is_empty())
}

/// What follows the value that `text` starts with.
fn json_value(text: &[u8]) -> Option<&[u8]> {
    match text.first()? {
        b'{' => json_items(&text[1..], b'}', |text| {
            let rest = json_string(text)?.trim_ascii_start();
            json_value(rest.strip_prefix(b":")?.trim_ascii_start())
        }),
        b'[' => json_items(&text[1..], b']', json_value),
        b'"' => json_string(text),
        b't' => text.strip_prefix(b"true"),
        b'f' => text.strip_prefix(b"false"),
        b'n' => text.strip_prefix(b"null"),
        _ => {
            let end = text.iter().position(|byte| !b"+-.eE0123456789".contains(byte)).unwrap_or(text.len());
            let number = std::str::from_utf8(&text[..end]).ok()?;
            number.parse::<f64>().ok()?;
            Some(&text[end..])
        }
    }
}

fn json_items(text: &[u8], end: u8, item: impl Fn(&[u8]) -> Option<&[u8]>) -> Option<&[u8]> {
    let mut text = text.trim_ascii_start();
    if text.first() == Some(&end) {
        return Some(&text[1..]);
    }
    loop {
        text = item(text)?.trim_ascii_start();
        match text.first()? {
            b',' => text = text[1..].trim_ascii_start(),
            byte if *byte == end => return Some(&text[1..]),
            _ => return None,
        }
    }
}

fn json_string(text: &[u8]) -> Option<&[u8]> {
    let mut text = text.strip_prefix(b"\"")?;
    loop {
        match text.first()? {
            b'"' => return Some(&text[1..]),
            b'\\' => text = text.get(2..)?,
            0x00..=0x1f => return None,
            _ => text = &text[1..],
        }
    }
}
