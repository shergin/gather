//! One way to compute a model with the engine: a kernel for each field, a plan, and a schedule.
//!
//! Kernels look up what a field yields for an object and report it in one of the ways the
//! engine offers. Which way is a matter of the rendering and must not show in the response.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Waker};

use gather_engine::*;

use crate::choices::Choices;
use crate::cover::{Point, hit};
use crate::model::{Condition, Kind, Model, Obj, Outcome};
use crate::rig::{Class, Run, Wait, Waiting};

/// When an effect reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Not an effect.
    Pure,
    /// In `start`.
    Sync,
    /// When the one future of the frame is ready.
    Once,
    /// For each row when its future is ready.
    Each,
    /// Likewise, with a task for each future.
    PerRow,
    /// From a task written by hand, which waits before each row.
    Task,
    /// From a future that the callback of another one starts.
    Chain,
}

/// How one field is computed.
#[derive(Clone, Copy, Debug)]
pub struct Way {
    pub mode: Mode,
    /// Which methods report the results: two bits for each of four rows.
    pub form: u8,
    /// What the futures of four rows wait for.
    pub waits: [Wait; 4],
    /// Whether rows are reported last to first.
    pub reversed: bool,
}

impl Way {
    fn form(&self, obj: &Obj) -> u8 {
        self.form >> (2 * (obj.node.id % 4)) & 3
    }

    fn wait(&self, id: usize) -> Wait {
        self.waits[id % 4]
    }
}

/// How one model is run.
#[derive(Clone, Debug)]
pub struct Rendering {
    /// By position and field.
    pub ways: Vec<Vec<Way>>,
    /// Whether positions are added to the plan last to first.
    pub reversed: bool,
    /// Whether kernels say which type of objects they read and yield.
    pub typed: bool,
    /// What happens when the request waits, step after step, over and over.
    pub steps: [u8; 8],
}

impl Rendering {
    pub fn read(choices: &mut Choices<'_>, model: &Model) -> Rendering {
        let flags = choices.byte();
        let effects = choices.pick(&[0, 40, 128, 230]);
        let ready = choices.byte() % 4 == 1;
        let mut steps = [0; 8];
        steps.fill_with(|| choices.byte());
        let mut way = |failing_items: bool| {
            let effect = choices.odds(effects) || failing_items;
            let mode = if effect { choices.pick(&[Mode::Sync, Mode::Once, Mode::Each, Mode::PerRow, Mode::Task, Mode::Chain]) } else { Mode::Pure };
            let form = choices.byte();
            let mut way = Way { mode, form, waits: [Wait(0); 4], reversed: false };
            if effect {
                way.reversed = choices.byte() % 4 == 1;
            }
            if effect && mode != Mode::Sync && !ready {
                way.waits.fill_with(|| Wait(choices.byte()));
            }
            way
        };
        let ways = model.positions.iter().map(|position| position.fields.iter().map(|field| way(field.failing_items)).collect()).collect();
        Rendering { ways, reversed: flags & 1 == 1, typed: flags & 2 == 0, steps }
    }

    /// The place in the plan of the position with number `position` in the model, or the
    /// reverse.
    pub fn place(&self, position: usize) -> usize {
        if self.reversed { self.ways.len() - 1 - position } else { position }
    }

    /// Whether the engine has to store anything: whether an effect that may run is at a
    /// position that some path of fields leads to.
    pub fn stores(&self, model: &Model) -> bool {
        self.stores_below(model, model.root)
    }

    fn stores_below(&self, model: &Model, position: usize) -> bool {
        let fields = &model.positions[position].fields;
        fields.iter().enumerate().any(|(index, field)| {
            let effect = self.ways[position][index].mode != Mode::Pure && model.positions[position].may_run(index);
            effect || field.child.is_some_and(|child| self.stores_below(model, child))
        })
    }

    /// Notes which arrangements of pure fields and effects there are.
    fn count(&self, model: &Model) {
        if !self.stores(model) {
            hit(Point::PurePlan);
        }
        for (position, ways) in self.ways.iter().enumerate() {
            for (way, field) in ways.iter().zip(&model.positions[position].fields) {
                hit(match way.mode {
                    Mode::Pure => Point::WayPure,
                    Mode::Sync => Point::WaySync,
                    Mode::Once => Point::WayOnce,
                    Mode::Each => Point::WayEach,
                    Mode::PerRow => Point::WayPerRow,
                    Mode::Task => Point::WayTask,
                    Mode::Chain => Point::WayChain,
                });
                if field.child.is_some_and(|child| self.stores_below(model, child)) {
                    hit(if way.mode == Mode::Pure { Point::Gathered } else { Point::EffectBelowEffect });
                }
            }
        }
    }

    /// The kernels and the plan, with the plan's positions by their numbers in the model.
    pub fn build(&self, model: &Model) -> Built {
        self.count(model);
        let mut kernels = Kernels::new();
        let mut plan = PlanBuilder::new();
        let count = model.positions.len();
        let mut places = Vec::with_capacity(count);
        for place in 0..count {
            hit(Point::PlanPosition);
            places.push(plan.position(ObjectId(self.place(place) as u32), RowType::of::<Obj>()));
        }
        let at: Vec<Pos> = (0..count).map(|position| places[self.place(position)]).collect();
        for (index, position) in model.positions.iter().enumerate() {
            let mut ids: Vec<FieldId> = Vec::with_capacity(position.fields.len());
            for entry in &position.entries {
                if !entry.adds {
                    hit(Point::PlanAlso);
                    plan.also(ids[entry.field], entry.when.expect("an occurrence has a condition").when());
                    continue;
                }
                let field = &position.fields[entry.field];
                let way = self.ways[index][entry.field];
                let spec = Spec {
                    position: index,
                    field: entry.field,
                    key: field.key.clone(),
                    ty: field.ty.ty(),
                    leaf: field.ty.kind != Kind::Object,
                    child: field.child.map(|child| (at[child], ObjectId(child as u32))),
                    runs: position.entries.iter().filter(|other| other.field == entry.field).filter_map(|entry| entry.when).collect(),
                    conditions: model.conditions,
                    way,
                    typed: self.typed,
                };
                let kernel = if way.mode == Mode::Pure { kernels.pure(PureField(spec)) } else { kernels.effect(EffectField(spec)) };
                hit(Point::PlanField);
                hit(Point::RefArgs);
                hit(Point::RefArtifact);
                let mut added = plan.field(&kernels, at[index], &field.key, field.ty.ty(), kernel).args(Address(index, entry.field)).artifact(Address(entry.field, index));
                if let Some(child) = field.child {
                    hit(Point::RefChild);
                    added = added.child(at[child]);
                }
                match entry.when {
                    None => {
                        hit(Point::RefHidden);
                        added = added.hidden();
                    }
                    Some(Condition::ALWAYS) => {}
                    Some(when) => {
                        hit(Point::RefWhen);
                        added = added.when(when.when());
                    }
                }
                hit(Point::RefId);
                ids.push(added.id());
            }
        }
        hit(Point::PlanFinish);
        Built { kernels, plan: plan.finish(), at }
    }
}

pub struct Built {
    pub kernels: Kernels,
    pub plan: Plan,
    pub at: Vec<Pos>,
}

/// Two numbers that name a field: its arguments and its artifact, to check that a kernel is
/// given its own.
#[derive(Debug, PartialEq)]
struct Address(usize, usize);

/// What a kernel knows of its field.
struct Spec {
    position: usize,
    field: usize,
    key: String,
    ty: Ty,
    leaf: bool,
    child: Option<(Pos, ObjectId)>,
    /// The conditions of its occurrences.
    runs: Vec<Condition>,
    /// The conditions of the request.
    conditions: u64,
    way: Way,
    typed: bool,
}

type Shared = Arc<Run>;

impl Spec {
    fn describe(&self, needs: &mut Needs) {
        needs.context::<Shared>();
        needs.args::<Address>();
        needs.artifact::<Address>();
    }

    fn child_type(&self) -> Option<RowType> {
        self.child.filter(|_| self.typed).map(|_| RowType::of::<Obj>())
    }

    fn name(&self) -> String {
        format!("field {} of position {}", self.field, self.position)
    }

    /// The run, after checks of what the kernel is told about its field.
    fn enter<'r>(&self, cx: FieldCx<'r>) -> &'r Run {
        hit(Point::CxContext);
        let run: &'r Run = cx.context::<Shared>();
        self.check_cx(run, cx);
        if !self.runs.iter().any(|when| when.holds(self.conditions)) {
            run.fault(Class::CalledExcluded, format!("{} ran, and none of its occurrences is included", self.name()));
        }
        run
    }

    fn check_cx(&self, run: &Run, cx: FieldCx<'_>) {
        for point in [Point::CxKey, Point::CxTy, Point::CxHolds, Point::CxArgs, Point::CxArtifact] {
            hit(point);
        }
        let own = *cx.args::<Address>() == Address(self.position, self.field) && *cx.artifact::<Address>() == Address(self.field, self.position);
        let holds = self.runs.iter().all(|when| cx.holds(when.when()) == when.holds(self.conditions));
        if !(own && holds && cx.key() == self.key && cx.ty() == self.ty) {
            run.fault(Class::Told, format!("{} was told that it is {:?}: {}, with {:?} and {:?}", self.name(), cx.key(), cx.ty(), cx.args::<Address>(), cx.artifact::<Address>()));
        }
    }

    // ---- Reporting -----------------------------------------------------------------------

    /// Reports through a `Yield`.
    fn give<'a>(&self, run: &Run, obj: &'a Obj, form: u8, out: Yield<'_, 'a>) -> Flow {
        let outcome = &obj.node.outcomes[self.field];
        let children = &obj.node.children[self.field][..];
        match outcome {
            Outcome::Null if !self.leaf || form == 1 => {
                hit(Point::YieldNull);
                out.null()
            }
            Outcome::Error(message) if !self.leaf || form == 1 => {
                hit(Point::YieldFail);
                out.fail(message)
            }
            _ if self.leaf => {
                hit(Point::YieldLeaf);
                out.leaf(|sink| write(sink, outcome, form))
            }
            Outcome::Object(index) => {
                let child = &children[*index];
                run.arrived(child);
                if form & 1 == 0 {
                    hit(Point::YieldOne);
                    out.one(child)
                } else {
                    hit(Point::YieldOwn);
                    out.own(run.copy(child))
                }
            }
            Outcome::List(items) => {
                children.iter().for_each(|child| run.arrived(child));
                match form {
                    0 | 3 if items.len() == children.len() => {
                        hit(Point::YieldMany);
                        out.many(children)
                    }
                    1 if items.len() == children.len() => {
                        hit(Point::YieldOwnMany);
                        out.own_many(children.iter().map(|child| run.copy(child)).collect())
                    }
                    _ => {
                        hit(Point::YieldEach);
                        let items: Vec<Option<&'a Obj>> = items
                            .iter()
                            .map(|item| match item {
                                Outcome::Object(index) => Some(&children[*index]),
                                _ => None,
                            })
                            .collect();
                        out.each(items.into_iter())
                    }
                }
            }
            _ => unreachable!("a field of objects yields objects"),
        }
    }

    /// Reports the result for `row`, which is `obj`, through its frame.
    fn report<'s>(&self, run: &Run, frame: &mut Frame<'_, 's>, row: usize, obj: &'s Obj) {
        let form = self.way.form(obj);
        let outcome = &obj.node.outcomes[self.field];
        let children = &obj.node.children[self.field][..];
        // A `Yield` takes no list of objects with a failed item.
        let failed_item = !self.leaf && matches!(outcome, Outcome::List(items) if items.iter().any(|item| matches!(item, Outcome::Error(_))));
        if !failed_item && (form == 2 || (form == 3 && !self.leaf)) {
            hit(Point::FrameYieldAt);
            // A violation is stored with the result, and there is nobody to hand it to.
            let _ = self.give(run, obj, form - 2, frame.yield_at(row));
            return;
        }
        match outcome {
            Outcome::Null if !self.leaf || form == 1 => {
                hit(Point::FrameNull);
                frame.null(row);
            }
            Outcome::Error(message) if !self.leaf || form == 1 => {
                hit(Point::FrameFail);
                frame.fail(row, message);
            }
            _ if self.leaf => {
                hit(Point::FrameLeaf);
                frame.leaf(row, |sink| write(sink, outcome, form));
            }
            Outcome::Object(index) => {
                let child = &children[*index];
                run.arrived(child);
                hit(Point::FrameOne);
                if form == 0 {
                    frame.one(row, child);
                } else {
                    hit(Point::FrameKeep);
                    let kept = frame.keep(run.copy(child));
                    frame.one(row, kept);
                }
            }
            Outcome::List(items) => {
                children.iter().for_each(|child| run.arrived(child));
                // Every other list of plain objects goes item by item as well.
                if items.len() == children.len() && obj.node.id % 8 < 4 {
                    hit(Point::FrameMany);
                    if form == 0 {
                        frame.many(row, children);
                    } else {
                        hit(Point::FrameKeep);
                        let kept: &'s Vec<Obj> = frame.keep(children.iter().map(|child| run.copy(child)).collect());
                        frame.many(row, kept);
                    }
                    return;
                }
                hit(Point::FrameItems);
                let mut list = frame.items(row);
                for (at, item) in items.iter().enumerate() {
                    match item {
                        Outcome::Object(index) => {
                            hit(Point::ItemsPush);
                            let child = &children[*index];
                            if (at + usize::from(form)).is_multiple_of(2) {
                                list.push(child);
                            } else {
                                hit(Point::ItemsKeep);
                                let kept = list.keep(run.copy(child));
                                list.push(kept);
                            }
                        }
                        Outcome::Error(message) => {
                            hit(Point::ItemsPushError);
                            list.push_error(message);
                        }
                        _ => {
                            hit(Point::ItemsPushNull);
                            list.push_null();
                        }
                    }
                }
                hit(Point::ItemsFinish);
                list.finish();
            }
            _ => unreachable!("a field of objects yields objects"),
        }
    }

    /// Reports every row of `frame`.
    fn report_all(&self, run: &Run, frame: &mut Frame<'_, '_>) {
        for at in 0..frame.len() {
            let row = self.nth(at, frame.len());
            hit(Point::FrameGet);
            let obj = frame.get::<Obj>(row);
            self.report(run, frame, row, obj);
        }
    }

    /// The row that is reported after `at` others.
    fn nth(&self, at: usize, rows: usize) -> usize {
        if self.way.reversed { rows - 1 - at } else { at }
    }

    /// Checks what a frame says of itself, and returns the ids of its rows.
    fn check_frame(&self, run: &Run, frame: &mut Frame<'_, '_>) -> Vec<usize> {
        use Point::*;
        for point in [FrameLen, FrameIsEmpty, FrameRow, FrameTy, FrameKey, FrameWanted, FrameProvidedLen, FrameCx, FrameReborrow] {
            hit(point);
        }
        self.check_cx(run, frame.cx());
        let mut told = !frame.is_empty() && frame.ty() == self.ty && frame.key() == self.key && frame.wanted() && frame.provided_len() == 0;
        if let Some((pos, object)) = self.child {
            hit(FrameChild);
            hit(FrameChildOf);
            told &= frame.child() == pos && frame.child_of(object) == Some(pos) && frame.child_of(ObjectId(u32::MAX)).is_none();
        }
        let frame = frame.reborrow();
        let rows: Vec<usize> = (0..frame.len()).map(|row| frame.row(row).get::<Obj>().node.id).collect();
        if !told {
            run.fault(Class::Told, format!("the frame of {} does not describe it", self.name()));
        }
        rows
    }
}

/// Writes a leaf, or a list of leaves.
fn write(sink: &mut Sink, outcome: &Outcome, form: u8) -> Flow {
    match outcome {
        // What was written before a null or a failure leaves nothing behind.
        Outcome::Null | Outcome::Error(_) if form == 3 => {
            write_something(sink)?;
            write(sink, outcome, 0)
        }
        Outcome::Null => sink.null(),
        Outcome::Error(message) => sink.error(message),
        Outcome::Int(value) if form == 2 => sink.leaf(|sink| sink.int(*value)),
        Outcome::Int(value) => sink.int(*value),
        Outcome::Float(value) => sink.float(*value),
        Outcome::Str(value) => sink.str(value),
        Outcome::Bool(value) => sink.bool(*value),
        Outcome::List(items) => sink.list(items, |sink, item| write(sink, item, form)),
        Outcome::Object(_) => unreachable!("a field of leaves yields leaves"),
    }
}

/// Writes a value of the declared shape.
fn write_something(sink: &mut Sink) -> Flow {
    if sink.ty().depth() == 0 { sink.str("half") } else { sink.list([()], |sink, ()| write_something(sink)) }
}

struct PureField(Spec);

impl PureKernel for PureField {
    fn row_type(&self) -> RowType {
        RowType::of::<Obj>()
    }

    fn child_type(&self) -> Option<RowType> {
        self.0.child_type()
    }

    fn describe(&self, needs: &mut Needs) {
        self.0.describe(needs);
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        let run = self.0.enter(cx);
        let obj: &'a Obj = row.get();
        run.called(self.0.field, obj);
        self.0.give(run, obj, self.0.way.form(obj), out)
    }
}

struct EffectField(Spec);

impl EffectKernel for EffectField {
    fn parent(&self) -> Option<RowType> {
        self.0.typed.then(RowType::of::<Obj>)
    }

    fn child(&self) -> Option<RowType> {
        self.0.child_type()
    }

    fn describe(&self, needs: &mut Needs) {
        self.0.describe(needs);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let spec = &self.0;
        let run = spec.enter(cx);
        let ids = spec.check_frame(run, frame);
        run.started(spec.position, spec.field, &ids);
        (0..frame.len()).for_each(|row| run.called(spec.field, frame.get(row)));
        let Some(&first) = ids.first() else { return };
        match spec.way.mode {
            Mode::Pure => unreachable!("a pure field has a pure kernel"),
            Mode::Sync => spec.report_all(run, frame),
            Mode::Once => {
                hit(Point::FrameOnce);
                frame.once(run.wait(spec.way.wait(first)), move |frame, _token| spec.report_all(run, frame));
            }
            Mode::Each => {
                hit(Point::FrameEach);
                frame.each(
                    move |row| run.wait(spec.way.wait(row.get::<Obj>().node.id)),
                    move |frame, row, _token| {
                        let obj = frame.get::<Obj>(row);
                        spec.report(run, frame, row, obj);
                    },
                );
            }
            Mode::PerRow => {
                hit(Point::FrameTarget);
                let target = frame.target();
                for at in 0..frame.len() {
                    let row = spec.nth(at, frame.len());
                    let obj = frame.get::<Obj>(row);
                    hit(Point::FrameScope);
                    hit(Point::ScopeOnce);
                    frame.scope().once(run.wait(spec.way.wait(obj.node.id)), move |scope, _token| {
                        hit(Point::ScopeFrame);
                        spec.report(run, &mut scope.frame(target), row, obj);
                    });
                }
            }
            Mode::Task => {
                hit(Point::ScopeKeepWithId);
                let (kept, _) = frame.scope().keep_with_id(Marker(spec.position, spec.field, run.token()));
                let task = Box::new(ByHand { spec, run, target: frame.target(), rows: frame.len(), at: 0, waiting: None, waker: None, kept });
                if spec.way.form & 1 == 0 {
                    hit(Point::FrameSpawn);
                    frame.spawn(task);
                } else {
                    hit(Point::ScopeSpawn);
                    frame.scope().spawn(task);
                }
            }
            Mode::Chain => {
                hit(Point::FrameOnce);
                let [one, two, ..] = spec.way.waits;
                frame.once(run.wait(one), move |frame, _token| frame.once(run.wait(two), move |frame, _token| spec.report_all(run, frame)));
            }
        }
    }
}

/// A kept value that a task finds again by number.
struct Marker(usize, usize, #[allow(dead_code)] crate::rig::Token);

/// A task that waits before each row and reports it then.
struct ByHand<'s> {
    spec: &'s Spec,
    run: &'s Run,
    target: Target,
    rows: usize,
    at: usize,
    waiting: Option<Pin<Box<Waiting<'s>>>>,
    /// The waker of the first poll.
    waker: Option<Waker>,
    kept: KeptId,
}

impl<'s> Task<'s> for ByHand<'s> {
    fn poll(&mut self, cx: &mut TaskContext<'_>, scope: &mut Scope<'_, 's>) -> Poll<()> {
        let (spec, run) = (self.spec, self.run);
        if !self.waker.get_or_insert_with(|| cx.waker().clone()).will_wake(cx.waker()) {
            run.fault(Class::Told, format!("the task of {} was polled with another waker than before", spec.name()));
        }
        while self.at < self.rows {
            let row = spec.nth(self.at, self.rows);
            hit(Point::ScopeFrame);
            let obj = scope.frame(self.target).get::<Obj>(row);
            let waiting = self.waiting.get_or_insert_with(|| Box::pin(run.wait_in_task(spec.way.wait(obj.node.id))));
            if waiting.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.waiting = None;
            spec.report(run, &mut scope.frame(self.target), row, obj);
            self.at += 1;
        }
        for point in [Point::ScopeKept, Point::CxKept, Point::ScopeContext, Point::ScopeKeep] {
            hit(point);
        }
        scope.keep(run.token());
        let marker = scope.kept::<Marker>(self.kept);
        let same = std::ptr::eq(marker, scope.frame(self.target).cx().kept::<Marker>(self.kept));
        if !same || (marker.0, marker.1) != (spec.position, spec.field) || !std::ptr::eq(&**scope.context::<Shared>(), run) {
            run.fault(Class::Told, format!("the task of {} did not find what it kept", spec.name()));
        }
        Poll::Ready(())
    }
}

impl fmt::Display for Rendering {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "positions {}, kernels {}, steps {:02x?}", if self.reversed { "reversed" } else { "in order" }, if self.typed { "typed" } else { "untyped" }, self.steps)?;
        for (position, ways) in self.ways.iter().enumerate() {
            for (field, way) in ways.iter().enumerate() {
                write!(f, "  position {position} field {field}: {:?}, form {:02x}", way.mode, way.form)?;
                if way.waits.iter().any(|wait| wait.0 != 0) {
                    write!(f, ", waits {:02x?}", way.waits.map(|wait| wait.0))?;
                }
                writeln!(f, "{}", if way.reversed { ", rows reversed" } else { "" })?;
            }
        }
        Ok(())
    }
}
