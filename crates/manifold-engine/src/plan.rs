//! Plans: what to do for one operation, as plain data.
//!
//! A plan is a set of *positions*. A position is a place in the response where objects of
//! one object type appear under one merged selection; it has the fields selected there, in
//! the order they are emitted. A field names its kernel by number and holds none, so a plan
//! can be printed, compared and cached.
//!
//! A plan is built with [`PlanBuilder`] and is immutable afterwards. Finishing it decides
//! what is *stored*: the result of an effect always, and the children of a pure field of
//! objects when something below them is stored. Everything else is computed by the writer.

use std::any::Any;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::json::write_json_str;
use crate::kernel::{KernelId, KernelSet, Manifest, Requirement};
use crate::row::{Row, RowType};
use crate::rule::{Asking, ObjectRule, RequestRule, RuleKernel, ask_all};
use crate::scope::Context;
use crate::sink::{Cur, Failure, Seg, Step};
use crate::ty::{Enumeration, Ty};

/// A position of a plan. It belongs to the plan it was made for; using it with another
/// panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Pos {
    index: u32,
    /// Tells this plan's positions from another's.
    plan: u32,
}

impl Pos {
    /// The position's number in its plan, from 0.
    #[inline]
    pub fn index(self) -> usize {
        self.index as usize
    }
}

/// An object type of the schema, by number. A kernel that yields objects at an abstract
/// field names the object type of each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ObjectId(pub u32);

/// A field of a position. Like the position, it belongs to its plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldId {
    pub(crate) pos: Pos,
    pub(crate) index: u16,
}

impl FieldId {
    pub fn pos(self) -> Pos {
        self.pos
    }
}

/// When something applies: always, never, or under any of a set of conditions.
///
/// A condition is one bit, and stands for the whole condition of one occurrence of a field:
/// its own `@skip`/`@include` and those of everything enclosing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct When(pub(crate) u64);

impl Default for When {
    fn default() -> Self {
        When::NEVER
    }
}

impl When {
    pub const NEVER: When = When(0);
    pub const ALWAYS: When = When(Self::ALWAYS_BIT);
    pub(crate) const ALWAYS_BIT: u64 = 1 << 63;

    /// Under condition number `bit` (0 to 62).
    pub const fn bit(bit: u32) -> When {
        assert!(bit < 63, "a plan has room for 63 conditions");
        When(1 << bit)
    }

    pub const fn or(self, other: When) -> When {
        When(self.0 | other.0)
    }

    /// Whether this applies for a request whose true conditions are `bits`.
    #[inline]
    pub(crate) fn on(self, bits: u64) -> bool {
        self.0 & bits != 0
    }
}

impl fmt::Display for When {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 & Self::ALWAYS_BIT != 0 {
            return f.write_str("always");
        }
        if self.0 == 0 {
            return f.write_str("never");
        }
        let mut first = true;
        for bit in (0..63).filter(|bit| self.0 >> bit & 1 == 1) {
            write!(f, "{}c{bit}", if first { "" } else { "|" })?;
            first = false;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldKind {
    Pure(u32),
    Effect(u32),
    /// Filled by the effect of another field of the position, in the same call.
    Provided,
}

/// Where a field was written in the text that its plan was made from: a line and a column,
/// as whoever made the plan counts them. The engine does not read it. It keeps it for the
/// field ([`PlanBuilder::place`]) and gives it to every error at the field
/// ([`Error::place`](crate::Error)), for the layer that writes the response.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub line: u32,
    pub column: u32,
}

/// One merged field of a position.
pub struct Field {
    pub(crate) name: Box<str>,
    /// What an observer is told that the field is called, if that is not its key.
    called: Option<Box<str>>,
    pub(crate) ty: Ty,
    pub(crate) kind: FieldKind,
    /// Where the field's objects go: one position, or one per object type for a field of an
    /// abstract type.
    pub(crate) children: Vec<Pos>,
    pub(crate) args: Option<Box<dyn Any + Send + Sync>>,
    /// For a field whose arguments depend on the request: how they are made, and the number
    /// of the cell a scope keeps them in.
    pub(crate) recipe: Option<(Box<dyn Makes>, u32)>,
    /// The rules that stand before the field and ask about the request. Once the plan is built they
    /// are a part of the recipe, and none are here.
    asks: Vec<Arc<dyn RequestRule>>,
    /// Whether there were any, for who prints the plan.
    asks_once: bool,
    /// Those that ask about the object that the field is of.
    pub(crate) asks_of: Vec<Arc<dyn ObjectRule>>,
    /// What the kernel made of the selection below this field when the plan was built.
    pub(crate) artifact: Option<Box<dyn Any + Send + Sync>>,
    /// The type of arguments the kernel reads, checked against `args` when the plan is
    /// finished.
    wants_args: Option<Requirement>,
    /// The type of `args`.
    given_args: Option<Requirement>,
    /// The type of artifact the kernel reads, and the type of `artifact`, checked likewise.
    wants_artifact: Option<Requirement>,
    given_artifact: Option<Requirement>,
    /// For a field of objects: the Rust type the kernel says they have.
    child_type: Option<RowType>,
    /// Stored fields of the same position that this effect reads. It starts on a frame once
    /// their columns are complete, and they are computed even if the client did not select
    /// them.
    pub(crate) needs: Vec<u16>,
    pub(crate) need_cols: Vec<usize>,
    /// Other fields of the position that this effect fills.
    pub(crate) provides: Vec<u16>,
    /// What an effect costs: points charged for each parent of a frame it starts on.
    pub(crate) cost: u32,
    /// When the resolve phase works on the field: an effect when it or a field it provides
    /// is wanted, a stored pure field when it is.
    pub(crate) start: When,
    /// When the field is computed at all: the conditions of its occurrences, and of the
    /// effects that need it.
    pub(crate) run: When,
    /// Whether the field's results are stored, so that the writer reads them and does not
    /// compute the field.
    pub(crate) stored: bool,
    /// Whether the writer has nothing to do for the field but to call its kernel: it is pure, it is
    /// not stored, and no rule asks about its object first.
    pub(crate) plain: bool,
    /// The column that holds the field's results, if it is stored.
    pub(crate) col: usize,
    pub(crate) seg: Seg,
}

impl Field {
    /// What an observer is told that the field is called.
    pub(crate) fn called(&self) -> &str {
        self.called.as_deref().unwrap_or(&self.name)
    }
}

/// One entry of a position's emission list: an occurrence of a field in the response.
pub(crate) struct Entry {
    /// The response key, pre-encoded as `,"key":`. The writer turns the first comma of an
    /// object into its opening brace.
    pub(crate) key: Box<[u8]>,
    /// The field's declared type and path step, as the sink wants them.
    pub(crate) cur: Cur,
    pub(crate) field: u16,
    /// This occurrence's own condition.
    when: When,
    /// The conditions of earlier occurrences of the same field. If one of them holds, the
    /// field was already emitted there.
    earlier: u64,
}

impl Entry {
    /// "This occurrence is included and no earlier one was."
    #[inline]
    pub(crate) fn included(&self, bits: u64) -> bool {
        self.when.on(bits) && self.earlier & bits == 0
    }
}

pub(crate) struct Position {
    pub(crate) object: ObjectId,
    /// The type of the position's rows.
    pub(crate) rows: RowType,
    /// What has to say yes before an object is here, if anything does.
    pub(crate) rules: Option<Arc<[RuleKernel]>>,
    pub(crate) fields: Vec<Field>,
    /// While the plan is built: every occurrence of a field, in selection order, with its
    /// condition.
    occurrences: Vec<(u16, When)>,
    /// Once the plan is built: the emission list.
    pub(crate) entries: Vec<Entry>,
    /// Fields the resolve phase runs on every frame: effects, and stored pure fields.
    pub(crate) work: Vec<u16>,
    /// The number of columns: stored fields.
    pub(crate) width: usize,
    /// Whether any entry is conditional. If none is, the writer does not test them.
    pub(crate) guarded: bool,
    /// Whether anything at or below this position is stored.
    pub(crate) stored: bool,
}

impl Position {
    /// Checks that a kernel that reads or yields `ty` belongs to this position. `does` is
    /// "reads" or "yields".
    #[track_caller]
    fn bind(&self, ty: RowType, does: &str) {
        assert!(self.rows == ty, "the position holds rows of type `{}`, the kernel {does} `{}`", self.rows.name(), ty.name());
    }

    /// Checks that rows of type `ty` may arrive at this position.
    #[inline]
    #[track_caller]
    pub(crate) fn admit(&self, ty: RowType) {
        if self.rows != ty {
            wrong_rows(self.rows, ty);
        }
    }

    /// Why `row` may not be here, if a rule of the position says no. This is asked wherever an
    /// object comes to a position, in whichever way it does, before it is a row of the store or
    /// any of it is written.
    #[inline]
    pub(crate) fn refuses(&self, row: Row<'_>, context: &Context) -> Option<Failure> {
        match &self.rules {
            None => None,
            Some(rules) => self.asked(rules, row, context),
        }
    }

    #[inline(never)]
    fn asked(&self, rules: &[RuleKernel], row: Row<'_>, context: &Context) -> Option<Failure> {
        // A row of another type is a mistake of its kernel, and is told as one.
        self.admit_row(row);
        ask_all(rules, row, context).err()
    }

    /// Panics if `row` is not of the type this position holds.
    #[inline]
    #[track_caller]
    pub(crate) fn admit_row(&self, row: Row<'_>) {
        if !row.is_of(&self.rows) {
            wrong_rows(self.rows, row.row_type());
        }
    }
}

#[cold]
#[track_caller]
fn wrong_rows(holds: RowType, found: RowType) -> ! {
    panic!("rows do not match the position's type: the position holds `{}`, the rows are `{}`", holds.name(), found.name())
}

impl Plan {
    /// How deep a response may nest: every object is a level, and so is every list. A field
    /// of lists of lists of objects, on an object at the root, makes four. The writer goes
    /// down its own stack by a level for each, so a plan has to say where that ends, and
    /// one that nests deeper is refused when it is built. JSON that a kernel hands over as
    /// text is held to the same number from where it starts ([`json::MAX_DEPTH`]).
    ///
    /// [`json::MAX_DEPTH`]: crate::json::MAX_DEPTH
    pub const MAX_DEPTH: usize = 128;

    /// How many enums one plan can declare ([`PlanBuilder::enumeration`]).
    pub const MAX_ENUMERATIONS: usize = Ty::ENUMERATIONS;
}

/// What to do for one operation. Immutable, and shared by every request that runs it.
pub struct Plan {
    pub(crate) positions: Vec<Position>,
    pub(crate) keys: Vec<Box<str>>,
    /// Tells this plan from another.
    id: u32,
    /// The kernel set the plan was built against.
    kernels: u32,
    /// The context values that kernels, recipes and rules need, each with what needs it first.
    requirements: Vec<(Requirement, Box<str>)>,
    /// How many fields have a recipe for their arguments.
    cells: u32,
    /// The enums that fields are declared as, if there are any: a type says which of them
    /// it is of by its place here.
    pub(crate) enumerations: Option<Arc<[Arc<Enumeration>]>>,
    /// Where each field was written, for the fields that were said to be written anywhere:
    /// by the number of a field's key, and then in the order of its occurrences, each with
    /// the condition it is under.
    places: Vec<(u32, When, Place)>,
    /// What an observer is told that the plan is called.
    name: Box<str>,
}

/// What a plan holds for a field whose arguments depend on the request: plain data, such as
/// which variable each argument comes from, and how the arguments are made from it.
///
/// A plan is shared by every request that runs it, so it cannot hold the arguments
/// themselves. It holds the recipe. The arguments are made from it once per scope, the first
/// time the field is resolved there (for a field that an effect provides: when that effect
/// starts, if the request wants the field), and stand until the scope ends, so a resolver
/// may return a borrow of them. What a recipe reads of a request, its variables above all, it
/// reads from the context.
///
/// Arguments cannot always be made: a variable is null where the argument has no null, or
/// what was given is not what the field can read. The recipe then says why, and the field
/// fails with that for every object of the scope: its kernel is not called, and an effect
/// is not charged for. An effect answers the fields it provides in the same call, so it
/// fails whole, at its own field and at each of those, if its own arguments cannot be
/// made, or those of any field it provides that the request wants.
pub trait Recipe: Any + Send + Sync {
    /// The arguments, as the field's kernel reads them.
    type Args: Any + Send + Sync;

    /// Records what the recipe reads from a request, so that it is checked before anything
    /// runs.
    fn describe(&self, manifest: &mut Manifest) {
        let _ = manifest;
    }

    /// Makes the arguments for one request, or says why they cannot be made for it.
    fn make(&self, context: &Context) -> Result<Self::Args, Failure>;
}

/// A recipe with the type of its arguments erased.
pub(crate) trait Makes: Send + Sync {
    fn describe(&self, manifest: &mut Manifest);
    fn make(&self, context: &Context) -> Result<Box<dyn Any + Send + Sync>, Failure>;
}

impl<R: Recipe> Makes for R {
    fn describe(&self, manifest: &mut Manifest) {
        Recipe::describe(self, manifest);
    }

    fn make(&self, context: &Context) -> Result<Box<dyn Any + Send + Sync>, Failure> {
        Ok(Box::new(Recipe::make(self, context)?))
    }
}

/// Why a field has no position for an object it was handed.
#[derive(Clone, Copy)]
pub(crate) enum NoChild {
    /// The object says it is of a type the field was not planned for.
    Unplanned(ObjectId),
    /// The field has a position per object type, and the object names none.
    Unnamed,
    /// The field has no position at all: it was planned for no object.
    Nowhere,
    /// The object is a row already, of a position that is none of the field's.
    Elsewhere,
}

impl NoChild {
    /// The error this is, at `field`.
    #[cold]
    pub(crate) fn at(self, field: &Field) -> String {
        match self {
            NoChild::Unplanned(object) => format!("an object of type {} is not a possible type of field `{}`", object.0, field.name),
            NoChild::Unnamed => format!("the resolver did not say which type of object it returned for field `{}`", field.name),
            NoChild::Nowhere => format!("an object was returned for field `{}`, which was planned for none: it has no position for one", field.name),
            NoChild::Elsewhere => format!("a row was returned for field `{}` that was filed for another field: it is at a position that this field has not", field.name),
        }
    }
}

impl Plan {
    #[inline]
    pub(crate) fn pos(&self, pos: Pos) -> &Position {
        &self.positions[pos.index()]
    }

    /// The position an object of `field` goes to: the one for the object type it names, or
    /// the field's only one if it names none. Where the field has several and the object
    /// names none, its Rust type says it, if `rows` gives that and exactly one of the
    /// positions has rows of that type. An object that names a type the field was not
    /// planned for, or one that cannot be told, is a mistake of the resolver, and the error
    /// says so. So is an object at a field that was given no position at all, which is a
    /// field of an abstract type that has no object types, or one whose kernel did not say
    /// that it yields objects. (A kernel that says so is given a position, or the plan is
    /// not built.)
    #[inline]
    pub(crate) fn child_for(&self, field: &Field, object: Option<ObjectId>, rows: impl FnOnce() -> Option<RowType>) -> Result<Pos, NoChild> {
        match (object, &field.children[..]) {
            (None, [child]) => Ok(*child),
            (Some(object), children) => children.iter().copied().find(|child| self.pos(*child).object == object).ok_or(NoChild::Unplanned(object)),
            (None, []) => Err(NoChild::Nowhere),
            (None, children) => self.child_by_rows(children, rows()).ok_or(NoChild::Unnamed),
        }
    }

    /// Whether `field` holds a row that was filed at `pos`. A row stays at the position it
    /// was filed at, with the fields that were selected there: it is an object of the fields
    /// that have that position, and of no other. To hand it to another is a mistake of the
    /// kernel, and the error says so.
    #[inline]
    pub(crate) fn holds(&self, field: &Field, pos: Pos) -> Result<(), NoChild> {
        // Both are positions of this plan: the field's because a plan is built so, the
        // row's because it arrived at a position that a field of this plan gave it. So
        // their numbers say whether they are the same, and this is asked for every object
        // that a load finds.
        match &field.children[..] {
            [child] if child.index == pos.index => Ok(()),
            children if children.iter().any(|child| child.index == pos.index) => Ok(()),
            [] => Err(NoChild::Nowhere),
            _ => Err(NoChild::Elsewhere),
        }
    }

    /// The one position of `children` whose rows are of the type `rows`, if there is one
    /// such and no other.
    #[cold]
    fn child_by_rows(&self, children: &[Pos], rows: Option<RowType>) -> Option<Pos> {
        let rows = rows?;
        let mut fitting = children.iter().copied().filter(|child| self.pos(*child).rows == rows);
        fitting.next().filter(|_| fitting.next().is_none())
    }

    /// How many fields have a recipe for their arguments.
    pub(crate) fn cells(&self) -> usize {
        self.cells as usize
    }

    /// Checks that `pos` is a position of this plan.
    #[track_caller]
    pub(crate) fn own(&self, pos: Pos) {
        assert!(pos.plan == self.id, "this position belongs to another plan");
    }

    /// Checks that `field` is a field of this plan.
    #[track_caller]
    fn own_field(&self, field: FieldId) {
        assert!(field.pos.plan == self.id, "this field belongs to another plan");
    }

    /// Where the field whose key has number `key` was written, if its plan was told: the
    /// first of its occurrences that a request includes whose true conditions are `bits`.
    pub(crate) fn place_of(&self, key: u32, bits: u64) -> Option<Place> {
        let first = self.places.partition_point(|(of, ..)| *of < key);
        self.places[first..].iter().take_while(|(of, ..)| *of == key).find(|(_, when, _)| when.on(bits)).map(|(.., place)| *place)
    }

    /// What the plan is called ([`PlanBuilder::name`]): nothing, if it was not said.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Notes the context values that `manifest` asks for, and that `by` needs them.
    fn require(&mut self, manifest: Manifest, by: impl Fn() -> String) {
        for requirement in manifest.context {
            if !self.requirements.iter().any(|(known, _)| known.id == requirement.id) {
                self.requirements.push((requirement, by().into()));
            }
        }
    }

    /// The number of positions.
    pub fn positions(&self) -> usize {
        self.positions.len()
    }

    /// Checks that `kernels` is the table this plan was built against, and that a request
    /// brings every context value the plan's kernels need. Once per request, before anything
    /// runs.
    #[track_caller]
    pub(crate) fn check(&self, kernels: &KernelSet, context: &Context) {
        assert!(self.kernels == 0 || self.kernels == kernels.id(), "the plan was built against another kernel set");
        if let Some(lacking) = self.lacking(context) {
            panic!("{lacking}");
        }
    }

    /// What `context` lacks of the values this plan's kernels need: the message that
    /// executing with it would panic with, or `None` if it has them all. For a caller that
    /// wants to know before the first execution, as one that serves a subscription does.
    pub fn lacking(&self, context: &Context) -> Option<String> {
        let (lacking, by) = self.requirements.iter().find(|(requirement, _)| !context.has(requirement.id))?;
        Some(format!("the request has no {} `{}`, which {by} needs", lacking.what, (lacking.name)()))
    }
}

fn encode_key(key: &str) -> Box<[u8]> {
    let mut out = Vec::with_capacity(key.len() + 4);
    out.push(b',');
    write_json_str(&mut out, key);
    out.push(b':');
    out.into_boxed_slice()
}

/// Builds a [`Plan`]. Fields are emitted in the order they are added.
///
/// A mistake in how a plan is put together is a mistake of the planner, not of a request,
/// and panics where it is made.
pub struct PlanBuilder {
    plan: Plan,
    enumerations: Vec<Arc<Enumeration>>,
}

impl Default for PlanBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PlanBuilder {
    pub fn new() -> Self {
        static PLANS: AtomicU32 = AtomicU32::new(1);
        let plan = Plan {
            positions: Vec::new(),
            keys: Vec::new(),
            id: PLANS.fetch_add(1, Relaxed),
            kernels: 0,
            requirements: Vec::new(),
            cells: 0,
            enumerations: None,
            places: Vec::new(),
            name: Box::default(),
        };
        PlanBuilder { plan, enumerations: Vec::new() }
    }

    /// Says what the plan is called: what an observer is told of a request that runs it
    /// ([`WorkKind::Operation`](crate::WorkKind::Operation)).
    pub fn name(&mut self, name: impl Into<Box<str>>) {
        self.plan.name = name.into();
    }

    /// Declares an enum, and gives the type of a field that is one of its values: a leaf
    /// that a kernel writes as the name of a value, held to the names the enumeration has
    /// ([`Enumeration`]). The type is nullable, and takes `non_null` and `list` like any
    /// other.
    ///
    /// The type is this plan's. It says which of the plan's enumerations it is of and not
    /// what that one is, so in another plan it is another enum, or none. Each call declares
    /// one more: a planner keeps the type it was given for an enum. The enumeration itself
    /// is shared and not copied, so one that is kept in an `Arc` serves every plan.
    ///
    /// ```
    /// use manifold_engine::{Enumeration, PlanBuilder};
    ///
    /// let mut b = PlanBuilder::new();
    /// let color = b.enumeration(Enumeration::new("Color", ["RED", "GREEN"]));
    /// assert_eq!(color.non_null().list().to_string(), "[Enum!]");
    /// ```
    #[track_caller]
    pub fn enumeration(&mut self, enumeration: impl Into<Arc<Enumeration>>) -> Ty {
        assert!(self.enumerations.len() < Plan::MAX_ENUMERATIONS, "a plan declares at most {} enumerations", Plan::MAX_ENUMERATIONS);
        self.enumerations.push(enumeration.into());
        Ty::enumeration(self.enumerations.len() - 1)
    }

    /// A new position for objects of type `object`, whose rows are of Rust type `rows`.
    pub fn position(&mut self, object: ObjectId, rows: RowType) -> Pos {
        self.plan.positions.push(Position {
            object,
            rows,
            rules: None,
            fields: Vec::new(),
            occurrences: Vec::new(),
            entries: Vec::new(),
            work: Vec::new(),
            width: 0,
            guarded: false,
            stored: false,
        });
        Pos { index: u32::try_from(self.plan.positions.len() - 1).expect("too many positions"), plan: self.plan.id }
    }

    /// Says what has to say yes before an object is at `at`: each of `rules` is asked about every
    /// object that comes there, in their order, until one says no. An object that is told no is not
    /// there: what would have been the object is an error of kind
    /// [`ErrorKind::Denied`](crate::ErrorKind), and a null if the type has one. Nothing below it
    /// runs, and it takes nothing of the request's budget.
    ///
    /// However an object comes there, it is asked about: from a field, in a list, as one of the
    /// object types of an abstract field, shared by several rows, or as the object that the
    /// operation starts at, whose response then has no data.
    ///
    /// Panics if one of them asks about rows of another type than the position has. Given again,
    /// these are in the place of those before.
    #[track_caller]
    pub fn rules(&mut self, at: Pos, rules: impl Into<Arc<[RuleKernel]>>) {
        self.plan.own(at);
        let rules = rules.into();
        let rows = self.plan.positions[at.index()].rows;
        for rule in &*rules {
            if let Some(asked) = rule.row_type() {
                assert!(asked == rows, "the position holds rows of type `{}`, the rule asks about `{}`", rows.name(), asked.name());
            }
        }
        self.plan.positions[at.index()].rules = (!rules.is_empty()).then_some(rules);
    }

    /// Adds a field to position `at`, declared as `ty` and resolved by `kernel`.
    ///
    /// A field of objects is then given the position its objects go to, with
    /// [`FieldRef::child`].
    #[track_caller]
    pub fn field(&mut self, kernels: &KernelSet, at: Pos, key: &str, ty: Ty, kernel: KernelId) -> FieldRef<'_> {
        self.plan.own(at);
        assert!(kernel.table == kernels.id(), "the kernel belongs to another table");
        assert!(self.plan.kernels == 0 || self.plan.kernels == kernels.id(), "a plan refers to one kernel set");
        self.plan.kernels = kernels.id();
        let mut manifest = Manifest::default();
        let (kind, child_type) = if kernel.effect {
            let effect = kernels.effect_at(kernel.index);
            if let Some(parent) = effect.parent() {
                self.plan.positions[at.index()].bind(parent, "reads");
            }
            effect.describe(&mut manifest);
            (FieldKind::Effect(kernel.index), effect.child())
        } else {
            let pure = kernels.pure_at(kernel.index);
            self.plan.positions[at.index()].bind(pure.row_type(), "reads");
            pure.describe(&mut manifest);
            (FieldKind::Pure(kernel.index), pure.child_type())
        };
        let args = manifest.args;
        let artifact = manifest.artifact;
        self.plan.require(manifest, || format!("field `{key}`"));
        let id = self.add(at, key, ty, kind);
        let field = self.field_mut(id);
        field.wants_args = args;
        field.wants_artifact = artifact;
        field.child_type = child_type;
        FieldRef { builder: self, id }
    }

    /// Adds a field whose results are reported by the effect of `by`, in the same call.
    #[track_caller]
    pub fn provided(&mut self, at: Pos, key: &str, ty: Ty, by: FieldId) -> FieldRef<'_> {
        self.plan.own(at);
        self.plan.own_field(by);
        assert_eq!(at, by.pos, "an effect provides fields of its own position");
        let fields = &mut self.plan.positions[at.index()].fields;
        assert!(matches!(fields[usize::from(by.index)].kind, FieldKind::Effect(_)), "only an effect provides fields");
        let index = u16::try_from(fields.len()).expect("too many fields in one position");
        fields[usize::from(by.index)].provides.push(index);
        let id = self.add(at, key, ty, FieldKind::Provided);
        FieldRef { builder: self, id }
    }

    #[track_caller]
    fn add(&mut self, pos: Pos, key: &str, ty: Ty, kind: FieldKind) -> FieldId {
        assert!(ty.which().is_none_or(|which| which < self.enumerations.len()), "field `{key}` is declared as an enum that this plan does not have");
        let seg = Seg::key(u32::try_from(self.plan.keys.len()).expect("too many response keys"));
        self.plan.keys.push(key.into());
        let position = &mut self.plan.positions[pos.index()];
        let index = u16::try_from(position.fields.len()).expect("too many fields in one position");
        position.fields.push(Field {
            name: key.into(),
            called: None,
            ty,
            kind,
            children: Vec::new(),
            args: None,
            recipe: None,
            asks: Vec::new(),
            asks_once: false,
            asks_of: Vec::new(),
            artifact: None,
            wants_args: None,
            given_args: None,
            wants_artifact: None,
            given_artifact: None,
            child_type: None,
            needs: Vec::new(),
            need_cols: Vec::new(),
            provides: Vec::new(),
            cost: 0,
            start: When::NEVER,
            run: When::ALWAYS,
            stored: false,
            plain: false,
            col: 0,
            seg,
        });
        position.occurrences.push((index, When::ALWAYS));
        FieldId { pos, index }
    }

    fn field_mut(&mut self, id: FieldId) -> &mut Field {
        &mut self.plan.positions[id.pos.index()].fields[usize::from(id.index)]
    }

    /// Another occurrence of `field` in the selection, under another condition. The field
    /// still has one result and runs once; it is emitted where its first included occurrence
    /// stands.
    ///
    /// A [hidden](FieldRef::hidden) field has no occurrence of its own. Given one here, it is
    /// emitted there under `when`, and still runs for an effect that needs it when `when`
    /// does not hold.
    #[track_caller]
    pub fn also(&mut self, field: FieldId, when: When) {
        self.plan.own_field(field);
        let merged = self.field_mut(field);
        merged.run = merged.run.or(when);
        self.plan.positions[field.pos.index()].occurrences.push((field.index, when));
    }

    /// Says where an occurrence of `field` was written in the text that the plan is made
    /// from, and under which condition: once for each of its occurrences, in their order
    /// ([`also`](Self::also)). An error at the field then says so too
    /// ([`Error::place`](crate::Error)): at the field itself, at an item of its list, or
    /// inside a value that its kernel delivered whole. Of several places it is at the first
    /// that the request includes.
    #[track_caller]
    pub fn place(&mut self, field: FieldId, when: When, place: Place) {
        self.plan.own_field(field);
        let Step::Key(key) = self.field_mut(field).seg.get() else { unreachable!("a field's step is its key") };
        self.plan.places.push((key, when, place));
    }

    /// Declares that effect `effect` reads the stored result of `needed`, a field of the
    /// same position.
    #[track_caller]
    pub fn needs(&mut self, effect: FieldId, needed: FieldId) {
        self.plan.own_field(effect);
        self.plan.own_field(needed);
        assert_eq!(effect.pos, needed.pos, "an effect needs fields of its own position");
        let fields = &mut self.plan.positions[effect.pos.index()].fields;
        assert!(matches!(fields[usize::from(effect.index)].kind, FieldKind::Effect(_)), "only an effect has needs");
        assert!(!matches!(fields[usize::from(needed.index)].kind, FieldKind::Pure(_)), "a pure field is read from the row, not needed");
        fields[usize::from(effect.index)].needs.push(needed.index);
    }

    /// Completes the plan: decides what is stored, lays out the columns, and fixes the
    /// emission lists.
    #[track_caller]
    pub fn build(mut self) -> Plan {
        // The occurrences of a field stay in their order.
        self.plan.places.sort_by_key(|(key, ..)| *key);
        let positions = &mut self.plan.positions;
        for position in positions.iter() {
            for field in &position.fields {
                assert!(!field.children.is_empty() || field.child_type.is_none(), "field `{}` yields objects but has no child position", field.name);
                if let Some(wanted) = field.wants_args {
                    match field.given_args {
                        Some(given) => assert!(given.id == wanted.id, "field `{}` takes arguments of type `{}` and was given `{}`", field.name, (wanted.name)(), (given.name)()),
                        None => panic!("field `{}` takes arguments of type `{}` and was given none", field.name, (wanted.name)()),
                    }
                }
                if let Some(wanted) = field.wants_artifact {
                    match field.given_artifact {
                        Some(given) => assert!(given.id == wanted.id, "field `{}` reads an artifact of type `{}` and was given `{}`", field.name, (wanted.name)(), (given.name)()),
                        None => panic!("field `{}` reads an artifact of type `{}` and was given none", field.name, (wanted.name)()),
                    }
                }
            }
        }
        for position in positions.iter_mut() {
            // An effect starts when it or anything it provides is wanted, and a needed field
            // runs whenever an effect that needs it starts. Needs may chain.
            let starts = |fields: &[Field], index: usize| match fields[index].kind {
                FieldKind::Effect(_) => fields[index].provides.iter().fold(fields[index].run, |start, provided| start.or(fields[usize::from(*provided)].run)),
                _ => When::NEVER,
            };
            loop {
                let mut changed = false;
                for index in 0..position.fields.len() {
                    let start = starts(&position.fields, index);
                    for at in 0..position.fields[index].needs.len() {
                        let needed = usize::from(position.fields[index].needs[at]);
                        let run = position.fields[needed].run.or(start);
                        changed |= run != position.fields[needed].run;
                        position.fields[needed].run = run;
                    }
                }
                if !changed {
                    break;
                }
            }
            for index in 0..position.fields.len() {
                position.fields[index].start = starts(&position.fields, index);
            }
        }
        for position in positions.iter() {
            waits_in_a_circle(position);
        }
        // What is stored, bottom up. Positions form a directed acyclic graph, of a depth
        // that the writer can follow.
        let mut below = vec![Below::Unknown; positions.len()];
        for pos in 0..positions.len() {
            look_below(positions, pos, &mut below, 0);
        }
        let guarded: Vec<bool> = below.iter().map(|below| matches!(below, Below::Known { guarded: true, .. })).collect();
        let below: Vec<bool> = below.iter().map(|below| matches!(below, Below::Known { stored: true, .. })).collect();
        let mut seen: Vec<u64> = Vec::new();
        for pos in 0..positions.len() {
            let position = &mut positions[pos];
            position.stored = below[pos];
            let mut width = 0;
            for (index, field) in position.fields.iter_mut().enumerate() {
                field.stored = match field.kind {
                    FieldKind::Effect(_) | FieldKind::Provided => true,
                    FieldKind::Pure(_) => field.children.iter().any(|child| below[child.index()]),
                };
                if field.ty.is_object() && field.children.iter().any(|child| guarded[child.index()]) {
                    field.ty = field.ty.guarded();
                }
                field.plain = matches!(field.kind, FieldKind::Pure(_)) && !field.stored && field.asks_of.is_empty();
                if let FieldKind::Pure(_) = field.kind {
                    field.start = if field.stored { field.run } else { When::NEVER };
                }
                if field.stored {
                    field.col = width;
                    width += 1;
                }
                if field.start != When::NEVER {
                    position.work.push(index as u16);
                }
            }
            position.width = width;
            for index in 0..position.fields.len() {
                let cols = position.fields[index].needs.iter().map(|needed| position.fields[usize::from(*needed)].col).collect();
                position.fields[index].need_cols = cols;
            }
            let occurrences = std::mem::take(&mut position.occurrences);
            // For each field, the conditions of its occurrences so far. Kept beside the
            // occurrences and not looked up among them: an operation may select as many
            // fields of one object as a position has room for, and the time this takes
            // must not grow faster than they do.
            seen.clear();
            seen.resize(position.fields.len(), 0);
            for &(index, when) in &occurrences {
                let field = &position.fields[usize::from(index)];
                let earlier = seen[usize::from(index)];
                seen[usize::from(index)] |= when.0;
                position.entries.push(Entry { key: encode_key(&field.name), cur: Cur { ty: field.ty, seg: field.seg }, field: index, when, earlier });
            }
            position.guarded = position.entries.iter().any(|entry| entry.when != When::ALWAYS || entry.earlier != 0);
        }
        let mut needed = Vec::new();
        for position in &self.plan.positions {
            for rule in position.rules.iter().flat_map(|rules| rules.iter()) {
                let mut manifest = Manifest::default();
                rule.describe(&mut manifest);
                needed.push((manifest, format!("a rule about `{}`", position.rows.name())));
            }
        }
        for field in self.plan.positions.iter_mut().flat_map(|position| &mut position.fields) {
            if !field.asks.is_empty() {
                field.asks_once = true;
                let (rules, then) = (std::mem::take(&mut field.asks), field.recipe.take().map(|(recipe, _)| recipe));
                field.recipe = Some((Box::new(Asking { rules, then }), 0));
            }
            let mut manifest = Manifest::default();
            field.asks_of.iter().for_each(|rule| rule.describe(&mut manifest));
            if let Some((recipe, cell)) = &mut field.recipe {
                *cell = self.plan.cells;
                self.plan.cells += 1;
                recipe.describe(&mut manifest);
            }
            if !manifest.context.is_empty() {
                needed.push((manifest, format!("field `{}`", field.name)));
            }
        }
        for (manifest, by) in needed {
            self.plan.require(manifest, || by.clone());
        }
        if !self.enumerations.is_empty() {
            self.plan.enumerations = Some(self.enumerations.into());
        }
        self.plan
    }
}

/// Panics if effects of `position` need each other, directly or through the fields they
/// provide: none of them could ever start.
#[track_caller]
fn waits_in_a_circle(position: &Position) {
    // The effect that resolves each field: itself, or the one that provides it.
    let mut by: Vec<usize> = (0..position.fields.len()).collect();
    for (effect, field) in position.fields.iter().enumerate() {
        for provided in &field.provides {
            by[usize::from(*provided)] = effect;
        }
    }
    // 0: not looked at; 1: being followed; 2: known to end.
    fn follow(position: &Position, by: &[usize], effect: usize, state: &mut [u8]) {
        state[effect] = 1;
        for needed in &position.fields[effect].needs {
            let other = by[usize::from(*needed)];
            assert!(
                state[other] != 1,
                "effects of one position need each other: `{}` needs `{}`, which waits for `{}`",
                position.fields[effect].name,
                position.fields[usize::from(*needed)].name,
                position.fields[effect].name
            );
            if state[other] == 0 {
                follow(position, by, other, state);
            }
        }
        state[effect] = 2;
    }
    let mut state = vec![0; position.fields.len()];
    for effect in 0..position.fields.len() {
        if state[effect] == 0 {
            follow(position, &by, effect, &mut state);
        }
    }
}

/// What is known of a position and the positions below it.
#[derive(Clone, Copy)]
enum Below {
    Unknown,
    /// Being looked at: to meet it again below itself is a cycle.
    Looking,
    /// Whether anything at or below the position is stored, and how many levels of objects
    /// and lists there are from one of its objects down, the object included. And whether a
    /// rule is asked about one of its objects or about anything below them.
    Known {
        stored: bool,
        levels: usize,
        guarded: bool,
    },
}

/// Finds out what is at and below position `pos`, whose objects lie `depth` levels of objects
/// and lists below where the look began. Returns whether anything there is stored, and how
/// many levels there are. Panics if positions form a cycle, or if objects and lists nest
/// deeper than [`Plan::MAX_DEPTH`].
fn look_below(positions: &[Position], pos: usize, memo: &mut [Below], depth: usize) -> (bool, usize) {
    let too_deep = |levels: usize| assert!(depth + levels <= Plan::MAX_DEPTH, "objects and lists nest more than {} deep, which is as deep as a plan goes", Plan::MAX_DEPTH);
    match memo[pos] {
        Below::Known { stored, levels, .. } => {
            too_deep(levels);
            return (stored, levels);
        }
        Below::Looking => panic!("positions form a cycle"),
        Below::Unknown => too_deep(1),
    }
    memo[pos] = Below::Looking;
    let (mut stored, mut levels, mut guarded) = (false, 1, positions[pos].rules.is_some());
    for field in &positions[pos].fields {
        guarded |= !field.asks.is_empty() || !field.asks_of.is_empty();
        // The object, then the lists the field's values are in: of leaves, or of objects.
        let lists = usize::from(field.ty.depth());
        levels = levels.max(1 + lists);
        too_deep(levels);
        // Every child of every field is looked at, so that every position is checked.
        let mut below = false;
        for child in &field.children {
            let (stored, deep) = look_below(positions, child.index(), memo, depth + 1 + lists);
            below |= stored;
            levels = levels.max(1 + lists + deep);
            guarded |= matches!(memo[child.index()], Below::Known { guarded: true, .. });
        }
        stored |= match field.kind {
            FieldKind::Effect(_) => field.start != When::NEVER,
            FieldKind::Provided => field.run != When::NEVER,
            FieldKind::Pure(_) => below,
        };
    }
    memo[pos] = Below::Known { stored, levels, guarded };
    (stored, levels)
}

/// A field that was just added, for the rest of its description.
pub struct FieldRef<'p> {
    builder: &'p mut PlanBuilder,
    id: FieldId,
}

impl FieldRef<'_> {
    fn field(&mut self) -> &mut Field {
        self.builder.field_mut(self.id)
    }

    /// A position for the objects this field yields. A field of an abstract type is given
    /// one per object type, and each object is routed by the object type its kernel names.
    #[track_caller]
    pub fn child(mut self, child: Pos) -> Self {
        self.builder.plan.own(child);
        if let Some(ty) = self.field().child_type {
            self.builder.plan.positions[child.index()].bind(ty, "yields");
        }
        let positions = &self.builder.plan.positions;
        let field = &positions[self.id.pos.index()].fields[usize::from(self.id.index)];
        let twice = field.children.iter().any(|known| positions[known.index()].object == positions[child.index()].object);
        assert!(!twice, "field `{}` already has a child position for that object type", field.name);
        self.field().children.push(child);
        self
    }

    /// What an observer is told that the field is called, when its effect starts on a frame
    /// ([`WorkKind::Effect`](crate::WorkKind::Effect)). Unless this is said, its response
    /// key.
    pub fn name(mut self, name: impl Into<Box<str>>) -> Self {
        self.field().called = Some(name.into());
        self
    }

    /// What the field costs. When its effect starts on a frame, the request is charged this
    /// many points for every parent in the frame, before the kernel is called; a request
    /// that has not that many left is cut short and the kernel is not called
    /// ([`Budget::points`](crate::Budget)).
    ///
    /// Only an effect has a cost. A pure field is computed as the response is written, and
    /// a provided one is the work of the effect that provides it.
    #[track_caller]
    pub fn cost(mut self, points: u32) -> Self {
        let field = self.field();
        assert!(matches!(field.kind, FieldKind::Effect(_)), "field `{}` is not an effect, and only an effect has a cost", field.name);
        field.cost = points;
        self
    }

    /// The field has no occurrence in the selection: the client did not select it here, so
    /// it is not emitted. It runs only when an effect that [needs](PlanBuilder::needs) it
    /// does; a hidden field that nothing needs never runs.
    pub fn hidden(mut self) -> Self {
        let index = self.id.index;
        self.builder.plan.positions[self.id.pos.index()].occurrences.retain(|(field, _)| *field != index);
        self.field().run = When::NEVER;
        self
    }

    /// The field's arguments, as the kernel will read them: the same for every request.
    pub fn args<A: Any + Send + Sync>(mut self, args: A) -> Self {
        let field = self.field();
        field.args = Some(Box::new(args));
        field.recipe = None;
        field.given_args = Some(Requirement::of::<A>("arguments of type"));
        self
    }

    /// The field's arguments depend on the request: `recipe` says how they are made
    /// ([`Recipe`]).
    pub fn args_from<R: Recipe>(mut self, recipe: R) -> Self {
        let field = self.field();
        field.args = None;
        // `build` numbers the cell, when it is known which recipes stand.
        field.recipe = Some((Box::new(recipe), 0));
        field.given_args = Some(Requirement::of::<R::Args>("arguments of type"));
        self
    }

    /// Says what has to say yes before the field is read, besides what was said before: each of
    /// `rules` is asked, those about the request first, until one says no.
    ///
    /// Those about the request are asked once for a scope, before the field's arguments are made.
    /// A no fails the field for every object, as arguments that cannot be made do: its kernel is
    /// not called, and nothing is charged. Those about an object are asked about each that the field
    /// is of. The ones that are told no fail, and the kernel is called for the others, if there are
    /// any: a frame that an effect is started on has only those, and only those are paid for.
    ///
    /// The error is of kind [`ErrorKind::Denied`](crate::ErrorKind). What an effect provides besides
    /// its own field stands behind the rules of the effect too. A provided field may have rules about
    /// the request, which then stand before all of the effect, and none about an object.
    ///
    /// Panics if one of them asks about rows of another type than the field's position has.
    #[track_caller]
    pub fn rules(mut self, rules: impl IntoIterator<Item = RuleKernel>) -> Self {
        let rows = self.builder.plan.positions[self.id.pos.index()].rows;
        let field = self.field();
        for rule in rules {
            match rule {
                RuleKernel::Request(rule) => field.asks.push(rule),
                RuleKernel::Object(rule) => {
                    let asked = rule.row_type();
                    assert!(asked == rows, "field `{}` is of rows of type `{}`, the rule asks about `{}`", field.name, rows.name(), asked.name());
                    assert!(field.kind != FieldKind::Provided, "field `{}` is provided by an effect, and that is what a rule about its object stands before", field.name);
                    field.asks_of.push(rule);
                }
            }
        }
        self
    }

    /// What the field's kernel made of the selection below it when the plan was built: a
    /// statement it compiled, the columns it will fetch. It is plain data, kept with the
    /// plan, and the kernel reads it back with [`FieldCx::artifact`](crate::FieldCx::artifact).
    /// This is what lets one kernel serve every plan that reaches its field.
    pub fn artifact<T: Any + Send + Sync>(mut self, artifact: T) -> Self {
        let field = self.field();
        field.artifact = Some(Box::new(artifact));
        field.given_artifact = Some(Requirement::of::<T>("an artifact of type"));
        self
    }

    /// The condition of this occurrence of the field. Not for a hidden field, which has no
    /// occurrence: it runs when an effect that needs it does.
    #[track_caller]
    pub fn when(mut self, when: When) -> Self {
        let position = &mut self.builder.plan.positions[self.id.pos.index()];
        let occurrence = position.occurrences.iter_mut().rev().find(|(field, _)| *field == self.id.index);
        let occurrence = occurrence.unwrap_or_else(|| panic!("a hidden field has no occurrence to give a condition to: it runs when an effect that needs it does"));
        occurrence.1 = when;
        self.field().run = when;
        self
    }

    pub fn id(&self) -> FieldId {
        self.id
    }
}

impl fmt::Display for Plan {
    /// One line per field: its position, key, declared type, how it is resolved, where its
    /// objects go, and its condition if it has one.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (pos, position) in self.positions.iter().enumerate() {
            write!(f, "P{pos} object {} rows {}", position.object.0, position.rows.name())?;
            if let Some(rules) = &position.rules {
                write!(f, "  rules {}", rules.len())?;
            }
            writeln!(f)?;
            for (index, field) in position.fields.iter().enumerate() {
                let how = match field.kind {
                    FieldKind::Pure(kernel) if field.stored => format!("pure K{kernel}, gathered"),
                    FieldKind::Pure(kernel) => format!("pure K{kernel}"),
                    FieldKind::Effect(kernel) => format!("effect E{kernel}"),
                    FieldKind::Provided => "provided".to_owned(),
                };
                write!(f, "  {}: {}  {how}", field.name, field.ty.written(self.enumerations.as_deref().unwrap_or_default()))?;
                for (at, child) in field.children.iter().enumerate() {
                    write!(f, "{}P{}", if at == 0 { " -> " } else { ", " }, child.index())?;
                }
                if !field.needs.is_empty() {
                    let needs: Vec<&str> = field.needs.iter().map(|needed| &*position.fields[usize::from(*needed)].name).collect();
                    write!(f, "  needs {}", needs.join(", "))?;
                }
                if field.cost != 0 {
                    write!(f, "  costs {}", field.cost)?;
                }
                if !field.run.on(When::ALWAYS_BIT) {
                    write!(f, "  if {}", field.run)?;
                }
                if field.asks_once {
                    write!(f, "  asks once")?;
                }
                if !field.asks_of.is_empty() {
                    write!(f, "  asks of each")?;
                }
                if field.artifact.is_some() {
                    write!(f, "  artifact")?;
                }
                if !position.entries.iter().any(|entry| usize::from(entry.field) == index) {
                    write!(f, "  hidden")?;
                }
                writeln!(f)?;
            }
        }
        Ok(())
    }
}
