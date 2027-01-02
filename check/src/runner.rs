//! A case run and judged.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Once};
use std::task::{Context as TaskContext, Poll, Wake, Waker};

use manifold_engine::{Budget, Context, Cut, Error, ErrorKind, Observer, PathStep, Pos, Request, Response, Span, Work};

use crate::choices::{Choices, Rng, join, split, to_hex};
use crate::cover::{Point, hit, next_case, uncounted};
use crate::json::{self, Difference, Value};
use crate::ledger::Attention;
use crate::limits::{Limits, Seen, accounts};
use crate::model::{Field, Model};
use crate::reference::{self, Expected};
use crate::render::{Built, Handing, NOT_ANSWERED, Pending, Rendering};
use crate::rig::{Blunder, Class, Fault, Kept, Manner, Run, Shared, Variables, Viewer};
use crate::shrink::shrink;
use crate::typed::{self, LOST};

/// A case as its bytes describe it.
pub struct Case {
    pub model: Arc<Model>,
    pub renderings: Vec<Rendering>,
    /// How many polls the first rendering gets, once more, before it is dropped.
    pub cancel_after: Option<usize>,
    /// A mistake that a kernel makes in one more run of the first rendering.
    pub blunder: Option<Blunder>,
    /// Whether the first rendering runs once more with a loader or a batch resolver that returns a
    /// wrong number of results.
    pub miscounts: bool,
    /// The limits that the first rendering runs with once more.
    pub limits: Limits,
    /// How the observer of every run takes what it is told.
    pub attention: Attention,
    /// Whether the first rendering runs once more without an observer, and with its limits too.
    pub unwatched: bool,
}

impl Case {
    pub fn read(bytes: &[u8]) -> Case {
        let (first, second) = split(bytes);
        let mut model = Model::read(&mut Choices::new(first));
        let mut choices = Choices::new(second);
        let count = 1 + choices.below(3);
        let cancel_after = choices.odds(80).then(|| choices.below(8));
        let blunder = choices.odds(20).then(|| choices.pick(&Blunder::ALL));
        let miscounts = choices.odds(40);
        let mut renderings: Vec<Rendering> = (0..count).map(|_| Rendering::read(&mut choices, &model)).collect();
        for rendering in &mut renderings {
            rendering.items = Handing::read(&mut choices);
        }
        // Read last, so that the bytes before mean the same with arguments and kept values, and without.
        model.read_arguments(&mut choices);
        model.read_kept(&mut choices);
        // And the limits after those.
        let mut limits = Limits::read(&mut choices);
        // And what things cost after that.
        if choices.odds(230) {
            limits.read_points(&mut choices);
            model.read_costs(&mut choices);
        }
        // And after that by which keys loaders know objects, and which fields load them if they share any.
        model.read_keys(&mut choices);
        if model.shares_keys() {
            let decisions = [(); 8].map(|()| choices.byte());
            for (turn, rendering) in renderings.iter_mut().enumerate() {
                rendering.load(&model, &decisions, turn);
            }
        }
        // And which recipes fail after that.
        model.read_recipes(&mut choices);
        // And which leaves are enums after that.
        model.read_enums(&mut choices);
        // And how the observer takes what it is told at the very end.
        let attention = if choices.odds(128) { Attention::read(&mut choices) } else { Attention::default() };
        let unwatched = choices.odds(64);
        // What batchers and resolvers do without points is told by the schedule, and by what is left.
        let refusals = [(); 8].map(|()| choices.byte());
        for rendering in &mut renderings {
            rendering.refuse(&refusals);
        }
        // And last which rules there are, and what they say.
        model.read_rules(&mut choices);
        Case { model: Arc::new(model), renderings, cancel_after, blunder, miscounts, limits, attention, unwatched }
    }
}

/// Where a case runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// On one thread. Two runs of a case do the same.
    Plain,
    /// Events happen on other threads while the request is polled, and the request moves to
    /// another thread between polls. A failure may need several runs to show.
    Threaded,
}

/// Runs the case that `bytes` describe. An error is the first thing found wrong.
pub fn check(bytes: &[u8]) -> Result<(), Fault> {
    check_in(bytes, Mode::Plain)
}

pub fn check_in(bytes: &[u8], mode: Mode) -> Result<(), Fault> {
    next_case();
    check_case(&Case::read(bytes), mode)
}

pub fn check_case(case: &Case, mode: Mode) -> Result<(), Fault> {
    let expected = reference::execute(&case.model);
    count(case, &expected);
    let manner = Manner { threaded: mode == Mode::Threaded, attention: case.attention, ..Manner::default() };
    let serial = Manner { serial: true, ..manner };
    // The fields of the root of a serial operation stand alone.
    let alone = case.model.positions[case.model.root].fields.iter().all(|field| field.links.stand_alone());
    let other = case.model.with_other_variables().map(|model| {
        let expected = reference::execute(&model);
        (Arc::new(model), expected)
    });
    let mut first: Option<(usize, bool, Vec<u8>)> = None;
    for (index, rendering) in case.renderings.iter().enumerate() {
        let built = unwinding(|| Ok(rendering.build(&case.model)))?;
        let mut plain = 0;
        for manner in [Some(manner), alone.then_some(serial)].into_iter().flatten() {
            if manner.serial {
                hit(Point::Serial);
            }
            let manner = Manner { traced: case.unwatched && index == 0, ..manner };
            let answer = run(&case.model, rendering, &built, manner, None)?.expect("a request that is not dropped has a response");
            if manner.traced {
                run_unwatched(&case.model, rendering, &built, manner, &answer)?;
            }
            let (objects, spent) = (answer.run.gathered(), answer.run.spent());
            let data = judge(&expected, answer)?;
            if rendering.is_exact() && data.len() != expected.size {
                return Err(Fault { class: Class::Data, text: format!("the data has {} bytes, and the reference counts {}", data.len(), expected.size) });
            }
            if index == 0 && case.limits.are_there() {
                let budget = case.limits.budget(spent, objects, data.len());
                run_limited(case, rendering, &built, Manner { budget, halt: case.limits.halt, ..manner }, &expected, spent)?;
            }
            if !manner.serial {
                plain = spent;
            } else if rendering.spends_the_same(&case.model) && data != b"null" {
                // Its root fields load and file nothing twice, and all of them ran.
                if spent != plain {
                    return Err(Fault { class: Class::Limits, text: format!("a serial operation spent {spent} points, and another one {plain}") });
                }
                if spent > 0 {
                    hit(Point::PointsSchedule);
                }
            }
            match &first {
                Some((other, exact, first)) if *exact && rendering.is_exact() => {
                    hit(Point::SeveralRenderings);
                    if *first != data {
                        let text = format!("rendering {index} gave {:?}, rendering {other} {:?}", String::from_utf8_lossy(&data), String::from_utf8_lossy(first));
                        return Err(Fault { class: Class::Renderings, text });
                    }
                }
                Some((_, true, _)) => {}
                _ => first = Some((index, rendering.is_exact(), data)),
            }
            if let (0, Some(polls)) = (index, case.cancel_after) {
                // The same plan again: it can be run any number of times.
                if let Some(answer) = run(&case.model, rendering, &built, manner, Some(polls))? {
                    answer.end()?;
                }
            }
        }
        if let (0, Some((model, expected))) = (index, &other) {
            // Another request for the same plan, between two that have the first one's variables.
            hit(Point::OtherVariables);
            if case.model.all_refusing() != model.all_refusing() {
                hit(Point::RefusedOnce);
            }
            let (one, other) = (&case.model, model);
            if one.catalog.iter().any(|node| one.barred(node) != other.barred(node)) {
                hit(Point::RuleOtherViewer);
            }
            let answer = run(model, rendering, &built, manner, None)?.expect("a request that is not dropped has a response");
            judge(expected, answer)?;
        }
        // A field delivered as text says nothing of loads that fail below it, and of two rows of
        // one object only one may be in the call that fails.
        if rendering.may_miscount() && rendering.is_exact() && !rendering.has_look_alikes(&case.model) && index == 0 && case.miscounts {
            let mut overrides = HashMap::new();
            let manner = Manner { miscount: true, ..manner };
            let answer = run_in(&case.model, rendering, &built, manner, None, &mut false, &mut overrides)?.expect("the request is not dropped");
            judge(&reference::execute_with(&case.model, &overrides), answer)?;
        }
        // Text in the place of objects that rules are to be asked about fails its field.
        if index == 0 && rendering.may_smuggle(&case.model) {
            let mut overrides = HashMap::new();
            let manner = Manner { smuggles: true, ..manner };
            let answer = run_in(&case.model, rendering, &built, manner, None, &mut false, &mut overrides)?.expect("the request is not dropped");
            judge(&reference::execute_with(&case.model, &overrides), answer)?;
        }
        let unmade = may_ask_unmade(&case.model).then_some(Blunder::Unmade);
        let viewer = case.model.has_rules().then_some(Blunder::Viewer);
        for blunder in [case.blunder, unmade, viewer].into_iter().flatten().filter(|_| index == 0) {
            run_blunder(&case.model, rendering, &built, Manner { blunder: Some(blunder), ..manner })?;
        }
    }
    Ok(())
}

/// Whether an effect may run that provides a field whose arguments cannot be made and which the request does not
/// want.
fn may_ask_unmade(model: &Model) -> bool {
    model.positions.iter().enumerate().any(|(index, position)| {
        let work = position.work(|when| when.holds(model.conditions));
        (0..position.fields.len()).any(|field| {
            position.leader(field) != field && !work.runs[field] && work.starts[position.leader(field)] && position.fields[field].takes_variable() && model.refusal(index, field).is_some()
        })
    })
}

/// Runs a request once more without an observer. It does the same in the same order as the one that
/// `watched` is the answer of, and answers the same.
fn run_unwatched(model: &Arc<Model>, rendering: &Rendering, built: &Built, manner: Manner, watched: &Answer) -> Result<(), Fault> {
    // Events on other threads make another request of one that is cut short.
    let is_cut = watched.run.may_be_cut();
    if manner.threaded && (is_cut || manner.budget != Budget::UNLIMITED || manner.halt.is_some()) {
        return Ok(());
    }
    hit(Point::Unwatched);
    for (holds, point) in [(is_cut, Point::UnwatchedCut), (manner.serial, Point::UnwatchedSerial), (rendering.patient, Point::UnwatchedPatient)] {
        if holds {
            hit(point);
        }
    }
    let wrong = |text: String| Err(Fault { class: Class::Unwatched, text: format!("without an observer, {text}") });
    let answer = uncounted(|| run(model, rendering, built, Manner { unwatched: true, ..manner }, None))?.expect("the request is not dropped");
    let (one, other) = (&watched.response, &answer.response);
    let errors = |response: &Response| -> Vec<(String, Vec<PathStep>, ErrorKind, Option<usize>)> {
        response.errors.iter().map(|error| (error.message.clone(), error.path.clone(), error.kind, error.source().map(|kept: &Kept| kept.number))).collect()
    };
    if (&one.data, one.cut, one.unlisted) != (&other.data, other.cut, other.unlisted) || errors(one) != errors(other) {
        let told = |response: &Response| format!("{:?} with {:?}, cut {:?}", String::from_utf8_lossy(&response.data), errors(response), response.cut);
        return wrong(format!("the response was {}, and {} with one", told(other), told(one)));
    }
    if !manner.threaded {
        if one.spent != other.spent {
            return wrong(format!("{} points were spent, and {} with one", other.spent, one.spent));
        }
        let (one, other) = (watched.run.trace(), answer.run.trace());
        if one != other {
            let at = one.iter().zip(&other).position(|(one, other)| one != other).unwrap_or(one.len().min(other.len()));
            return wrong(format!("step {at} was {:?}, and {:?} with one", other.get(at), one.get(at)));
        }
    }
    answer.end()
}

/// Runs a request that has limits. `unlimited` is what it answers without, and `full` how many points it
/// spends then.
fn run_limited(case: &Case, rendering: &Rendering, built: &Built, manner: Manner, unlimited: &Expected, full: u64) -> Result<(), Fault> {
    let (model, limits) = (&case.model, &case.limits);
    limits.count();
    let marked = |fault: Fault| Fault { text: format!("with {:?}, {:?}, serial {}: {}", manner.budget, manner.halt, manner.serial, fault.text), ..fault };
    let run = |manner| run(model, rendering, built, manner, None).map(|answer| answer.expect("the request is not dropped"));
    // All errors are listed at first: they tell what the rig cannot.
    let answer = run(manner).map_err(marked)?;
    if manner.traced {
        run_unwatched(model, rendering, built, manner, &answer).map_err(marked)?;
    }
    let manner = Manner { traced: false, ..manner };
    let spent = answer.response.spent;
    let expected = judge_limited(model, rendering, manner, unlimited, full, answer).map_err(marked)?;
    let Some(errors) = limits.errors else { return Ok(()) };
    // Another run of a request that events on other threads cut short is another one.
    if manner.threaded && (manner.halt.is_some() || limits.objects.is_some() || limits.points.is_some()) {
        return Ok(());
    }
    let manner = Manner { budget: Budget { errors, ..manner.budget }, ..manner };
    let expected = expected.listing(errors);
    if expected.unlisted > 0 {
        hit(Point::Unlisted);
    }
    let answer = run(manner).map_err(marked)?;
    if !manner.threaded && answer.response.spent != spent {
        return Err(marked(Fault { class: Class::Limits, text: format!("{} points were spent, and {spent} with all errors listed", answer.response.spent) }));
    }
    judge(&expected, answer).map_err(marked)?;
    Ok(())
}

/// Holds the answer of a request that has limits and lists all its errors against the reference.
/// Returns what was expected.
fn judge_limited(model: &Model, rendering: &Rendering, manner: Manner, unlimited: &Expected, full: u64, answer: Answer) -> Result<Expected, Fault> {
    let (response, run, budget) = (&answer.response, &answer.run, manner.budget);
    let wrong = |text: String| Err(Fault { class: Class::Limits, text });
    // What holds whatever the rig knows.
    if response.data.len() > budget.bytes && response.data != b"null" {
        return wrong(format!("the data has {} bytes", response.data.len()));
    }
    if run.gathered() > budget.objects {
        return wrong(format!("{} objects were taken", run.gathered()));
    }
    // A request that is cut short does a part of the work, and never other work.
    if response.spent > full {
        return wrong(format!("{} points were spent, and {full} are without limits", response.spent));
    }
    let refusal = run.with_meter(|meter, _| meter.refusal());
    if budget.points >= full {
        if refusal == Some(Cut::Points) || response.cut == Some(Cut::Points) {
            return wrong(format!("points were refused, and the {full} that all of it takes were there"));
        }
        // Points are the only limit, and there are enough of them.
        if (Budget { points: u64::MAX, ..budget }) == Budget::UNLIMITED && manner.halt.is_none() {
            if response.cut.is_some() || response.spent != full {
                return wrong(format!("`cut` is {:?} and {} points were spent, where {full} are enough", response.cut, response.spent));
            }
            compare(unlimited, response)?;
        }
        if budget.points == full && response.spent == full && full > 0 {
            hit(Point::PointsExact);
        }
    }
    let cuts = response.errors.iter().filter(|error| error.kind == ErrorKind::Cut).count();
    match response.cut {
        Some(Cut::Bytes) if response.data != b"null" => return wrong("the response is refused and has data".to_owned()),
        Some(cut @ (Cut::Stop | Cut::Points | Cut::Objects)) => {
            let reason = cut.to_string();
            // What awaited something that was not started may have failed with that.
            let other = |error: &Error| !error.message.ends_with(&reason) && ![LOST, NOT_ANSWERED].contains(&&*error.message);
            if cuts == 0 || response.errors.iter().any(|error| error.kind == ErrorKind::Cut && other(error)) {
                return wrong(format!("`cut` is {cut:?}, and the errors are {:?}", response.errors));
            }
        }
        None if cuts > 0 => return wrong(format!("`cut` is `None`, and the errors are {:?}", response.errors)),
        // Nothing is missing.
        None => compare(unlimited, response)?,
        _ => {}
    }
    let positions = 0..model.positions.len();
    let stored: Vec<Vec<bool>> = positions.map(|position| (0..model.positions[position].fields.len()).map(|field| rendering.is_stored(model, position, field)).collect()).collect();
    let (opaque, made) = (rendering.opaque(model), run.made_arguments());
    let expected = run.with_meter(|meter, _| {
        let expect = |account| {
            let seen = Seen { meter, account, serial: manner.serial, model, rendering, stored: &stored, opaque: &opaque, made: &made, response };
            reference::execute_within(model, &seen, manner.serial, budget.bytes)
        };
        accounts(meter, run.is_stopped_elsewhere()).into_iter().map(expect).collect::<Vec<_>>()
    });
    let found: Vec<Result<(), Fault>> = expected.iter().map(|expected| compare(expected, response)).collect();
    let Some(right) = found.iter().position(Result::is_ok) else {
        return Err(found.into_iter().next().and_then(Result::err).expect("there is an account of every request"));
    };
    let expected = expected.into_iter().nth(right).expect("the place is that of one of them");
    if let Some(late) = run.with_meter(|meter, _| meter.entered().iter().copied().find(|field| !expected.reached.contains(field))) {
        return Err(Fault { class: Class::AfterCut, text: format!("root field {late} was run, and the response had ended before it") });
    }
    count_cut(&expected, run, refusal, manner.serial);
    judge(&expected, answer)?;
    Ok(expected)
}

/// Notes what cut a request short, and what came of it.
fn count_cut(expected: &Expected, run: &Run, refusal: Option<Cut>, serial: bool) {
    let stopped = run.may_be_cut() && refusal.is_none();
    // Whether the request had run out of points before something else ended it.
    let (closed, over) = run.with_meter(|meter, _| (meter.has_run_out(), meter.is_over()));
    if closed {
        match expected.cut {
            Some(Cut::Stop) if run.with_meter(|meter, _| meter.interrupted) => hit(Point::ClosedStop),
            Some(Cut::Stop) => hit(Point::ClosedStopRows),
            Some(Cut::Objects) => hit(Point::ClosedObjects),
            Some(Cut::Bytes) => hit(Point::ClosedBytes),
            _ if over => hit(Point::ClosedHeld),
            _ if run.with_meter(|meter, _| meter.is_stopped()) => hit(Point::ClosedStopUnshown),
            _ => hit(Point::ClosedEnds),
        }
    }
    match expected.cut {
        Some(Cut::Stop) => hit(Point::CutStop),
        Some(Cut::Points) => hit(Point::CutPoints),
        Some(Cut::Objects) => hit(Point::CutObjects),
        Some(Cut::Bytes) => {
            hit(Point::CutBytes);
            let error = expected.errors.last().expect("a response that is refused has an error");
            let stored = run.with_meter(|meter, _| meter.has_stored_too_much());
            hit(match error.path[..] {
                _ if stored => Point::BytesStored,
                [] => Point::BytesEnd,
                [_] if serial => Point::BytesRoot,
                _ => Point::BytesWriter,
            });
        }
        None if refusal == Some(Cut::Points) => hit(Point::PointsUnshown),
        None if refusal.is_some() => hit(Point::ObjectsUnshown),
        None if stopped => hit(Point::StopDone),
        None => hit(Point::LimitKept),
    }
    if expected.cut != Some(Cut::Bytes) && expected.errors.iter().any(|error| error.kind == ErrorKind::Cut && !leads_to_null(&expected.data, &error.path)) {
        hit(Point::CutViolated);
    }
}

/// Runs a request in which a kernel makes a mistake that should panic.
fn run_blunder(model: &Arc<Model>, rendering: &Rendering, built: &Built, manner: Manner) -> Result<(), Fault> {
    let blunder = manner.blunder.expect("the run is for a mistake");
    let mut made = false;
    if blunder == Blunder::Recipe {
        return match unwinding(|| Ok(rendering.build_mistyped(model).is_some())) {
            Err(Fault { text, .. }) if text.contains(blunder.message()) => {
                hit(Point::MistypedRecipe);
                Ok(())
            }
            Err(fault) => Err(fault),
            Ok(true) => Err(Fault { class: Class::Blunder, text: "a plan was built with a recipe for arguments that its kernel does not read".to_owned() }),
            Ok(false) => Ok(()),
        };
    }
    match run_in(model, rendering, built, manner, None, &mut made, &mut HashMap::new()) {
        Err(Fault { class: Class::Panic, text }) if made && text.contains(blunder.message()) => {
            hit(match blunder {
                Blunder::Variables => Point::LackedVariables,
                Blunder::Unmade => Point::UnmadeAsked,
                Blunder::Viewer => Point::LackedViewer,
                _ => Point::Blunder,
            });
            Ok(())
        }
        Err(fault) => Err(fault),
        Ok(_) if made => Err(Fault { class: Class::Blunder, text: format!("a kernel made the mistake {blunder:?}, and nothing came of it") }),
        Ok(_) => Ok(()),
    }
}

fn count(case: &Case, expected: &Expected) {
    let model = &case.model;
    if model.positions.iter().any(|position| position.work(|when| when.holds(model.conditions)).runs.contains(&false)) {
        hit(Point::Excluded);
    }
    if model.has_costs() {
        hit(Point::PlanCosts);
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
    if model.barred(&model.data.node).is_some() {
        hit(Point::RuleRoot);
        if model.positions[model.root].fields.iter().all(|field| field.links.stand_alone()) {
            hit(Point::RuleRootSerial);
        }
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

/// A response, and the run it came from.
struct Answer {
    response: Response,
    run: Arc<Run>,
}

impl Answer {
    /// Drops the response, and checks that what its errors kept went with it.
    fn end(self) -> Result<(), Fault> {
        drop(self.response);
        self.run.check_drops(None)
    }
}

/// Holds `answer` against what is expected, and drops it. Returns the text of the data.
fn judge(expected: &Expected, mut answer: Answer) -> Result<Vec<u8>, Fault> {
    compare(expected, &answer.response)?;
    let data = std::mem::take(&mut answer.response.data);
    answer.end()?;
    Ok(data)
}

fn compare(expected: &Expected, response: &Response) -> Result<(), Fault> {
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
        let kept = found.source().map(|kept: &Kept| kept.number);
        if expected.kind != found.kind || expected.kept != kept || found.source.is_some() != kept.is_some() {
            let what = |kind, kept: Option<usize>| format!("{kind:?} and keeps {kept:?}");
            let stranger = if found.source.is_some() && kept.is_none() { ", but something that no kernel gave" } else { "" };
            return fault(
                Class::Errors,
                format!("error {index}, {:?} at {:?}: expected {}, found {}{stranger}", found.message, found.path, what(expected.kind, expected.kept), what(found.kind, kept)),
            );
        }
        hit(match found.kind {
            ErrorKind::Failed => Point::KindFailed,
            ErrorKind::Denied => Point::KindDenied,
            ErrorKind::Null => Point::KindNull,
            ErrorKind::Unrepresentable => Point::KindUnrepresentable,
            ErrorKind::Mistake => Point::KindMistake,
            ErrorKind::Cut => Point::KindCut,
        });
        if kept.is_some() {
            hit(Point::ErrorKept);
        }
        // Another kind or another kept value makes another error.
        let kind = if found.kind == ErrorKind::Failed { ErrorKind::Null } else { ErrorKind::Failed };
        let others = [Error { kind, ..found.clone() }, Error { source: Some(Arc::new(())), ..found.clone() }];
        if *found != found.clone() || others.contains(found) {
            return fault(Class::Errors, format!("error {index}, {:?} at {:?}: it is not equal to itself, or equal to another one", found.message, found.path));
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
    if (expected.cut, expected.unlisted) != (response.cut, response.unlisted) {
        return fault(Class::Limits, format!("expected `cut` to be {:?} and {} errors not listed, found {:?} and {}", expected.cut, expected.unlisted, response.cut, response.unlisted));
    }
    Ok(())
}

// ---- Running a request ------------------------------------------------------------------

/// A waker that remembers being called, and how often.
#[derive(Default)]
struct Flag(AtomicBool, AtomicUsize);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, SeqCst);
        self.1.fetch_add(1, SeqCst);
    }
}

/// Tells the run about frames, with positions by their numbers in the model, and about work.
struct Watch<'r> {
    run: &'r Run,
    rendering: &'r Rendering,
}

impl Observer for Watch<'_> {
    fn frame(&self, pos: Pos, rows: usize) {
        self.run.opened(self.rendering.place(pos.index()), rows);
    }

    fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
        let (number, calls) = self.run.tells(work)?;
        Some(Arc::new(Followed { run: self.run, number, calls }))
    }
}

/// A piece of work that goes on. Each of its parts is run `calls` times.
struct Followed<'r> {
    run: &'r Run,
    number: usize,
    calls: usize,
}

impl Span for Followed<'_> {
    fn run(&self, part: &mut dyn FnMut()) {
        /// Also when the part panics.
        struct Leaves<'f, 'r>(&'f Followed<'r>);
        impl Drop for Leaves<'_, '_> {
            fn drop(&mut self) {
                self.0.run.leaves(self.0.number);
            }
        }
        // A part that is not run here is run outside, and nobody sees what it is a part of.
        if self.calls > 0 {
            self.run.enters(self.number);
            let _leaves = Leaves(self);
            (0..self.calls).for_each(|_| part());
        }
    }
}

impl Drop for Followed<'_> {
    fn drop(&mut self) {
        self.run.ends(self.number);
    }
}

/// More polls than any case needs.
const MOST_POLLS: usize = 50_000;

/// Runs `rendering` to its end, or drops it after `cancel_after` polls. Checks everything but
/// the response.
fn run(model: &Arc<Model>, rendering: &Rendering, built: &Built, manner: Manner, cancel_after: Option<usize>) -> Result<Option<Answer>, Fault> {
    run_in(model, rendering, built, manner, cancel_after, &mut false, &mut HashMap::new())
}

/// Like [`run`], and says whether a kernel made the mistake it was to make, and which fields failed
/// because the call of a loader did.
fn run_in(
    model: &Arc<Model>,
    rendering: &Rendering,
    built: &Built,
    manner: Manner,
    cancel_after: Option<usize>,
    made: &mut bool,
    overrides: &mut HashMap<(usize, usize), String>,
) -> Result<Option<Answer>, Fault> {
    let manner = Manner { patient: rendering.patient, refusals: rendering.refusals, ..manner };
    let run = Arc::new(Run::new(model, rendering.title(model), rendering.meddles, rendering.opaque(model), rendering.starts(), manner));
    let mut context = Context::new().with(Shared(run.clone()));
    let takes = model.positions.iter().flat_map(|position| &position.fields).any(Field::takes_variable);
    if !(manner.blunder == Some(Blunder::Variables) && takes && run.makes(Blunder::Variables)) {
        context = context.with(Variables(model.variables));
    }
    if !(manner.blunder == Some(Blunder::Viewer) && run.makes(Blunder::Viewer)) {
        context = context.with(Viewer(model.viewer));
    }
    if rendering.builder {
        context = typed::with_loaders(context, &run, rendering.loads, model.loads);
    }
    let watch = Watch { run: &run, rendering };
    let mut request = Request::new(&context);
    if !manner.unwatched {
        request = request.observer(&watch);
    }
    if rendering.patient {
        request = request.patient();
    }
    if manner.budget != Budget::UNLIMITED {
        request = request.budget(manner.budget);
    }
    if manner.halt.is_some() {
        request = request.stop(&run.stop);
    }
    for bit in (0..63).filter(|bit| model.conditions >> bit & 1 == 1) {
        request = request.condition(bit);
    }
    let response = unwinding(|| {
        let future = built.execute(&model.data, request, manner.serial);
        let drive = if manner.threaded { drive_threaded } else { drive };
        let response = drive(future, &run, rendering, cancel_after);
        // The request is gone, and a late event must find nothing.
        run.wake_late();
        response
    });
    *made = run.made();
    *overrides = run.overrides();
    // Values are dropped once also when a kernel panics.
    let response = match response {
        Err(fault) if *made => {
            if run.check_work(false) {
                hit(Point::WorkPanicked);
            }
            return Err(run.check_drops(None).err().or(run.first_work_fault()).unwrap_or(fault));
        }
        response => response?,
    };
    if let Some(response) = &response {
        run.check_starts();
        run.check_spent(response);
    }
    if cancel_after == Some(0) {
        run.check_unpolled();
    }
    if run.check_work(response.is_some()) {
        hit(if response.is_some() { Point::WorkCut } else { Point::WorkDropped });
    }
    if let Some(fault) = run.first_fault() {
        return Err(fault);
    }
    if run.frames().iter().any(|frames| *frames > 1) {
        hit(Point::SeveralFrames);
    }
    if !rendering.stores(model) && run.frames().iter().any(|frames| *frames > 0) {
        return Err(Fault { class: Class::PurePlan, text: "a frame was opened, and nothing is stored".to_owned() });
    }
    run.check_drops(response.as_ref())?;
    Ok(response.map(|response| Answer { response, run }))
}

fn drive(mut future: Pending<'_>, run: &Run, rendering: &Rendering, cancel_after: Option<usize>) -> Result<Option<Response>, Fault> {
    let fault = |class, text: String| Err(Fault { class, text });
    let mut flag = Arc::<Flag>::default();
    let (mut step, mut turn) = (0, 0);
    // Set while a poll is made that nothing asked for.
    let mut spurious = false;
    // The waker of the last poll.
    let mut before = flag.clone();
    for polls in 0..MOST_POLLS {
        if cancel_after == Some(polls) {
            hit(Point::Cancelled);
            return Ok(None);
        }
        if run.stops_before(polls) {
            hit(if polls == 0 { Point::StopFirst } else { Point::StopBetween });
            run.stop_between();
            if polls > 0 && !before.0.load(SeqCst) {
                return fault(Class::LostWake, format!("the request was stopped after {polls} polls, and not woken"));
            }
            spurious = false;
        }
        flag.0.store(false, SeqCst);
        flag.1.store(0, SeqCst);
        before = flag.clone();
        run.begins_poll();
        let waker = Waker::from(flag.clone());
        if let Poll::Ready(response) = future.as_mut().poll(&mut TaskContext::from_waker(&waker)) {
            if spurious {
                return fault(Class::LostWake, "the request was ready, and nothing had woken it".to_owned());
            }
            run.ends_scope();
            return ended(run, response);
        }
        if run.was_stopped() {
            return fault(Class::AfterCut, format!("the request was stopped, and is pending after {} polls", polls + 1));
        }
        run.pauses(flag.0.load(SeqCst));
        if polls == 0 && !rendering.has_waits() {
            return fault(Class::PurePlan, "the first poll left the request pending, and nothing has to wait".to_owned());
        }
        if flag.0.load(SeqCst) {
            spurious = false;
            // The request is polled again. Some of the time its executor has more wakes for it
            // before that.
            let decision = rendering.steps[turn % rendering.steps.len()];
            turn += 1;
            let waiting = run.waiting();
            if decision & 0x04 != 0 && waiting > 0 {
                if !run.goes_around() {
                    hit(Point::WokenYield);
                }
                run.bring_about_between(&chosen(decision, turn, waiting), decision & 0x80 != 0);
            }
            if decision & 0x08 != 0 {
                run.wake_yielded();
            }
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
        run.bring_about_between(&chosen(decision, step, waiting), decision & 0x80 != 0);
        step += 1;
        if !flag.0.load(SeqCst) {
            return fault(Class::LostWake, format!("an event happened after {} polls, and the request was not woken", polls + 1));
        }
        // It waited, so nothing had woken it since its last poll.
        let woken = flag.1.swap(0, SeqCst);
        if woken > 1 {
            return fault(Class::LostWake, format!("the request was woken {woken} times for one wait after {} polls", polls + 1));
        }
    }
    fault(Class::Hang, format!("the request is pending after {MOST_POLLS} polls"))
}

/// A request is ready: nothing of it may be left.
fn ended(run: &Run, response: Response) -> Result<Option<Response>, Fault> {
    match run.in_flight() {
        0 => Ok(Some(response)),
        count => Err(Fault { class: Class::Drops, text: format!("the request is ready, and {count} futures are still there") }),
    }
}

/// How many threads bring about events.
const FIRING: usize = 2;

/// Like [`drive`], with events that happen on other threads at any time. Every other poll is on a
/// thread of its own.
fn drive_threaded(mut future: Pending<'_>, run: &Run, rendering: &Rendering, cancel_after: Option<usize>) -> Result<Option<Response>, Fault> {
    /// Set when it is dropped, also by a panic, so that the other threads end.
    struct Over(AtomicBool);
    struct End<'o>(&'o Over);
    impl Drop for End<'_> {
        fn drop(&mut self) {
            self.0.0.store(true, SeqCst);
        }
    }
    let over = Over(AtomicBool::new(false));
    let fire = |seed: u64| {
        let mut rng = Rng::new(seed);
        // Nothing happens any more once the request has been stopped: that alone must wake it.
        while !over.0.load(SeqCst) && !run.was_stopped() {
            match run.waiting() {
                0 => std::thread::yield_now(),
                waiting => run.bring_about(&[rng.below(waiting)], rng.below(4) == 0),
            }
            if rng.below(16) == 0 {
                run.wake_late();
            }
        }
        Ok(())
    };
    std::thread::scope(|scope| {
        let end = End(&over);
        for (thread, step) in rendering.steps.iter().enumerate().take(FIRING) {
            let seed = u64::from(*step) << 8 | thread as u64;
            scope.spawn(move || {
                if let Err(fault) = unwinding(|| fire(seed)) {
                    run.fault(fault.class, fault.text);
                }
            });
        }
        if let Some(delay) = run.stops_elsewhere() {
            let over = &over;
            hit(Point::StopElsewhere);
            scope.spawn(move || {
                for _ in 0..delay * 4 {
                    if over.0.load(SeqCst) {
                        return;
                    }
                    std::thread::yield_now();
                }
                run.stop_elsewhere();
            });
        }
        let flag = Arc::<Flag>::default();
        for polls in 0..MOST_POLLS {
            if cancel_after == Some(polls) {
                hit(Point::Cancelled);
                drop(future);
                return Ok(None);
            }
            flag.0.store(false, SeqCst);
            run.begins_poll();
            let stopped = run.was_stopped();
            let waker = Waker::from(flag.clone());
            let mut poll = || unwinding(|| Ok(future.as_mut().poll(&mut TaskContext::from_waker(&waker))));
            let polled = if polls % 2 == 1 {
                hit(Point::Moved);
                std::thread::scope(|scope| scope.spawn(poll).join().expect("a panic is caught on its thread"))?
            } else {
                poll()?
            };
            if let Poll::Ready(response) = polled {
                drop(future);
                drop(end);
                return ended(run, response);
            }
            run.goes_past_the_end();
            if stopped {
                return Err(Fault { class: Class::AfterCut, text: format!("the request was stopped, and is pending after {} polls", polls + 1) });
            }
            hit(Point::Waits);
            for look in 1.. {
                if flag.0.load(SeqCst) {
                    break;
                }
                std::thread::yield_now();
                // Asking for events takes a lock that the other threads take as well. It would
                // put the threads in order where the engine has to, so it is done now and then.
                if look % 16 != 0 {
                    continue;
                }
                if run.was_stopped() && !flag.0.load(SeqCst) {
                    return Err(Fault { class: Class::LostWake, text: format!("the request is pending after {} polls, it was stopped, and that did not wake it", polls + 1) });
                }
                // The wake-ups of events that have been brought about are over when this says
                // so, and then the request has been woken if it ever will be.
                if !run.has_events() && !flag.0.load(SeqCst) {
                    return Err(Fault { class: Class::LostWake, text: format!("the request is pending after {} polls, every event has happened, and nothing woke it", polls + 1) });
                }
            }
        }
        Err(Fault { class: Class::Hang, text: format!("the request is pending after {MOST_POLLS} polls") })
    })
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
    let before = CATCHING.replace(true);
    let result = catch_unwind(AssertUnwindSafe(f));
    CATCHING.set(before);
    result.unwrap_or_else(|_| Err(Fault { class: Class::Panic, text: CAUGHT.take() }))
}

// ---- Reports ----------------------------------------------------------------------------

/// How many candidates are tried to make a failing case smaller.
const SHRINK_BUDGET: usize = 100_000;

/// How often a case is run on several threads before it is taken not to fail.
const THREADED_RUNS: usize = 20;

/// Makes a failing case smaller while it fails in the same class: its two parts in turns.
pub fn shrink_case(bytes: &[u8], mode: Mode, class: Class) -> Vec<u8> {
    let (first, second) = split(bytes);
    let (mut first, mut second) = (first.to_vec(), second.to_vec());
    let (runs, mut left) = if mode == Mode::Threaded { (THREADED_RUNS, SHRINK_BUDGET / 100) } else { (1, SHRINK_BUDGET) };
    let mut fails = |first: &[u8], second: &[u8]| {
        left = left.saturating_sub(1);
        left > 0 && (0..runs).any(|_| check_in(&join(first, second), mode).is_err_and(|fault| fault.class == class))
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

/// The case that `bytes` describe, without running it.
pub fn outline(bytes: &[u8]) -> String {
    let case = Case::read(bytes);
    let renderings: Vec<String> = case.renderings.iter().enumerate().map(|(index, rendering)| format!("rendering {index}: {rendering}")).collect();
    format!("bytes {}\n\n{}\nthe request has the conditions {:#x}\n\n{}", to_hex(bytes), case.model, case.model.conditions, renderings.join("\n"))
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
    expected.errors.iter().for_each(|error| line(format!("  {:?} at {:?}, {:?}, keeps {:?}", error.message, error.path, error.kind, error.kept)));
    for (index, rendering) in case.renderings.iter().enumerate() {
        line(format!("\nrendering {index}: {rendering}"));
        let built = match unwinding(|| Ok(rendering.build(&case.model))) {
            Ok(built) => built,
            Err(fault) => {
                line(fault.text);
                continue;
            }
        };
        line(built.plan().to_string());
        match run(&case.model, rendering, &built, Manner::default(), None) {
            Err(fault) => line(format!("{:?}: {}", fault.class, fault.text)),
            Ok(None) => unreachable!("the request is not dropped"),
            Ok(Some(Answer { response, .. })) => {
                line(format!("found {}", String::from_utf8_lossy(&response.data)));
                let kept = |error: &manifold_engine::Error| error.source().map(|kept: &Kept| kept.number);
                response.errors.iter().for_each(|error| line(format!("  {:?} at {:?}, {:?}, keeps {:?}", error.message, error.path, error.kind, kept(error))));
            }
        }
    }
    if let Some(polls) = case.cancel_after {
        line(format!("\nrendering 0 is also dropped after {polls} polls"));
    }
    if case.limits.are_there() {
        line(format!("\nrendering 0 also runs with the limits: {}", case.limits));
    }
    if let Some(blunder) = case.blunder {
        line(format!("\nrendering 0 also runs with the mistake {blunder:?}"));
    }
    if case.attention != Attention::default() {
        line(format!("\nthe observer takes what it is told in the ways {:?}", case.attention.0));
    }
    if case.unwatched {
        line("\nrendering 0 also runs without an observer".to_owned());
    }
    out
}
