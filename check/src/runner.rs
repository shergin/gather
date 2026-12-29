//! A case run and judged.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Once};
use std::task::{Context as TaskContext, Poll, Wake, Waker};

use gather_engine::{Context, Observer, PathStep, Pos, Request, Response, execute};

use crate::choices::{Choices, Rng, join, split, to_hex};
use crate::cover::{Point, hit, next_case};
use crate::json::{self, Difference, Value};
use crate::model::Model;
use crate::reference::{self, Expected};
use crate::render::{Built, Rendering};
use crate::rig::{Class, Fault, Run};
use crate::shrink::shrink;

/// A case as its bytes describe it.
pub struct Case {
    pub model: Model,
    pub renderings: Vec<Rendering>,
    /// How many polls the first rendering gets, once more, before it is dropped.
    pub cancel_after: Option<usize>,
}

impl Case {
    pub fn read(bytes: &[u8]) -> Case {
        let (first, second) = split(bytes);
        let model = Model::read(&mut Choices::new(first));
        let mut choices = Choices::new(second);
        let count = 1 + choices.below(3);
        let cancel_after = choices.odds(80).then(|| choices.below(8));
        let renderings = (0..count).map(|_| Rendering::read(&mut choices, &model)).collect();
        Case { model, renderings, cancel_after }
    }
}

/// Runs the case that `bytes` describe. An error is the first thing found wrong.
pub fn check(bytes: &[u8]) -> Result<(), Fault> {
    next_case();
    let case = Case::read(bytes);
    let expected = reference::execute(&case.model);
    count(&case, &expected);
    let mut first: Option<Response> = None;
    for (index, rendering) in case.renderings.iter().enumerate() {
        let built = unwinding(|| Ok(rendering.build(&case.model)))?;
        let response = run(&case.model, rendering, &built, None)?.expect("a request that is not dropped has a response");
        judge(&expected, &response)?;
        match &first {
            None => first = Some(response),
            Some(first) => {
                hit(Point::SeveralRenderings);
                if first.data != response.data || first.errors != response.errors {
                    let text = format!("rendering {index} gave {:?}, rendering 0 {:?}", String::from_utf8_lossy(&response.data), String::from_utf8_lossy(&first.data));
                    return Err(Fault { class: Class::Renderings, text });
                }
            }
        }
        if let (0, Some(polls)) = (index, case.cancel_after) {
            // The same plan again: it can be run any number of times.
            run(&case.model, rendering, &built, Some(polls))?;
        }
    }
    Ok(())
}

fn count(case: &Case, expected: &Expected) {
    let model = &case.model;
    if model.positions.iter().any(|position| (0..position.fields.len()).any(|field| !position.runs(field, model.conditions))) {
        hit(Point::Excluded);
    }
    if !expected.errors.is_empty() {
        let violated = |error: &reference::Failed| !leads_to_null(&expected.data, &error.path);
        if expected.errors.iter().any(violated) {
            hit(Point::Violated);
        }
    }
    if expected.errors.len() > 1 {
        hit(Point::SeveralErrors);
    }
    if expected.data == Value::Null {
        hit(Point::DataNull);
    }
}

/// Whether the whole of `path` is there in `data`, with a null at its end.
fn leads_to_null(data: &Value, path: &[PathStep]) -> bool {
    let found = path.iter().try_fold(data, |value, step| match (value, step) {
        (Value::Object(members), PathStep::Key(key)) => members.iter().find(|(name, _)| name == key).map(|(_, value)| value),
        (Value::List(items), PathStep::Index(index)) => items.get(*index),
        _ => None,
    });
    found == Some(&Value::Null)
}

// ---- Judging a response -----------------------------------------------------------------

fn judge(expected: &Expected, response: &Response) -> Result<(), Fault> {
    let text = String::from_utf8_lossy(&response.data);
    let fault = |class, text| Err(Fault { class, text });
    let found = match json::parse(&response.data) {
        Ok(found) => found,
        Err(error) => return fault(Class::NotJson, format!("{error} in {text:?}")),
    };
    match json::difference(&expected.data, &found) {
        None => {}
        Some(Difference::SignOfZero(_)) => hit(Point::ZeroSign),
        Some(Difference::Real(difference)) => return fault(Class::Data, difference),
    }
    for (index, (expected, found)) in expected.errors.iter().zip(&response.errors).enumerate() {
        if expected.message != found.message || expected.path != found.path {
            return fault(Class::Errors, format!("error {index}: expected {:?} at {:?}, found {:?} at {:?}", expected.message, expected.path, found.message, found.path));
        }
        let path: Vec<Value> = found
            .path
            .iter()
            .map(|step| match step {
                PathStep::Key(key) => Value::Str(key.clone()),
                PathStep::Index(index) => Value::Int(*index as i64),
            })
            .collect();
        if json::parse(found.path_json().as_bytes()) != Ok(Value::List(path)) {
            return fault(Class::Errors, format!("error {index}: the path {:?} is printed as {}", found.path, found.path_json()));
        }
    }
    if expected.errors.len() != response.errors.len() {
        return fault(Class::Errors, format!("expected {} errors, found {}", expected.errors.len(), response.errors.len()));
    }
    Ok(())
}

// ---- Running a request ------------------------------------------------------------------

/// A waker that remembers being called.
#[derive(Default)]
struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, SeqCst);
    }
}

/// Tells the run about frames, with positions by their numbers in the model.
struct Watch<'r> {
    run: &'r Run,
    rendering: &'r Rendering,
}

impl Observer for Watch<'_> {
    fn frame(&self, pos: Pos, rows: usize) {
        self.run.opened(self.rendering.place(pos.index()), rows);
    }
}

/// More polls than any case needs.
const MOST_POLLS: usize = 50_000;

/// Runs `rendering` to its end, or drops it after `cancel_after` polls. Checks everything but
/// the response.
fn run(model: &Model, rendering: &Rendering, built: &Built, cancel_after: Option<usize>) -> Result<Option<Response>, Fault> {
    let run = Arc::new(Run::new(model));
    let context = Context::new().with(run.clone());
    let watch = Watch { run: &run, rendering };
    let mut request = Request::new(&context).observer(&watch);
    for bit in (0..63).filter(|bit| model.conditions >> bit & 1 == 1) {
        request = request.condition(bit);
    }
    let response = unwinding(|| {
        let future = execute(&built.kernels, &built.plan, built.at[model.root], &model.data, request);
        let response = drive(Box::pin(future), &run, rendering, cancel_after);
        // The request is gone, and a late event must find nothing.
        run.wake_late();
        response
    })?;
    if let Some(fault) = run.first_fault() {
        return Err(fault);
    }
    if run.frames().iter().any(|frames| *frames > 1) {
        hit(Point::SeveralFrames);
    }
    if !rendering.stores(model) && run.frames().iter().any(|frames| *frames > 0) {
        return Err(Fault { class: Class::PurePlan, text: "a frame was opened, and nothing is stored".to_owned() });
    }
    run.check_drops()?;
    Ok(response)
}

fn drive(mut future: Pin<Box<dyn Future<Output = Response> + Send + '_>>, run: &Run, rendering: &Rendering, cancel_after: Option<usize>) -> Result<Option<Response>, Fault> {
    let fault = |class, text: String| Err(Fault { class, text });
    let mut flag = Arc::<Flag>::default();
    let mut step = 0;
    // Set while a poll is made that nothing asked for.
    let mut spurious = false;
    for polls in 0..MOST_POLLS {
        if cancel_after == Some(polls) {
            hit(Point::Cancelled);
            return Ok(None);
        }
        flag.0.store(false, SeqCst);
        let waker = Waker::from(flag.clone());
        if let Poll::Ready(response) = future.as_mut().poll(&mut TaskContext::from_waker(&waker)) {
            if spurious {
                return fault(Class::LostWake, "the request was ready, and nothing had woken it".to_owned());
            }
            return Ok(Some(response));
        }
        if polls == 0 && !rendering.ways.iter().flatten().any(|way| way.waits.iter().any(|wait| wait.steps() > 0)) {
            return fault(Class::PurePlan, "the first poll left the request pending, and nothing has to wait".to_owned());
        }
        if flag.0.load(SeqCst) {
            spurious = false;
            continue;
        }
        let waiting = run.waiting();
        if waiting == 0 {
            return fault(Class::Hang, format!("the request is pending after {} polls, nothing woke it, and nothing waits for an event", polls + 1));
        }
        hit(Point::Waits);
        let decision = rendering.steps[step % rendering.steps.len()];
        if !spurious && decision & 0x30 != 0 {
            if decision & 0x10 != 0 {
                hit(Point::NewWaker);
                flag = Arc::default();
            }
            hit(Point::SpuriousPoll);
            spurious = true;
            continue;
        }
        spurious = false;
        if decision & 0x40 != 0 {
            run.wake_late();
        }
        run.bring_about(&chosen(decision, step, waiting), decision & 0x80 != 0);
        step += 1;
        if !flag.0.load(SeqCst) {
            return fault(Class::LostWake, format!("an event happened after {} polls, and the request was not woken", polls + 1));
        }
    }
    fault(Class::Hang, format!("the request is pending after {MOST_POLLS} polls"))
}

/// Which of `waiting` events happen at step number `step`, by place, in the order in which they
/// happen. Never none.
fn chosen(decision: u8, step: usize, waiting: usize) -> Vec<usize> {
    let mut places: Vec<usize> = (0..waiting).collect();
    let mut rng = Rng::new(u64::from(decision) << 32 | step as u64);
    match decision & 3 {
        0 => {}
        1 => places = vec![rng.below(waiting)],
        2 => places.reverse(),
        _ => {
            for at in (1..waiting).rev() {
                places.swap(at, rng.below(at + 1));
            }
            places.truncate(1 + rng.below(waiting));
        }
    }
    places
}

// ---- Panics -----------------------------------------------------------------------------

thread_local! {
    static CATCHING: Cell<bool> = const { Cell::new(false) };
    static CAUGHT: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Runs `f` and makes a fault of a panic. The panic is not printed.
fn unwinding<T>(f: impl FnOnce() -> Result<T, Fault>) -> Result<T, Fault> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let others = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if CATCHING.get() {
                CAUGHT.set(info.to_string());
            } else {
                others(info);
            }
        }));
    });
    CATCHING.set(true);
    let result = catch_unwind(AssertUnwindSafe(f));
    CATCHING.set(false);
    result.unwrap_or_else(|_| Err(Fault { class: Class::Panic, text: CAUGHT.take() }))
}

// ---- Reports ----------------------------------------------------------------------------

/// How many candidates are tried to make a failing case smaller.
const SHRINK_BUDGET: usize = 100_000;

/// Makes a failing case smaller while it fails in the same class: its two parts in turns.
pub fn shrink_case(bytes: &[u8], class: Class) -> Vec<u8> {
    let (first, second) = split(bytes);
    let (mut first, mut second) = (first.to_vec(), second.to_vec());
    let mut left = SHRINK_BUDGET;
    let mut fails = |first: &[u8], second: &[u8]| {
        left = left.saturating_sub(1);
        left > 0 && check(&join(first, second)).is_err_and(|fault| fault.class == class)
    };
    loop {
        let before = (first.clone(), second.clone());
        second = shrink(&second, SHRINK_BUDGET, |second| fails(&first, second));
        first = shrink(&first, SHRINK_BUDGET, |first| fails(first, &second));
        if before == (first.clone(), second.clone()) {
            return join(&first, &second);
        }
    }
}

/// The case that `bytes` describe, what was expected and what came of it, for people.
pub fn describe(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let case = Case::read(bytes);
    let expected = reference::execute(&case.model);
    let mut out = String::new();
    let mut line = |text: String| writeln!(out, "{text}").expect("a string takes any text");
    line(format!("bytes {}", to_hex(bytes)));
    match check(bytes) {
        Ok(()) => line("nothing is wrong".to_owned()),
        Err(fault) => line(format!("{:?}: {}", fault.class, fault.text)),
    }
    line(format!("\n{}", case.model));
    line(format!("the request has the conditions {:#x}", case.model.conditions));
    line(format!("\nexpected {}", expected.data));
    expected.errors.iter().for_each(|error| line(format!("  {:?} at {:?}", error.message, error.path)));
    for (index, rendering) in case.renderings.iter().enumerate() {
        line(format!("\nrendering {index}: {rendering}"));
        let built = match unwinding(|| Ok(rendering.build(&case.model))) {
            Ok(built) => built,
            Err(fault) => {
                line(fault.text);
                continue;
            }
        };
        line(built.plan.to_string());
        match run(&case.model, rendering, &built, None) {
            Err(fault) => line(format!("{:?}: {}", fault.class, fault.text)),
            Ok(None) => unreachable!("the request is not dropped"),
            Ok(Some(response)) => {
                line(format!("found {}", String::from_utf8_lossy(&response.data)));
                response.errors.iter().for_each(|error| line(format!("  {:?} at {:?}", error.message, error.path)));
            }
        }
    }
    if let Some(polls) = case.cancel_after {
        line(format!("\nrendering 0 is also dropped after {polls} polls"));
    }
    out
}
