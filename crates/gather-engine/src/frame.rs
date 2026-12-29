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
use std::sync::Arc;

use crate::driver::Core;
use crate::exec::PathStep;
use crate::json::trim;
use crate::kernel::{Batcher, FieldCx};
use crate::owners::KeptId;
use crate::plan::{Field, NoChild, ObjectId, Pos, Position};
use crate::row::{AnyRow, Row};
use crate::sink::{Flow, RawError, Rel, Seg, Sink, Step};
use crate::store::{Item, Value};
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowId(pub(crate) u32);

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

/// An object handed to the engine as a field's result, or as an item of one.
///
/// It is lent: a reference that lives as long as the rows do. To hand over an object by
/// value, have it kept first ([`Yield::keep`], [`Scope::keep`]). A row that was
/// [filed](Frame::file) before is an object too: that is how several rows share one child.
///
/// At a field of an abstract type an object says which object type it is, with
/// [`of`](Object::of).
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
    /// The same object, said to be of object type `object`.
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
pub struct Raw<'t> {
    text: &'t str,
    trusted: bool,
    errors: Vec<(String, Vec<PathStep>)>,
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

    /// Something failed inside the value: `message`, at `path` below this field, keys and
    /// list indices, outermost first. The text is what the kernel made of the failure: a
    /// `null` at the place that failed, or, if that place may not be null, a `null` further
    /// up, as far as the whole value.
    pub fn error(mut self, message: impl Into<String>, path: Vec<PathStep>) -> Self {
        self.errors.push((message.into(), path));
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

    #[inline]
    fn put(&mut self, index: usize, value: Value) {
        let row = self.number(index);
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
        Yield(To::File { frame: Frame { core: &mut *self.core, target: self.target }, row: index })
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
    /// `None` if the field has no position for such an object, or if the request does not
    /// want the field. Handing the same object to a `Yield` does what is due in either case.
    #[track_caller]
    pub fn file(&mut self, object: impl Into<Object<'s>>) -> Option<RowId> {
        let object = object.into();
        match object.what {
            What::Filed(row) => Some(row),
            What::Lent(row) => {
                // Nothing starts below a field that is not wanted.
                if !self.wanted() {
                    return None;
                }
                let pos = self.child(object.object)?;
                Some(RowId(self.core.arrive(pos, row)))
            }
        }
    }

    /// The position this field's objects go to: the one for object type `object`, or the
    /// field's only one. `None` if it has none such. For a kernel that shares rows, which
    /// has to know where a row can be shared.
    pub fn child(&self, object: Option<ObjectId>) -> Option<Pos> {
        let field = self.field();
        if field.children.is_empty() {
            return None;
        }
        self.core.plan.child_for(field, object).ok()
    }

    /// Fails every row for which a field this effect needs has failed, at the field this
    /// frame reports.
    pub(crate) fn fail_for_needs(&mut self) {
        let (effect, field, position) = (self.effect(), self.field(), self.position());
        for row in 0..self.len() {
            let failed = (0..effect.needs.len()).find(|index| matches!(self.need(*index, row), Needed::Failed));
            if let Some(index) = failed {
                let needed = &position.fields[usize::from(effect.needs[index])].name;
                let _ = self.at(row).fail(format_args!("`{}` could not be resolved because `{needed}` failed", field.name));
            }
        }
    }

    /// Whether nothing has been reported for row `index` yet.
    pub(crate) fn unset(&self, index: usize) -> bool {
        self.core.store.slot(self.number(index), self.field().col).value == Value::Unset
    }

    /// A leaf value, or a list of leaves, for row `index`: `write` encodes it. It is encoded
    /// now, against the declared type. What cannot be decided before the writer knows the
    /// path that leads here, an error or a non-null violation, is stored with the value and
    /// raised when it is written.
    #[inline(never)]
    fn leaf(&mut self, index: usize, write: impl FnOnce(&mut Sink) -> Flow) {
        let (row, field) = (self.number(index), self.field());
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

    fn raw(&mut self, index: usize, raw: Raw<'_>) {
        let (row, col) = (self.number(index), self.field().col);
        let mut errors = raw.errors.into_iter().map(|(message, path)| (message, relative(path))).peekable();
        // A null that comes with its own errors is stored as a failure is: where it may not
        // be null it travels on, and the errors it came with are the ones reported.
        if errors.peek().is_some() && trim(raw.text) == "null" {
            return self.core.store.put_failed(row, col, Value::Null, errors);
        }
        self.leaf(index, |sink| sink.splice(raw.text, raw.trusted));
        self.core.store.add_errors(row, col, errors);
    }

    fn fail(&mut self, index: usize, error: impl Display) {
        let row = self.number(index);
        let raised = std::iter::once((error.to_string(), Vec::new()));
        self.core.store.put_failed(row, self.field().col, Value::Null, raised);
    }

    /// Objects where the field is declared a leaf: a mistake of the resolver, reported like
    /// any other failure of the field.
    #[cold]
    #[inline(never)]
    fn misplaced(&mut self, index: usize, what: &str) {
        let ty = self.field().ty;
        self.fail(index, format_args!("the resolver returned {what} where the field is declared as `{ty}`"));
    }

    /// The row that `object` is: the one it was filed as, or a new one at the position for
    /// its object type.
    #[inline]
    #[track_caller]
    fn arrive(&mut self, object: Object<'s>) -> Result<u32, NoChild> {
        match object.what {
            What::Filed(row) => Ok(row.0),
            What::Lent(row) => {
                let pos = self.core.plan.child_for(self.field(), object.object)?;
                Ok(self.core.arrive(pos, row))
            }
        }
    }

    #[track_caller]
    fn one(&mut self, index: usize, object: Object<'s>) {
        if !self.field().ty.is_object() {
            return self.misplaced(index, "an object");
        }
        match self.arrive(object) {
            Ok(row) => self.put(index, Value::One(row)),
            Err(error) => self.fail(index, error.at(self.field())),
        }
    }

    fn list(&mut self, index: usize, fill: impl FnOnce(&mut Items<'_, 's>) -> Flow) {
        if !self.field().ty.is_object() {
            return self.misplaced(index, "a list of objects");
        }
        let mut items = Items(Listed::File { frame: Frame { core: &mut *self.core, target: self.target }, filing: Filing::Rows { first: 0, len: 0 } });
        // In a frame nothing travels up: what goes wrong with an item is stored with it.
        let _ = fill(&mut items);
        let value = match items.0 {
            Listed::File { filing: Filing::Rows { first, len }, .. } => Value::Run { start: first, len },
            Listed::File { filing: Filing::Items { start }, frame } => {
                let len = frame.core.store.items_len() - start as usize;
                Value::Items { start, len: u32::try_from(len).expect("too many list items") }
            }
            Listed::Write(_) => unreachable!("a list that is stored was made by a frame"),
        };
        self.put(index, value);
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

/// Where the result of one field for one object goes.
///
/// The writer hands one out when it computes a field in place, and the result is written
/// straight into the response. The driver hands one out when the result has to be stored,
/// and the result is filed in a frame. The kernel does the same thing either way, once.
///
/// `'a` is how long the objects it is given must live: as long as the row the kernel read.
pub struct Yield<'y, 'a>(To<'y, 'a>);

enum To<'y, 'a> {
    Write { sink: &'y mut Sink, walk: &'y Walk<'y>, field: &'y Field },
    File { frame: Frame<'y, 'a>, row: usize },
    /// The request does not want the field: what is yielded goes nowhere.
    Nowhere,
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
            To::Nowhere => Ok(()),
        }
    }

    /// No value.
    #[inline]
    pub fn null(self) -> Flow {
        match self.0 {
            To::Write { sink, .. } => sink.null(),
            To::File { mut frame, row } => {
                frame.put(row, Value::Null);
                Ok(())
            }
            To::Nowhere => Ok(()),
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
            To::Nowhere => Ok(()),
        }
    }

    /// One object.
    #[inline]
    #[track_caller]
    pub fn one(self, object: impl Into<Object<'a>>) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.one(sink, field, object.into()),
            To::File { mut frame, row } => {
                frame.one(row, object.into());
                Ok(())
            }
            To::Nowhere => Ok(()),
        }
    }

    /// A list of objects: `fill` gives its items, one after another.
    #[inline]
    pub fn list(self, fill: impl FnOnce(&mut Items<'_, 'a>) -> Flow) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => walk.list(sink, field, fill),
            To::File { mut frame, row } => {
                frame.list(row, fill);
                Ok(())
            }
            To::Nowhere => Ok(()),
        }
    }

    /// A whole value that is JSON text already. See [`Raw`].
    pub fn raw<'t>(self, raw: impl Into<Raw<'t>>) -> Flow {
        let raw = raw.into();
        match self.0 {
            To::Write { sink, .. } => {
                // A null that comes with its own errors is a failure: no other error is due.
                let failed = !raw.errors.is_empty() && trim(raw.text) == "null";
                // Text that is refused says so before the errors that came with it, as it
                // does when the value is stored.
                let flow = if failed { Ok(()) } else { sink.splice(raw.text, raw.trusted) };
                for (message, path) in raw.errors {
                    sink.record_at(&message, &relative(path));
                }
                if failed { sink.null_after_error() } else { flow }
            }
            To::File { mut frame, row } => {
                frame.raw(row, raw);
                Ok(())
            }
            To::Nowhere => Ok(()),
        }
    }

    /// Has the engine hold `value` for as long as the result needs it, and goes on with
    /// `then`, which is lent the value and yields from it: this is how a kernel hands over
    /// objects by value. A result that is written at once is written and the value dropped;
    /// a result that is stored keeps the value until the scope ends.
    #[inline]
    pub fn keep<V: Any + Send + Sync>(self, value: V, then: impl for<'v> FnOnce(&'v V, Yield<'_, 'v>) -> Flow) -> Flow {
        match self.0 {
            To::Write { sink, walk, field } => then(&value, Yield(To::Write { sink, walk, field })),
            To::File { frame, row } => {
                let kept: &'a V = frame.core.owners.keep(value);
                then(kept, Yield(To::File { frame, row }))
            }
            To::Nowhere => Ok(()),
        }
    }
}

/// The items of a list of objects, as its kernel gives them: in order, each an object, a
/// null or a failure.
pub struct Items<'i, 'a>(Listed<'i, 'a>);

enum Listed<'i, 'a> {
    Write(Listing<'i>),
    File { frame: Frame<'i, 'a>, filing: Filing },
}

/// How the items of a list that is being stored have come so far.
enum Filing {
    /// Nothing but new rows. They follow one another in the store, since nothing else
    /// arrives while a list is filled: `len` of them from `first`. No list of items is kept.
    Rows { first: u32, len: u32 },
    /// Item by item, in the store's items from `start`.
    Items { start: u32 },
}

impl Filing {
    /// `count` new rows from `first` are the next items.
    #[inline]
    fn rows(&mut self, core: &mut Core<'_>, first: u32, count: usize) {
        match self {
            Filing::Rows { len: 0, .. } => *self = Filing::Rows { first, len: count as u32 },
            Filing::Rows { len, .. } => *len += count as u32,
            Filing::Items { .. } => core.store.push_rows(first, count),
        }
    }

    /// The next item is something else than a new row.
    fn item(&mut self, core: &mut Core<'_>, item: Item) {
        if let Filing::Rows { first, len } = *self {
            let start = u32::try_from(core.store.items_len()).expect("too many list items");
            core.store.push_rows(first, len as usize);
            *self = Filing::Items { start };
        }
        core.store.push_item(item);
    }
}

impl<'i, 'a> Items<'i, 'a> {
    pub(crate) fn write(listing: Listing<'i>) -> Self {
        Items(Listed::Write(listing))
    }

    /// The listing, back from a kernel that was writing into it.
    pub(crate) fn written(self) -> Listing<'i> {
        match self.0 {
            Listed::Write(listing) => listing,
            Listed::File { .. } => unreachable!("a list that is written was made by the writer"),
        }
    }

    /// An object. One of a type the field was not planned for is an error at this item.
    #[inline]
    #[track_caller]
    pub fn push(&mut self, object: impl Into<Object<'a>>) -> Flow {
        match &mut self.0 {
            Listed::Write(listing) => listing.object(object.into()),
            Listed::File { frame, filing } => {
                let object = object.into();
                match (object.what, frame.arrive(object)) {
                    (What::Lent(_), Ok(row)) => filing.rows(frame.core, row, 1),
                    (What::Filed(_), Ok(row)) => filing.item(frame.core, Item::Row(row)),
                    (_, Err(error)) => {
                        let failed = frame.core.store.item_error(error.at(frame.field()));
                        filing.item(frame.core, Item::Failed(failed));
                    }
                }
                Ok(())
            }
        }
    }

    /// Every object of `objects`, in order: what pushing each of them does, at less cost.
    /// For objects that lie together and name no object type.
    #[inline]
    #[track_caller]
    pub fn extend<C: AnyRow>(&mut self, objects: &'a [C]) -> Flow {
        // No object is handed over, so nothing is asked of the field or of the type.
        if objects.is_empty() {
            return Ok(());
        }
        match &mut self.0 {
            Listed::Write(listing) => listing.objects(objects),
            Listed::File { frame, filing } => {
                let field = frame.field();
                match frame.core.plan.child_for(field, None) {
                    Ok(pos) => {
                        let first = frame.core.arrive_all(pos, objects);
                        filing.rows(frame.core, first, objects.len());
                    }
                    Err(error) => {
                        for _ in objects {
                            let failed = frame.core.store.item_error(error.at(field));
                            filing.item(frame.core, Item::Failed(failed));
                        }
                    }
                }
                Ok(())
            }
        }
    }

    /// A null item.
    pub fn null(&mut self) -> Flow {
        match &mut self.0 {
            Listed::Write(listing) => listing.null(),
            Listed::File { frame, filing } => {
                filing.item(frame.core, Item::Null);
                Ok(())
            }
        }
    }

    /// A failed item: the error is reported at the item's own place.
    pub fn fail(&mut self, error: impl Display) -> Flow {
        match &mut self.0 {
            Listed::Write(listing) => listing.fail(error.to_string()),
            Listed::File { frame, filing } => {
                let failed = frame.core.store.item_error(error.to_string());
                filing.item(frame.core, Item::Failed(failed));
                Ok(())
            }
        }
    }
}
