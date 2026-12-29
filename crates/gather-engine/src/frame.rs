//! What a kernel sees of the resolve phase.
//!
//! * A [`Frame`] is the objects that arrived together at one position, seen from one field:
//!   its rows, and where the field's result for each row goes.
//! * A [`Scope`] is what a task or a batcher is handed when it runs: from it, a frame can be
//!   found again, a task spawned and a value kept.
//! * A [`Yield`] is where the result of one field for one object goes. A pure kernel is
//!   given one and does not know whether its result is written or stored.

use std::any::{Any, type_name};
use std::fmt::Display;
use std::sync::Arc;

use crate::driver::Core;
use crate::kernel::{Batcher, FieldCx};
use crate::owners::KeptId;
use crate::plan::{Field, ObjectId, Pos, Position};
use crate::row::{AnyRow, Row};
use crate::exec::PathStep;
use crate::json::trim;
use crate::sink::{Flow, RawError, Rel, Seg, Sink, Step};
use crate::store::{Item, Value};
use crate::tasks::Task;
use crate::ty::Ty;
use crate::writer::Walk;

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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowId(u32);

/// The scope being resolved, as a task or a batcher is handed it.
pub struct Scope<'d, 's> {
    pub(crate) core: &'d mut Core<'s>,
}

impl<'s> Scope<'_, 's> {
    /// The frame that `target` names.
    pub fn frame(&mut self, target: Target) -> Frame<'_, 's> {
        Frame { core: &mut *self.core, target }
    }

    /// Hands a task to the driver, which polls it at once and keeps it if it is not done.
    pub fn spawn(&mut self, task: Box<dyn Task<'s> + 's>) {
        self.core.spawned.push(task);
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

    /// The scope's batcher of type `B`, made by `make` on first use.
    pub fn batcher<B: Batcher>(&self, make: impl FnOnce() -> B) -> Arc<B> {
        self.core.env.shared().batcher(make)
    }
}

/// The rows of one frame, and where one field's result for each of them goes.
///
/// A row is named by its index in the frame, from 0. A result is reported once per row, at
/// once or later, in any order.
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

    /// The row number of the frame's row `index`.
    #[inline]
    #[track_caller]
    fn at(&self, index: usize) -> u32 {
        assert!(index < self.target.len as usize, "row out of range");
        self.core.store.framed(self.target.first + index as u32)
    }

    #[inline]
    fn put(&mut self, index: usize, value: Value) {
        let row = self.at(index);
        self.core.store.put(row, self.field().col, value);
    }

    /// What names this frame and field, for a task that reports later.
    pub fn target(&self) -> Target {
        self.target
    }

    /// The scope this frame belongs to.
    pub fn scope(&mut self) -> Scope<'_, 's> {
        Scope { core: &mut *self.core }
    }

    /// The number of rows.
    #[inline]
    pub fn len(&self) -> usize {
        self.target.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.target.len == 0
    }

    /// Row `index`, with its type erased.
    #[inline]
    #[track_caller]
    pub fn row(&self, index: usize) -> Row<'s> {
        self.core.store.row(self.at(index)).0
    }

    /// Row `index` as a `P`. Panics if it is of another type.
    #[inline]
    #[track_caller]
    pub fn get<P: Any>(&self, index: usize) -> &'s P {
        self.row(index).get()
    }

    /// The declared type of the field being reported.
    pub fn ty(&self) -> Ty {
        self.field().ty
    }

    /// The position the field's objects go to, for a field with one.
    #[track_caller]
    pub fn child(&self) -> Pos {
        self.field().child()
    }

    /// Whether the request wants the field this frame reports. An effect that provides
    /// several fields may be running for the others only.
    pub fn wanted(&self) -> bool {
        self.field().run.on(self.core.bits)
    }

    /// Where the result for row `index` goes, as a pure kernel is given it.
    pub fn yield_at(&mut self, index: usize) -> Yield<'_, 's> {
        Yield(To::File { frame: Frame { core: &mut *self.core, target: self.target }, row: index })
    }

    /// A leaf value, or a list of leaves, for row `index`: `write` encodes it. It is encoded
    /// now, against the declared type. What cannot be decided before the writer knows the
    /// path that leads here, an error or a non-null violation, is stored with the value and
    /// raised when it is written.
    #[inline(never)]
    pub fn leaf(&mut self, index: usize, write: impl FnOnce(&mut Sink) -> Flow) {
        let (row, field) = (self.at(index), self.field());
        let encoder = &mut self.core.store.encoder;
        let errors = encoder.errors.len();
        let start = encoder.begin(field.ty, Seg::NONE);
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
        if encoder.errors.len() == errors {
            self.core.store.put(row, field.col, value);
        } else {
            self.put_failed(row, field.col, value, errors);
        }
    }

    /// A value for row `index` that is JSON text already, for a field whose whole subtree
    /// the kernel delivers itself: the text is put into the response as it is. `null` is a
    /// null. The text is checked for being one well-formed JSON value; that it has the
    /// declared shape, with the keys, the order and the nullability the selection asks for,
    /// is the kernel's to ensure.
    pub fn raw(&mut self, index: usize, json: &str) {
        self.leaf(index, |sink| sink.json(json));
    }

    /// Like [`raw`](Self::raw), without the check: for text from something that is trusted
    /// to produce JSON. Text that is not JSON makes a response that is not JSON.
    pub fn raw_trusted(&mut self, index: usize, json: &str) {
        self.leaf(index, |sink| sink.json_trusted(json));
    }

    /// Like [`raw`](Self::raw), for a value in which something failed: each error has a
    /// message and its path below this field, keys and list indices, outermost first. The
    /// value is what the kernel made of the failure: a `null` at the place that failed, or,
    /// if that place may not be null, a `null` further up, as far as the whole value.
    pub fn raw_with_errors(&mut self, index: usize, json: &str, errors: impl IntoIterator<Item = (String, Vec<PathStep>)>) {
        let (row, col) = (self.at(index), self.field().col);
        let relative = |step| match step {
            PathStep::Key(key) => Rel::Key(key.into()),
            PathStep::Index(index) => Rel::Index(index),
        };
        let mut errors = errors.into_iter().map(|(message, path)| (message, path.into_iter().map(relative).collect())).peekable();
        // A null that comes with its own errors is stored as a failure is: where it may not
        // be null it travels on, and the errors it came with are the ones reported.
        if errors.peek().is_some() && trim(json) == "null" {
            return self.core.store.put_failed(row, col, Value::Null, errors);
        }
        self.raw(index, json);
        self.core.store.add_errors(row, col, errors);
    }

    #[cold]
    #[inline(never)]
    fn put_failed(&mut self, row: u32, col: usize, value: Value, from: usize) {
        let raised: Vec<RawError> = self.core.store.encoder.errors.drain(from..).collect();
        // What the encoder raises below a field is in a list of leaves: its steps are indices.
        let step = |seg: Seg| match seg.get() {
            Step::Index(index) => Some(Rel::Index(index)),
            Step::Key(_) | Step::Foreign(_) => None,
        };
        let relative = |error: RawError| (error.message, error.path.into_iter().rev().filter(|seg| !seg.is_none()).filter_map(step).collect());
        self.core.store.put_failed(row, col, value, raised.into_iter().map(relative));
    }

    /// Row `index` has no value.
    pub fn null(&mut self, index: usize) {
        self.put(index, Value::Null);
    }

    /// Whether nothing has been reported for row `index` yet.
    pub(crate) fn unset(&self, index: usize) -> bool {
        self.core.store.slot(self.at(index), self.field().col).value == Value::Unset
    }

    /// The field failed for row `index`.
    pub fn fail(&mut self, index: usize, error: impl Display) {
        let row = self.at(index);
        let raised = std::iter::once((error.to_string(), Vec::new()));
        self.core.store.put_failed(row, self.field().col, Value::Null, raised);
    }

    /// The position for objects of type `object` that this field yields, if it was planned
    /// for that type.
    pub fn child_of(&self, object: ObjectId) -> Option<Pos> {
        let plan = self.core.plan;
        self.field().children.iter().copied().find(|child| plan.pos(*child).object == object)
    }

    /// Files `child` at the field's child position, to be part of its next frame, without
    /// making it the result of any row. With [`refer`](Self::refer), this is how several
    /// rows come to share one child.
    #[track_caller]
    pub fn file<C: AnyRow>(&mut self, child: &'s C) -> RowId {
        RowId(self.core.arrive(self.field().child(), std::slice::from_ref(child)))
    }

    /// Like [`file`](Self::file), at `pos`, which is one of the positions this field's
    /// objects go to ([`child`](Self::child), [`child_of`](Self::child_of)).
    #[track_caller]
    pub fn file_at<C: AnyRow>(&mut self, pos: Pos, child: &'s C) -> RowId {
        assert!(self.field().children.contains(&pos), "field `{}` sends no objects to that position", self.field().name);
        RowId(self.core.arrive(pos, std::slice::from_ref(child)))
    }

    /// Like [`file`](Self::file), at a field of an abstract type: `object` says which object
    /// type the child is. `None` if the field was not planned for that type.
    #[track_caller]
    pub fn file_of<C: AnyRow>(&mut self, object: ObjectId, child: &'s C) -> Option<RowId> {
        let pos = self.child_of(object)?;
        Some(RowId(self.core.arrive(pos, std::slice::from_ref(child))))
    }

    /// The result for row `index` is a child that was filed before.
    pub fn refer(&mut self, index: usize, child: RowId) {
        self.put(index, Value::One(child.0));
    }

    /// One object for row `index`. It lives at least as long as the scope; to return an
    /// object by value, [`keep`](Self::keep) it first.
    #[inline]
    #[track_caller]
    pub fn one<C: AnyRow>(&mut self, index: usize, child: &'s C) {
        if !self.field().ty.is_object() {
            return self.misplaced(index, "an object");
        }
        let child = self.file(child);
        self.refer(index, child);
    }

    /// Objects where the field is declared a leaf: a mistake of the resolver, reported like
    /// any other failure of the field. (A field of objects that was given no position for
    /// them is a mistake of the plan, and panics.)
    #[cold]
    #[inline(never)]
    fn misplaced(&mut self, index: usize, what: &str) {
        let ty = self.field().ty;
        self.fail(index, format_args!("the resolver returned {what} where the field is declared as `{ty}`"));
    }

    /// One object for row `index`, at a field of an abstract type: `object` says which
    /// object type it is. A type the field was not planned for fails the row.
    #[track_caller]
    pub fn one_of<C: AnyRow>(&mut self, index: usize, object: ObjectId, child: &'s C) {
        match self.child_of(object) {
            Some(pos) => {
                let row = self.core.arrive(pos, std::slice::from_ref(child));
                self.put(index, Value::One(row));
            }
            None => {
                let name = &self.field().name;
                self.fail(index, format_args!("an object of type {} is not a possible type of field `{name}`", object.0));
            }
        }
    }

    /// A list of objects of one type for row `index`.
    #[inline]
    #[track_caller]
    pub fn many<C: AnyRow>(&mut self, index: usize, children: &'s [C]) {
        if !self.field().ty.is_object() {
            return self.misplaced(index, "a list of objects");
        }
        if children.is_empty() {
            return self.put(index, Value::Run { start: 0, len: 0 });
        }
        let start = self.core.arrive(self.field().child(), children);
        self.put(index, Value::Run { start, len: children.len() as u32 });
    }

    /// Starts a list for row `index` whose items are reported one by one: objects of any
    /// type the field was planned for, nulls and failures.
    pub fn items(&mut self, index: usize) -> Items<'_, 's> {
        let row = self.at(index);
        let start = self.core.store.items_len();
        Items { core: &mut *self.core, target: self.target, row, start }
    }

    /// Keeps `value` until the scope ends. The reference lives as long as the rows do.
    pub fn keep<T: Any + Send + Sync>(&self, value: T) -> &'s T {
        self.core.owners.keep(value)
    }

    /// Hands a task to the driver, which polls it at once and keeps it if it is not done.
    pub fn spawn(&mut self, task: Box<dyn Task<'s> + 's>) {
        self.core.spawned.push(task);
    }

    /// The frame of the `index`th field this effect provides besides its own, or `None` if
    /// the request does not want that field.
    ///
    /// Panics if the effect provides no such field: [`provided_len`](Self::provided_len)
    /// says how many there are.
    #[track_caller]
    pub fn provided(&mut self, index: usize) -> Option<Frame<'_, 's>> {
        let provides = &self.effect().provides;
        assert!(index < provides.len(), "field `{}` provides {} fields besides its own: there is no field {index}", self.field().name, provides.len());
        let field = provides[index];
        let wanted = self.position().fields[usize::from(field)].run.on(self.core.bits);
        wanted.then_some(Frame { core: &mut *self.core, target: Target { field, ..self.target } })
    }

    /// How many fields this effect provides besides its own.
    pub fn provided_len(&self) -> usize {
        self.effect().provides.len()
    }

    /// The response key of the field this frame reports.
    pub fn key(&self) -> &'s str {
        &self.field().name
    }

    /// What the engine tells a kernel about the field this frame reports: its arguments,
    /// the context, the conditions. For a task or a batcher that finds a frame again.
    pub fn cx(&self) -> FieldCx<'s> {
        FieldCx { field: self.field(), env: self.core.env }
    }

    /// The same frame, borrowed again: for a helper that is handed a frame by value.
    pub fn reborrow(&mut self) -> Frame<'_, 's> {
        Frame { core: &mut *self.core, target: self.target }
    }

    /// The field whose effect is running. Its needs are the ones a frame reads, whichever
    /// of the effect's fields the frame reports.
    fn effect(&self) -> &'s Field {
        &self.position().fields[usize::from(self.target.effect)]
    }

    /// What the `index`th field this effect needs holds for row `row`.
    pub fn need(&self, index: usize, row: usize) -> Needed<'_> {
        let effect = self.effect();
        let slot = self.core.store.slot(self.at(row), effect.need_cols[index]);
        match slot.value {
            Value::Bytes { start, len } => Needed::Value(Encoded(self.core.store.bytes(start, len))),
            // A null where the needed field is declared non-null is a failure, whichever way
            // its kernel reported it.
            Value::Null if slot.errors == 0 && self.position().fields[usize::from(effect.needs[index])].ty.nullable(0) => Needed::Null,
            Value::Null | Value::Violation | Value::Unset => Needed::Failed,
            Value::One(_) | Value::Run { .. } | Value::Items { .. } => Needed::Object,
        }
    }

    /// Fails this field for row `row` because the `index`th field it needs failed: the error
    /// is reported at this field's own place in the response.
    pub fn fail_for_need(&mut self, index: usize, row: usize) {
        let (field, position) = (self.field(), self.position());
        let needed = &position.fields[usize::from(self.effect().needs[index])].name;
        self.fail(row, format_args!("`{}` could not be resolved because `{needed}` failed", field.name));
    }
}

/// What an effect reads from a field it needs.
pub enum Needed<'a> {
    Null,
    /// The needed field failed for this row: its kernel reported an error, a null where the
    /// field is declared non-null, or nothing at all.
    Failed,
    /// A leaf value, encoded as JSON.
    Value(Encoded<'a>),
    /// Objects were stored: one, or a list. This says nothing of what lies below them or of
    /// whether they fit the declared type; both are found out when they are written.
    Object,
}

/// An encoded leaf value read back from the store.
pub struct Encoded<'a>(&'a [u8]);

impl Encoded<'_> {
    pub fn as_bytes(&self) -> &[u8] {
        self.0
    }
}

/// A list that is reported item by item: the form for a list that mixes object types, or
/// has null or failed items.
pub struct Items<'f, 's> {
    core: &'f mut Core<'s>,
    target: Target,
    row: u32,
    start: usize,
}

impl<'s> Items<'_, 's> {
    fn field(&self) -> &'s Field {
        &self.core.plan.pos(self.target.pos).fields[usize::from(self.target.field)]
    }

    /// An object, at a field whose objects are all of one type.
    #[track_caller]
    pub fn push<C: AnyRow>(&mut self, child: &'s C) {
        let field = self.field();
        if !field.ty.is_object() {
            return self.push_error(format_args!("the resolver returned an object where the field is declared as `{}`", field.ty));
        }
        let row = self.core.arrive(field.child(), std::slice::from_ref(child));
        self.core.store.push_item(Item::Row(row));
    }

    /// An object of type `object`. A type the field was not planned for is an error at this
    /// item.
    #[track_caller]
    pub fn push_of<C: AnyRow>(&mut self, object: ObjectId, child: &'s C) {
        let (plan, field) = (self.core.plan, self.field());
        match field.children.iter().copied().find(|child| plan.pos(*child).object == object) {
            Some(pos) => {
                let row = self.core.arrive(pos, std::slice::from_ref(child));
                self.core.store.push_item(Item::Row(row));
            }
            None => self.push_error(format_args!("an object of type {} is not a possible type of field `{}`", object.0, field.name)),
        }
    }

    /// An object that was filed before, with [`Frame::file`]: this is how an item is shared
    /// with other rows.
    pub fn refer(&mut self, child: RowId) {
        self.core.store.push_item(Item::Row(child.0));
    }

    /// Keeps `value` until the scope ends, for an item that is returned by value.
    pub fn keep<T: Any + Send + Sync>(&self, value: T) -> &'s T {
        self.core.owners.keep(value)
    }

    pub fn push_null(&mut self) {
        self.core.store.push_item(Item::Null);
    }

    /// A failed item: the error is raised at the item's own place when it is written.
    pub fn push_error(&mut self, error: impl Display) {
        let index = self.core.store.item_error(error.to_string());
        self.core.store.push_item(Item::Failed(index));
    }

    /// Ends the list and stores it for its row.
    pub fn finish(self) {
        let start = u32::try_from(self.start).expect("too many list items");
        let len = u32::try_from(self.core.store.items_len() - self.start).expect("too many list items");
        self.core.store.put(self.row, self.field().col, Value::Items { start, len });
    }
}

/// Where the result of one field for one object goes.
///
/// The writer hands one out when it computes a field in place, and the result is written
/// straight into the response. The driver hands one out when the result has to be stored,
/// and the result is filed in a frame. The kernel does the same thing either way.
///
/// `'a` is how long the objects it is given must live: as long as the row the kernel read.
pub struct Yield<'y, 'a>(To<'y, 'a>);

enum To<'y, 'a> {
    Write { sink: &'y mut Sink, walk: &'y Walk<'y>, field: &'y Field },
    File { frame: Frame<'y, 'a>, row: usize },
}

impl<'y, 'a> Yield<'y, 'a> {
    pub(crate) fn write(sink: &'y mut Sink, walk: &'y Walk<'y>, field: &'y Field) -> Self {
        Yield(To::Write { sink, walk, field })
    }

    pub(crate) fn file(frame: Frame<'y, 'a>, row: usize) -> Self {
        Yield(To::File { frame, row })
    }

    /// A leaf value, or a list of leaves: `write` encodes it.
    #[inline]
    pub fn leaf(self, write: impl FnOnce(&mut Sink) -> Flow) -> Flow {
        match self.0 {
            To::Write { sink, .. } => write(sink),
            To::File { mut frame, row } => {
                frame.leaf(row, write);
                Ok(())
            }
        }
    }

    /// No value.
    #[inline]
    pub fn null(self) -> Flow {
        match self.0 {
            To::Write { sink, .. } => sink.null(),
            To::File { mut frame, row } => {
                frame.null(row);
                Ok(())
            }
        }
    }

    /// The field failed for this object.
    #[inline]
    pub fn fail(self, error: impl Display) -> Flow {
        match self.0 {
            To::Write { sink, .. } => sink.error(error),
            To::File { mut frame, row } => {
                frame.fail(row, error);
                Ok(())
            }
        }
    }

    /// One object, by reference.
    #[inline]
    #[track_caller]
    pub fn one<C: AnyRow>(self, child: &'a C) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.one(sink, field, Row::of(child)),
            To::File { mut frame, row } => {
                frame.one(row, child);
                Ok(())
            }
        }
    }

    /// One object, by reference, at a field of an abstract type: `object` says which object
    /// type it is.
    #[track_caller]
    pub fn one_of<C: AnyRow>(self, object: ObjectId, child: &'a C) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => match walk.child_of(field, object) {
                Some(pos) => walk.object(sink, field, pos, Row::of(child)),
                None => sink.error(format_args!("an object of type {} is not a possible type of field `{}`", object.0, field.name)),
            },
            To::File { mut frame, row } => {
                frame.one_of(row, object, child);
                Ok(())
            }
        }
    }

    /// A list of objects of one type that do not lie together: each item is a reference to
    /// one, or `None` for a null item.
    #[track_caller]
    pub fn each<C: AnyRow>(self, children: impl ExactSizeIterator<Item = Option<&'a C>>) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.list_each(sink, field, children),
            To::File { mut frame, row } => {
                let mut items = frame.items(row);
                for child in children {
                    match child {
                        Some(child) => items.push(child),
                        None => items.push_null(),
                    }
                }
                items.finish();
                Ok(())
            }
        }
    }

    /// One object, by value, at a field of an abstract type.
    #[track_caller]
    pub fn own_of<C: AnyRow>(self, object: ObjectId, child: C) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => match walk.child_of(field, object) {
                Some(pos) => walk.object(sink, field, pos, Row::of(&child)),
                None => sink.error(format_args!("an object of type {} is not a possible type of field `{}`", object.0, field.name)),
            },
            To::File { mut frame, row } => {
                let kept = frame.keep(child);
                frame.one_of(row, object, kept);
                Ok(())
            }
        }
    }

    /// A list of objects, by reference, at a field of an abstract type: `object` says which
    /// object type each one is. One of a type the field was not planned for is an error at
    /// that item.
    #[track_caller]
    pub fn many_of<C: AnyRow>(self, children: &'a [C], object: impl Fn(&C) -> ObjectId) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.list_of(sink, field, children, object),
            To::File { mut frame, row } => {
                let mut items = frame.items(row);
                for child in children {
                    items.push_of(object(child), child);
                }
                items.finish();
                Ok(())
            }
        }
    }

    /// A list of objects, by value, at a field of an abstract type.
    #[track_caller]
    pub fn own_many_of<C: AnyRow>(self, children: Vec<C>, object: impl Fn(&C) -> ObjectId) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.list_of(sink, field, &children, object),
            To::File { frame, row } => {
                let kept: &'a Vec<C> = frame.keep(children);
                Yield(To::File { frame, row }).many_of(kept, object)
            }
        }
    }

    /// A whole value that is JSON text already, for a field whose subtree the kernel
    /// delivers itself. See [`Frame::raw`].
    pub fn raw(self, json: &str) -> Flow {
        self.leaf(|sink| sink.json(json))
    }

    /// Like [`raw`](Self::raw), without the check that the text is JSON.
    pub fn raw_trusted(self, json: &str) -> Flow {
        self.leaf(|sink| sink.json_trusted(json))
    }

    /// A list of objects of one type, by reference.
    #[inline]
    #[track_caller]
    pub fn many<C: AnyRow>(self, children: &'a [C]) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.list(sink, field, children),
            To::File { mut frame, row } => {
                frame.many(row, children);
                Ok(())
            }
        }
    }

    /// One object, by value. Written from where it is, or kept until the scope ends.
    #[inline]
    #[track_caller]
    pub fn own<C: AnyRow>(self, child: C) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.one(sink, field, Row::of(&child)),
            To::File { mut frame, row } => {
                let kept = frame.keep(child);
                frame.one(row, kept);
                Ok(())
            }
        }
    }

    /// A list of objects of one type, by value.
    #[inline]
    #[track_caller]
    pub fn own_many<C: AnyRow>(self, children: Vec<C>) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.list(sink, field, &children),
            To::File { mut frame, row } => {
                if children.is_empty() {
                    frame.many::<C>(row, &[]);
                } else {
                    let kept = frame.keep(children);
                    frame.many(row, kept);
                }
                Ok(())
            }
        }
    }
}
