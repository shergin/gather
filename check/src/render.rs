//! One way to compute a model with the engine: a kernel for each field, a plan, and a schedule.
//!
//! Kernels look up what a field yields for an object and report it in one of the ways the
//! engine offers. Which way is a matter of the rendering and must not show in the response.

use std::any::type_name;
use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use std::ops::Deref;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context as TaskContext, Poll, Waker};

use manifold::{At, Operation};
use manifold_engine::*;

use crate::choices::Choices;
use crate::cover::{Point, hit};
use crate::json::Value;
use crate::limits::{Lent, Shape};
use crate::model::{About, Argument, Condition, Enumerated, Failing, Field, Kind, Mistake, Model, Node, Obj, Outcome, Rule, Text, Via};
use crate::reference::{self, Need};
use crate::rig::{Awaiting, Blunder, Class, Refusal, Run, Shared, Starts, Token, Variables, Viewer, Wait, Waiting};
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

    /// The style in which the kernel delivers `field` of `node` whole, if it does: not where rules are asked about
    /// what is in it, unless it `smuggles`.
    fn style(&self, model: &Model, node: &Node, field: usize, smuggles: bool) -> Option<u8> {
        let style = self.whole?;
        if model.is_guarded(node.position, field) {
            // An effect that needs the field would read that it failed, and the model does not know. And a null
            // for something that failed below is taken, and would say what has not failed in this run.
            let is_sound = || match reference::part(model, node, field) {
                (Some(Value::Null), errors) => errors.is_empty(),
                (value, _) => value.is_some(),
            };
            return (smuggles && !model.positions[node.position].fields[field].links.needed && is_sound()).then_some(style);
        }
        // An effect that needs a field of objects does not learn of a violation below them. From
        // the same value as text it does, so that the way would show.
        let failed = |whole| reference::need(model, node, field, whole) == Need::Failed;
        let needed = model.positions[node.position].fields[field].links.needed;
        (!needed || failed(true) == failed(false)).then_some(style)
    }
}

/// How kernels hand over the items of lists: eight decisions, which every list goes through from a
/// place of its own. All zeros is one [`ItemList::item`] with a lent object after another, and lists of
/// leaves written as one leaf.
#[derive(Clone, Copy, Debug, Default)]
pub struct Handing(pub [u16; 8]);

impl Handing {
    pub fn read(choices: &mut Choices<'_>) -> Handing {
        let mut items = [0; 8];
        items.fill_with(|| u16::from(choices.byte()) | u16::from(choices.byte()) << 8);
        Handing(items)
    }

    /// The decision about item `index` of the list that starts at place `start`.
    fn at(&self, start: usize, index: usize) -> u16 {
        self.0[(start + index) % 8]
    }

    /// Whether the item is given with [`ItemList::extend`].
    fn extends(&self, start: usize, index: usize) -> bool {
        self.at(start, index) & 3 != 0
    }

    /// Whether it is given together with the item after it, if both can be.
    fn joins(&self, start: usize, index: usize) -> bool {
        self.at(start, index) & 2 != 0 && self.extends(start, index + 1)
    }

    /// Whether a frame has the item filed before the list is made.
    fn files(&self, start: usize, index: usize) -> bool {
        self.at(start, index) >> 2 & 3 == 3
    }

    /// Whether no objects at all are given before the item, or after the last one.
    fn adds_none(&self, start: usize, index: usize) -> bool {
        self.at(start, index) >> 4 & 3 == 3
    }

    /// Whether the item's object is one that the kernel made and has kept, or, before an item that
    /// is not given, whether something is kept for that one.
    fn keeps(&self, start: usize, index: usize) -> bool {
        self.at(start, index) >> 6 & 3 == 3
    }

    /// Whether an item is asked for and not given before the item, or after the last one.
    fn leaves_unused(&self, start: usize, index: usize) -> bool {
        self.at(start, index) >> 8 & 3 == 3
    }

    /// Whether a list of leaves is given item by item.
    fn itemizes(&self, start: usize) -> bool {
        self.at(start, 0) >> 10 & 1 == 1
    }
}

/// An object of a field, as a kernel hands it over.
#[derive(Clone, Copy)]
enum Handed<'a> {
    /// From where it lies, among the field's objects.
    Lent,
    /// A copy that the kernel made and has kept.
    Made(&'a Obj),
    /// The row that it was filed as.
    Filed(RowId),
}

/// Where a kernel takes a field's value for one object from.
struct Source<'r, 'a> {
    run: &'r Run,
    /// The objects of the field, which its outcome names by number.
    objects: &'a [Obj],
    /// How each of them is handed over, if not as it is.
    given: Option<&'r [Handed<'a>]>,
    /// An object for where any will do: where none is declared, or where it does not say its type.
    any: Option<&'a Obj>,
    /// A row for where one is handed over that the field has no position for.
    row: Option<RowId>,
    /// The object that was to be that row, if a rule says no to it.
    stray: Option<&'a Obj>,
    /// Whether rules are asked about the objects, or about what is below them.
    guarded: bool,
    form: u8,
    stored: bool,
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
    /// Whether its requests are patient.
    pub patient: bool,
    /// What the loaders wait for.
    pub loads: [Wait; 2],
    /// What happens when the request waits, step after step, over and over.
    pub steps: [u8; 8],
    /// How the items of lists are handed over.
    pub items: Handing,
    /// What batchers and resolvers do when the request runs out of points.
    pub refusals: [u8; 8],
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
                        1 if typed::can_load_list(field) => Mode::TypedLoad,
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
        Rendering {
            ways,
            reversed: flags & 1 == 1,
            typed: flags & 2 == 0,
            meddles: flags & 4 != 0,
            builder,
            patient: flags & 16 != 0,
            loads,
            steps,
            items: Handing::default(),
            refusals: [0; 8],
        }
    }

    /// Has loads find the objects of more fields, most of them by the loader that is shared. The
    /// fields share `decisions` in turns, from number `turn` on.
    pub fn load(&mut self, model: &Model, decisions: &[u8; 8], turn: usize) {
        let fields = model.positions.iter().flat_map(|position| &position.fields);
        for (index, (way, field)) in self.ways.iter_mut().flatten().zip(fields).enumerate() {
            let decision = decisions[(index + turn) % decisions.len()];
            let lists = decision % 2 == 1 && typed::can_load_list(field);
            if decision.is_multiple_of(8) || !(lists || typed::can_key(field)) {
                continue;
            }
            way.typed = true;
            way.whole = None;
            way.mode = if lists || typed::can_load(field) && (decision % 8 != 1 || !typed::can_get(field)) { Mode::TypedLoad } else { Mode::TypedGet };
            if decision < 0xe0 {
                way.form &= 0x7f;
            }
            self.builder = true;
        }
    }

    /// Says what batchers and resolvers do when the request runs out of points: the steps of the schedule
    /// do, each with a byte of `more`.
    pub fn refuse(&mut self, more: &[u8; 8]) {
        self.refusals = std::array::from_fn(|at| self.steps[at] ^ more[at]);
    }

    /// Whether any future has to wait.
    pub fn has_waits(&self) -> bool {
        let loads = if self.builder { &self.loads[..] } else { &[] };
        self.ways.iter().flatten().flat_map(|way| &way.waits).chain(loads).any(|wait| wait.steps() > 0)
    }

    /// Whether one object may be several rows at a position.
    pub fn has_look_alikes(&self, model: &Model) -> bool {
        self.ways.iter().zip(model.positions.iter()).any(|(ways, position)| ways.iter().zip(&position.fields).any(|(way, field)| way.typed && field.shared))
    }

    /// Whether some field is resolved by calls that may return a wrong number of results.
    pub fn may_miscount(&self) -> bool {
        self.ways.iter().flatten().any(|way| matches!(way.mode, Mode::TypedLoad | Mode::TypedGet | Mode::TypedBatch))
    }

    /// Whether some kernel would deliver a field whole as text where rules are asked about what is in it.
    pub fn may_smuggle(&self, model: &Model) -> bool {
        let fields = |position: usize| model.positions[position].fields.iter().enumerate();
        self.ways.iter().enumerate().any(|(position, ways)| fields(position).any(|(index, field)| ways[index].whole.is_some() && !field.links.needed && model.is_guarded(position, index)))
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

    /// The text that a field of `node` is delivered as, objects and all, if it is.
    pub fn text(&self, model: &Model, node: &Node, field: usize) -> Option<String> {
        let way = &self.ways[node.position][field];
        let style = way.style(model, node, field, false)?;
        Some(reference::part(model, node, field).0.unwrap_or(Value::Null).to_json(style & 7))
    }

    /// Whether the results of a field are stored.
    pub fn is_stored(&self, model: &Model, position: usize, field: usize) -> bool {
        self.ways[position][field].mode != Mode::Pure || model.positions[position].fields[field].children.iter().any(|child| self.stores_below(model, *child))
    }

    /// Notes which arrangements of pure fields and effects there are.
    fn count(&self, model: &Model) {
        if !self.stores(model) {
            hit(Point::PurePlan);
        }
        for (position, ways) in self.ways.iter().enumerate() {
            for (index, (way, field)) in ways.iter().zip(&model.positions[position].fields).enumerate() {
                if matches!(field.ty.kind, Kind::Enum(_)) {
                    hit(if self.is_stored(model, position, index) { Point::EnumStored } else { Point::EnumWritten });
                    if way.typed {
                        hit(Point::EnumTyped);
                    }
                }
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
        for (ways, position) in self.ways.iter().zip(model.positions.iter()) {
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

    /// Whether the points it spends do not depend on which work shares a scope: no object is a row for
    /// several fields, and no loader that costs something is asked for a key by several.
    pub fn spends_the_same(&self, model: &Model) -> bool {
        let loads = self.ways.iter().flatten().any(|way| matches!(way.mode, Mode::TypedLoad | Mode::TypedGet) && way.form >> 7 == 0);
        !model.positions.iter().flat_map(|position| &position.fields).any(|field| field.shared) && !loads
    }

    /// What the plan is called: some have a name, and the typed crate's builder gives none.
    pub fn title(&self, model: &Model) -> String {
        if self.builder || model.nodes.is_multiple_of(2) { String::new() } else { format!("query Of{}", model.nodes) }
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
        self.build_with(model, None)
    }

    /// Makes the mistake [`Blunder::Recipe`]: a plan in which the first field that has a kernel and
    /// takes a variable has a recipe for something else. Returns `None` if there is no such field.
    pub fn build_mistyped(&self, model: &Model) -> Option<Built> {
        let takes = |field: &Field| field.links.provided_by.is_none() && matches!(field.argument, Some(Argument::Variable(_)));
        let mut fields = model.positions.iter().enumerate().flat_map(|(index, position)| position.fields.iter().enumerate().map(move |(number, field)| ((index, number), field)));
        let (at, _) = fields.find(|(_, field)| takes(field))?;
        Some(self.build_with(model, Some(at)))
    }

    fn build_with(&self, model: &Model, mistyped: Option<(usize, usize)>) -> Built {
        let ruled = model.positions.iter().any(|position| !position.rules.is_empty());
        let mut maker = if self.builder { Maker::Typed(typed::Builder::new(ruled)) } else { Maker::Plain(KernelSet::new(), PlanBuilder::new()) };
        maker.title(self.title(model));
        let enums: Vec<Ty> = model.enums.iter().map(|of| maker.enumeration(of)).collect();
        let count = model.positions.len();
        let places: Vec<Handle> = (0..count).map(|place| maker.position(ObjectId(self.place(place) as u32))).collect();
        let handles: Vec<Handle> = (0..count).map(|position| places[self.place(position)]).collect();
        let at: Vec<Pos> = handles.iter().map(|handle| handle.0).collect();
        for (index, position) in model.positions.iter().enumerate().filter(|_| ruled) {
            if (index + model.nodes).is_multiple_of(3) {
                // What is given first must not count.
                hit(Point::RuleReplaced);
                maker.rules(at[index], vec![RuleKernel::request(Replaced)]);
            } else if position.rules.is_empty() {
                continue;
            }
            hit(Point::PlanRules);
            maker.rules(at[index], position.rules.iter().enumerate().map(|(number, rule)| Asks::kernel(*rule, number, Before::Position(index))).collect());
        }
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
                    ty: field.ty.ty(&enums),
                    kind: field.ty.kind,
                    leaf: field.ty.kind != Kind::Object,
                    children: field.children.iter().map(|child| (at[*child], ObjectId(*child as u32))).collect(),
                    shared: field.shared,
                    needs: position.fields[position.leader(entry.field)].links.needs.clone(),
                    provides: position.fields.iter().filter(|other| other.links.provided_by == Some(entry.field)).count(),
                    occurrences: position.entries.iter().filter(|other| other.field == entry.field).filter_map(|entry| entry.when).collect(),
                    runs: work.runs[entry.field],
                    starts: work.starts[entry.field],
                    stored: self.is_stored(model, index, entry.field),
                    conditions: model.conditions,
                    way,
                    items: self.items,
                    typed: self.typed,
                    own: u64::from(field.own),
                    key_cost: model.loads[usize::from(way.form >> 7 == 0)],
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
                hit(Point::RefArtifact);
                // Whether the rules or the arguments are given first makes no difference.
                let rules_first = way.form & 0x20 != 0;
                let added = if rules_first { give_rules(added, &spec, field) } else { added };
                let added = give_arguments(added, spec.clone(), field).artifact(Address(index, entry.field));
                let mut added = if rules_first { added } else { give_rules(added, &spec, field) };
                if field.cost > 0 && field.links.provided_by.is_none() && way.mode != Mode::Pure {
                    hit(Point::RefCost);
                    added = added.cost(field.cost);
                }
                if let Some(name) = model.name(index, entry.field) {
                    hit(Point::RefName);
                    added = added.name(name);
                }
                if mistyped == Some((index, entry.field)) {
                    added = added.args_from(Mistyped);
                }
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
                    maker.needs(*id, ids[*need]);
                }
            }
        }
        Built { made: maker.build(), root: handles[model.root] }
    }
}

/// A position as the engine knows it, and as the typed crate does if it made it.
type Handle = (Pos, Option<At<Obj>>);

/// What a plan is built with: the engine's builder, or the typed crate's.
enum Maker {
    Plain(KernelSet, PlanBuilder),
    Typed(typed::Builder),
}

impl Maker {
    fn position(&mut self, object: ObjectId) -> Handle {
        match self {
            Maker::Plain(_, plan) => {
                hit(Point::PlanPosition);
                (plan.position(object, RowType::of::<Obj>()), None)
            }
            Maker::Typed(builder) => {
                let (pos, at) = builder.position(object);
                (pos, Some(at))
            }
        }
    }

    fn rules(&mut self, at: Pos, rules: Vec<RuleKernel>) {
        match self {
            Maker::Plain(_, plan) => plan.rules(at, rules),
            Maker::Typed(builder) => builder.rules(at, rules),
        }
    }

    fn title(&mut self, title: String) {
        if let (Maker::Plain(_, plan), false) = (self, title.is_empty()) {
            hit(Point::PlanName);
            plan.name(title);
        }
    }

    fn enumeration(&mut self, of: &Enumerated) -> Ty {
        let values = of.values.iter().copied();
        match self {
            Maker::Plain(_, plan) => {
                hit(Point::PlanEnumeration);
                plan.enumeration(Enumeration::new(of.name, values))
            }
            Maker::Typed(builder) => builder.enumeration(of.name, values),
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
        let Maker::Typed(builder) = self else { unreachable!("only the typed crate's builder takes resolvers") };
        typed::add(builder, at.expect("the builder made the position"), spec, field, children)
    }

    fn provided(&mut self, (pos, at): Handle, spec: &Known, by: FieldId) -> FieldRef<'_> {
        match self {
            Maker::Plain(_, plan) => {
                hit(Point::PlanProvided);
                plan.provided(pos, &spec.key, spec.ty, by)
            }
            Maker::Typed(builder) => builder.provided(at.expect("the builder made the position"), &spec.key, spec.ty, by),
        }
    }

    fn also(&mut self, field: FieldId, when: When) {
        match self {
            Maker::Plain(_, plan) => {
                hit(Point::PlanAlso);
                plan.also(field, when);
            }
            Maker::Typed(builder) => builder.also(field, when),
        }
    }

    fn needs(&mut self, effect: FieldId, needed: FieldId) {
        match self {
            Maker::Plain(_, plan) => {
                hit(Point::PlanNeeds);
                plan.needs(effect, needed);
            }
            Maker::Typed(builder) => builder.needs(effect, needed),
        }
    }

    fn build(self) -> Made {
        match self {
            Maker::Plain(kernels, plan) => {
                hit(Point::PlanBuild);
                Made::Plain(kernels, plan.build())
            }
            Maker::Typed(builder) => match builder.build() {
                typed::Built::Own(operation) => Made::Typed(operation),
                typed::Built::Lowered(kernels, plan) => Made::Plain(kernels, plan),
            },
        }
    }
}

enum Made {
    Plain(KernelSet, Plan),
    Typed(Operation),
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
            Made::Typed(operation) => {
                hit(Point::OperationPlan);
                operation.plan()
            }
        }
    }

    /// Calls the engine, or the typed crate.
    pub fn execute<'a>(&'a self, root: &'a Obj, request: Request<'a>, serial: bool) -> Pending<'a> {
        let (pos, at) = self.root;
        match &self.made {
            Made::Plain(kernels, plan) if serial => Box::pin(execute_serial(kernels, plan, pos, root, request)),
            Made::Plain(kernels, plan) => Box::pin(execute(kernels, plan, pos, root, request)),
            Made::Typed(operation) => {
                hit(Point::OperationCheck);
                operation.check(&request).expect("the request brings what the resolvers take");
                let at = at.expect("the builder made the position");
                if serial {
                    hit(Point::OperationExecuteSerial);
                    Box::pin(operation.execute_serial(at, root, request))
                } else {
                    hit(Point::OperationExecute);
                    Box::pin(operation.execute(at, root, request))
                }
            }
        }
    }
}

/// The two numbers that name a field: its artifact, to check that a kernel is given its own.
#[derive(Debug, PartialEq)]
struct Address(usize, usize);

/// What a kernel knows of a field.
pub(crate) struct Spec {
    pub(crate) position: usize,
    pub(crate) field: usize,
    pub(crate) key: String,
    pub(crate) ty: Ty,
    pub(crate) kind: Kind,
    pub(crate) leaf: bool,
    /// Where its objects go, and the object type of each place.
    pub(crate) children: Vec<(Pos, ObjectId)>,
    /// Whether its objects are filed for others as well.
    pub(crate) shared: bool,
    /// The fields that its effect needs.
    pub(crate) needs: Vec<usize>,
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
    pub(crate) items: Handing,
    pub(crate) typed: bool,
    /// How many points its kernel charges by itself for every parent.
    pub(crate) own: u64,
    /// What a key costs, if a loader finds its objects.
    pub(crate) key_cost: u32,
}

pub(crate) type Known = Arc<Spec>;

impl Spec {
    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Shared>();
        manifest.args::<Given>();
        manifest.artifact::<Address>();
    }

    fn child_type(&self) -> Option<RowType> {
        (self.typed && !self.children.is_empty()).then(RowType::of::<Obj>)
    }

    pub(crate) fn name(&self) -> String {
        format!("field {} of position {}", self.field, self.position)
    }

    /// Notes for what field a recipe fails.
    fn count_refused(&self, run: &Run) {
        let position = &run.model().positions[self.position];
        let leader = position.leader(self.field);
        let field = &position.fields[leader];
        hit(match (self.way.typed, self.way.mode) {
            _ if leader != self.field => Point::RefusedByProvided,
            (true, Mode::Pure) => Point::RefusedTypedPure,
            (true, Mode::TypedBatch) => Point::RefusedTypedBatch,
            (true, Mode::TypedLoad) => Point::RefusedTypedLoad,
            (true, Mode::TypedGet) => Point::RefusedTypedGet,
            (true, _) => Point::RefusedTypedEach,
            (false, Mode::Pure) if self.stored => Point::RefusedStored,
            (false, Mode::Pure) => Point::RefusedPure,
            (false, _) => Point::RefusedEffect,
        });
        let is_effect = leader != self.field || self.way.mode != Mode::Pure;
        let failed = |need: &usize| run.model().catalog.iter().any(|node| node.position == self.position && reference::need(run.model(), node, *need, false) == Need::Failed);
        for (holds, point) in [
            (field.ty.non_null[0], Point::RefusedNonNull),
            (field.links.provides, Point::RefusedProvides),
            (field.links.provides && !run.work[self.position].runs[leader], Point::RefusedUnwanted),
            (!field.links.needs.is_empty(), Point::RefusedNeeds),
            (field.links.needs.iter().any(failed), Point::RefusedNeedFailed),
            (field.links.needed, Point::RefusedNeeded),
            (is_effect && field.cost > 0, Point::RefusedCost),
        ] {
            if holds {
                hit(point);
            }
        }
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

    pub(crate) fn objects<'o>(&self, obj: &'o Obj) -> &'o Vec<Obj> {
        &obj.node.children[self.field]
    }

    /// What a row of the field's position is there. A loaded object is one at several positions, and
    /// arrives as the object whose key it has.
    pub(crate) fn sees<'a>(&self, run: &'a Run, row: &'a Obj) -> &'a Obj {
        run.model().at(row, self.position)
    }

    /// What `obj`, which a loader found, is where the field's objects go.
    pub(crate) fn lands<'a>(&self, run: &'a Run, obj: &'a Obj) -> &'a Obj {
        match self.children[..] {
            [(_, object)] => run.model().at(obj, object.0 as usize),
            // The object says itself which of the positions is its own.
            _ => obj,
        }
    }

    fn check_cx(&self, run: &Run, cx: FieldCx<'_>) {
        for point in [Point::CxKey, Point::CxTy, Point::CxHolds, Point::CxArgs, Point::CxArtifact] {
            hit(point);
        }
        let given = given(run, cx);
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

    /// Whether objects are reported with their object type where they need not be.
    fn names(&self) -> bool {
        self.children.len() > 1 || self.way.named
    }

    /// `obj` as the engine takes it. With its object type where there are several, or where it is
    /// another one than the field's.
    fn object<'a>(&self, obj: &'a Obj) -> Object<'a> {
        let object = if self.way.form & 4 == 0 {
            hit(Point::ObjectFromRef);
            Object::from(obj)
        } else {
            hit(Point::ObjectFromRow);
            Object::from(Row::of(obj))
        };
        if self.names() || !self.plans(obj) {
            hit(Point::ObjectOf);
            object.of(obj.object())
        } else {
            object
        }
    }

    /// Whether the field has objects of a declared type and no position for them, so that its
    /// kernel has to deliver text. An object is a mistake there.
    fn is_homeless(&self) -> bool {
        self.children.is_empty() && self.ty.is_object()
    }

    /// Notes that `obj` is reported.
    pub(crate) fn arrives(&self, run: &Run, obj: &Obj) {
        if self.plans(obj) {
            if !self.stored {
                run.shows(obj.node.position);
            }
            if !self.is_barred(run, obj) {
                run.arrived(obj);
            }
        }
    }

    /// Whether `obj`, which the field was planned for, is not there because a rule says no to it.
    fn is_barred(&self, run: &Run, obj: &Obj) -> bool {
        self.plans(obj) && run.model().barred(&obj.node).is_some()
    }

    /// Whether rules are asked about objects like `obj` where the field's objects go.
    fn asks_about(&self, run: &Run, obj: &Obj) -> bool {
        self.plans(obj) && !run.model().positions[obj.node.position].rules.is_empty()
    }

    /// Notes that `obj` is handed over at `point`, if a rule says no to it.
    fn count_barred(&self, run: &Run, obj: &Obj, point: Point) {
        if self.is_barred(run, obj) {
            hit(point);
            if self.children.len() > 1 {
                hit(Point::RuleAbstract);
            }
        }
    }

    // ---- Reporting -----------------------------------------------------------------------

    /// The numbers of the objects in `outcome` that go to a position, in order: all but those that
    /// are where no object is declared, or in a list where none is.
    fn landing(&self, outcome: &Outcome) -> Vec<usize> {
        fn add(outcome: &Outcome, lists: u8, found: &mut Vec<usize>) {
            match outcome {
                Outcome::Object(index) if lists == 0 => found.push(*index),
                Outcome::List(items) if lists > 0 => items.iter().for_each(|item| add(item, lists - 1, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        if !self.leaf {
            add(outcome, self.ty.depth(), &mut found);
        }
        found
    }

    /// Yields `outcome`, which is under `level` lists of the field's value. `start` is where the
    /// decisions about it start.
    fn give_value<'a>(&self, source: &Source<'_, 'a>, outcome: &Outcome, level: u8, start: usize, out: Yield<'_, 'a>) -> Flow {
        let form = source.form;
        let any = || source.any.expect("the kernel lends the parent of what it yields");
        match outcome {
            Outcome::Null if !self.leaf || form == 1 => {
                hit(if level == 0 { Point::YieldNull } else { Point::ItemNull });
                out.null()
            }
            Outcome::Error(failing) if !self.leaf || form == 1 => {
                hit(if level == 0 { Point::YieldFail } else { Point::ItemFail });
                out.fail(source.run.failure(
                    failing,
                    match level {
                        0 if source.stored => Point::KeptStored,
                        0 => Point::KeptYield,
                        _ => Point::KeptItem,
                    },
                ))
            }
            Outcome::Object(index) => {
                hit(if level == 0 { Point::YieldOne } else { Point::ItemObject });
                self.count_barred(
                    source.run,
                    &source.objects[*index],
                    match (level, source.stored) {
                        (0, false) => Point::RuleOneWritten,
                        (0, true) => Point::RuleOneStored,
                        (_, false) => Point::RuleItemWritten,
                        (_, true) => Point::RuleItemStored,
                    },
                );
                out.one(self.lend(source.objects, source.given, *index))
            }
            Outcome::Text(text) => {
                if level > 0 {
                    hit(if text.errors.is_empty() { Point::ItemText } else { Point::ItemTextErrors });
                    if source.guarded && text.json.trim() != "null" {
                        hit(Point::RuleText);
                    }
                }
                give_text(source.run, out, text, form & 1 == 0)
            }
            Outcome::List(items) if !self.leaf || self.items.itemizes(start) || is_itemized(outcome) => {
                if self.leaf {
                    hit(Point::LeavesByItem);
                }
                if level > 0 {
                    hit(Point::ItemList);
                }
                self.give_list(source, items, level, start, out)
            }
            Outcome::Mistake(Mistake::Elsewhere(_)) => {
                match (source.row, source.stray) {
                    (None, Some(stray)) => {
                        // A rule says no to it, so that it was not filed. It is of no type that the field has.
                        hit(Point::RuleElsewhere);
                        out.one(self.object(stray))
                    }
                    (row, _) => {
                        hit(if level == 0 { Point::RowElsewhere } else { Point::RowElsewhereItem });
                        out.one(row.expect("the row was filed, or nothing is yielded"))
                    }
                }
            }
            Outcome::Mistake(Mistake::Object) if source.row.is_some() => {
                if self.is_homeless() && level == self.ty.depth() {
                    hit(if level == 0 { Point::RowNowhere } else { Point::RowNowhereItem });
                }
                out.one(source.row.expect("matched above"))
            }
            Outcome::Mistake(Mistake::Object | Mistake::Unnamed) => {
                if self.is_homeless() && level == self.ty.depth() {
                    hit(match (level, source.stored) {
                        (0, false) => Point::HomelessWritten,
                        (0, true) => Point::HomelessStored,
                        (_, false) => Point::HomelessItemWritten,
                        (_, true) => Point::HomelessItemStored,
                    });
                }
                out.one(any())
            }
            Outcome::Mistake(Mistake::Objects) => {
                hit(Point::YieldList);
                out.list(|items| items.item().one(any()))
            }
            _ => {
                hit(if level == 0 { Point::YieldLeaf } else { Point::ItemLeaf });
                out.leaf(|sink| write(source.run, sink, outcome, form))
            }
        }
    }

    /// The object with number `index` among `objects`, handed over as `given` says.
    fn lend<'a>(&self, objects: &'a [Obj], given: Option<&[Handed<'a>]>, index: usize) -> Object<'a> {
        match given.map_or(Handed::Lent, |given| given[index]) {
            Handed::Lent => self.object(&objects[index]),
            Handed::Made(kept) => self.object(kept),
            Handed::Filed(row) => {
                hit(Point::ObjectFromId);
                row.into()
            }
        }
    }

    /// Where the decisions about the list that the field holds for the object with number `id`
    /// start.
    fn start(&self, id: usize) -> usize {
        id + self.field
    }

    /// Yields a list item by item, in the mix of ways that the rendering has for it. The list is
    /// under `level` others.
    fn give_list<'a>(&self, source: &Source<'_, 'a>, items: &[Outcome], level: u8, start: usize, out: Yield<'_, 'a>) -> Flow {
        hit(Point::YieldList);
        let Source { run, objects, given, any, row, form, stored, .. } = *source;
        // Now and then the kernel does not look at what becomes of each item, and says that all
        // is well.
        let deaf = any.is_some() && form == 2;
        let handed = |index: usize| given.map_or(Handed::Lent, |given| given[index]);
        // Objects that do not name their type, where they need not, can be given many at a time.
        let plain = |object: &Obj| self.children.len() == 1 && self.plans(object);
        // Whether item `at` is the object with number `index`, lent from where it lies.
        let lies = |at: usize, index: usize| items.get(at) == Some(&Outcome::Object(index)) && matches!(handed(index), Handed::Lent) && plain(&objects[index]);
        if stored && !self.leaf && level < self.ty.depth() {
            let is_other = |index: usize| matches!(handed(index), Handed::Filed(_)) || !self.plans(&objects[index]) || self.is_barred(run, &objects[index]);
            self.count_items(items, |index| level + 1 < self.ty.depth() || is_other(index));
        }
        out.list(|list| {
            let mut at = 0;
            while at <= items.len() {
                if self.items.adds_none(start, at) {
                    hit(Point::ExtendNone);
                    let flow = list.extend(&objects[..0]);
                    if !deaf {
                        flow?;
                    }
                }
                if self.items.leaves_unused(start, at) {
                    hit(match at {
                        _ if at == items.len() => Point::UnusedLast,
                        0 => Point::UnusedFirst,
                        _ => Point::UnusedMiddle,
                    });
                    let item = list.item();
                    if self.items.keeps(start, at) {
                        // Nothing comes of what is kept for it.
                        let flow = item.keep(run.token(), |_, _| Ok(()));
                        if !deaf {
                            flow?;
                        }
                    }
                }
                let Some(item) = items.get(at) else { break };
                let extends = self.items.extends(start, at);
                let by_item = |index: usize| {
                    // It is about to be a row, if there is room for it. Of one that rules are asked about,
                    // the last of them tells.
                    let object = &objects[index];
                    if stored && level + 1 == self.ty.depth() && self.plans(object) && !self.asks_about(run, object) && !matches!(handed(index), Handed::Filed(_)) {
                        run.passes(1, Point::ObjectsItem);
                    }
                };
                let mut count = 1;
                let flow = match item {
                    Outcome::Object(index) if extends && lies(at, *index) => {
                        while self.items.joins(start, at + count - 1) && lies(at + count, index + count) {
                            count += 1;
                        }
                        hit(if count == 1 { Point::ExtendOne } else { Point::ExtendMany });
                        let extended = &objects[*index..index + count];
                        if stored && !self.asks_about(run, &extended[0]) {
                            run.passes(count, Point::ObjectsExtend);
                        }
                        let point = if stored { Point::RuleExtendStored } else { Point::RuleExtendWritten };
                        extended.iter().for_each(|object| self.count_barred(run, object, point));
                        list.extend(extended)
                    }
                    Outcome::Object(index) => match handed(*index) {
                        Handed::Made(kept) if extends && plain(kept) => {
                            hit(Point::ExtendOne);
                            if stored && !self.asks_about(run, kept) {
                                run.passes(1, Point::ObjectsExtend);
                            }
                            list.extend(std::slice::from_ref(kept))
                        }
                        Handed::Lent if self.items.keeps(start, at) => {
                            hit(Point::ItemKept);
                            by_item(*index);
                            list.item().keep(run.copy(&objects[*index]), |kept, out| out.one(self.object(kept)))
                        }
                        _ => {
                            by_item(*index);
                            self.give_value(source, item, level + 1, start, list.item())
                        }
                    },
                    Outcome::Mistake(Mistake::Unnamed) if extends => {
                        let object = any.expect("a list with an item that does not say its type is given with one");
                        // Which objects these are does not matter: none of them gets anywhere.
                        while count < objects.len() && self.items.joins(start, at + count - 1) && items.get(at + count) == Some(item) {
                            count += 1;
                        }
                        hit(Point::ExtendUnnamed);
                        list.extend(if count == 1 { std::slice::from_ref(object) } else { &objects[..count] })
                    }
                    Outcome::Mistake(Mistake::Object) if extends && row.is_none() => {
                        let object = any.expect("a list with an object that has no place is given with one");
                        // Here too any objects will do: those of whichever field has the most.
                        let others = object.node.children.iter().max_by_key(|children| children.len()).map_or(&[][..], Vec::as_slice);
                        while count < others.len() && self.items.joins(start, at + count - 1) && items.get(at + count) == Some(item) {
                            count += 1;
                        }
                        if self.is_homeless() && level + 1 == self.ty.depth() {
                            hit(if stored { Point::HomelessExtendStored } else { Point::HomelessExtendWritten });
                            if count > 1 {
                                hit(Point::HomelessExtendMany);
                            }
                        }
                        list.extend(if count == 1 { std::slice::from_ref(object) } else { &others[..count] })
                    }
                    item => self.give_value(source, item, level + 1, start + at + 1, list.item()),
                };
                if deaf {
                    hit(Point::Deaf);
                } else {
                    flow?;
                }
                at += count;
            }
            Ok(())
        })
    }

    /// Notes where in a list that is stored the first item is that is something else than a new
    /// row: from there on the engine keeps its items one by one. `known` tells of an object
    /// whether it is such an item.
    fn count_items(&self, items: &[Outcome], known: impl Fn(usize) -> bool) {
        let other = |item: &Outcome| !matches!(item, Outcome::Object(index) if !known(*index));
        hit(match items.iter().position(other) {
            None if items.is_empty() => Point::StoredEmpty,
            None => Point::StoredRows,
            Some(0) => Point::SwitchFirst,
            Some(at) if at + 1 == items.len() => Point::SwitchLast,
            Some(at) => {
                if items[at + 1..].iter().any(|item| !other(item)) {
                    hit(Point::SwitchBetween);
                }
                Point::SwitchMiddle
            }
        });
    }

    /// The style in which the kernel delivers the field of `obj` whole, if it does.
    fn style(&self, run: &Run, obj: &Obj) -> Option<u8> {
        self.way.style(run.model(), &obj.node, self.field, run.smuggles)
    }

    /// The row of `child`, which is filed now if nobody has filed it. `None` if the field was
    /// not planned for objects of its type.
    fn file<'s>(&self, run: &Run, frame: &mut Frame<'_, 's>, child: &'s Obj) -> Option<RowId> {
        hit(Point::FrameFile);
        if let Some(filed) = run.filed(child) {
            if frame.file(filed) != Some(filed) {
                run.fault(Class::Told, format!("a row that was filed is another one when {} files it again", self.name()));
            }
            return Some(filed);
        }
        let object = if self.way.form & 8 == 0 { self.object(child) } else { self.object(frame.scope().keep(run.copy(child))) };
        let lent = self.plans(child).then(|| Lent::new(run.model(), &child.node));
        if let Some(lent) = lent {
            run.with_meter(|meter, _| meter.expects(&[lent]));
            self.count_barred(run, child, Point::RuleFiled);
        }
        let filed = frame.file(object);
        let wrong = lent.map_or(filed.is_some(), |lent| run.with_meter(|meter, root| meter.files(root, lent, filed.is_some())));
        if wrong {
            run.fault(Class::Told, format!("{} filed an object of type {} as {filed:?}", self.name(), child.object().0));
        }
        let filed = filed?;
        run.arrived(child);
        run.file(child, filed);
        Some(filed)
    }

    /// Yields something for a field that the request does not want, and checks that nothing is
    /// done with it.
    fn waste<'s>(&self, run: &Run, frame: &mut Frame<'_, 's>, row: usize, obj: &'s Obj) {
        hit(Point::Wasted);
        let called = |what: &str| run.fault(Class::CalledExcluded, format!("{what} was called for {}, which the request does not want", self.name()));
        if self.shared {
            for child in self.objects(obj) {
                let filed = frame.file(self.object(child));
                let _ = filed.map(|filed| frame.at(row).one(filed));
            }
        }
        hit(Point::FrameAt);
        let out = frame.at(row);
        let flow = match (obj.node.id + usize::from(self.way.form)) % 7 {
            0 => out.null(),
            1 => out.fail(run.failure(&Failing { message: "wasted".to_owned(), ..Failing::numbered(obj.node.id) }, Point::KeptWasted)),
            2 => out.raw("}"),
            3 => out.one(obj),
            4 => out.leaf(|_| {
                called("`leaf`");
                Ok(())
            }),
            5 => out.list(|_| {
                called("`list`");
                Ok(())
            }),
            _ => out.keep(run.copy(obj), |_, _| {
                called("`keep`");
                Ok(())
            }),
        };
        if flow.is_err() {
            run.fault(Class::Told, format!("a violation came back from {}, which the request does not want", self.name()));
        }
    }

    /// Checks what a frame says of itself, and returns the ids of its rows.
    fn check_frame(&self, run: &Run, frame: &mut Frame<'_, '_>) -> Vec<usize> {
        for point in [Point::FrameLen, Point::FrameRow, Point::FrameWanted, Point::FrameCx, Point::FrameChild] {
            hit(point);
        }
        self.check_cx(run, frame.cx());
        let mut told = frame.len() > 0 && frame.wanted() == self.runs && frame.child(Some(ObjectId(u32::MAX))).is_none();
        told &= self.children.iter().all(|(pos, object)| frame.child(Some(*object)) == Some(*pos));
        told &= frame.child(None)
            == match self.children[..] {
                [(pos, _)] => Some(pos),
                _ => None,
            };
        let rows: Vec<usize> = (0..frame.len()).map(|row| self.sees(run, frame.row(row).get()).node.id).collect();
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

/// The arguments of a field, as its kernels read them: what is known of the field, which is so
/// found wherever the field's frame is, and the argument that the field has in the request.
pub(crate) struct Given {
    spec: Known,
    argument: Option<i64>,
    /// How they were made, if the plan does not hold them.
    made: Option<Making>,
}

/// One making of arguments.
struct Making {
    /// The scope that they were made for, and the address of its run.
    scope: usize,
    run: usize,
    /// Tells when they are dropped.
    _token: Token,
}

impl Deref for Given {
    type Target = Spec;

    fn deref(&self) -> &Spec {
        &self.spec
    }
}

/// The plan's side of a field that takes a variable.
struct FromVariable {
    spec: Known,
    variable: usize,
    /// The variables that it makes no arguments from, as [`Field::refuses`] says.
    refuses: Option<i64>,
}

impl Recipe for FromVariable {
    type Args = Given;

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Variables>();
        manifest.context::<Shared>();
    }

    fn make(&self, context: &Context) -> Result<Given, Failure> {
        let run = &*context.get::<Shared>().expect("it was checked before the request ran").0;
        let variables = &context.get::<Variables>().expect("it was checked before the request ran").0;
        let argument = variables[self.variable];
        let failing = reference::no_arguments(self.refuses, argument);
        let scope = run.makes_arguments(self.spec.position, self.spec.field, self.spec.stored, failing.is_some());
        if let Some(failing) = failing {
            self.spec.count_refused(run);
            return Err(run.failure(&failing, Point::KeptRecipe));
        }
        Ok(Given { spec: self.spec.clone(), argument: Some(argument), made: Some(Making { scope, run: std::ptr::from_ref(run).addr(), _token: run.token() }) })
    }
}

/// A recipe for something that no kernel reads.
struct Mistyped;

impl Recipe for Mistyped {
    type Args = Stranger;

    fn make(&self, _: &Context) -> Result<Stranger, Failure> {
        Ok(Stranger)
    }
}

/// Gives `field` its arguments. In some renderings it is given others before, which must not count.
fn give_arguments<'b>(field: FieldRef<'b>, spec: Known, planned: &Field) -> FieldRef<'b> {
    let argument = planned.argument;
    let replaces = argument.is_some() && spec.way.form & 0x10 != 0;
    if replaces {
        hit(Point::ArgumentReplaced);
    }
    let constant = |argument| Given { spec: spec.clone(), argument, made: None };
    match argument {
        Some(Argument::Variable(variable)) => {
            hit(Point::RefArgsFrom);
            let field = if replaces { field.args(constant(None)) } else { field };
            field.args_from(FromVariable { spec, variable, refuses: planned.refuses })
        }
        Some(Argument::Constant(argument)) => {
            hit(Point::RefArgs);
            let field = if replaces { field.args_from(FromVariable { spec: spec.clone(), variable: 0, refuses: None }) } else { field };
            field.args(constant(Some(argument)))
        }
        None => {
            hit(Point::RefArgs);
            field.args(constant(None))
        }
    }
}

/// The arguments of the field that `cx` is of, after checks that they are the right ones.
fn given<'r>(run: &Run, cx: FieldCx<'r>) -> &'r Given {
    let Address(position, field) = *cx.artifact::<Address>();
    run.asks_for_arguments(position, field);
    let given = cx.args::<Given>();
    given.check(run);
    given
}

/// Whether `frame` is of a provided field that the request does not want and whose arguments cannot be
/// made. Its effect runs, and must not ask for them. Arguments that the plan holds are there whatever the
/// rules of the field say, which nobody asks then.
fn lacks_arguments(run: &Run, frame: &Frame<'_, '_>) -> bool {
    let Address(position, field) = *frame.cx().artifact::<Address>();
    !frame.wanted() && run.model().positions[position].fields[field].takes_variable() && run.model().refusal(position, field).is_some()
}

impl Given {
    /// Checks that the argument is the request's own, and that it was made for this scope.
    pub(crate) fn check(&self, run: &Run) {
        let model = run.model();
        let recipe = matches!(model.positions[self.position].fields[self.field].argument, Some(Argument::Variable(_)));
        let argument = model.argument(self.position, self.field);
        let made = self.made.as_ref().map(|made| (made.run, made.scope));
        let expected = recipe.then(|| (std::ptr::from_ref(run).addr(), run.scope()));
        if self.argument != argument || made != expected {
            let text = format!("{} was given the argument {:?} where {argument:?} is right, made for {made:x?} where {expected:x?} asks", self.name(), self.argument);
            run.fault(Class::Arguments, text);
        }
    }

    /// Notes that a resolver runs for `obj`.
    pub(crate) fn runs_for(&self, run: &Run, obj: &Obj) {
        if !self.starts {
            run.fault(Class::CalledExcluded, format!("{} ran, and nothing asks for it", self.name()));
        }
        run.called(self.field, obj, self.stored);
        self.check(run);
    }

    /// Notes that what the field holds for `obj` is handed over to be stored. `lent` tells of the
    /// field's objects which of them are no rows yet.
    pub(crate) fn hands(&self, run: &Run, obj: &Obj, lent: impl Fn(usize) -> bool) {
        if !self.stored {
            return;
        }
        let (model, children) = (run.model(), self.objects(obj));
        let text = self.style(run, obj).map(|style| reference::part(model, &obj.node, self.field).0.unwrap_or(Value::Null).to_json(style & 7).trim().len());
        let outcome = &*self.outcome(obj);
        let fresh = |index: usize| lent(index) && self.plans(&children[index]);
        if self.links_needed(run) && matches!(outcome, Outcome::Object(index) if self.is_barred(run, &children[*index])) {
            hit(Point::RuleNeeded);
        }
        let shape = match outcome {
            _ if text.is_some() || self.children.is_empty() => Shape::Plain,
            Outcome::List(_) | Outcome::Mistake(Mistake::Objects) if self.ty.depth() > 0 => Shape::List,
            Outcome::Object(index) if self.ty.depth() == 0 && fresh(*index) => Shape::One,
            _ => Shape::Plain,
        };
        let taken: Vec<Lent> =
            if shape == Shape::Plain { Vec::new() } else { self.landing(outcome).into_iter().filter(|index| fresh(*index)).map(|index| Lent::new(model, &children[index].node)).collect() };
        run.with_meter(|meter, root| meter.hands(root, (obj.node.id, self.field), shape, &taken, || reference::stored_size(model, &obj.node, self.field, text)));
    }

    /// Whether an effect needs the field.
    fn links_needed(&self, run: &Run) -> bool {
        run.model().positions[self.position].fields[self.field].links.needed
    }

    /// What the field yields for `obj`.
    pub(crate) fn outcome<'o>(&self, obj: &'o Obj) -> Cow<'o, Outcome> {
        reference::under(self.argument, self.kind, &obj.node.outcomes[self.field])
    }

    /// Yields what the field holds for `obj`. `given` says how each of the field's objects is
    /// handed over, for a kernel that has them kept or filed already.
    fn give<'a>(&self, run: &Run, obj: &'a Obj, given: Option<Vec<Handed<'a>>>, out: Yield<'_, 'a>) -> Flow {
        let form = self.way.form(obj);
        let outcome = &*self.outcome(obj);
        let children = self.objects(obj);
        self.hands(run, obj, |index| given.as_ref().is_none_or(|given| !matches!(given[index], Handed::Filed(_))));
        if let Some(style) = self.style(run, obj) {
            let (value, mut errors) = reference::part(run.model(), &obj.node, self.field);
            let value = value.unwrap_or(Value::Null);
            if value != Value::Null && run.model().is_guarded(self.position, self.field) {
                // The text is refused, whatever is said to have failed in it.
                hit(Point::RuleWhole);
                errors.clear();
                run.smuggled(self.field, obj);
            }
            hit(if errors.is_empty() { Point::Whole } else { Point::WholeErrors });
            run.delivered(self.field, obj);
            // Text that nests deeper than checked text may is handed over unchecked.
            let via = if style & 8 != 0 || too_deep(&value) { Via::Trusted } else { Via::Json };
            let errors = errors.into_iter().map(|error| (Failing { message: error.message, number: error.kept, kind: error.kind }, error.path)).collect();
            return give_text(run, out, &Text { json: value.to_json(style & 7), via, errors }, style & 16 == 0);
        }
        if given.is_none() {
            self.landing(outcome).into_iter().for_each(|index| self.arrives(run, &children[index]));
        }
        let row = match elsewhere(outcome) {
            Some(field) => self.filed_elsewhere(run, obj, field),
            // Only an effect has rows, and it may hand one over in place of any object.
            None if self.way.mode != Mode::Pure && self.way.form & 8 != 0 => run.any_filed(),
            None => None,
        };
        let first = |field: usize| -> &'a Obj { &obj.node.children[field][0] };
        let stray = elsewhere(outcome).map(first).filter(|stray| run.model().barred(&stray.node).is_some());
        let guarded = run.model().is_guarded(self.position, self.field);
        if self.leaf || form != 1 || given.is_some() || is_unnamed(outcome) || stray.is_some() {
            let source = Source { run, objects: children, given: given.as_deref(), any: Some(obj), row, stray, guarded, form, stored: self.stored };
            return self.give_value(&source, outcome, 0, self.start(obj.node.id), out);
        }
        // The kernel made every object itself.
        let keep = |out: Yield<'_, 'a>| {
            hit(Point::YieldKeep);
            let copies: Vec<Obj> = children.iter().map(|child| run.copy(child)).collect();
            out.keep(copies, |kept, out| {
                let source = Source { run, objects: kept, given: None, any: None, row, stray: None, guarded, form, stored: self.stored };
                self.give_value(&source, outcome, 0, self.start(obj.node.id), out)
            })
        };
        match outcome {
            Outcome::Object(_) | Outcome::List(_) => keep(out),
            _ => {
                let source = Source { run, objects: children, given: None, any: Some(obj), row, stray, guarded, form, stored: self.stored };
                self.give_value(&source, outcome, 0, self.start(obj.node.id), out)
            }
        }
    }

    /// Reports the result for `row`, which is `obj`, through its frame. Returns whether anything
    /// was reported.
    fn report<'s>(&self, run: &Run, frame: &mut Frame<'_, 's>, row: usize, obj: &'s Obj) -> bool {
        let children = self.objects(obj);
        let whole = self.style(run, obj).is_some();
        if !whole && *self.outcome(obj) == Outcome::Mistake(Mistake::Unreported) {
            return false;
        }
        let is_lost = |field: usize| self.filed_elsewhere(run, obj, field).is_none() && run.model().barred(&obj.node.children[field][0].node).is_none();
        if !whole && elsewhere(&self.outcome(obj)).is_some_and(is_lost) {
            // There was no room for the row, so the request is cut short, and there is nothing to yield.
            return false;
        }
        let given = if whole || children.is_empty() {
            None
        } else if self.shared {
            // Objects that no result refers to are filed all the same.
            Some(children.iter().map(|child| self.file(run, frame, child).map_or(Handed::Lent, Handed::Filed)).collect())
        } else if self.way.form(obj) == 3 {
            self.landing(&self.outcome(obj)).into_iter().for_each(|index| self.arrives(run, &children[index]));
            // Every other object is one that the kernel made, and has kept.
            let kept = |(index, child): (usize, &'s Obj)| {
                if index % 2 == 0 {
                    return Handed::Lent;
                }
                hit(Point::ScopeKeep);
                Handed::Made(frame.scope().keep(run.copy(child)))
            };
            Some(children.iter().enumerate().map(kept).collect())
        } else {
            self.file_some(run, frame, obj)
        };
        if self.is_homeless() && *self.outcome(obj) == Outcome::Mistake(Mistake::Object) {
            // It cannot be filed either.
            hit(Point::HomelessFile);
            if let Some(filed) = frame.file(obj) {
                run.fault(Class::Told, format!("{} has no position for objects, and one was filed as {filed:?}", self.name()));
            }
        }
        // A violation is stored with the result, and there is nobody to hand it to.
        hit(Point::FrameAt);
        let flow = self.give(run, obj, given, frame.at(row));
        if flow.is_err() {
            run.fault(Class::Told, format!("a violation came back from the frame of {}", self.name()));
        }
        true
    }

    /// The row that the first object of `field`, another one of the same effect, was filed as.
    fn filed_elsewhere(&self, run: &Run, obj: &Obj, field: usize) -> Option<RowId> {
        run.filed(&obj.node.children[field][0])
    }

    /// Files the first object of `obj` for the field that `frame` reports, if another field of the
    /// effect yields that row by mistake.
    fn file_for_others<'s>(&self, run: &Run, frame: &mut Frame<'_, 's>, obj: &'s Obj) {
        let position = &run.model().positions[self.position];
        let yields = |other: usize| run.work[self.position].runs[other] && position.leader(other) == position.leader(self.field) && elsewhere(&obj.node.outcomes[other]) == Some(self.field);
        if (0..position.fields.len()).any(yields) {
            self.file(run, frame, &self.objects(obj)[0]);
        }
    }

    /// Files the objects of `obj` that the rendering has filed before they are handed over, though
    /// nobody shares them. `None` if there is none.
    fn file_some<'s>(&self, run: &Run, frame: &mut Frame<'_, 's>, obj: &'s Obj) -> Option<Vec<Handed<'s>>> {
        let children = self.objects(obj);
        let start = self.start(obj.node.id);
        if !(0..children.len()).any(|index| self.items.files(start, index)) {
            return None;
        }
        let mut file = |(index, child)| {
            let filed = if self.items.files(start, index) { self.file(run, frame, child) } else { None };
            filed.map_or(Handed::Lent, Handed::Filed)
        };
        let given: Vec<Handed<'s>> = children.iter().enumerate().map(&mut file).collect();
        self.landing(&self.outcome(obj)).into_iter().filter(|index| matches!(given[*index], Handed::Lent)).for_each(|index| self.arrives(run, &children[index]));
        Some(given)
    }
}

/// Hands `give` the place of a value that is under `lists` lists of one item each.
fn below<'a>(lists: u8, out: Yield<'_, 'a>, give: impl FnOnce(Yield<'_, 'a>) -> Flow) -> Flow {
    // Boxed, or the closures would have no end of types.
    fn go<'a>(lists: u8, out: Yield<'_, 'a>, give: Box<dyn FnOnce(Yield<'_, 'a>) -> Flow + '_>) -> Flow {
        if lists == 0 { give(out) } else { out.list(|items| go(lists - 1, items.item(), give)) }
    }
    go(lists, out, Box::new(give))
}

/// Yields `object` under `lists` lists of one item each.
fn nest<'a>(lists: u8, object: Object<'a>, out: Yield<'_, 'a>) -> Flow {
    below(lists, out, |out| out.one(object))
}

/// Whether an object somewhere in `outcome` does not say its type.
fn is_unnamed(outcome: &Outcome) -> bool {
    match outcome {
        Outcome::List(items) => items.iter().any(is_unnamed),
        outcome => *outcome == Outcome::Mistake(Mistake::Unnamed),
    }
}

/// The other field that a row in `outcome` was filed for by mistake, if there is such a row.
fn elsewhere(outcome: &Outcome) -> Option<usize> {
    match outcome {
        Outcome::List(items) => items.iter().find_map(elsewhere),
        Outcome::Mistake(Mistake::Elsewhere(field)) => Some(*field),
        _ => None,
    }
}

/// Whether something in `outcome`, a list, can be given as an item and not be written in a leaf.
fn is_itemized(outcome: &Outcome) -> bool {
    match outcome {
        Outcome::List(items) => items.iter().any(is_itemized),
        Outcome::Text(text) => !text.errors.is_empty(),
        outcome => matches!(outcome, Outcome::Mistake(Mistake::Object | Mistake::Objects)),
    }
}

/// Whether text of `value` would be refused if it were checked.
fn too_deep(value: &Value) -> bool {
    value.depth() > manifold_engine::json::MAX_DEPTH
}

/// Yields text: with [`Yield::raw`], or through the sink if it comes without errors.
fn give_text(run: &Run, out: Yield<'_, '_>, text: &Text, direct: bool) -> Flow {
    if !direct && text.errors.is_empty() {
        return out.leaf(|sink| write_text(sink, &text.json, text.via));
    }
    hit(Point::YieldRaw);
    if text.via == Via::Json && text.errors.is_empty() {
        hit(Point::RawFrom);
        return out.raw(text.json.as_str());
    }
    hit(Point::RawNew);
    let raw = Raw::new(&text.json);
    let raw = if text.via == Via::Trusted {
        hit(Point::RawTrusted);
        raw.trusted()
    } else {
        raw
    };
    out.raw(text.errors.iter().fold(raw, |raw, (failing, path)| {
        hit(Point::RawError);
        raw.error(run.failure(failing, Point::KeptRaw), path.clone())
    }))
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
    }
}

/// Reports row `row` of the field that `frame` reports, and nothing else.
fn answer_field<'s>(run: &'s Run, frame: &mut Frame<'_, 's>, row: usize) {
    let spec = given(run, frame.cx());
    let obj = spec.sees(run, frame.row(row).get());
    if !spec.runs {
        return spec.waste(run, frame, row, obj);
    }
    if spec.report(run, frame, row, obj) {
        run.reported(spec.field, obj);
    }
}

/// Compares what the effect of `frame` reads from the fields it needs with what they are. Returns
/// whether none of them failed.
fn check_needs(spec: &Spec, run: &Run, frame: &Frame<'_, '_>, row: usize) -> bool {
    let mut complete = true;
    let node = &spec.sees(run, frame.row(row).get()).node;
    for (index, field) in spec.needs.iter().enumerate() {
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
        complete &= found != Need::Failed;
    }
    complete
}

/// Reports row `row` of every field that the effect of `frame` fills. A row for which a needed
/// field failed is the engine's to fail, and is left alone.
fn answer<'s>(run: &'s Run, frame: &mut Frame<'_, 's>, row: usize) {
    let spec = given(run, frame.cx());
    match spec.way.mode {
        Mode::Batch | Mode::LateBatch => run.is_in_batch(spec.queue()),
        _ => run.is_in_effect(spec.position, spec.field),
    }
    answer_row(run, frame, row);
}

/// Like [`answer`], whatever it is a part of.
fn answer_row<'s>(run: &'s Run, frame: &mut Frame<'_, 's>, row: usize) {
    let spec = given(run, frame.cx());
    if run.blunder.is_some() {
        blunder(run, frame);
    }
    if !check_needs(spec, run, frame, row) {
        return;
    }
    // Rows that are yielded where they do not belong are filed before anything is.
    let obj = spec.sees(run, frame.row(row).get());
    spec.file_for_others(run, frame, obj);
    for index in 0..spec.provides {
        let mut other = frame.provided(index);
        if !lacks_arguments(run, &other) {
            given(run, other.cx()).file_for_others(run, &mut other, obj);
        }
    }
    let own_first = spec.way.form & 1 == 0;
    if own_first {
        answer_field(run, frame, row);
    }
    for index in 0..spec.provides {
        hit(Point::FrameProvided);
        let mut other = frame.provided(index);
        let Address(position, field) = *other.cx().artifact::<Address>();
        if !other.wanted() && run.model().positions[position].fields[field].rules_about(About::Request).next().is_some() {
            hit(Point::RuleNotAsked);
        }
        if lacks_arguments(run, &other) {
            hit(Point::RefusedNotAsked);
            if run.makes(Blunder::Unmade) {
                other.cx().args::<Given>();
            }
            continue;
        }
        let filled = given(run, other.cx());
        filled.check_cx(run, other.cx());
        if filled.runs != other.wanted() {
            run.fault(Class::Told, format!("{} was told that {} is wanted: {}", spec.name(), filled.name(), other.wanted()));
        }
        answer_field(run, &mut other, row);
    }
    if !own_first {
        answer_field(run, frame, row);
    }
    // What was just reported may have cut the request short. Nothing is charged then.
    run.charge(&mut frame.scope(), 0, Point::PointsKernel);
}

/// Reports every row of `frame`.
fn answer_all<'s>(run: &'s Run, frame: &mut Frame<'_, 's>) {
    let spec = given(run, frame.cx());
    for at in 0..frame.len() {
        answer(run, frame, spec.nth(at, frame.len()));
    }
}

/// A form that no way has: two values, of which the second is a string.
const STRING_SECOND: u8 = 4;

/// Writes a leaf, or a list of leaves.
pub(crate) fn write(run: &Run, sink: &mut Sink, outcome: &Outcome, form: u8) -> Flow {
    hit(Point::SinkTy);
    match outcome {
        // What was written before a null or a failure leaves nothing behind.
        Outcome::Null | Outcome::Error(_) if form == 3 && !sink.ty().is_object() => {
            write_something(sink)?;
            write(run, sink, outcome, 0)
        }
        Outcome::Null => {
            hit(Point::SinkNull);
            sink.null()
        }
        Outcome::Error(failing) => {
            hit(Point::SinkError);
            sink.error(run.failure(failing, Point::KeptSink))
        }
        _ if form == 2 => {
            hit(Point::SinkLeaf);
            // The second of two values is a string there.
            let form = if *outcome == Outcome::Mistake(Mistake::Two) { STRING_SECOND } else { 0 };
            sink.leaf(|sink| write(run, sink, outcome, form))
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
            sink.list(items, |sink, item| write(run, sink, item, form))
        }
        Outcome::Text(Text { json, via, .. }) => write_text(sink, json, *via),
        Outcome::Mistake(mistake) => match mistake {
            Mistake::List if form == 0 => sink.list([(); 0], |_, ()| Ok(())),
            Mistake::List => sink.list([1], |sink, item| sink.int(item)),
            Mistake::Nothing => Ok(()),
            Mistake::Two => {
                write_something(sink)?;
                // It is one too many whatever it is.
                match form {
                    0 => write_something(sink),
                    1 => sink.int(1),
                    STRING_SECOND => sink.str("other half"),
                    _ => sink.list([()], |sink, ()| write_something(sink)),
                }
            }
            Mistake::Object | Mistake::Objects | Mistake::Unnamed | Mistake::Unreported | Mistake::Elsewhere(_) => unreachable!("not a mistake in writing"),
        },
        Outcome::Object(_) => unreachable!("an object is not written by its kernel"),
    }
}

/// Writes a value that goes anywhere.
fn write_something(sink: &mut Sink) -> Flow {
    sink.json(r#""half""#)
}

// ---- Mistakes that panic ----------------------------------------------------------------

/// A value that no position holds.
struct Stranger;

/// Makes the mistake that the run is there for, if it can be made in this frame.
fn blunder<'s>(run: &'s Run, frame: &mut Frame<'_, 's>) {
    let spec = given(run, frame.cx());
    match run.blunder {
        Some(Blunder::File) if spec.runs && !spec.children.is_empty() && run.makes(Blunder::File) => {
            let stranger = Object::from(frame.scope().keep(Stranger));
            let stranger = if spec.names() { stranger.of(spec.children[0].1) } else { stranger };
            match spec.way.form & 3 {
                0 => _ = nest(spec.ty.depth(), stranger, frame.at(0)),
                1 if spec.ty.depth() > 0 && spec.children.len() == 1 => {
                    let strangers = frame.scope().keep([Stranger, Stranger]);
                    _ = below(spec.ty.depth() - 1, frame.at(0), |out| out.list(|items| items.extend(strangers)));
                }
                1 if spec.ty.depth() == 0 => _ = frame.at(0).one(stranger),
                _ => _ = frame.file(stranger),
            }
        }
        Some(Blunder::PastTheEnd) if run.makes(Blunder::PastTheEnd) => _ = frame.at(frame.len()).null(),
        Some(Blunder::Read) if run.makes(Blunder::Read) => _ = frame.row(0).get::<Stranger>(),
        Some(Blunder::Provided) if run.makes(Blunder::Provided) => _ = frame.provided(spec.provides).wanted(),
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

// ---- Kernels ------------------------------------------------------------------------------

struct PureField(Known);

impl PureKernel for PureField {
    fn row_type(&self) -> RowType {
        RowType::of::<Obj>()
    }

    fn child_type(&self) -> Option<RowType> {
        self.0.child_type()
    }

    fn describe(&self, manifest: &mut Manifest) {
        self.0.describe(manifest);
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        let run = self.0.enter(cx);
        let obj = self.0.sees(run, row.get());
        run.called(self.0.field, obj, self.0.stored);
        if !self.0.stored && run.blunder == Some(Blunder::Batcher) && run.makes(Blunder::Batcher) {
            cx.batcher(|| Queue::<0>::new(cx));
        }
        let given = given(run, cx);
        if given.way.form(obj) & 1 == 0 && *given.outcome(obj) == Outcome::Mistake(Mistake::Nothing) {
            hit(Point::Unused);
            given.hands(run, obj, |_| false);
            return Ok(());
        }
        given.give(run, obj, None, out)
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

    fn describe(&self, manifest: &mut Manifest) {
        self.0.describe(manifest);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let spec = &self.0;
        let run = spec.enter(cx);
        let ids = spec.check_frame(run, frame);
        run.started(spec.position, spec.field, &ids);
        for row in 0..frame.len() {
            let obj = spec.sees(run, frame.row(row).get());
            run.called(spec.field, obj, true);
            if !check_needs(spec, run, frame, row) {
                // The engine has failed the row, at every field of the effect.
                hit(Point::FailedForNeed);
                let own = given(run, frame.cx());
                run.reported(own.field, obj);
                own.hands(run, obj, |_| false);
                for index in 0..spec.provides {
                    let other = frame.provided(index);
                    if lacks_arguments(run, &other) {
                        continue;
                    }
                    let other = given(run, other.cx());
                    run.reported(other.field, obj);
                    other.hands(run, obj, |_| false);
                }
            }
        }
        let first = ids[0];
        // Those that report row by row charge row by row, and batchers charge for what they release.
        let at_once = matches!(spec.way.mode, Mode::Once | Mode::Each | Mode::PerRow | Mode::Chain);
        let own = spec.own * frame.len() as u64;
        if at_once && !run.charge(&mut frame.scope(), own, Point::PointsKernel) {
            (0..frame.len()).for_each(|row| run.excuses(spec.field, spec.sees(run, frame.row(row).get())));
            return;
        }
        match spec.way.mode {
            Mode::Pure | Mode::TypedEach | Mode::TypedBatch | Mode::TypedLoad | Mode::TypedGet => unreachable!("another kernel resolves the field"),
            Mode::Sync => {
                for at in 0..frame.len() {
                    if !run.charge(&mut frame.scope(), spec.own, Point::PointsKernel) {
                        let left = (at..frame.len()).map(|at| spec.nth(at, frame.len()));
                        left.for_each(|row| run.excuses(spec.field, spec.sees(run, frame.row(row).get())));
                        return;
                    }
                    answer(run, frame, spec.nth(at, frame.len()));
                }
            }
            Mode::Once => {
                hit(Point::FrameOnce);
                frame.once(run.wait(spec.way.wait(first)), move |frame, _token| answer_all(run, frame));
            }
            Mode::Each => {
                hit(Point::FrameEach);
                let task = run.task();
                frame.each(
                    move |row| {
                        run.goes_on("a future was made for a row");
                        run.wait_with(task, spec.way.wait(spec.sees(run, row.get()).node.id))
                    },
                    move |frame, row, _token| answer(run, frame, row),
                );
            }
            Mode::PerRow => {
                hit(Point::FrameTarget);
                let target = frame.target();
                for at in 0..frame.len() {
                    let row = spec.nth(at, frame.len());
                    let obj = spec.sees(run, frame.row(row).get());
                    hit(Point::FrameScope);
                    hit(Point::ScopeOnce);
                    if run.with_meter(|meter, _| meter.is_over()) {
                        hit(Point::OnceDropped);
                    }
                    frame.scope().once(run.wait(spec.way.wait(obj.node.id)), move |scope, _token| {
                        hit(Point::ScopeFrame);
                        answer(run, &mut scope.frame(target), row);
                    });
                }
            }
            Mode::Task => {
                hit(Point::ScopeKeepWithId);
                let (kept, _) = frame.scope().keep_with_id(Marker(spec.position, spec.field, run.token()));
                let task = Box::new(ByHand { spec, run, target: frame.target(), rows: frame.len(), at: 0, unpolled: Some(run.awaits()), waiting: None, waker: None, kept });
                hit(Point::ScopeSpawn);
                frame.scope().spawn(task);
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
                let task = run.task();
                frame.each(
                    move |row| {
                        run.goes_on("a future was made for a row");
                        run.wait_with(task, spec.way.wait(spec.sees(run, row.get()).node.id))
                    },
                    move |frame, row, _token| {
                        hit(Point::FrameTarget);
                        ask(run, cx, spec, frame.target(), row);
                    },
                );
            }
        }
    }
}

// ---- Rules --------------------------------------------------------------------------------

/// What a rule stands before.
enum Before {
    /// A field. The number of the rule is among those that ask about the same.
    Field(Known),
    Position(usize),
}

/// A rule of the plan.
struct Asks {
    rule: Rule,
    number: usize,
    before: Before,
}

impl Asks {
    fn kernel(rule: Rule, number: usize, before: Before) -> RuleKernel {
        let asks = Asks { rule, number, before };
        match rule.about {
            About::Request => RuleKernel::request(asks),
            About::Object => RuleKernel::object(asks),
        }
    }

    /// Answers, for `row` if the rule asks about an object.
    fn answer(&self, row: Option<Row<'_>>, context: &Context) -> Result<(), Failure> {
        let run = &*context.get::<Shared>().expect("it was checked before the request ran").0;
        let Viewer(viewer) = context.get().expect("it was checked before the request ran");
        if *viewer != run.model().viewer {
            run.fault(Class::Told, format!("rule {} was asked for viewer {viewer}, and the request is of {}", self.rule.number, run.model().viewer));
        }
        let position = match &self.before {
            Before::Field(spec) => spec.position,
            Before::Position(position) => *position,
        };
        let obj = row.map(|row| run.model().at(row.get(), position));
        let failing = run.model().asked(&self.rule, obj.map_or(0, |obj| obj.node.id));
        let stopped = run.was_stopped();
        match (&self.before, obj) {
            (Before::Position(position), obj) => run.asks_at(*position, self.number, obj, failing.is_some()),
            (Before::Field(spec), None) => run.asks_before(spec.position, spec.field, self.number, spec.stored, failing.is_some()),
            (Before::Field(spec), Some(obj)) => run.asks_of(spec.position, spec.field, self.number, obj, spec.stored, failing.is_some()),
        }
        if !stopped && run.was_stopped() {
            hit(Point::RuleStop);
        }
        let Some(failing) = failing else { return Ok(()) };
        if let Before::Field(spec) = &self.before {
            spec.count_denied(run, self.rule.about);
        }
        // Whatever it says of its kind is not heard.
        Err(run.failure(&failing.given(), Point::KeptRule))
    }
}

fn describe_rule(manifest: &mut Manifest) {
    manifest.context::<Shared>();
    manifest.context::<Viewer>();
}

impl RequestRule for Asks {
    fn describe(&self, manifest: &mut Manifest) {
        describe_rule(manifest);
    }

    fn ask(&self, context: &Context) -> Result<(), Failure> {
        self.answer(None, context)
    }
}

impl ObjectRule for Asks {
    fn row_type(&self) -> RowType {
        RowType::of::<Obj>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        describe_rule(manifest);
    }

    fn ask(&self, row: Row<'_>, context: &Context) -> Result<(), Failure> {
        self.answer(Some(row), context)
    }
}

/// A rule in whose place another one was given.
struct Replaced;

impl RequestRule for Replaced {
    fn ask(&self, context: &Context) -> Result<(), Failure> {
        if let Some(Shared(run)) = context.get() {
            run.fault(Class::Rules, "a rule was asked that had been replaced".to_owned());
        }
        Err("this rule was replaced".into())
    }
}

/// Gives `field` its rules: all at once, or in two parts.
fn give_rules<'b>(field: FieldRef<'b>, spec: &Known, planned: &Field) -> FieldRef<'b> {
    if planned.rules.is_empty() {
        return field;
    }
    hit(Point::RefRules);
    let number = |at: usize| planned.rules[..at].iter().filter(|rule| rule.about == planned.rules[at].about).count();
    let mut rules: Vec<RuleKernel> = planned.rules.iter().enumerate().map(|(at, rule)| Asks::kernel(*rule, number(at), Before::Field(spec.clone()))).collect();
    let more = rules.split_off(if spec.way.form & 0x40 == 0 { rules.len() } else { rules.len() / 2 });
    let field = field.rules(rules);
    if more.is_empty() {
        return field;
    }
    hit(Point::RefRulesAgain);
    field.rules(more)
}

impl Spec {
    /// Notes for what field a rule about the request or about its object says no.
    fn count_denied(&self, run: &Run, about: About) {
        let field = &run.model().positions[self.position].fields[self.field];
        let (is_pure, is_provided) = (self.way.mode == Mode::Pure, field.links.provided_by.is_some());
        let points: &[(bool, Point)] = match about {
            About::Request => &[
                (is_pure && !is_provided && !self.stored, Point::RuleBeforePure),
                (is_pure && !is_provided && self.stored, Point::RuleBeforeStored),
                (!is_pure && !is_provided, Point::RuleBeforeEffect),
                (is_provided, Point::RuleBeforeProvided),
                (self.way.typed, Point::RuleBeforeTyped),
                (run.model().argument(self.position, self.field).is_some_and(|argument| reference::no_arguments(field.refuses, argument).is_some()), Point::RuleBeforeRecipe),
            ],
            About::Object => &[
                (is_pure && !self.stored, Point::RuleOfPure),
                (is_pure && self.stored, Point::RuleOfStored),
                (!is_pure, Point::RuleOfEffect),
                (field.links.provides, Point::RuleOfProvides),
                (self.way.typed, Point::RuleOfTyped),
                (!field.links.needs.is_empty(), Point::RuleOfNeeds),
                (field.links.needed, Point::RuleOfNeeded),
                (!is_pure && field.cost > 0, Point::RuleOfCost),
            ],
        };
        points.iter().filter(|(holds, _)| *holds).for_each(|(_, point)| hit(*point));
    }
}

// ---- A batcher ---------------------------------------------------------------------------

/// Rows that wait to be answered together. A scope has one for each `N`.
struct Queue<const N: usize> {
    asked: Mutex<Vec<Asked>>,
    run: Arc<Run>,
}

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
        cx.batcher(|| Queue::<N>::new(cx)).lock().push(asked);
    }
    let asked = Asked { target, row, at: run.queued() };
    if spec.queue_number() == 1 { push::<1>(cx, asked) } else { push::<0>(cx, asked) }
}

impl Spec {
    /// Which of the two queues the field's rows are handed to.
    fn queue_number(&self) -> usize {
        usize::from(self.way.form >> 6 == 3)
    }

    /// What an observer is told that queue is called: its type, or the name that it gives itself.
    fn queue(&self) -> &'static str {
        if self.queue_number() == 1 { OTHER_QUEUE } else { type_name::<Queue<0>>() }
    }
}

const OTHER_QUEUE: &str = "the other queue";

impl<const N: usize> Queue<N> {
    fn new(cx: FieldCx<'_>) -> Self {
        Queue { asked: Mutex::default(), run: cx.context::<Shared>().0.clone() }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Asked>> {
        self.asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl<const N: usize> Batcher for Queue<N> {
    fn waiting(&self) -> usize {
        hit(Point::BatcherWaiting);
        self.run.asks_batcher(false);
        self.lock().len()
    }

    fn name(&self) -> &str {
        hit(Point::BatcherName);
        self.run.asks_batcher(true);
        if N == 1 { OTHER_QUEUE } else { type_name::<Self>() }
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        hit(Point::BatcherRelease);
        let run: &'s Run = &scope.context::<Shared>().0;
        let asked = std::mem::take(&mut *self.lock());
        let (Some(first), Some(last)) = (asked.first(), asked.last()) else {
            run.idle();
            return false;
        };
        hit(Point::Release);
        run.starts_batch(if N == 1 { OTHER_QUEUE } else { type_name::<Self>() }, asked.len());
        run.starts_waiting("a batcher was released", last.at);
        run.starts_work(|| "a batcher was released".to_owned());
        run.unqueued(asked.len());
        run.released(last.at);
        hit(Point::ScopeBatcher);
        if !std::ptr::eq(self, scope.batcher::<Self>(|| unreachable!("the batcher is there"))) {
            run.fault(Class::Told, "a scope has two batchers of one type".to_owned());
        }
        let spec = given(run, scope.frame(first.target).cx());
        let same = |asked: &Asked| {
            let other = given(run, scope.frame(asked.target).cx());
            (other.position, other.field) == (spec.position, spec.field)
        };
        if !asked.iter().all(same) {
            hit(Point::ReleaseMany);
        }
        let own = asked.iter().map(|asked| given(run, scope.frame(asked.target).cx()).own).sum();
        let returns = spec.way.form & 2 != 0;
        if !run.charge(scope, own, if returns { Point::PointsBatcherTrue } else { Point::PointsBatcher }) {
            // Nothing was started, and the rows wait as before. Saying that something was must not matter.
            run.queued_again(asked.len());
            *self.lock() = asked;
            return returns;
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

    fn refuse<'s>(&self, scope: &mut Scope<'_, 's>) {
        hit(Point::BatcherRefuse);
        let run: &'s Run = &scope.context::<Shared>().0;
        let mut asked = std::mem::take(&mut *self.lock());
        let (rows, last) = (asked.len(), asked.last().map_or(0, |asked| asked.at));
        let refusal = run.refusal(N);
        hit(match refusal {
            Refusal::Leaves => Point::RefusedLeaves,
            Refusal::Answers => Point::RefusedAnswers,
            Refusal::Fails => Point::RefusedFails,
            Refusal::Holds => Point::RefusedHolds,
            Refusal::HoldsSome => Point::RefusedHoldsSome,
        });
        let held = match refusal {
            Refusal::Leaves | Refusal::Answers | Refusal::Fails => 0,
            Refusal::Holds => rows,
            // One that holds a single row lets go of none.
            Refusal::HoldsSome => (rows - rows / 2).max(rows.min(1)),
        };
        *self.lock() = asked.drain(..held).collect();
        run.refuses(rows, last, held);
        for Asked { target, row, .. } in asked {
            let mut frame = scope.frame(target);
            if refusal == Refusal::Answers {
                answer_row(run, &mut frame, row);
                continue;
            }
            let spec = given(run, frame.cx());
            let obj = spec.sees(run, frame.row(row).get());
            if refusal != Refusal::Fails || !check_needs(spec, run, &frame, row) {
                run.excuses(spec.field, obj);
                continue;
            }
            let fail = |frame: &mut Frame<'_, 's>| {
                let own = given(run, frame.cx());
                if own.runs {
                    run.fails_unstarted(own.field, obj, NOT_ANSWERED);
                }
                let _ = frame.at(row).fail(Failure::from(NOT_ANSWERED).of_kind(ErrorKind::Cut));
            };
            fail(&mut frame);
            for index in 0..spec.provides {
                let mut other = frame.provided(index);
                if !lacks_arguments(run, &other) {
                    fail(&mut other);
                }
            }
        }
    }
}

/// What a batcher fails its rows with when they will not be started.
pub const NOT_ANSWERED: &str = "nobody was asked for this any more";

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
    /// Until the first poll.
    unpolled: Option<Awaiting<'s>>,
    waiting: Option<Pin<Box<Waiting<'s>>>>,
    /// The waker of the first poll.
    waker: Option<Waker>,
    kept: KeptId,
}

impl<'s> Task<'s> for ByHand<'s> {
    fn poll(&mut self, cx: &mut TaskContext<'_>, scope: &mut Scope<'_, 's>) -> Poll<()> {
        let (spec, run) = (self.spec, self.run);
        run.goes_on("a task was polled");
        run.is_in_effect(spec.position, spec.field);
        if let Some(unpolled) = self.unpolled.take() {
            unpolled.is_there();
        }
        // `will_wake` may say no to clones of one waker.
        if self.waker.get_or_insert_with(|| cx.waker().clone()).data() != cx.waker().data() {
            run.fault(Class::Told, format!("the task of {} was polled with another waker than before", spec.name()));
        }
        while self.at < self.rows {
            let row = spec.nth(self.at, self.rows);
            hit(Point::ScopeFrame);
            let obj = spec.sees(run, scope.frame(self.target).row(row).get());
            let waiting = self.waiting.get_or_insert_with(|| Box::pin(run.wait_in_task(spec.way.wait(obj.node.id))));
            if waiting.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.waiting = None;
            if !run.charge(scope, spec.own, Point::PointsTask) {
                let frame = scope.frame(self.target);
                let left = (self.at..self.rows).map(|at| spec.nth(at, self.rows));
                left.for_each(|row| run.excuses(spec.field, spec.sees(run, frame.row(row).get())));
                return Poll::Ready(());
            }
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
        write!(f, "positions {order}, kernels {kernels}, steps {:02x?}, items {:04x?}", self.steps, self.items.0)?;
        if self.meddles {
            f.write_str(", events in idle batchers")?;
        }
        if self.patient {
            f.write_str(", patient")?;
        }
        if self.refusals != [0; 8] {
            write!(f, ", without points {:02x?}", self.refusals)?;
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
