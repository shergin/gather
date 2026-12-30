//! Entry points: a request, its response, and `execute`.

use std::any::Any;
use std::fmt;
use std::future::{Future, poll_fn};
use std::sync::Arc;

use crate::driver::Driver;
use crate::json::write_json_str;
use crate::kernel::KernelSet;
use crate::owners::OwnerSet;
use crate::plan::{FieldKind, Plan, Pos, When};
use crate::row::Row;
use crate::scope::{Context, Env, Made, Shared};
use crate::sink::{ErrorKind, RawError, Sink, Source, Step};
use crate::writer::{Open, Walk};

static NO_CONTEXT: Context = Context::new();

/// Told what the resolve phase does, as it does it. Calls are per frame, so their number
/// follows the operation and not the size of the result.
pub trait Observer: Sync {
    /// A frame of `rows` rows was opened at `pos`.
    fn frame(&self, pos: Pos, rows: usize) {
        let _ = (pos, rows);
    }
}

/// What varies between executions of one plan.
#[derive(Clone, Copy)]
pub struct Request<'r> {
    /// Context values, read by type.
    pub context: &'r Context,
    /// The conditions that hold for this request: bit `n` for `When::bit(n)`.
    pub conditions: u64,
    pub observer: Option<&'r dyn Observer>,
    /// Whether the request lets company arrive before it starts what waited for it
    /// ([`Request::patient`]).
    pub patient: bool,
}

impl Default for Request<'static> {
    fn default() -> Self {
        Request { context: &NO_CONTEXT, conditions: 0, observer: None, patient: false }
    }
}

impl<'r> Request<'r> {
    pub fn new(context: &'r Context) -> Self {
        Request { context, conditions: 0, observer: None, patient: false }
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
    /// The value the failure came from, if its kernel had it kept
    /// ([`Failure::of`](crate::Failure::of)): for
    /// the layer that writes the response to make extensions of, or to log. Errors that one
    /// failure caused share one value.
    pub source: Option<Source>,
}

impl Error {
    /// The value the failure came from, if it was kept and is an `E`.
    pub fn source<E: Any>(&self) -> Option<&E> {
        self.source.as_deref().and_then(|source| source.downcast_ref())
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Error").field("message", &self.message).field("path", &self.path).field("kind", &self.kind).field("source", &self.source.is_some()).finish()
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
        self.message == other.message && self.path == other.path && self.kind == other.kind && same_source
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
}

fn respond(plan: &Plan, sink: Sink) -> Response {
    let foreign = &sink.foreign;
    let locate = |error: RawError| Error {
        message: error.raised.message,
        kind: error.raised.kind,
        source: error.raised.source,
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
    Response { data: sink.out, errors: sink.errors.into_iter().map(locate).collect() }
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
#[track_caller]
pub fn execute<'a>(kernels: &'a KernelSet, plan: &'a Plan, at: Pos, root: impl Into<Row<'a>>, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a {
    let root = root.into();
    plan.check(kernels, request.context);
    plan.own(at);
    plan.pos(at).admit(root.row_type());
    run(kernels, plan, at, root, request)
}

async fn run<'a>(kernels: &'a KernelSet, plan: &'a Plan, at: Pos, root: Row<'a>, request: Request<'a>) -> Response {
    let bits = request.conditions | When::ALWAYS_BIT;
    let mut sink = Sink::new(256);
    if !plan.pos(at).stored {
        let made = Made::new(plan.cells());
        let env = Env::new(request.context, bits, &made, None);
        Walk { plan, kernels, env: &env, store: None, bits }.root(&mut sink, at, root, None);
        return respond(plan, sink);
    }
    {
        // The owners come first and are dropped last: everything below borrows from them.
        let owners = OwnerSet::new();
        let shared = Shared::new();
        let made = Made::new(plan.cells());
        let env = Env::new(request.context, bits, &made, Some((&shared, &owners)));
        let mut driver = Driver::new(plan, kernels, &env, &shared, &owners, bits, &request);
        driver.open_root(at, root);
        poll_fn(|cx| driver.poll(cx)).await;
        let env = env.writing();
        Walk { plan, kernels, env: &env, store: Some(&driver.core.store), bits }.root(&mut sink, at, root, Some(0));
        // The scope ends here, while the response is still the sink: if a kept value's
        // destructor panics, the sink is dropped with the other locals. As a response on
        // its way out it would be leaked.
    }
    respond(plan, sink)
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
    run_serial(kernels, plan, at, root, request)
}

async fn run_serial<'a>(kernels: &'a KernelSet, plan: &'a Plan, at: Pos, root: Row<'a>, request: Request<'a>) -> Response {
    let bits = request.conditions | When::ALWAYS_BIT;
    let position = plan.pos(at);
    let mut sink = Sink::new(256);
    let object = Open::root(&mut sink);
    let mut flow = Ok(());
    for (index, entry) in position.entries.iter().enumerate() {
        let written = if position.fields[usize::from(entry.field)].stored && entry.included(bits) {
            let owners = OwnerSet::new();
            let shared = Shared::new();
            let made = Made::new(plan.cells());
            let env = Env::new(request.context, bits, &made, Some((&shared, &owners)));
            let mut driver = Driver::new(plan, kernels, &env, &shared, &owners, bits, &request);
            driver.open_root_for(at, root, entry.field);
            poll_fn(|cx| driver.poll(cx)).await;
            let env = env.writing();
            Walk { plan, kernels, env: &env, store: Some(&driver.core.store), bits }.root_entry(&mut sink, at, index, root, Some(0))
        } else {
            let made = Made::new(plan.cells());
            let env = Env::new(request.context, bits, &made, None);
            Walk { plan, kernels, env: &env, store: None, bits }.root_entry(&mut sink, at, index, root, None)
        };
        if let Some(result) = written {
            flow = result;
            if flow.is_err() {
                break;
            }
        }
    }
    object.close_root(&mut sink, flow);
    respond(plan, sink)
}
