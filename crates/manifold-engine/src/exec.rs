//! Entry points: a request, its response, and `execute`.

use std::any::Any;
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::Acquire, Ordering::Release};
use std::sync::{Arc, Mutex};
use std::task::Waker;

use crate::driver::Driver;
use crate::json::write_json_str;
use crate::kernel::KernelSet;
use crate::observe::{Observer, Work, WorkKind, part};
use crate::owners::OwnerSet;
use crate::plan::{FieldKind, Place, Plan, Pos, When};
use crate::row::Row;
use crate::scope::{Context, Env, Made, Shared};
use crate::sink::{Bubble, ErrorKind, Failure, RawError, Sink, Source, Step};
use crate::writer::{Open, Walk, cut_entry};

static NO_CONTEXT: Context = Context::new();

/// What a request may use. A request that would use more is cut short ([`Cut`]). Errors
/// beyond the budget are counted and not listed.
///
/// There is no bound unless one is given: `Budget { objects: 10_000, ..Budget::UNLIMITED }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Points the request may be charged. Points are what work costs in the terms of the
    /// schema: an effect costs what its field says for every parent of a frame it starts on
    /// ([`FieldRef::cost`](crate::FieldRef::cost)), and a batcher or a kernel charges what
    /// it knows its work comes to ([`Scope::charge`](crate::Scope::charge)). A charge is
    /// made before the work starts. A request that has not enough points left for it is cut
    /// short, and neither that work nor any other starts: no request is charged more than
    /// this. What has started by then was paid for, and goes on to its end.
    pub points: u64,
    /// Objects the resolve phase may gather, the root not counted. A value that would bring
    /// more is not taken, and the request is cut short: no request holds more than this.
    /// Objects that pure fields hand to the writer are written where they are and are not
    /// gathered; `bytes` is what bounds those.
    pub objects: usize,
    /// Bytes `data` may have. A response that is longer is not delivered: `data` is `null`.
    /// The writer looks at every object it starts, and the resolve phase at what it has
    /// encoded for stored fields, so neither goes far beyond the bound. What the resolve
    /// phase has encoded counts even if the response will not show it, a field that is only
    /// needed or a value below a `null`: a response that would just have fitted may be
    /// refused.
    pub bytes: usize,
    /// Errors the response lists. The rest are counted ([`Response::unlisted`]).
    pub errors: usize,
}

impl Budget {
    /// No bound on anything.
    pub const UNLIMITED: Budget = Budget { points: u64::MAX, objects: usize::MAX, bytes: usize::MAX, errors: usize::MAX };
}

impl Default for Budget {
    fn default() -> Self {
        Budget::UNLIMITED
    }
}

/// Stops a request from outside, so that it answers with what it has. A deadline is the
/// usual reason: the host keeps a `Stop`, gives it to the request ([`Request::stop`]), and
/// calls [`now`](Stop::now) when the time has come.
///
/// A request that is stopped does nothing more. What it had in flight is dropped, nothing
/// else starts, and the response is written from what was resolved: a field that was not
/// is `null` there, or what its type makes of that, with an error of kind
/// [`ErrorKind::Cut`]. Pure fields of the objects that were resolved are still computed.
///
/// A `Stop` is for one request at a time: it is that request's task that `now` wakes.
///
/// A host that has a timer races it against the request and calls `now` when the timer is
/// first. One that has none, with an executor of its own, polls the request until its
/// deadline, calls `now`, and polls the same future again: it is ready then.
#[derive(Default)]
pub struct Stop {
    set: AtomicBool,
    /// The waker of the request's task, while the request waits.
    waker: Mutex<Option<Waker>>,
}

impl Stop {
    pub const fn new() -> Self {
        Stop { set: AtomicBool::new(false), waker: Mutex::new(None) }
    }

    /// Stops the request, from any thread. If the request is waiting it is woken, and its
    /// response is ready on its next poll. A request that has completed is not affected.
    pub fn now(&self) {
        self.set.store(true, Release);
        let waker = self.waker.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        // Outside the lock: a waker may run arbitrary code.
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Whether [`now`](Stop::now) was called.
    pub fn is_set(&self) -> bool {
        self.set.load(Acquire)
    }

    /// Has `waker` woken by [`now`](Stop::now). Returns whether it was called already: the
    /// flag is read after the waker is in place, so a call is seen here or wakes.
    ///
    /// The engine does this for a request that it runs. It is for a host that waits for
    /// something of its own on behalf of the request, before the engine runs it or between
    /// two runs, and is to be stopped there as well. The waker that was given last is the
    /// one that is woken.
    pub fn listen(&self, waker: &Waker) -> bool {
        let lock = || self.waker.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let known = lock().as_ref().is_some_and(|known| known.will_wake(waker));
        if !known {
            // A waker is cloned and dropped outside the lock: either may run arbitrary code.
            let new = waker.clone();
            let old = lock().replace(new);
            drop(old);
        }
        self.is_set()
    }
}

/// Why a request was cut short.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    /// It was stopped ([`Stop::now`]).
    Stop,
    /// It had not enough points left for work that was about to start
    /// ([`Budget::points`]). That work, and everything that had not started by then, is an
    /// error of kind [`ErrorKind::Cut`]. What had started is in the response.
    Points,
    /// It had gathered as many objects as its budget allows ([`Budget::objects`]). The
    /// value that would have brought more, and everything not resolved by then, is an
    /// error of kind [`ErrorKind::Cut`].
    Objects,
    /// Its response is larger than its budget allows ([`Budget::bytes`]): `data` is `null`.
    Bytes,
}

impl fmt::Display for Cut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Cut::Stop => "the request was stopped",
            Cut::Points => "the request had not enough points left",
            Cut::Objects => "the request had gathered as many objects as its budget allows",
            Cut::Bytes => "the response is larger than its budget allows",
        })
    }
}

/// What varies between executions of one plan.
#[derive(Clone, Copy)]
pub struct Request<'r> {
    /// Context values, read by type.
    pub context: &'r Context,
    /// The conditions that hold for this request: bit `n` for `When::bit(n)`.
    pub conditions: u64,
    /// Who is told what the request does, if anyone is.
    pub observer: Option<&'r dyn Observer>,
    /// Whether the request lets company arrive before it starts what waited for it
    /// ([`Request::patient`]).
    pub patient: bool,
    /// What the request may use.
    pub budget: Budget,
    /// What stops the request from outside, if anything can.
    pub stop: Option<&'r Stop>,
}

impl Default for Request<'static> {
    fn default() -> Self {
        Request::new(&NO_CONTEXT)
    }
}

impl<'r> Request<'r> {
    pub fn new(context: &'r Context) -> Self {
        Request { context, conditions: 0, observer: None, patient: false, budget: Budget::UNLIMITED, stop: None }
    }

    /// The request with `budget` for what it may use.
    pub fn budget(mut self, budget: Budget) -> Self {
        self.budget = budget;
        self
    }

    /// The request, which `stop` can stop.
    pub fn stop(mut self, stop: &'r Stop) -> Self {
        self.stop = Some(stop);
        self
    }

    /// The request, patient: when a wake has brought it to the point of starting work that
    /// waited for company, and more of it is in flight, it wakes itself and returns to its
    /// executor once before it starts that work. For an executor that runs a woken task
    /// ahead of tasks that were ready before it; [`execute`] says why.
    pub fn patient(mut self) -> Self {
        self.patient = true;
        self
    }

    /// The request with condition number `bit` true.
    pub fn condition(mut self, bit: u32) -> Self {
        assert!(bit < 63, "a plan has room for 63 conditions");
        self.conditions |= 1 << bit;
        self
    }

    /// The request, of which `observer` is told what it does.
    pub fn observer(mut self, observer: &'r dyn Observer) -> Self {
        self.observer = Some(observer);
        self
    }
}

/// One step of an error's path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathStep {
    Key(String),
    Index(usize),
}

/// An execution error, located in the response.
#[derive(Clone)]
pub struct Error {
    pub message: String,
    pub path: Vec<PathStep>,
    pub kind: ErrorKind,
    /// The value the failure came from ([`Failure`](crate::Failure)), for the layer that
    /// writes the response to make extensions of, or to log. Errors that one failure caused
    /// share one value. An error that the engine found itself has none, and nor has one whose
    /// failure was a text, which is its message.
    pub source: Option<Source>,
    /// Where the field that the error is at was written, if its plan was told
    /// ([`PlanBuilder::place`](crate::PlanBuilder::place)): the field of the plan that is
    /// innermost in the path, at the first of its occurrences that the request includes. An
    /// error with no path is at no field: a response that is found to be too large only when
    /// it is whole. (Found at an object on the way, that error has the path and the place of
    /// where it was found.)
    pub place: Option<Place>,
}

impl Error {
    /// The value the failure came from, if it is an `E`: what the resolver, or the kernel that
    /// was written by hand, failed with. A layer that writes the response makes a client's
    /// error code of it.
    pub fn source<E: Any>(&self) -> Option<&E> {
        self.source.as_deref().and_then(|source| source.downcast_ref())
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut error = f.debug_struct("Error");
        error.field("message", &self.message).field("path", &self.path).field("kind", &self.kind).field("source", &self.source.is_some());
        if let Some(place) = &self.place {
            error.field("place", place);
        }
        error.finish()
    }
}

/// Two errors are equal if they say the same thing of the same place, and kept the same
/// value or none.
impl PartialEq for Error {
    fn eq(&self, other: &Self) -> bool {
        let same_source = match (&self.source, &other.source) {
            (None, None) => true,
            (Some(mine), Some(theirs)) => Arc::ptr_eq(mine, theirs),
            _ => false,
        };
        self.message == other.message && self.path == other.path && self.kind == other.kind && self.place == other.place && same_source
    }
}

impl Error {
    /// The path as it appears in a GraphQL response: `["me","friends",1]`.
    pub fn path_json(&self) -> String {
        let steps: Vec<String> = self
            .path
            .iter()
            .map(|step| match step {
                PathStep::Key(key) => {
                    let mut json = Vec::with_capacity(key.len() + 2);
                    write_json_str(&mut json, key);
                    String::from_utf8(json).expect("a string is encoded as UTF-8")
                }
                PathStep::Index(index) => index.to_string(),
            })
            .collect();
        format!("[{}]", steps.join(","))
    }
}

pub struct Response {
    /// The JSON text of `data`.
    pub data: Vec<u8>,
    /// Execution errors, in the order the writer met them: document order.
    pub errors: Vec<Error>,
    /// Why the response lacks something, if it does: the request was cut short before a
    /// field that the response has a place for was resolved, or the response was refused
    /// for its size. A request that was stopped with nothing of the response missing has
    /// `None` here.
    pub cut: Option<Cut>,
    /// How many errors there were beyond the ones listed ([`Budget::errors`]).
    pub unlisted: usize,
    /// How many points the request was charged ([`Budget::points`]): what its work cost in
    /// the terms of the schema, whether or not it had a bound.
    pub spent: u64,
}

/// The sink a request's response is written to.
fn sink_for(plan: &Plan, request: &Request<'_>) -> Sink {
    let mut sink = Sink::new(256);
    sink.listed = request.budget.errors;
    sink.room = request.budget.bytes;
    sink.enumerations.clone_from(&plan.enumerations);
    sink
}

fn respond(plan: &Plan, mut sink: Sink, bits: u64, cut: Option<Cut>, spent: u64) -> Response {
    // Also a response that got too long in its last object, after the writer last looked.
    if cut == Some(Cut::Bytes) || sink.over || sink.out.len() > sink.room {
        sink.refuse();
    }
    // A request that was cut short and whose response lacks nothing for it was not, as far
    // as anyone can tell.
    let cut = if sink.over { Some(Cut::Bytes) } else { cut.filter(|_| sink.short) };
    let unlisted = sink.unlisted;
    let foreign = &sink.foreign;
    let locate = |error: RawError| Error {
        message: error.raised.message,
        kind: error.raised.kind,
        source: error.raised.source,
        // The path has its innermost step first: the first that is a key of the plan is
        // the field the error is at.
        place: error.path.iter().find_map(|seg| if let Step::Key(key) = seg.get() { Some(key) } else { None }).and_then(|key| plan.place_of(key, bits)),
        path: error
            .path
            .into_iter()
            .rev()
            .filter(|seg| !seg.is_none())
            .map(|seg| match seg.get() {
                Step::Index(index) => PathStep::Index(index),
                Step::Key(key) => PathStep::Key(plan.keys[key as usize].to_string()),
                Step::Foreign(key) => PathStep::Key(foreign[key as usize].to_string()),
            })
            .collect(),
    };
    Response { data: sink.out, errors: sink.errors.into_iter().map(locate).collect(), cut, unlisted, spent }
}

/// The response where a rule says that the root object is not for the request to read: there are
/// no data, and nothing ran.
#[cold]
fn refused(plan: &Plan, mut sink: Sink, bits: u64, failure: Failure) -> Response {
    let root = Open::root(&mut sink);
    sink.record(failure.into());
    root.close_root(&mut sink, Err(Bubble::new()));
    respond(plan, sink, bits, None, 0)
}

/// Executes `plan` against `root`, the single object at position `at`. The root is given by
/// reference, or as a [`Row`] by a caller that has it erased already. (A reference to a
/// `Box<dyn AnyRow>` is a reference to the box, which is a row type of its own: pass
/// `&*boxed`.)
///
/// A plan in which nothing is stored never creates a store: the writer runs alone, and the
/// future completes on its first poll.
///
/// The plan and the request are checked here, when the call is made, so that a mistake is
/// reported where it was made and not at the first poll.
///
/// # Executors
///
/// The future runs on any executor and uses none itself. Work that waits for company, the
/// rows of a frame and what a [`Batcher`](crate::Batcher) holds, starts when nothing of the
/// request can run.
///
/// On an executor that runs tasks in the order they became ready, that is all there is to
/// it: a request that is woken runs after everything that was ready before it, so answers
/// that are ready together reach it together. An executor that runs a woken task ahead of
/// the others hands the request the first answer alone, and what waited starts without the
/// rest: in the worst case one call for each. Tokio's multi-thread runtime runs a woken
/// task next. On such an executor a request should be [patient](Request::patient): when a
/// wake has brought it to the point of starting what waits, and more of it is in flight, it
/// wakes itself and returns to the executor once, and starts what waits when it is polled
/// again. Each such turn takes as long as the work the executor has queued, which is next to
/// nothing on an idle executor and is not on a busy one. On an executor that keeps order,
/// patience costs that and gains nothing.
///
/// An executor that limits what one task may do in one poll cuts frames and batches at its
/// limit, because what it holds back looks like a wait for something outside. Tokio limits
/// the use of its own resources in this way, and lifts the limit for a future that is
/// wrapped in `tokio::task::unconstrained`. A request whose frames have more than about a
/// hundred objects, each waiting for a Tokio channel or timer, belongs in that wrapper.
///
/// # Limits
///
/// A request runs until it is done, unless it is cut short: by its host, which has a
/// deadline ([`Stop`]), or by its [`Budget`] of points, objects and bytes. A request that is cut
/// short still answers. What it had resolved is in the response, what it had not is an
/// error of kind [`ErrorKind::Cut`], and [`Response::cut`] says why. Dropping the future
/// ends a request with no answer at all.
///
/// What is not the engine's to bound: how long one resolver runs before it returns or
/// awaits, since a stop takes effect between polls; and how many keys a loader is given in
/// one call, which a loader that must not be asked for more splits itself. How deep a plan
/// nests is bounded when the plan is built ([`Plan::MAX_DEPTH`]).
#[track_caller]
pub fn execute<'a>(kernels: &'a KernelSet, plan: &'a Plan, at: Pos, root: impl Into<Row<'a>>, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a {
    let root = root.into();
    plan.check(kernels, request.context);
    plan.own(at);
    plan.pos(at).admit(root.row_type());
    observed(plan, request.observer, move || run(kernels, plan, at, root, request))
}

/// Runs an operation as the piece of work that it is for an observer.
async fn observed<'a, F: Future<Output = Response>>(plan: &'a Plan, observer: Option<&'a dyn Observer>, run: impl FnOnce() -> F) -> Response {
    let span = observer.and_then(|observer| observer.work(Work { kind: WorkKind::Operation, name: plan.name(), size: 1 }));
    let mut running = pin!(run());
    poll_fn(|cx| part(&span, || running.as_mut().poll(cx))).await
}

async fn run<'a>(kernels: &'a KernelSet, plan: &'a Plan, at: Pos, root: Row<'a>, request: Request<'a>) -> Response {
    let bits = request.conditions | When::ALWAYS_BIT;
    let mut sink = sink_for(plan, &request);
    if let Some(failure) = plan.pos(at).refuses(root, request.context) {
        return refused(plan, sink, bits, failure);
    }
    if !plan.pos(at).stored {
        let made = Made::new(plan.cells());
        let env = Env::new(request.context, bits, &made, None);
        Walk { plan, kernels, env: &env, store: None, bits, cut: None }.root(&mut sink, at, root, None);
        return respond(plan, sink, bits, None, 0);
    }
    let (cut, spent) = {
        // The owners come first and are dropped last: everything below borrows from them.
        let owners = OwnerSet::new();
        let shared = Shared::new();
        let made = Made::new(plan.cells());
        let env = Env::new(request.context, bits, &made, Some((&shared, &owners)));
        let mut driver = Driver::new(plan, kernels, &env, &shared, &owners, &request, request.budget);
        driver.open_root(at, root);
        poll_fn(|cx| driver.poll(cx)).await;
        let cut = driver.core.cut;
        // A response that is refused for its size is not written.
        if cut != Some(Cut::Bytes) {
            let env = env.writing();
            Walk { plan, kernels, env: &env, store: Some(&driver.core.store), bits, cut }.root(&mut sink, at, root, Some(0));
        }
        (cut, driver.core.spent)
        // The scope ends here, while the response is still the sink: if a kept value's
        // destructor panics, the sink is dropped with the other locals. As a response on
        // its way out it would be leaked.
    };
    respond(plan, sink, bits, cut, spent)
}

/// Executes `plan` against `root` as a mutation does: each field of the root is resolved
/// *and written* before the next one starts, in the order of the selection.
///
/// Every root field has an execution scope of its own, so nothing that one field loaded or
/// kept is seen by the next: a loader called by two root fields is called twice. The pure
/// fields below a root field are computed when that field is written, and so observe the
/// state its effects left.
///
/// The root fields must stand alone: one that needs another, provides another or is
/// provided by another cannot be resolved by itself, and such a plan is refused here.
///
/// A request that is cut short ([`Stop`], [`Budget`]) runs no root field after the one it
/// was cut short in, a pure one neither: each of them is an error of kind
/// [`ErrorKind::Cut`]. The budgets of points and of objects are for all root fields
/// together.
#[track_caller]
pub fn execute_serial<'a>(kernels: &'a KernelSet, plan: &'a Plan, at: Pos, root: impl Into<Row<'a>>, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a {
    let root = root.into();
    plan.check(kernels, request.context);
    plan.own(at);
    plan.pos(at).admit(root.row_type());
    for field in &plan.pos(at).fields {
        let alone = field.kind != FieldKind::Provided && field.provides.is_empty() && field.needs.is_empty();
        assert!(alone, "root field `{}` needs, provides or is provided by another field: it cannot be resolved by itself, as a serial operation requires", field.name);
    }
    observed(plan, request.observer, move || run_serial(kernels, plan, at, root, request))
}

async fn run_serial<'a>(kernels: &'a KernelSet, plan: &'a Plan, at: Pos, root: Row<'a>, request: Request<'a>) -> Response {
    let bits = request.conditions | When::ALWAYS_BIT;
    let position = plan.pos(at);
    let mut sink = sink_for(plan, &request);
    if let Some(failure) = position.refuses(root, request.context) {
        return refused(plan, sink, bits, failure);
    }
    let object = Open::root(&mut sink);
    let mut flow = Ok(());
    // Why the request was cut short, once it was, and what is left of its budget: the points
    // and the objects are for all root fields together.
    let (mut cut, mut left, mut spent) = (None, request.budget, 0);
    for (index, entry) in position.entries.iter().enumerate() {
        if cut.is_none() && request.stop.is_some_and(Stop::is_set) {
            cut = Some(Cut::Stop);
        }
        let written = if let Some(cut) = cut {
            // Nothing runs after the cut, and a pure field is no exception: what comes
            // after a mutation that did not happen is not to happen either.
            cut_entry(plan, bits, &mut sink, at, index, cut)
        } else if position.fields[usize::from(entry.field)].stored && entry.included(bits) {
            let owners = OwnerSet::new();
            let shared = Shared::new();
            let made = Made::new(plan.cells());
            let env = Env::new(request.context, bits, &made, Some((&shared, &owners)));
            let mut driver = Driver::new(plan, kernels, &env, &shared, &owners, &request, left);
            driver.open_root_for(at, root, entry.field);
            poll_fn(|cx| driver.poll(cx)).await;
            cut = driver.core.cut;
            left.objects = left.objects.saturating_sub(driver.core.store.len() - 1);
            left.points -= driver.core.spent;
            spent += driver.core.spent;
            match cut {
                Some(Cut::Bytes) => cut_entry(plan, bits, &mut sink, at, index, Cut::Bytes),
                _ => {
                    let env = env.writing();
                    Walk { plan, kernels, env: &env, store: Some(&driver.core.store), bits, cut }.root_entry(&mut sink, at, index, root, Some(0))
                }
            }
        } else {
            let made = Made::new(plan.cells());
            let env = Env::new(request.context, bits, &made, None);
            Walk { plan, kernels, env: &env, store: None, bits, cut: None }.root_entry(&mut sink, at, index, root, None)
        };
        if let Some(result) = written {
            flow = result;
            // What this field wrote may be too much already. No later one runs then.
            if flow.is_ok() && sink.out.len() > sink.room {
                sink.cur = entry.cur;
                flow = sink.overflow();
            }
            if flow.is_err() {
                break;
            }
        }
    }
    object.close_root(&mut sink, flow);
    respond(plan, sink, bits, cut, spent)
}
