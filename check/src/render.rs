//! One way to compute a model with the engine: a kernel for each field, a plan, and a schedule.
//!
//! Kernels look up what a field yields for an object and report it in one of the ways the
//! engine offers. Which way is a matter of the rendering and must not show in the response.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use gather::{At, Builder, Prepared};
use gather_engine::*;

use crate::choices::Choices;
use crate::cover::{Point, hit};
use crate::json::Value;
use crate::model::{Condition, Field, Kind, Mistake, Model, Obj, Outcome, Text, Via};
use crate::reference::{self, Need};
use crate::rig::{Blunder, Class, Run, Shared, Starts, Wait, Waiting};
use crate::typed;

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
    /// From a batcher that is asked in `start`.
    Batch,
    /// From a batcher that each row asks when its future is ready.
    LateBatch,
    /// By a resolver of the typed crate: one call per object, one per frame, a load as data, or
    /// one call per object that awaits loads.
    TypedEach,
    TypedBatch,
    TypedLoad,
    TypedGet,
}

/// The modes of an effect.
const EFFECTS: [Mode; 8] = [Mode::Sync, Mode::Once, Mode::Each, Mode::PerRow, Mode::Task, Mode::Chain, Mode::Batch, Mode::LateBatch];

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
    /// Whether objects are reported with their object type where that is not needed.
    pub named: bool,
    /// Whether the field has a resolver of the typed crate.
    pub typed: bool,
    /// Whether the kernel delivers the value as text, objects and all, and in which style.
    pub whole: Option<u8>,
}

impl Way {
    pub fn form(&self, obj: &Obj) -> u8 {
        self.form >> (2 * (obj.node.id % 4)) & 3
    }

    pub fn wait(&self, id: usize) -> Wait {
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
    /// Whether an event happens each time a batcher has nothing to release.
    pub meddles: bool,
    /// Whether the plan is built with the typed crate's builder.
    pub builder: bool,
    /// What the loaders wait for.
    pub loads: [Wait; 2],
    /// What happens when the request waits, step after step, over and over.
    pub steps: [u8; 8],
}

impl Rendering {
    pub fn read(choices: &mut Choices<'_>, model: &Model) -> Rendering {
        let flags = choices.byte();
        let effects = choices.pick(&[0, 40, 128, 230]);
        let ready = choices.byte() % 4 == 1;
        let whole = choices.pick(&[0, 0, 40, 130]);
        let mut steps = [0; 8];
        steps.fill_with(|| choices.byte());
        let builder = flags & 8 != 0;
        let loads = [(); 2].map(|()| if ready { Wait(0) } else { Wait(choices.byte()) });
        let mut way = |field: &Field| {
            let effect_only = field.effect_only() || field.links.provided_by.is_some();
            let effect = choices.odds(effects) || effect_only;
            let mode = if effect { choices.pick(&EFFECTS) } else { Mode::Pure };
            let form = choices.byte();
            let mut way = Way { mode, form, waits: [Wait(0); 4], reversed: false, named: choices.byte() % 4 == 1, typed: false, whole: None };
            if choices.odds(whole) {
                way.whole = Some(choices.byte() % 32);
            }
            if effect {
                way.reversed = choices.byte() % 4 == 1;
            }
            if builder && typed::can_resolve(field) && way.whole.is_none() && choices.byte() % 4 != 3 {
                way.typed = true;
                if effect {
                    way.mode = match choices.byte() % 5 {
                        0 | 1 if typed::can_load(field) => Mode::TypedLoad,
                        2 if typed::can_get(field) => Mode::TypedGet,
                        3 => Mode::TypedBatch,
                        _ => Mode::TypedEach,
                    };
                }
            }
            if effect && mode != Mode::Sync && !ready {
                way.waits.fill_with(|| Wait(choices.byte()));
            }
            way
        };
        let ways = model.positions.iter().map(|position| position.fields.iter().map(&mut way).collect()).collect();
        Rendering { ways, reversed: flags & 1 == 1, typed: flags & 2 == 0, meddles: flags & 4 != 0, builder, loads, steps }
    }

    /// Whether any future has to wait.
    pub fn has_waits(&self) -> bool {
        let loads = if self.builder { &self.loads[..] } else { &[] };
        self.ways.iter().flatten().flat_map(|way| &way.waits).chain(loads).any(|wait| wait.steps() > 0)
    }

    /// Whether one object may be several rows at a position.
    pub fn has_look_alikes(&self, model: &Model) -> bool {
        self.ways.iter().zip(&model.positions).any(|(ways, position)| ways.iter().zip(&position.fields).any(|(way, field)| way.typed && field.shared))
    }

    /// Whether some field asks a loader.
    pub fn asks_loaders(&self) -> bool {
        self.ways.iter().flatten().any(|way| matches!(way.mode, Mode::TypedLoad | Mode::TypedGet))
    }

    /// Whether the text of the response is the engine's alone.
    pub fn is_exact(&self) -> bool {
        self.ways.iter().flatten().all(|way| way.whole.is_none())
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
        let work = model.positions[position].possible_work();
        model.positions[position].fields.iter().enumerate().any(|(index, field)| {
            // Nothing arrives below an effect that never starts.
            if self.ways[position][index].mode == Mode::Pure { field.children.iter().any(|child| self.stores_below(model, *child)) } else { work.starts[index] || work.runs[index] }
        })
    }

    /// Whether the results of a field are stored.
    fn is_stored(&self, model: &Model, position: usize, field: usize) -> bool {
        self.ways[position][field].mode != Mode::Pure || model.positions[position].fields[field].children.iter().any(|child| self.stores_below(model, *child))
    }

    /// Notes which arrangements of pure fields and effects there are.
    fn count(&self, model: &Model) {
        if !self.stores(model) {
            hit(Point::PurePlan);
        }
        for (position, ways) in self.ways.iter().enumerate() {
            for (way, field) in ways.iter().zip(&model.positions[position].fields) {
                if field.links.provided_by.is_some() {
                    continue;
                }
                hit(match way.mode {
                    Mode::Pure => Point::WayPure,
                    Mode::Sync => Point::WaySync,
                    Mode::Once => Point::WayOnce,
                    Mode::Each => Point::WayEach,
                    Mode::PerRow => Point::WayPerRow,
                    Mode::Task => Point::WayTask,
                    Mode::Chain => Point::WayChain,
                    Mode::Batch => Point::WayBatch,
                    Mode::LateBatch => Point::WayLateBatch,
                    // Counted where they run.
                    Mode::TypedEach | Mode::TypedBatch | Mode::TypedLoad | Mode::TypedGet => continue,
                });
                if field.children.iter().any(|child| self.stores_below(model, *child)) {
                    hit(if way.mode == Mode::Pure { Point::Gathered } else { Point::EffectBelowEffect });
                }
            }
        }
    }

    /// The positions where what arrives is not known here: loaders file objects there, or shared
    /// objects are rows of their own that look alike, or they are below such rows.
    pub fn opaque(&self, model: &Model) -> Vec<bool> {
        fn close(model: &Model, position: usize, opaque: &mut [bool], closed: &mut [bool]) {
            opaque[position] = true;
            if !std::mem::replace(&mut closed[position], true) {
                model.positions[position].fields.iter().flat_map(|field| &field.children).for_each(|child| close(model, *child, opaque, closed));
            }
        }
        let mut opaque = vec![false; model.positions.len()];
        let mut closed = opaque.clone();
        for (ways, position) in self.ways.iter().zip(&model.positions) {
            for (_, field) in ways.iter().zip(&position.fields).filter(|(way, _)| way.typed) {
                for child in &field.children {
                    if field.shared {
                        close(model, *child, &mut opaque, &mut closed);
                    }
                }
            }
            for (_, field) in ways.iter().zip(&position.fields).filter(|(way, _)| way.mode == Mode::TypedLoad) {
                field.children.iter().for_each(|child| opaque[*child] = true);
            }
        }
        opaque
    }

    /// How the starts of the effect of each field are seen, by position.
    pub fn starts(&self) -> Vec<Vec<Starts>> {
        let seen = |way: &Way| match way.mode {
            Mode::Pure => Starts::Unseen,
            Mode::TypedEach | Mode::TypedLoad | Mode::TypedGet => Starts::Rows,
            _ => Starts::Frames,
        };
        self.ways.iter().map(|ways| ways.iter().map(seen).collect()).collect()
    }

    /// The kernels and the plan, with the plan's positions by their numbers in the model.
    pub fn build(&self, model: &Model) -> Built {
        self.count(model);
        let mut maker = if self.builder { Maker::Typed(Builder::new()) } else { Maker::Plain(Kernels::new(), PlanBuilder::new()) };
        let count = model.positions.len();
        let places: Vec<Handle> = (0..count).map(|place| maker.position(ObjectId(self.place(place) as u32))).collect();
        let handles: Vec<Handle> = (0..count).map(|position| places[self.place(position)]).collect();
        let at: Vec<Pos> = handles.iter().map(|handle| handle.0).collect();
        for (index, position) in model.positions.iter().enumerate() {
            let mut ids: Vec<FieldId> = Vec::with_capacity(position.fields.len());
            let work = position.work(|when| when.holds(model.conditions));
            for entry in &position.entries {
                if !entry.adds {
                    maker.also(ids[entry.field], entry.when.expect("an occurrence has a condition").when());
                    continue;
                }
                let field = &position.fields[entry.field];
                let way = self.ways[index][entry.field];
                let spec = Arc::new(Spec {
                    position: index,
                    field: entry.field,
                    key: field.key.clone(),
                    ty: field.ty.ty(),
                    leaf: field.ty.kind != Kind::Object,
                    children: field.children.iter().map(|child| (at[*child], ObjectId(*child as u32))).collect(),
                    shared: field.shared,
                    needed: field.links.needed,
                    needs: position.fields[position.leader(entry.field)].links.needs.iter().map(|need| (need.field, need.strict)).collect(),
                    provides: position.fields.iter().filter(|other| other.links.provided_by == Some(entry.field)).count(),
                    occurrences: position.entries.iter().filter(|other| other.field == entry.field).filter_map(|entry| entry.when).collect(),
                    runs: work.runs[entry.field],
                    starts: work.starts[entry.field],
                    stored: self.is_stored(model, index, entry.field),
                    conditions: model.conditions,
                    way,
                    typed: self.typed,
                });
                let is_typed = way.typed;
                let added = match field.links.provided_by {
                    Some(by) => maker.provided(handles[index], &spec, ids[by]),
                    None if is_typed => {
                        let children: Vec<At<Obj>> = field.children.iter().filter_map(|child| handles[*child].1).collect();
                        maker.resolver(handles[index], &spec, field, &children)
                    }
                    None => maker.kernel(handles[index], &spec),
                };
                hit(Point::RefArgs);
                hit(Point::RefArtifact);
                let mut added = added.args(spec).artifact(Address(index, entry.field));
                for child in field.children.iter().filter(|_| !is_typed) {
                    hit(Point::RefChild);
                    added = added.child(at[*child]);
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
            for (field, id) in position.fields.iter().zip(&ids) {
                for need in &field.links.needs {
                    maker.needs(*id, ids[need.field]);
                }
            }
        }
        Built { made: maker.finish(), root: handles[model.root] }
    }
}

/// A position as the engine knows it, and as the typed crate does if it made it.
type Handle = (Pos, Option<At<Obj>>);

/// What a plan is built with: the engine's builder, or the typed crate's.
enum Maker {
    Plain(Kernels, PlanBuilder),
    Typed(Builder),
}

impl Maker {
    fn position(&mut self, object: ObjectId) -> Handle {
        match self {
            Maker::Plain(_, plan) => {
                hit(Point::PlanPosition);
                (plan.position(object, RowType::of::<Obj>()), None)
            }
            Maker::Typed(builder) => {
                hit(Point::BuilderPositionOf);
                let at = builder.position_of::<Obj>(object);
                (at.pos(), Some(at))
            }
        }
    }

    /// A field with a kernel written by hand.
    fn kernel(&mut self, (pos, at): Handle, spec: &Known) -> FieldRef<'_> {
        let is_pure = spec.way.mode == Mode::Pure;
        match self {
            Maker::Plain(kernels, plan) => {
                hit(Point::PlanField);
                let kernel = if is_pure { kernels.pure(PureField(spec.clone())) } else { kernels.effect(EffectField(spec.clone())) };
                plan.field(kernels, pos, &spec.key, spec.ty, kernel)
            }
            Maker::Typed(builder) => {
                hit(Point::BuilderField);
                let at = at.expect("the builder made the position");
                match (is_pure, spec.way.form >> 7) {
                    (true, 0) => builder.field(at, &spec.key, spec.ty, PureField(spec.clone())),
                    (true, _) => builder.field(at, &spec.key, spec.ty, Kernel::Pure(Box::new(PureField(spec.clone())))),
                    (false, 0) => builder.field(at, &spec.key, spec.ty, EffectField(spec.clone())),
                    (false, _) => builder.field(at, &spec.key, spec.ty, Kernel::Effect(Box::new(EffectField(spec.clone())))),
                }
            }
        }
    }

    /// A field with a resolver of the typed crate.
    fn resolver(&mut self, (_, at): Handle, spec: &Known, field: &Field, children: &[At<Obj>]) -> FieldRef<'_> {
        hit(Point::BuilderField);
        let Maker::Typed(builder) = self else { unreachable!("only the typed crate's builder takes resolvers") };
        typed::add(builder, at.expect("the builder made the position"), spec, field, children)
    }

    fn provided(&mut self, (pos, at): Handle, spec: &Known, by: FieldId) -> FieldRef<'_> {
        match self {
            Maker::Plain(_, plan) => {
                hit(Point::PlanProvided);
                plan.provided(pos, &spec.key, spec.ty, by)
            }
            Maker::Typed(builder) => {
                hit(Point::BuilderProvided);
                builder.provided(at.expect("the builder made the position"), &spec.key, spec.ty, by)
            }
        }
    }

    fn also(&mut self, field: FieldId, when: When) {
        match self {
            Maker::Plain(_, plan) => {
                hit(Point::PlanAlso);
                plan.also(field, when);
            }
            Maker::Typed(builder) => {
                hit(Point::BuilderAlso);
                builder.also(field, when);
            }
        }
    }

    fn needs(&mut self, effect: FieldId, needed: FieldId) {
        match self {
            Maker::Plain(_, plan) => {
                hit(Point::PlanNeeds);
                plan.needs(effect, needed);
            }
            Maker::Typed(builder) => {
                hit(Point::BuilderNeeds);
                builder.needs(effect, needed);
            }
        }
    }

    fn finish(self) -> Made {
        match self {
            Maker::Plain(kernels, plan) => {
                hit(Point::PlanFinish);
                Made::Plain(kernels, plan.finish())
            }
            Maker::Typed(builder) => {
                hit(Point::BuilderFinish);
                Made::Typed(builder.finish())
            }
        }
    }
}

enum Made {
    Plain(Kernels, Plan),
    Typed(Prepared),
}

/// The future of a request.
pub type Pending<'f> = Pin<Box<dyn Future<Output = Response> + Send + 'f>>;

/// A plan with its kernels, ready to run any number of times.
pub struct Built {
    made: Made,
    root: Handle,
}

impl Built {
    pub fn plan(&self) -> &Plan {
        match &self.made {
            Made::Plain(_, plan) => plan,
            Made::Typed(prepared) => {
                hit(Point::PreparedPlan);
                prepared.plan()
            }
        }
    }

    /// Calls the engine, or the typed crate.
    pub fn execute<'a>(&'a self, root: &'a Obj, request: Request<'a>, serial: bool) -> Pending<'a> {
        let (pos, at) = self.root;
        match &self.made {
            Made::Plain(kernels, plan) if serial => Box::pin(execute_serial(kernels, plan, pos, root, request)),
            Made::Plain(kernels, plan) => Box::pin(execute(kernels, plan, pos, root, request)),
            Made::Typed(prepared) => {
                hit(Point::PreparedCheck);
                prepared.check(&request).expect("the request brings what the resolvers take");
                let at = at.expect("the builder made the position");
                if serial {
                    hit(Point::PreparedExecuteSerial);
                    Box::pin(prepared.execute_serial(at, root, request))
                } else {
                    hit(Point::PreparedExecute);
                    Box::pin(prepared.execute(at, root, request))
                }
            }
        }
    }
}

/// The two numbers that name a field: its artifact, to check that a kernel is given its own.
#[derive(Debug, PartialEq)]
struct Address(usize, usize);

/// What a kernel knows of a field. It is the field's arguments, and so is found wherever the
/// field's frame is.
pub(crate) struct Spec {
    pub(crate) position: usize,
    pub(crate) field: usize,
    pub(crate) key: String,
    pub(crate) ty: Ty,
    pub(crate) leaf: bool,
    /// Where its objects go, and the object type of each place.
    pub(crate) children: Vec<(Pos, ObjectId)>,
    /// Whether its objects are filed for others as well.
    pub(crate) shared: bool,
    /// Whether an effect needs it.
    pub(crate) needed: bool,
    /// The fields that its effect needs, and whether it fails if they do.
    pub(crate) needs: Vec<(usize, bool)>,
    /// How many fields its effect provides besides.
    pub(crate) provides: usize,
    pub(crate) occurrences: Vec<Condition>,
    /// Whether the request wants the field.
    pub(crate) runs: bool,
    /// Whether its kernel has anything to do.
    pub(crate) starts: bool,
    pub(crate) stored: bool,
    /// The conditions of the request.
    pub(crate) conditions: u64,
    pub(crate) way: Way,
    pub(crate) typed: bool,
}

pub(crate) type Known = Arc<Spec>;

impl Spec {
    fn describe(&self, needs: &mut Needs) {
        needs.context::<Shared>();
        needs.args::<Known>();
        needs.artifact::<Address>();
    }

    fn child_type(&self) -> Option<RowType> {
        (self.typed && !self.children.is_empty()).then(RowType::of::<Obj>)
    }

    fn name(&self) -> String {
        format!("field {} of position {}", self.field, self.position)
    }

    /// The run, after checks of what the kernel is told about its field.
    fn enter<'r>(&self, cx: FieldCx<'r>) -> &'r Run {
        hit(Point::CxContext);
        let run: &'r Run = &cx.context::<Shared>().0;
        self.check_cx(run, cx);
        if !self.starts {
            run.fault(Class::CalledExcluded, format!("{} ran, and nothing asks for it", self.name()));
        }
        run
    }

    /// Like [`enter`](Self::enter), for a resolver that is given its run as well.
    pub(crate) fn enter_typed<'r>(&self, cx: FieldCx<'r>, given: &'r Shared) -> &'r Run {
        let run = self.enter(cx);
        if !std::ptr::eq(run, &*given.0) {
            run.fault(Class::Told, format!("{} was given another context value than the request's", self.name()));
        }
        run
    }

    /// Notes that a resolver runs for `obj`.
    pub(crate) fn runs_for(&self, run: &Run, obj: &Obj) {
        if !self.starts {
            run.fault(Class::CalledExcluded, format!("{} ran, and nothing asks for it", self.name()));
        }
        run.called(self.field, obj, self.stored);
    }

    pub(crate) fn outcome<'o>(&self, obj: &'o Obj) -> &'o Outcome {
        &obj.node.outcomes[self.field]
    }

    pub(crate) fn objects<'o>(&self, obj: &'o Obj) -> &'o Vec<Obj> {
        &obj.node.children[self.field]
    }

    fn check_cx(&self, run: &Run, cx: FieldCx<'_>) {
        for point in [Point::CxKey, Point::CxTy, Point::CxHolds, Point::CxArgs, Point::CxArtifact] {
            hit(point);
        }
        let given = cx.args::<Known>();
        let own = (given.position, given.field) == (self.position, self.field) && *cx.artifact::<Address>() == Address(self.position, self.field);
        let holds = self.occurrences.iter().all(|when| cx.holds(when.when()) == when.holds(self.conditions));
        if !(own && holds && cx.key() == self.key && cx.ty() == self.ty) {
            run.fault(Class::Told, format!("{} was told that it is {:?}: {}, with the arguments of {} and {:?}", self.name(), cx.key(), cx.ty(), given.name(), cx.artifact::<Address>()));
        }
    }

    /// Whether the field was planned for objects like `obj`.
    fn plans(&self, obj: &Obj) -> bool {
        self.children.iter().any(|(_, object)| *object == obj.object())
    }

    /// Whether objects are reported with their object type.
    fn names(&self) -> bool {
        self.children.len() > 1 || self.way.named
    }

    /// Notes that `obj` is reported.
    pub(crate) fn arrives(&self, run: &Run, obj: &Obj) {
        if self.plans(obj) {
            run.arrived(obj);
        }
    }

    // ---- Reporting -----------------------------------------------------------------------

    /// Reports through a `Yield`.
    fn give<'a>(&self, run: &Run, obj: &'a Obj, form: u8, out: Yield<'_, 'a>) -> Flow {
        let outcome = &obj.node.outcomes[self.field];
        let children = &obj.node.children[self.field][..];
        if let Some((style, json)) = self.whole(run, obj) {
            hit(Point::Whole);
            run.delivered(self.field, obj);
            return give_text(out, &json, if style & 8 == 0 { Via::Json } else { Via::Trusted }, style & 16 == 0);
        }
        match outcome {
            Outcome::Text(text) => give_text(out, &text.json, text.via, form & 1 == 0),
            Outcome::Mistake(mistake @ (Mistake::Object | Mistake::Objects)) => {
                // The objects of a field of leaves are any at all: nobody will look at them.
                let objects = if self.leaf { std::slice::from_ref(obj) } else { children };
                children.iter().for_each(|child| self.arrives(run, child));
                let named = !self.leaf && self.names();
                match (mistake, named, form & 1) {
                    (Mistake::Object, false, 0) => out.one(&objects[0]),
                    (Mistake::Object, false, _) => out.own(run.copy(&objects[0])),
                    (Mistake::Object, true, 0) => out.one_of(objects[0].object(), &objects[0]),
                    (Mistake::Object, true, _) => out.own_of(objects[0].object(), run.copy(&objects[0])),
                    // To an effect that needs a field of leaves, objects given one by one are
                    // objects, and given together a failure. The way would show.
                    (_, false, _) if self.leaf && self.needed => out.many(objects),
                    (_, false, 0) => out.many(objects),
                    (_, false, _) => out.each(objects.iter().map(Some)),
                    (_, true, 0) => out.many_of(objects, Obj::object),
                    (_, true, _) => out.own_many_of(objects.iter().map(|object| run.copy(object)).collect(), Obj::object),
                }
            }
            Outcome::Mistake(_) => {
                hit(Point::YieldLeaf);
                out.leaf(|sink| write(sink, outcome, form))
            }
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
                self.arrives(run, child);
                match (form & 1, self.names()) {
                    (0, false) => {
                        hit(Point::YieldOne);
                        out.one(child)
                    }
                    (0, true) => {
                        hit(Point::YieldOneOf);
                        out.one_of(child.object(), child)
                    }
                    (_, false) => {
                        hit(Point::YieldOwn);
                        out.own(run.copy(child))
                    }
                    (_, true) => {
                        hit(Point::YieldOwnOf);
                        out.own_of(child.object(), run.copy(child))
                    }
                }
            }
            Outcome::List(items) => {
                children.iter().for_each(|child| self.arrives(run, child));
                let plain = items.len() == children.len();
                let copies = || children.iter().map(|child| run.copy(child)).collect();
                match (form, self.names()) {
                    (0 | 3, false) if plain => {
                        hit(Point::YieldMany);
                        out.many(children)
                    }
                    (1, false) if plain => {
                        hit(Point::YieldOwnMany);
                        out.own_many(copies())
                    }
                    (0 | 2, true) if plain => {
                        hit(Point::YieldManyOf);
                        out.many_of(children, Obj::object)
                    }
                    (_, true) if plain => {
                        hit(Point::YieldOwnManyOf);
                        out.own_many_of(copies(), Obj::object)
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

    /// The style in which the kernel delivers the field of `obj` whole, if it does.
    fn style(&self, run: &Run, obj: &Obj) -> Option<u8> {
        let style = self.way.whole?;
        // An effect that needs a field of objects does not learn of a violation below them. From
        // the same value as text it does, so that the way would show.
        let failed = |whole| reference::need(run.model(), &obj.node, self.field, whole) == Need::Failed;
        (!self.needed || failed(true) == failed(false)).then_some(style)
    }

    /// The value of the field as text and the style of that, if the kernel delivers it whole and
    /// it can be delivered without errors.
    fn whole(&self, run: &Run, obj: &Obj) -> Option<(u8, String)> {
        let style = self.style(run, obj)?;
        match reference::part(run.model(), &obj.node, self.field) {
            // Text that nests deeper than checked text may is handed over unchecked.
            (Some(value), errors) if errors.is_empty() => Some((if too_deep(&value) { style | 8 } else { style }, value.to_json(style & 7))),
            _ => None,
        }
    }

    /// Reports the value of the field as text with the errors inside it. Returns whether that can
    /// be done.
    fn report_whole_with_errors(&self, run: &Run, frame: &mut Frame<'_, '_>, row: usize, obj: &Obj, style: u8) -> bool {
        let (value, errors) = reference::part(run.model(), &obj.node, self.field);
        let value = value.unwrap_or(Value::Null);
        if too_deep(&value) {
            return false;
        }
        hit(Point::Whole);
        hit(Point::WholeErrors);
        hit(Point::FrameRawWithErrors);
        run.delivered(self.field, obj);
        frame.raw_with_errors(row, &value.to_json(style & 7), errors.into_iter().map(|error| (error.message, error.path)));
        true
    }

    /// Whether [`give`](Self::give) can report the outcome of `obj`.
    fn can_give(&self, obj: &Obj) -> bool {
        match &obj.node.outcomes[self.field] {
            Outcome::Text(text) => text.errors.is_empty(),
            Outcome::Mistake(mistake) => *mistake != Mistake::Unreported,
            _ if self.leaf => true,
            _ if self.shared => false,
            Outcome::List(items) if self.children.len() > 1 => items.iter().all(|item| matches!(item, Outcome::Object(_))),
            Outcome::List(items) => !items.iter().any(|item| matches!(item, Outcome::Error(_))),
            _ => true,
        }
    }

    /// Reports the result for `row`, which is `obj`, through its frame.
    /// Returns whether anything was reported.
    fn report<'s>(&self, run: &Run, frame: &mut Frame<'_, 's>, row: usize, obj: &'s Obj) -> bool {
        let form = self.way.form(obj);
        let outcome = &obj.node.outcomes[self.field];
        let children = &obj.node.children[self.field][..];
        if self.whole(run, obj).is_none() && self.style(run, obj).is_some_and(|style| self.report_whole_with_errors(run, frame, row, obj, style)) {
            return true;
        }
        if let Some((style, json)) = self.whole(run, obj).filter(|(style, _)| style & 24 != 24) {
            hit(Point::Whole);
            run.delivered(self.field, obj);
            if style & 8 == 0 {
                hit(Point::FrameRaw);
                frame.raw(row, &json);
            } else {
                hit(Point::FrameRawTrusted);
                frame.raw_trusted(row, &json);
            }
            return true;
        }
        match outcome {
            // A list that is not finished is not reported.
            Outcome::Mistake(Mistake::Unreported) => {
                if !self.leaf && self.ty.depth() == 1 && form & 1 == 1 {
                    frame.items(row).push_null();
                }
                return false;
            }
            Outcome::Text(text) if !text.errors.is_empty() => {
                hit(Point::FrameRawWithErrors);
                frame.raw_with_errors(row, &text.json, text.errors.iter().cloned());
                return true;
            }
            Outcome::Text(text) if form < 2 => {
                match text.via {
                    Via::Json => {
                        hit(Point::FrameRaw);
                        frame.raw(row, &text.json);
                    }
                    Via::Trusted => {
                        hit(Point::FrameRawTrusted);
                        frame.raw_trusted(row, &text.json);
                    }
                    Via::Raw => frame.leaf(row, |sink| write(sink, outcome, form)),
                }
                return true;
            }
            Outcome::Mistake(mistake @ (Mistake::Object | Mistake::Objects)) if form < 2 => {
                let objects = if self.leaf { std::slice::from_ref(obj) } else { children };
                children.iter().for_each(|child| self.arrives(run, child));
                match mistake {
                    Mistake::Object if self.names() && !self.leaf => frame.one_of(row, objects[0].object(), &objects[0]),
                    Mistake::Object => frame.one(row, &objects[0]),
                    _ if self.names() && !self.leaf => {
                        let mut list = frame.items(row);
                        objects.iter().for_each(|object| list.push_of(object.object(), object));
                        list.finish();
                    }
                    _ => frame.many(row, objects),
                }
                return true;
            }
            Outcome::Mistake(_) | Outcome::Text(_) => {
                let _ = self.give(run, obj, form, frame.yield_at(row));
                return true;
            }
            _ => {}
        }
        if (form == 2 || (form == 3 && !self.leaf)) && self.can_give(obj) {
            hit(Point::FrameYieldAt);
            // A violation is stored with the result, and there is nobody to hand it to.
            let _ = self.give(run, obj, form - 2, frame.yield_at(row));
            return true;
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
                if self.shared && let Some(filed) = self.file(run, frame, child, form) {
                    hit(Point::FrameRefer);
                    frame.refer(row, filed);
                } else {
                    self.arrives(run, child);
                    let child = if form == 0 {
                        child
                    } else {
                        hit(Point::FrameKeep);
                        frame.keep(run.copy(child))
                    };
                    if self.names() || self.shared {
                        hit(Point::FrameOneOf);
                        frame.one_of(row, child.object(), child);
                    } else {
                        hit(Point::FrameOne);
                        frame.one(row, child);
                    }
                }
            }
            Outcome::List(items) => {
                if self.shared {
                    self.report_filed(run, frame, row, items, children, form);
                    return true;
                }
                children.iter().for_each(|child| self.arrives(run, child));
                // Every other list of plain objects goes item by item as well.
                if items.len() == children.len() && obj.node.id % 8 < 4 && !self.names() {
                    hit(Point::FrameMany);
                    if form == 0 {
                        frame.many(row, children);
                    } else {
                        hit(Point::FrameKeep);
                        let kept: &'s Vec<Obj> = frame.keep(children.iter().map(|child| run.copy(child)).collect());
                        frame.many(row, kept);
                    }
                    return true;
                }
                hit(Point::FrameItems);
                let mut list = frame.items(row);
                for (at, item) in items.iter().enumerate() {
                    let Outcome::Object(index) = item else {
                        push_other(&mut list, item);
                        continue;
                    };
                    let child = if (at + usize::from(form)).is_multiple_of(2) {
                        &children[*index]
                    } else {
                        hit(Point::ItemsKeep);
                        list.keep(run.copy(&children[*index]))
                    };
                    self.push(&mut list, child);
                }
                hit(Point::ItemsFinish);
                list.finish();
            }
            _ => unreachable!("a field of objects yields objects"),
        }
        // Objects that no result refers to are filed all the same.
        if self.shared {
            children.iter().for_each(|child| _ = self.file(run, frame, child, form));
        }
        true
    }

    fn push<'s>(&self, list: &mut Items<'_, 's>, child: &'s Obj) {
        if self.names() || self.shared {
            hit(Point::ItemsPushOf);
            list.push_of(child.object(), child);
        } else {
            hit(Point::ItemsPush);
            list.push(child);
        }
    }

    /// Reports a list whose objects are filed first, for this field and others.
    fn report_filed<'s>(&self, run: &Run, frame: &mut Frame<'_, 's>, row: usize, items: &[Outcome], children: &'s [Obj], form: u8) {
        let filed: Vec<Option<RowId>> = children.iter().map(|child| self.file(run, frame, child, form)).collect();
        hit(Point::FrameItems);
        let mut list = frame.items(row);
        for item in items {
            match item {
                Outcome::Object(index) => match filed[*index] {
                    Some(filed) => {
                        hit(Point::ItemsRefer);
                        list.refer(filed);
                    }
                    None => self.push(&mut list, &children[*index]),
                },
                item => push_other(&mut list, item),
            }
        }
        hit(Point::ItemsFinish);
        list.finish();
    }

    /// The row of `child`, which is filed now if nobody has filed it. `None` if the field was
    /// not planned for objects of its type.
    fn file<'s>(&self, run: &Run, frame: &mut Frame<'_, 's>, child: &'s Obj, form: u8) -> Option<RowId> {
        if let Some(filed) = run.filed(child) {
            return Some(filed);
        }
        let child = if form == 0 {
            child
        } else {
            hit(Point::FrameKeep);
            frame.keep(run.copy(child))
        };
        let filed = match self.children[..] {
            [_] if !self.way.named => {
                hit(Point::FrameFile);
                frame.file(child)
            }
            _ if form.is_multiple_of(2) => {
                hit(Point::FrameFileOf);
                let filed = frame.file_of(child.object(), child);
                if filed.is_some() != self.plans(child) {
                    run.fault(Class::Told, format!("{} filed an object of type {} as {filed:?}", self.name(), child.object().0));
                }
                filed?
            }
            _ => {
                hit(Point::FrameFileAt);
                let (at, _) = *self.children.iter().find(|(_, object)| *object == child.object())?;
                frame.file_at(at, child)
            }
        };
        run.arrived(child);
        run.file(child, filed);
        Some(filed)
    }

    /// Checks what a frame says of itself, and returns the ids of its rows.
    fn check_frame(&self, run: &Run, frame: &mut Frame<'_, '_>) -> Vec<usize> {
        use Point::*;
        for point in [FrameLen, FrameIsEmpty, FrameRow, FrameTy, FrameKey, FrameWanted, FrameProvidedLen, FrameCx, FrameReborrow] {
            hit(point);
        }
        self.check_cx(run, frame.cx());
        let mut told = !frame.is_empty() && frame.ty() == self.ty && frame.key() == self.key && frame.wanted() == self.runs;
        for (pos, object) in &self.children {
            hit(FrameChildOf);
            told &= frame.child_of(*object) == Some(*pos) && frame.child_of(ObjectId(u32::MAX)).is_none();
        }
        if let [(pos, _)] = self.children[..] {
            hit(FrameChild);
            told &= frame.child() == pos;
        }
        let frame = frame.reborrow();
        let rows: Vec<usize> = (0..frame.len()).map(|row| frame.row(row).get::<Obj>().node.id).collect();
        if !told {
            run.fault(Class::Told, format!("the frame of {} does not describe it", self.name()));
        }
        rows
    }

    /// The row that is reported after `at` others.
    fn nth(&self, at: usize, rows: usize) -> usize {
        if self.way.reversed { rows - 1 - at } else { at }
    }
}

/// Whether text of `value` would be refused if it were checked.
fn too_deep(value: &Value) -> bool {
    value.depth() > gather_engine::json::MAX_DEPTH
}

/// Reports text through a `Yield`: with its own methods, or through the sink.
fn give_text(out: Yield<'_, '_>, json: &str, via: Via, direct: bool) -> Flow {
    match via {
        Via::Json if direct => {
            hit(Point::YieldRaw);
            out.raw(json)
        }
        Via::Trusted if direct => {
            hit(Point::YieldRawTrusted);
            out.raw_trusted(json)
        }
        via => out.leaf(|sink| write_text(sink, json, via)),
    }
}

fn write_text(sink: &mut Sink, json: &str, via: Via) -> Flow {
    match via {
        Via::Json => {
            hit(Point::SinkJson);
            sink.json(json)
        }
        Via::Trusted => {
            hit(Point::SinkJsonTrusted);
            sink.json_trusted(json)
        }
        Via::Raw => {
            hit(Point::SinkRaw);
            sink.raw(json)
        }
    }
}

/// Pushes an item that is not an object.
fn push_other(list: &mut Items<'_, '_>, item: &Outcome) {
    if let Outcome::Error(message) = item {
        hit(Point::ItemsPushError);
        list.push_error(message);
    } else {
        hit(Point::ItemsPushNull);
        list.push_null();
    }
}

/// Reports row `row` of the field that `frame` reports, and nothing else.
fn answer_field(run: &Run, frame: &mut Frame<'_, '_>, row: usize) {
    let spec = frame.cx().args::<Known>();
    hit(Point::FrameGet);
    let obj = frame.get::<Obj>(row);
    if let Some(failed) = check_needs(spec, run, frame, row) {
        hit(Point::FrameFailForNeed);
        frame.fail_for_need(failed, row);
    } else {
        if !spec.report(run, frame, row, obj) {
            return;
        }
    }
    run.reported(spec.field, obj);
}

/// Compares what the effect of `frame` reads from the fields it needs with what they are, and
/// returns the first one that failed and that it cannot do without.
fn check_needs(spec: &Spec, run: &Run, frame: &Frame<'_, '_>, row: usize) -> Option<usize> {
    let mut missed = None;
    let node = &frame.get::<Obj>(row).node;
    for (index, (field, strict)) in spec.needs.iter().enumerate() {
        hit(Point::FrameNeed);
        let found = match frame.need(index, row) {
            Needed::Null => Need::Null,
            Needed::Failed => Need::Failed,
            Needed::Object => Need::Object,
            Needed::Value(json) => match crate::json::parse(json.as_bytes()) {
                Ok(value) => Need::Value(value),
                Err(error) => {
                    run.fault(Class::Needs, format!("{} read a value that is not JSON from field {field}: {error}", spec.name()));
                    continue;
                }
            },
        };
        hit(match found {
            Need::Null => Point::NeedNull,
            Need::Failed => Point::NeedFailed,
            Need::Object => Point::NeedObject,
            Need::Value(_) => Point::NeedValue,
        });
        let expected = reference::need(run.model(), node, *field, run.is_delivered(*field, node.id));
        let same = match (&expected, &found) {
            (Need::Value(expected), Need::Value(found)) => !matches!(crate::json::difference(expected, found), Some(crate::json::Difference::Real(_))),
            _ => expected == found,
        };
        if !same {
            run.fault(Class::Needs, format!("{} read {found:?} from field {field} of object #{}, which holds {expected:?}", spec.name(), node.id));
        }
        if found == Need::Failed && *strict {
            missed = missed.or(Some(index));
        }
    }
    missed
}

/// Reports row `row` of every field that the effect of `frame` fills and that the request
/// wants.
fn answer(run: &Run, frame: &mut Frame<'_, '_>, row: usize) {
    let spec = frame.cx().args::<Known>();
    if run.blunder.is_some() {
        blunder(run, frame);
    }
    let own_first = spec.way.form & 1 == 0;
    if own_first && frame.wanted() {
        answer_field(run, frame, row);
    }
    if frame.provided_len() != spec.provides {
        run.fault(Class::Told, format!("{} provides {} fields and was told {}", spec.name(), spec.provides, frame.provided_len()));
    }
    for index in 0..spec.provides {
        hit(Point::FrameProvided);
        let Some(mut other) = frame.provided(index) else { continue };
        let filled = other.cx().args::<Known>();
        filled.check_cx(run, other.cx());
        if !filled.runs || !other.wanted() {
            run.fault(Class::Told, format!("{} was asked for {}, which the request does not want", spec.name(), filled.name()));
        }
        answer_field(run, &mut other, row);
    }
    if !own_first && frame.wanted() {
        answer_field(run, frame, row);
    }
}

/// Reports every row of `frame`.
fn answer_all(run: &Run, frame: &mut Frame<'_, '_>) {
    let spec = frame.cx().args::<Known>();
    for at in 0..frame.len() {
        answer(run, frame, spec.nth(at, frame.len()));
    }
}

/// Writes a leaf, or a list of leaves.
pub(crate) fn write(sink: &mut Sink, outcome: &Outcome, form: u8) -> Flow {
    hit(Point::SinkTy);
    match outcome {
        // What was written before a null or a failure leaves nothing behind.
        Outcome::Null | Outcome::Error(_) if form == 3 && !sink.ty().is_object() => {
            write_something(sink)?;
            write(sink, outcome, 0)
        }
        Outcome::Null => {
            hit(Point::SinkNull);
            sink.null()
        }
        Outcome::Error(message) => {
            hit(Point::SinkError);
            sink.error(message)
        }
        _ if form == 2 => {
            hit(Point::SinkLeaf);
            sink.leaf(|sink| write(sink, outcome, 0))
        }
        Outcome::Int(value) => {
            hit(Point::SinkInt);
            sink.int(*value)
        }
        Outcome::Float(value) => {
            hit(Point::SinkFloat);
            sink.float(*value)
        }
        Outcome::Str(value) => {
            hit(Point::SinkStr);
            sink.str(value)
        }
        Outcome::Bool(value) => {
            hit(Point::SinkBool);
            sink.bool(*value)
        }
        Outcome::List(items) => {
            hit(Point::SinkList);
            sink.list(items, |sink, item| write(sink, item, form))
        }
        Outcome::Text(Text { json, via, .. }) => write_text(sink, json, *via),
        Outcome::Mistake(mistake) => match mistake {
            Mistake::Leaf => sink.int(1),
            Mistake::List if form == 0 => sink.list([(); 0], |_, ()| Ok(())),
            Mistake::List => sink.list([1], |sink, item| sink.int(item)),
            Mistake::Nothing => Ok(()),
            Mistake::Two => {
                write_something(sink)?;
                write_something(sink)
            }
            Mistake::Object | Mistake::Objects | Mistake::Unreported => unreachable!("not a mistake in writing"),
        },
        Outcome::Object(_) => unreachable!("a field of leaves yields leaves"),
    }
}

/// Writes a value of the declared shape.
fn write_something(sink: &mut Sink) -> Flow {
    if sink.ty().depth() == 0 { sink.str("half") } else { sink.list([()], |sink, ()| write_something(sink)) }
}

// ---- Mistakes that panic ----------------------------------------------------------------

/// A value that no position holds.
struct Stranger;

/// Makes the mistake that the run is there for, if it can be made in this frame.
fn blunder(run: &Run, frame: &mut Frame<'_, '_>) {
    let spec = frame.cx().args::<Known>();
    let takes_objects = !spec.children.is_empty();
    match run.blunder {
        Some(Blunder::File) if takes_objects && run.makes(Blunder::File) => {
            let stranger = frame.keep(Stranger);
            match (&spec.children[..], spec.way.form & 3) {
                ([_], 0) => frame.one(0, stranger),
                ([_], 1) => frame.many(0, std::slice::from_ref(stranger)),
                ([_], 2) => frame.items(0).push(stranger),
                ([_], _) => _ = frame.file(stranger),
                ([(at, _), ..], 0) => _ = frame.file_at(*at, stranger),
                ([(_, object), ..], 1) => frame.one_of(0, *object, stranger),
                ([(_, object), ..], 2) => frame.items(0).push_of(*object, stranger),
                ([(_, object), ..], _) => _ = frame.file_of(*object, stranger),
                ([], _) => unreachable!("the field takes objects"),
            }
        }
        Some(Blunder::PastTheEnd) if run.makes(Blunder::PastTheEnd) => frame.null(frame.len()),
        Some(Blunder::Read) if run.makes(Blunder::Read) => _ = frame.get::<Stranger>(0),
        Some(Blunder::Provided) if run.makes(Blunder::Provided) => _ = frame.provided(spec.provides).is_some(),
        Some(Blunder::Kept) => {
            let (kept, _) = frame.scope().keep_with_id(run.token());
            if run.makes(Blunder::Kept) {
                frame.cx().kept::<Stranger>(kept);
            }
        }
        Some(Blunder::Args) if run.makes(Blunder::Args) => _ = frame.cx().args::<Stranger>(),
        Some(Blunder::Artifact) if run.makes(Blunder::Artifact) => _ = frame.cx().artifact::<Stranger>(),
        Some(Blunder::Context) if run.makes(Blunder::Context) => _ = frame.cx().context::<Stranger>(),
        _ => {}
    }
}

// ---- Kernels ----------------------------------------------------------------------------

struct PureField(Known);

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
        run.called(self.0.field, obj, self.0.stored);
        if !self.0.stored && run.blunder == Some(Blunder::Batcher) && run.makes(Blunder::Batcher) {
            cx.batcher(|| Queue::<0>(Mutex::default()));
        }
        let form = self.0.way.form(obj);
        if form & 1 == 0 && self.0.outcome(obj) == &Outcome::Mistake(Mistake::Nothing) {
            hit(Point::Unused);
            return Ok(());
        }
        self.0.give(run, obj, form, out)
    }
}

struct EffectField(Known);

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
        (0..frame.len()).for_each(|row| run.called(spec.field, frame.get(row), true));
        let Some(&first) = ids.first() else { return };
        match spec.way.mode {
            Mode::Pure | Mode::TypedEach | Mode::TypedBatch | Mode::TypedLoad | Mode::TypedGet => unreachable!("another kernel resolves the field"),
            Mode::Sync => answer_all(run, frame),
            Mode::Once => {
                hit(Point::FrameOnce);
                frame.once(run.wait(spec.way.wait(first)), move |frame, _token| answer_all(run, frame));
            }
            Mode::Each => {
                hit(Point::FrameEach);
                frame.each(
                    move |row| run.wait(spec.way.wait(row.get::<Obj>().node.id)),
                    move |frame, row, _token| answer(run, frame, row),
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
                        answer(run, &mut scope.frame(target), row);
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
                frame.once(run.wait(one), move |frame, _token| frame.once(run.wait(two), move |frame, _token| answer_all(run, frame)));
            }
            Mode::Batch => {
                hit(Point::FrameTarget);
                let target = frame.target();
                for at in 0..frame.len() {
                    ask(run, cx, spec, target, spec.nth(at, frame.len()));
                }
            }
            Mode::LateBatch => {
                hit(Point::FrameEach);
                frame.each(
                    move |row| run.wait(spec.way.wait(row.get::<Obj>().node.id)),
                    move |frame, row, _token| {
                        hit(Point::FrameTarget);
                        ask(run, cx, spec, frame.target(), row);
                    },
                );
            }
        }
    }
}

// ---- A batcher ---------------------------------------------------------------------------

/// Rows that wait to be answered together. A scope has one for each `N`.
struct Queue<const N: usize>(Mutex<Vec<Asked>>);

/// A row of a frame, and when it was asked for.
struct Asked {
    target: Target,
    row: usize,
    at: usize,
}

/// Hands `row` to one of the two queues.
fn ask(run: &Run, cx: FieldCx<'_>, spec: &Spec, target: Target, row: usize) {
    fn push<const N: usize>(cx: FieldCx<'_>, asked: Asked) {
        hit(Point::CxBatcher);
        cx.batcher(|| Queue::<N>(Mutex::default())).0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(asked);
    }
    let asked = Asked { target, row, at: run.now() };
    if spec.way.form >> 6 == 3 { push::<1>(cx, asked) } else { push::<0>(cx, asked) }
}

impl<const N: usize> Batcher for Queue<N> {
    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        hit(Point::BatcherRelease);
        let run: &'s Run = &scope.context::<Shared>().0;
        let asked = std::mem::take(&mut *self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        let (Some(first), Some(last)) = (asked.first(), asked.last()) else {
            run.idle();
            return false;
        };
        hit(Point::Release);
        run.released(last.at);
        hit(Point::ScopeBatcher);
        if !std::ptr::eq(self, &*scope.batcher::<Self>(|| Queue(Mutex::default()))) {
            run.fault(Class::Told, "a scope has two batchers of one type".to_owned());
        }
        let spec = scope.frame(first.target).cx().args::<Known>();
        let same = |asked: &Asked| {
            let other = scope.frame(asked.target).cx().args::<Known>();
            (other.position, other.field) == (spec.position, spec.field)
        };
        if !asked.iter().all(same) {
            hit(Point::ReleaseMany);
        }
        let fill = move |scope: &mut Scope<'_, 's>| asked.iter().for_each(|asked| answer(run, &mut scope.frame(asked.target), asked.row));
        match spec.way.waits[3] {
            Wait(0) => fill(scope),
            wait => {
                hit(Point::ScopeOnce);
                scope.once(run.wait(wait), move |scope, _token| fill(scope));
            }
        }
        true
    }
}

// ---- A task ------------------------------------------------------------------------------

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
        // `will_wake` may say no to clones of one waker.
        if self.waker.get_or_insert_with(|| cx.waker().clone()).data() != cx.waker().data() {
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
            answer(run, &mut scope.frame(self.target), row);
            self.at += 1;
        }
        for point in [Point::ScopeKept, Point::CxKept, Point::ScopeContext, Point::ScopeKeep] {
            hit(point);
        }
        scope.keep(run.token());
        let marker = scope.kept::<Marker>(self.kept);
        let same = std::ptr::eq(marker, scope.frame(self.target).cx().kept::<Marker>(self.kept));
        if !same || (marker.0, marker.1) != (spec.position, spec.field) || !std::ptr::eq(&*scope.context::<Shared>().0, run) {
            run.fault(Class::Told, format!("the task of {} did not find what it kept", spec.name()));
        }
        Poll::Ready(())
    }
}

impl fmt::Display for Rendering {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let order = if self.reversed { "reversed" } else { "in order" };
        let kernels = if self.typed { "typed" } else { "untyped" };
        write!(f, "positions {order}, kernels {kernels}, steps {:02x?}", self.steps)?;
        if self.meddles {
            f.write_str(", events in idle batchers")?;
        }
        if self.builder {
            write!(f, ", built with the typed crate, loaders wait {:02x?}", self.loads.map(|wait| wait.0))?;
        }
        writeln!(f)?;
        for (position, ways) in self.ways.iter().enumerate() {
            for (field, way) in ways.iter().enumerate() {
                write!(f, "  position {position} field {field}: {:?}, form {:02x}{}", way.mode, way.form, if way.named { ", types named" } else { "" })?;
                if way.typed {
                    write!(f, ", typed")?;
                }
                if let Some(style) = way.whole {
                    write!(f, ", whole in style {style:02x}")?;
                }
                if way.waits.iter().any(|wait| wait.0 != 0) {
                    write!(f, ", waits {:02x?}", way.waits.map(|wait| wait.0))?;
                }
                writeln!(f, "{}", if way.reversed { ", rows reversed" } else { "" })?;
            }
        }
        Ok(())
    }
}
