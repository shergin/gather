//! What a kernel sees of the engine.
//!
//! * A [`Yield`] is where the result of one field for one object goes: a leaf, null, an
//!   error, an object, a list, or a value that is JSON already. A pure kernel is given one
//!   and does not know whether its result is written into the response or stored.
//! * A [`Frame`] is the objects that arrived together at one position, seen from one field:
//!   its rows, and a [`Yield`] for each of them.
//! * A [`Scope`] is what a task or a batcher is handed when it runs: from it, a frame can be
//!   found again, a task spawned and a value kept.

use std::any::{Any, type_name};
use std::fmt::Display;

use crate::driver::Core;
use crate::exec::PathStep;
use crate::json::trim;
use crate::kernel::{Batcher, FieldCx};
use crate::owners::KeptId;
use crate::plan::{Field, ObjectId, Pos, Position};
use crate::row::{AnyRow, Row, RowType};
use crate::sink::{ErrorKind, Failure, Flow, Raised, RawError, Rel, Seg, Sink, Step};
use crate::store::{Slot, UNSET, Value};
use crate::tasks::Task;
use crate::writer::{Listing, Walk};

/// One field of one frame, by numbers: what a task keeps to find its [`Frame`] again.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub(crate) pos: Pos,
    /// Where the frame's row numbers start in the store's list of frames.
    pub(crate) first: u32,
    pub(crate) len: u32,
    /// The field whose results are reported.
    pub(crate) field: u16,
    /// The field whose effect is running: `field`, or the field that provides it.
    pub(crate) effect: u16,
}

/// A row of the scope, by number.
///
/// It is good in the scope it was filed in and nowhere else: a number says nothing of where
/// it is from, so the engine cannot tell one that was kept from another request, or from
/// another root field of an operation that runs them one after another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowId(pub(crate) u32);

/// What one field holds for one row, for other rows to be given the same
/// ([`Frame::share`]). Like a [`RowId`], it is good in the scope that it is from and nowhere
/// else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultId {
    row: u32,
    /// The field that holds it. Its position is the row's.
    field: u16,
}

/// The scope being resolved, as a task or a batcher is handed it.
pub struct Scope<'d, 's> {
    pub(crate) core: &'d mut Core<'s>,
}

impl<'s> Scope<'_, 's> {
    /// Charges the request `points` for work that is about to start: a batcher for what it
    /// is about to send, a kernel that knows better than its field's cost what its work
    /// comes to. Returns whether the request had them ([`Budget::points`](crate::Budget)).
    /// If not, nothing is charged, the work must not start, and the request is cut short:
    /// nothing else starts either, what has started goes on, and the response says so if it
    /// then lacks something ([`Response::cut`](crate::Response)).
    pub fn charge(&mut self, points: u64) -> bool {
        self.core.charge(points)
    }

    /// The frame that `target` names.
    pub fn frame(&mut self, target: Target) -> Frame<'_, 's> {
        Frame { core: &mut *self.core, target }
    }

    /// Hands a task to the driver, which polls it at once and keeps it if it is not done.
    pub fn spawn(&mut self, task: Box<dyn Task<'s> + 's>) {
        // What a piece of work spawns is a part of it.
        let span = self.core.span.clone();
        self.core.spawned.push((task, span));
    }

    /// Keeps `value` until the scope ends. The reference lives as long as the rows do.
    pub fn keep<T: Any + Send + Sync>(&self, value: T) -> &'s T {
        self.core.owners.keep(value)
    }

    /// Like [`keep`](Self::keep), and also says how to find the value again by number.
    pub fn keep_with_id<T: Any + Send + Sync>(&self, value: T) -> (KeptId, &'s T) {
        self.core.owners.keep_with_id(value)
    }

    /// A kept value, by its number. Panics if there is none of that type.
    #[track_caller]
    pub fn kept<T: Any>(&self, id: KeptId) -> &'s T {
        self.core.owners.get(id).unwrap_or_else(|| panic!("no kept value of type `{}` under that number", type_name::<T>()))
    }

    /// A context value, by type. Panics if the request has none.
    #[track_caller]
    pub fn context<T: Any>(&self) -> &'s T {
        self.core.env.context.get().unwrap_or_else(|| panic!("no context value of type `{}`", type_name::<T>()))
    }

    /// The scope's batcher of type `B`, made by `make` on first use and lent until the scope
    /// ends.
    pub fn batcher<B: Batcher>(&self, make: impl FnOnce() -> B) -> &'s B {
        self.core.env.shared().batcher(make)
    }
}

/// An object handed to the engine as a field's result, or as an item of one.
///
/// It is lent: a reference that lives as long as the rows do. To hand over an object by
/// value, have it kept first ([`Yield::keep`], [`Scope::keep`]). A row that was
/// [filed](Frame::file) before is an object too: that is how several rows share one child.
/// It is an object of the field it was filed through, and of any other that has the same
/// position; handed to a field that has not, it is an error of that field.
///
/// At a field of an abstract type an object says which object type it is, with
/// [`of`](Object::of). It need not where the object types of the field have rows of Rust
/// types of their own: the object's Rust type then says it.
#[derive(Clone, Copy)]
pub struct Object<'a> {
    pub(crate) what: What<'a>,
    pub(crate) object: Option<ObjectId>,
}

#[derive(Clone, Copy)]
pub(crate) enum What<'a> {
    Lent(Row<'a>),
    Filed(RowId),
}

impl<'a> Object<'a> {
    /// The same object, said to be of object type `object`. This says nothing of a row that
    /// was filed: it is of the type it was filed as.
    pub fn of(self, object: ObjectId) -> Self {
        Object { object: Some(object), ..self }
    }
}

impl<'a, C: AnyRow> From<&'a C> for Object<'a> {
    #[inline]
    fn from(object: &'a C) -> Self {
        Object { what: What::Lent(Row::of(object)), object: None }
    }
}

impl<'a> From<Row<'a>> for Object<'a> {
    fn from(row: Row<'a>) -> Self {
        Object { what: What::Lent(row), object: None }
    }
}

impl From<RowId> for Object<'_> {
    fn from(row: RowId) -> Self {
        Object { what: What::Filed(row), object: None }
    }
}

/// A value that is JSON text already, for a field whose whole subtree the kernel delivers
/// itself: the text is put into the response as it is. `null` is a null.
///
/// The text is checked for being one well-formed JSON value. That it has the declared
/// shape, with the keys, the order and the nullability the selection asks for, is the
/// kernel's to ensure.
///
/// Where the plan has rules about the objects that would be in the text, or about anything below
/// them, a text is a mistake of the kernel: nobody would ask them
/// ([`PlanBuilder::rules`](crate::PlanBuilder::rules)).
pub struct Raw<'t> {
    text: &'t str,
    trusted: bool,
    errors: Vec<(Failure, Vec<PathStep>)>,
}

impl<'t> Raw<'t> {
    pub fn new(text: &'t str) -> Self {
        Raw { text, trusted: false, errors: Vec::new() }
    }

    /// Without the check: for text from something that is trusted to produce JSON. Text
    /// that is not JSON makes a response that is not JSON.
    pub fn trusted(self) -> Self {
        Raw { trusted: true, ..self }
    }

    /// Something failed inside the value: `error`, at `path` below this field, keys and
    /// list indices, outermost first. The text is what the kernel made of the failure: a
    /// `null` at the place that failed, or, if that place may not be null, a `null` further
    /// up, as far as the whole value.
    pub fn error(mut self, error: impl Into<Failure>, path: Vec<PathStep>) -> Self {
        self.errors.push((error.into(), path));
        self
    }
}

impl<'t> From<&'t str> for Raw<'t> {
    fn from(text: &'t str) -> Self {
        Raw::new(text)
    }
}

fn relative(path: Vec<PathStep>) -> Vec<Rel> {
    let step = |step| match step {
        PathStep::Key(key) => Rel::Key(key.into()),
        PathStep::Index(index) => Rel::Index(index),
    };
    path.into_iter().map(step).collect()
}

/// The rows of one frame, and where one field's result for each of them goes.
///
/// A row is named by its index in the frame, from 0. A result is reported once per row, at
/// once or later, in any order, through the row's [`Yield`].
pub struct Frame<'d, 's> {
    pub(crate) core: &'d mut Core<'s>,
    pub(crate) target: Target,
}

impl<'s> Frame<'_, 's> {
    fn position(&self) -> &'s Position {
        self.core.plan.pos(self.target.pos)
    }

    fn field(&self) -> &'s Field {
        &self.position().fields[usize::from(self.target.field)]
    }

    /// The field whose effect is running. Its needs are the ones a frame reads, whichever
    /// of the effect's fields the frame reports.
    fn effect(&self) -> &'s Field {
        &self.position().fields[usize::from(self.target.effect)]
    }

    /// The row number of the frame's row `index`.
    #[inline]
    #[track_caller]
    fn number(&self, index: usize) -> u32 {
        assert!(index < self.target.len as usize, "row out of range");
        self.core.store.framed(self.target.first + index as u32)
    }

    /// What names this frame and field, for a task that reports later.
    pub fn target(&self) -> Target {
        self.target
    }

    /// The scope this frame belongs to.
    pub fn scope(&mut self) -> Scope<'_, 's> {
        Scope { core: &mut *self.core }
    }

    /// The number of rows. A frame has at least one.
    #[inline]
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.target.len as usize
    }

    /// Row `index`, with its type erased.
    #[inline]
    #[track_caller]
    pub fn row(&self, index: usize) -> Row<'s> {
        self.core.store.row(self.number(index)).0
    }

    /// What the engine tells a kernel about the field this frame reports: its declared
    /// type, its arguments, the context, the conditions.
    pub fn cx(&self) -> FieldCx<'s> {
        FieldCx { field: self.field(), env: self.core.env }
    }

    /// Whether the request wants the field this frame reports. An effect that provides
    /// several fields may be running for the others only. What is yielded for a field that
    /// is not wanted goes nowhere, so this is for a kernel that would rather not compute it.
    pub fn wanted(&self) -> bool {
        self.field().run.on(self.core.bits)
    }

    /// Where the result for row `index` goes.
    #[inline]
    #[track_caller]
    pub fn at(&mut self, index: usize) -> Yield<'_, 's> {
        assert!(index < self.target.len as usize, "row out of range");
        if !self.wanted() {
            return Yield(To::Nowhere);
        }
        Yield(To::File { frame: Frame { core: &mut *self.core, target: self.target }, dest: Dest::Row(index) })
    }

    /// The same rows, seen from the `index`th field this effect provides besides its own.
    ///
    /// Panics if the effect provides no such field.
    #[track_caller]
    pub fn provided(&mut self, index: usize) -> Frame<'_, 's> {
        let provides = &self.effect().provides;
        assert!(index < provides.len(), "field `{}` provides {} fields besides its own: there is no field {index}", self.effect().name, provides.len());
        Frame { core: &mut *self.core, target: Target { field: provides[index], ..self.target } }
    }

    /// What the `index`th field this effect needs holds for row `row`.
    ///
    /// A row for which a needed field failed is failed by the engine before the effect
    /// starts, for the effect's own field and for every field it provides: the kernel
    /// leaves such a row alone.
    pub fn need(&self, index: usize, row: usize) -> Needed<'_> {
        let effect = self.effect();
        let slot = self.core.store.slot(self.number(row), effect.need_cols[index]);
        match slot.value {
            Value::Bytes { start, len } => Needed::Value(Encoded(self.core.store.bytes(start, len))),
            // A null where the needed field is declared non-null is a failure, whichever way
            // its kernel reported it.
            Value::Null if slot.errors == 0 && self.position().fields[usize::from(effect.needs[index])].ty.nullable(0) => Needed::Null,
            Value::Null | Value::Violation | Value::Unset => Needed::Failed,
            Value::One(_) | Value::Run { .. } | Value::Items { .. } => Needed::Object,
        }
    }

    /// Makes `object` a row at the position this field's objects go to, to be part of its
    /// next frame, without making it the result of any row. The row is then an object to
    /// hand to any number of [`Yield`]s, of this frame or of another: this is how several
    /// rows come to share one child, and the work below it runs once.
    ///
    /// `None` if the field has no position for such an object, if the request does not want
    /// the field, if a rule says that the object is not for it to read
    /// ([`PlanBuilder::rules`](crate::PlanBuilder::rules)), or if it has no room for another
    /// object ([`Budget`](crate::Budget)) or is cut short already, whatever room is left. Handing
    /// the same object to a `Yield` does what is due in each case.
    ///
    /// A row that was filed already stays the row it is. It is given back if this field
    /// holds it, which is if the position it was filed at is one of this field's, and
    /// nothing else is asked of it: the room it takes it took when it was filed.
    #[track_caller]
    pub fn file(&mut self, object: impl Into<Object<'s>>) -> Option<RowId> {
        let object = object.into();
        match object.what {
            What::Filed(row) => {
                let at = self.core.store.at(row.0);
                self.core.plan.holds(self.field(), at).ok().map(|()| row)
            }
            What::Lent(row) => {
                // Nothing starts below a field that is not wanted.
                if !self.wanted() {
                    return None;
                }
                // Where the object names no type, its Rust type says where it goes, as for
                // an object that is yielded.
                let field = self.field();
                if field.children.is_empty() {
                    return None;
                }
                let pos = self.core.plan.child_for(field, object.object, || Some(row.row_type())).ok()?;
                // Nor for an object that a rule says no to, or that the request has no room for.
                if !self.core.over && self.core.plan.pos(pos).refuses(row, self.core.env.context).is_some() {
                    return None;
                }
                if !self.core.room(1) {
                    return None;
                }
                Some(RowId(self.core.arrive(pos, row)))
            }
        }
    }

    /// What this field holds for row `index`, for other rows to be given it. `None` if it
    /// holds nothing: no result was reported, the request does not want the field, or it is
    /// cut short and did not take the result.
    #[track_caller]
    pub fn result(&self, index: usize) -> Option<ResultId> {
        (!self.unset(index)).then(|| ResultId { row: self.number(index), field: self.target.field })
    }

    /// Gives row `index` what `result` is, whatever it is: an object or a list of objects,
    /// which the two rows then share, so that the work below them runs once; a leaf; null; or
    /// a failure. It takes no room of the request's budget that the first did not take.
    ///
    /// The result is of this field, of this frame or another, or of a field that is
    /// [alike](Frame::alike). Panics if it is of any other.
    #[track_caller]
    pub fn share(&mut self, index: usize, result: ResultId) {
        let number = self.number(index);
        if !self.wanted() {
            return;
        }
        let from = self.core.store.at(result.row);
        assert!(self.holds_alike(from, result.field), "a result was shared with field `{}`, which is not declared as the one it is of is", self.field().name);
        let col = self.core.plan.pos(from).fields[usize::from(result.field)].col;
        let slot = self.core.store.slot(result.row, col);
        self.core.store.set(number, self.field().col, slot);
    }

    /// Whether this field can be given the results of the field that `other` reports: it is
    /// declared as the same type, and its objects go to the same positions. Where that is so,
    /// two frames may share what a batcher found for them ([`Frame::share`]). Objects and lists
    /// of them may differ in whether the whole may be null, which is for the writer to see.
    pub fn alike(&self, other: Target) -> bool {
        self.holds_alike(other.pos, other.field)
    }

    fn holds_alike(&self, pos: Pos, field: u16) -> bool {
        if (pos, field) == (self.target.pos, self.target.field) {
            return true;
        }
        let (own, other) = (self.field(), &self.core.plan.pos(pos).fields[usize::from(field)]);
        let same_type = own.ty == other.ty || (own.ty.is_object() && own.ty.non_null() == other.ty.non_null());
        // Each has one position for an object type at most. The planner gives them in one order,
        // and a plan that is made by hand in any.
        let same_positions = || own.children.len() == other.children.len() && own.children.iter().all(|child| other.children.contains(child));
        same_type && (own.children == other.children || same_positions())
    }

    /// The position this field's objects go to: the one for object type `object`, or the
    /// field's only one. `None` if it has none such. For a kernel that shares rows, which
    /// has to know where a row can be shared.
    pub fn child(&self, object: Option<ObjectId>) -> Option<Pos> {
        let field = self.field();
        if field.children.is_empty() {
            return None;
        }
        self.core.plan.child_for(field, object, || None).ok()
    }

    /// Fails every row for which a field this effect needs has failed, at the field this
    /// frame reports.
    pub(crate) fn fail_for_needs(&mut self) {
        let (effect, field, position) = (self.effect(), self.field(), self.position());
        for row in 0..self.len() {
            let failed = (0..effect.needs.len()).find(|index| matches!(self.need(*index, row), Needed::Failed));
            if let Some(index) = failed {
                let needed = &position.fields[usize::from(effect.needs[index])].name;
                let _ = self.at(row).fail(format!("`{}` could not be resolved because `{needed}` failed", field.name));
            }
        }
    }

    /// Fails every row of the frame with `failure`, at the field this frame reports.
    pub(crate) fn fail_all(&mut self, failure: &Failure) {
        for row in 0..self.len() {
            let _ = self.at(row).fail(failure.clone());
        }
    }

    /// Whether nothing has been reported for row `index` yet.
    pub(crate) fn unset(&self, index: usize) -> bool {
        self.core.store.slot(self.number(index), self.field().col).value == Value::Unset
    }

    /// Puts `slot` where `dest` says. `fresh` is the row the slot is, if it is a row that
    /// has just arrived.
    #[inline]
    fn store(&mut self, dest: Dest<'_>, slot: Slot, fresh: Option<u32>) {
        match dest {
            Dest::Row(index) => {
                let row = self.number(index);
                self.core.store.set(row, self.field().col, slot);
            }
            Dest::Item { filing, .. } => match fresh {
                Some(row) => filing.rows(self.core, row, 1),
                None => filing.item(self.core, slot),
            },
        }
    }

    /// A leaf value, or a list of leaves, at `level` of the declared type: `write` encodes
    /// it. It is encoded now, against the declared type. What cannot be decided before the
    /// writer knows the path that leads here, an error or a non-null violation, is stored
    /// with the value and raised when it is written.
    #[inline]
    fn leaf(&mut self, level: u8, write: impl FnOnce(&mut Sink) -> Flow) -> Slot {
        let ty = self.field().ty.at(level);
        // Only whether the value is an item matters of its own step: messages say so.
        let own = if level == 0 { Seg::NONE } else { Seg::index(0) };
        let encoder = &mut self.core.store.encoder;
        let errors = encoder.errors.len();
        let start = encoder.begin(ty, own);
        let value = match encoder.leaf(write) {
            // A null is stored as a null, whatever wrote it, so that an effect that needs
            // this field can tell it from a value.
            Ok(()) if &encoder.out[start..] == b"null" => {
                encoder.out.truncate(start);
                Value::Null
            }
            Ok(()) => {
                let len = encoder.out.len() - start;
                Value::Bytes { start: u32::try_from(start).expect("more than 4 GiB of stored values"), len: u32::try_from(len).expect("stored value too large") }
            }
            Err(_) => {
                encoder.out.truncate(start);
                Value::Violation
            }
        };
        let errors = if encoder.errors.len() == errors { 0 } else { self.raised(errors) };
        Slot { value, errors }
    }

    /// Stores the errors the encoder raised from number `from` on.
    #[cold]
    #[inline(never)]
    fn raised(&mut self, from: usize) -> u32 {
        let encoder = &mut self.core.store.encoder;
        let raised: Vec<RawError> = encoder.errors.drain(from..).collect();
        // What the encoder raises below a value is in a list, or came with raw text. The
        // outermost step is the value's own, which the writer knows.
        let foreign = &encoder.foreign;
        let step = |seg: Seg| match seg.get() {
            Step::Index(index) => Some(Rel::Index(index)),
            Step::Foreign(key) => Some(Rel::Key(foreign[key as usize].clone())),
            Step::Key(_) => None,
        };
        let relative = |error: RawError| (error.raised, error.path.into_iter().rev().skip(1).filter_map(step).collect());
        let raised: Vec<_> = raised.into_iter().map(relative).collect();
        self.core.store.errors(raised.into_iter())
    }

    fn raw(&mut self, level: u8, raw: Raw<'_>) -> Slot {
        let mut errors = raw.errors.into_iter().map(|(error, path)| (Raised::from(error), relative(path))).peekable();
        // A null that comes with its own errors is stored as a failure is: where it may not
        // be null it travels on, and the errors it came with are the ones reported.
        if errors.peek().is_some() && trim(raw.text) == "null" {
            return Slot { value: Value::Null, errors: self.core.store.errors(errors) };
        }
        let mut slot = self.leaf(level, |sink| sink.splice(raw.text, raw.trusted));
        self.core.store.more_errors(&mut slot, errors);
        slot
    }

    /// A value that failed, with the error that says why.
    fn failed(&mut self, raised: Raised) -> Slot {
        Slot { value: Value::Null, errors: self.core.store.errors(std::iter::once((raised, Vec::new()))) }
    }

    /// A value that its kernel got wrong: the error is a mistake, with `message`.
    fn mistaken(&mut self, message: impl Display) -> Slot {
        self.failed(Raised::new(ErrorKind::Mistake, message))
    }

    /// Row `index` was given no value by a kernel that had to give one: the answer it
    /// would get from the writer.
    pub(crate) fn no_value(&mut self, index: usize) {
        let slot = self.mistaken("the resolver wrote no value");
        self.store(Dest::Row(index), slot, None);
    }

    /// A value of another shape than the declared type at `level`: a mistake of the
    /// resolver, reported like any other failure.
    #[cold]
    #[inline(never)]
    fn misplaced(&mut self, level: u8, what: &str) -> Slot {
        // An enum by its name, as the sink says it of a value that is written in place.
        let plan = self.core.plan;
        let ty = self.field().ty.at(level).written(plan.enumerations.as_deref().unwrap_or_default());
        self.mistaken(format_args!("the resolver returned {what} where the field is declared as `{ty}`"))
    }

    /// Whether an object fits the declared type at `level`.
    #[inline]
    fn takes_object(&self, level: u8) -> bool {
        let ty = self.field().ty;
        ty.is_object() && ty.depth() == level
    }

    /// One object, at `level` of the declared type. Returns it as a value, and its row if
    /// that is a new one.
    #[inline]
    #[track_caller]
    fn one(&mut self, level: u8, object: Object<'s>) -> (Slot, Option<u32>) {
        if !self.takes_object(level) {
            return (self.misplaced(level, "an object"), None);
        }
        let row = match object.what {
            // A row that was filed is at a position already, and is held only by a field
            // that has that position.
            What::Filed(row) => {
                let at = self.core.store.at(row.0);
                return match self.core.plan.holds(self.field(), at) {
                    Ok(()) => (Slot { value: Value::One(row.0), errors: 0 }, None),
                    Err(error) => (self.mistaken(error.at(self.field())), None),
                };
            }
            What::Lent(row) => row,
        };
        match self.core.plan.child_for(self.field(), object.object, || Some(row.row_type())) {
            // The request has no room for the object: nothing is stored, and the field is
            // one the request did not get to.
            Ok(pos) => {
                let position = self.core.plan.pos(pos);
                // One that a rule says no to is not there, and takes none of the room. Nobody is asked
                // once the request is over.
                if position.rules.is_some() && !self.core.over {
                    if let Some(failure) = position.refuses(row, self.core.env.context) {
                        return (self.failed(failure.into()), None);
                    }
                }
                if !self.core.room(1) {
                    return (UNSET, None);
                }
                let row = self.core.arrive_at(pos, position, row);
                (Slot { value: Value::One(row), errors: 0 }, Some(row))
            }
            Err(error) => (self.mistaken(error.at(self.field())), None),
        }
    }

    /// A list at a field without a position, so that no item of it can be a row: leaves, or
    /// text. Such a field stores what it holds as text, however its kernel gave it: the list
    /// is encoded here, by the code that writes a list in place, and an effect that needs
    /// the field reads it as it reads any encoded value.
    fn text_list(&mut self, level: u8, fill: impl FnOnce(&mut ItemList<'_, 's>) -> Flow) -> Slot {
        let (field, core) = (self.field(), &*self.core);
        let walk = Walk { plan: core.plan, kernels: core.kernels, env: core.env, store: None, bits: core.bits, cut: None };
        self.leaf(level, |sink| walk.list(sink, field, fill))
    }

    /// A list, at `level` of the declared type: `fill` gives its items.
    fn list(&mut self, level: u8, fill: impl FnOnce(&mut ItemList<'_, 's>) -> Flow) -> Slot {
        if self.field().ty.depth() <= level {
            return self.misplaced(level, "a list");
        }
        let mut items = ItemList(Listed::File { frame: Frame { core: &mut *self.core, target: self.target }, filing: Filing::Rows { first: 0, len: 0 }, level: level + 1 });
        // In a frame nothing travels up: what goes wrong with an item is stored with it.
        let _ = fill(&mut items);
        let Listed::File { filing, .. } = items.0 else { unreachable!("a list that is stored was made by a frame") };
        let value = filing.finish(self.core);
        // A list that the request had no room for all of is not there at all.
        if self.core.over {
            return UNSET;
        }
        Slot { value, errors: 0 }
    }
}

/// What an effect reads from a field it needs.
pub enum Needed<'a> {
    Null,
    /// The needed field failed for this row: its kernel reported an error, a null where the
    /// field is declared non-null, objects where it is declared a leaf, or nothing at all.
    Failed,
    /// A leaf value, encoded as JSON.
    Value(Encoded<'a>),
    /// Objects were stored: one, or a list. This says nothing of what lies below them; that
    /// is found out when they are written.
    Object,
}

/// An encoded leaf value read back from the store.
pub struct Encoded<'a>(&'a [u8]);

impl Encoded<'_> {
    pub fn as_bytes(&self) -> &[u8] {
        self.0
    }
}

/// Where a result goes: the result of one field for one object, or one item of a list.
///
/// The writer hands one out when it computes a field in place, and the result is written
/// straight into the response. The driver hands one out when the result has to be stored,
/// and the result is filed in a frame. The kernel does the same thing either way, once.
///
/// A result is a leaf, null, a failure, an object, a list, or JSON text. A list is its
/// items, and each item is a result again, with a `Yield` of its own.
///
/// `'a` is how long the objects it is given must live: as long as the row the kernel read.
pub struct Yield<'y, 'a>(To<'y, 'a>);

enum To<'y, 'a> {
    /// Into the response, as a field's value. The sink stands at the value and knows its
    /// declared type.
    Write { sink: &'y mut Sink, walk: &'y Walk<'y>, field: &'y Field },
    /// Into the response, as an item of a list. `broken` is where the list hears of a
    /// violation.
    Item { sink: &'y mut Sink, walk: &'y Walk<'y>, field: &'y Field, broken: &'y mut bool },
    /// Into the store.
    File { frame: Frame<'y, 'a>, dest: Dest<'y> },
    /// The request does not want the field, or the list is lost: what is yielded goes
    /// nowhere.
    Nowhere,
}

/// Where a result that is stored goes.
enum Dest<'y> {
    /// The frame's row `index`, at the field the frame reports.
    Row(usize),
    /// The next item of a list that is being filled. Its items are at `level` of the
    /// declared type.
    Item { filing: &'y mut Filing, level: u8 },
}

impl Dest<'_> {
    /// How many list wrappers of the declared type the value is under.
    #[inline]
    fn level(&self) -> u8 {
        match self {
            Dest::Row(_) => 0,
            Dest::Item { level, .. } => *level,
        }
    }
}

/// Tells the list an item belongs to how the item went.
#[inline]
fn told(flow: Flow, broken: &mut bool) -> Flow {
    *broken = flow.is_err();
    flow
}

/// Raw text, where the sink stands.
fn splice(sink: &mut Sink, raw: Raw<'_>) -> Flow {
    // A null that comes with its own errors is a failure: no other error is due.
    let failed = !raw.errors.is_empty() && trim(raw.text) == "null";
    // Text that is refused says so before the errors that came with it, as it does when the
    // value is stored.
    let flow = if failed { Ok(()) } else { sink.splice(raw.text, raw.trusted) };
    for (error, path) in raw.errors {
        sink.record_at(error.into(), &relative(path));
    }
    if failed { sink.null_after_error() } else { flow }
}

/// A result anywhere but at a field that is written in place: an item of a written list, a
/// stored value, or nowhere. These are kept out of line, so that the code of a resolver is
/// the one path that every plain field of every object takes.
impl<'y, 'a> To<'y, 'a> {
    #[inline(never)]
    fn leaf(self, write: impl FnOnce(&mut Sink) -> Flow) -> Flow {
        match self {
            To::Write { sink, .. } => write(sink),
            // The writer holds a field to having written something; an item is held here.
            To::Item { sink, broken, .. } => told(sink.leaf(write), broken),
            To::File { mut frame, dest } => {
                let slot = frame.leaf(dest.level(), write);
                frame.store(dest, slot, None);
                Ok(())
            }
            To::Nowhere => Ok(()),
        }
    }

    #[inline(never)]
    fn null(self) -> Flow {
        match self {
            To::Write { sink, .. } => sink.null(),
            To::Item { sink, broken, .. } => told(sink.null(), broken),
            To::File { mut frame, dest } => {
                frame.store(dest, Slot { value: Value::Null, errors: 0 }, None);
                Ok(())
            }
            To::Nowhere => Ok(()),
        }
    }

    #[inline(never)]
    fn fail(self, failure: Failure) -> Flow {
        match self {
            To::Write { sink, .. } => sink.error(failure),
            To::Item { sink, broken, .. } => told(sink.error(failure), broken),
            To::File { mut frame, dest } => {
                let slot = frame.failed(failure.into());
                frame.store(dest, slot, None);
                Ok(())
            }
            To::Nowhere => Ok(()),
        }
    }

    #[inline(never)]
    #[track_caller]
    fn one(self, object: Object<'a>) -> Flow {
        match self {
            To::Write { sink, walk, field } => walk.one(sink, field, object),
            To::Item { sink, walk, field, broken } => told(walk.one(sink, field, object), broken),
            To::File { mut frame, dest } => {
                let (slot, fresh) = frame.one(dest.level(), object);
                frame.store(dest, slot, fresh);
                Ok(())
            }
            To::Nowhere => Ok(()),
        }
    }

    #[inline(never)]
    fn list(self, fill: impl FnOnce(&mut ItemList<'_, 'a>) -> Flow) -> Flow {
        match self {
            To::Write { sink, walk, field } => walk.list(sink, field, fill),
            To::Item { sink, walk, field, broken } => told(walk.list(sink, field, fill), broken),
            To::File { mut frame, dest } => {
                let slot = if frame.field().children.is_empty() { frame.text_list(dest.level(), fill) } else { frame.list(dest.level(), fill) };
                frame.store(dest, slot, None);
                Ok(())
            }
            To::Nowhere => Ok(()),
        }
    }

    fn raw(self, raw: Raw<'_>) -> Flow {
        match self {
            To::Write { sink, .. } => splice(sink, raw),
            To::Item { sink, broken, .. } => told(splice(sink, raw), broken),
            To::File { mut frame, dest } => {
                let slot = frame.raw(dest.level(), raw);
                frame.store(dest, slot, None);
                Ok(())
            }
            To::Nowhere => Ok(()),
        }
    }

    #[inline(never)]
    fn keep<V: Any + Send + Sync>(self, value: V, then: impl for<'v> FnOnce(&'v V, Yield<'_, 'v>) -> Flow) -> Flow {
        match self {
            To::Write { sink, walk, field } => then(&value, Yield(To::Write { sink, walk, field })),
            To::Item { sink, walk, field, broken } => then(&value, Yield(To::Item { sink, walk, field, broken })),
            To::File { frame, dest } => {
                let kept: &'a V = frame.core.owners.keep(value);
                then(kept, Yield(To::File { frame, dest }))
            }
            To::Nowhere => Ok(()),
        }
    }
}

impl<'y, 'a> Yield<'y, 'a> {
    pub(crate) fn write(sink: &'y mut Sink, walk: &'y Walk<'y>, field: &'y Field) -> Self {
        Yield(To::Write { sink, walk, field })
    }

    /// For an item of a list that is being written.
    pub(crate) fn write_item(sink: &'y mut Sink, walk: &'y Walk<'y>, field: &'y Field, broken: &'y mut bool) -> Self {
        Yield(To::Item { sink, walk, field, broken })
    }

    pub(crate) fn nowhere() -> Self {
        Yield(To::Nowhere)
    }

    pub(crate) fn file(frame: Frame<'y, 'a>, row: usize) -> Self {
        Yield(To::File { frame, dest: Dest::Row(row) })
    }

    /// A leaf value, or a list of leaves: `write` encodes it.
    #[inline]
    pub fn leaf(self, write: impl FnOnce(&mut Sink) -> Flow) -> Flow {
        match self.0 {
            To::Write { sink, .. } => write(sink),
            to => to.leaf(write),
        }
    }

    /// No value.
    #[inline]
    pub fn null(self) -> Flow {
        match self.0 {
            To::Write { sink, .. } => sink.null(),
            to => to.null(),
        }
    }

    /// The value failed: the error is reported at its place. Anything that can be displayed
    /// is an error, and is kept with it ([`Failure`]).
    #[inline]
    pub fn fail(self, error: impl Into<Failure>) -> Flow {
        self.0.fail(error.into())
    }

    /// One object.
    #[inline]
    #[track_caller]
    pub fn one(self, object: impl Into<Object<'a>>) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.one(sink, field, object.into()),
            to => to.one(object.into()),
        }
    }

    /// A list: `fill` gives its items, one after another. What `fill` returns is not
    /// looked at: the items alone say whether the list stands.
    #[inline]
    pub fn list(self, fill: impl FnOnce(&mut ItemList<'_, 'a>) -> Flow) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.list(sink, field, fill),
            to => to.list(fill),
        }
    }

    /// A whole value that is JSON text already. See [`Raw`].
    pub fn raw<'t>(self, raw: impl Into<Raw<'t>>) -> Flow {
        self.0.raw(raw.into())
    }

    /// Has the engine hold `value` for as long as the result needs it, and goes on with
    /// `then`, which is lent the value and yields from it: this is how a kernel hands over
    /// objects by value. A result that is written at once is written and the value dropped;
    /// a result that is stored keeps the value until the scope ends.
    #[inline]
    pub fn keep<V: Any + Send + Sync>(self, value: V, then: impl for<'v> FnOnce(&'v V, Yield<'_, 'v>) -> Flow) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => then(&value, Yield(To::Write { sink, walk, field })),
            to => to.keep(value, then),
        }
    }
}

/// The items of a list, as its kernel gives them, in order.
pub struct ItemList<'i, 'a>(Listed<'i, 'a>);

enum Listed<'i, 'a> {
    Write(Listing<'i>),
    /// Into the store. The items are at `level` of the declared type.
    File {
        frame: Frame<'i, 'a>,
        filing: Filing,
        level: u8,
    },
}

/// How the items of a list that is being stored have come so far.
enum Filing {
    /// Nothing but new rows, one after another in the store: `len` of them from `first`.
    /// No list of items is kept for such a list.
    Rows { first: u32, len: u32 },
    /// Item by item: the store's pending items from `base` on.
    Items { base: usize },
}

impl Filing {
    /// `count` new rows from `first` are the next items.
    #[inline]
    fn rows(&mut self, core: &mut Core<'_>, first: u32, count: usize) {
        match self {
            Filing::Rows { len: 0, .. } => *self = Filing::Rows { first, len: count as u32 },
            Filing::Rows { first: start, len } if *start + *len == first => *len += count as u32,
            _ => {
                self.spill(core);
                core.store.pend_rows(first, count);
            }
        }
    }

    /// The next item is `item`.
    fn item(&mut self, core: &mut Core<'_>, item: Slot) {
        self.spill(core);
        core.store.pend(item);
    }

    /// From here on the list is kept item by item.
    fn spill(&mut self, core: &mut Core<'_>) {
        if let Filing::Rows { first, len } = *self {
            let base = core.store.pending();
            core.store.pend_rows(first, len as usize);
            *self = Filing::Items { base };
        }
    }

    /// The list is complete: what it is, as a value.
    fn finish(self, core: &mut Core<'_>) -> Value {
        match self {
            Filing::Rows { first, len } => Value::Run { start: first, len },
            Filing::Items { base } => core.store.settle(base),
        }
    }
}

impl<'i, 'a> ItemList<'i, 'a> {
    pub(crate) fn write(listing: Listing<'i>) -> Self {
        ItemList(Listed::Write(listing))
    }

    /// The listing, back from a kernel that was writing into it.
    pub(crate) fn written(self) -> Listing<'i> {
        match self.0 {
            Listed::Write(listing) => listing,
            Listed::File { .. } => unreachable!("a list that is written was made by the writer"),
        }
    }

    /// Where the next item goes. An item is a result like any other: an object, a null, a
    /// failure, a leaf, a list of its own. An item that is asked for and then not given is
    /// no item.
    #[inline]
    pub fn item(&mut self) -> Yield<'_, 'a> {
        match &mut self.0 {
            Listed::Write(listing) => listing.item(),
            Listed::File { frame, filing, level } => Yield(To::File { frame: Frame { core: &mut *frame.core, target: frame.target }, dest: Dest::Item { filing, level: *level } }),
        }
    }

    /// Every object of `objects` as an item, in order: what `item().one(..)` does for each
    /// of them, at less cost. For objects that lie together and name no object type.
    #[inline]
    #[track_caller]
    pub fn extend<C: AnyRow>(&mut self, objects: &'a [C]) -> Flow {
        // No object is handed over, so nothing is asked of the field or of the type.
        if objects.is_empty() {
            return Ok(());
        }
        match &mut self.0 {
            Listed::Write(listing) => listing.objects(objects),
            Listed::File { frame, filing, level } => {
                let field = frame.field();
                if !frame.takes_object(*level) {
                    for _ in objects {
                        let slot = frame.misplaced(*level, "an object");
                        filing.item(frame.core, slot);
                    }
                    return Ok(());
                }
                match frame.core.plan.child_for(field, None, || Some(RowType::of::<C>())) {
                    // Where rules ask about each object, each comes there by itself.
                    Ok(pos) if frame.core.plan.pos(pos).rules.is_some() => {
                        for object in objects {
                            let (slot, fresh) = frame.one(*level, object.into());
                            match fresh {
                                Some(row) => filing.rows(frame.core, row, 1),
                                None => filing.item(frame.core, slot),
                            }
                        }
                    }
                    // All of them or none: without room for them, the list is not there.
                    Ok(pos) => {
                        if frame.core.room(objects.len()) {
                            let first = frame.core.arrive_all(pos, objects);
                            filing.rows(frame.core, first, objects.len());
                        }
                    }
                    Err(error) => {
                        for _ in objects {
                            let slot = frame.mistaken(error.at(field));
                            filing.item(frame.core, slot);
                        }
                    }
                }
                Ok(())
            }
        }
    }
}
