//! The write phase: one pass over the plan in response order. Pure fields are computed here,
//! straight into the response; stored results are copied out. Key order, conditions,
//! nullability and error paths are applied here and nowhere else.

use crate::exec::Cut;
use crate::frame::{ItemList, Object, What, Yield};
use crate::kernel::{FieldCx, KernelSet};
use crate::plan::{Entry, Field, FieldKind, NoChild, Plan, Pos, Position};
use crate::row::{AnyRow, Row, RowType};
use crate::rule::ask_of;
use crate::scope::Env;
use crate::sink::{Bubble, Cur, ErrorKind, Flow, Raised, Seg, Sink};
use crate::store::{Slot, Store, Value};
use crate::ty::Ty;

/// What the write phase reads. Nothing here changes while a response is written; what
/// changes is the sink, which is handed along.
pub(crate) struct Walk<'w> {
    pub(crate) plan: &'w Plan,
    pub(crate) kernels: &'w KernelSet,
    pub(crate) env: &'w Env<'w>,
    /// What the resolve phase stored. `None` for a plan in which nothing is stored.
    pub(crate) store: Option<&'w Store<'w>>,
    /// The request's true conditions.
    pub(crate) bits: u64,
    /// Why the resolve phase ended before its work was done, if it did. A stored field
    /// that has no value then is one the request did not get to.
    pub(crate) cut: Option<Cut>,
}

/// An object that is being written: where it starts, and what was known before it.
pub(crate) struct Open {
    start: usize,
    seg: Seg,
    errors: usize,
}

impl Open {
    pub(crate) fn new(sink: &Sink) -> Self {
        Open { start: sink.out.len(), seg: sink.cur.seg, errors: sink.errors.len() }
    }

    /// The root object, for a caller that writes its entries one at a time.
    pub(crate) fn root(sink: &mut Sink) -> Self {
        sink.cur = Cur { ty: Ty::OBJECT, seg: Seg::NONE };
        Open::new(sink)
    }

    /// Ends the object. `flow` is what its last entry returned.
    #[inline]
    pub(crate) fn close(self, sink: &mut Sink, flow: Flow) -> Flow {
        if sink.errors.len() != self.errors {
            sink.locate(self.errors, self.seg);
        }
        if flow.is_err() {
            // A violation leaves nothing of the object behind, whoever it is passed to.
            sink.out.truncate(self.start);
            return flow;
        }
        // Every key was written with a leading comma. The first one becomes the brace.
        match sink.out.get_mut(self.start) {
            Some(first) => *first = b'{',
            None => sink.out.push(b'{'),
        }
        sink.out.push(b'}');
        Ok(())
    }

    /// Ends the root object: `data` is `null` if a non-null violation reached the root.
    pub(crate) fn close_root(self, sink: &mut Sink, flow: Flow) {
        if self.close(sink, flow).is_err() {
            sink.out.clear();
            sink.out.extend_from_slice(b"null");
        }
    }
}

impl Walk<'_> {
    /// Writes the root object: `row`, at position `pos`. `stored` is its row number if the
    /// resolve phase ran. `data` is `null` if a non-null violation reaches the root.
    pub(crate) fn root(&self, sink: &mut Sink, pos: Pos, row: Row<'_>, stored: Option<u32>) {
        sink.cur = Cur { ty: Ty::OBJECT, seg: Seg::NONE };
        if self.fields(sink, self.plan.pos(pos), row, stored).is_err() {
            sink.out.clear();
            sink.out.extend_from_slice(b"null");
        }
    }

    /// The fields of one object, in emission order.
    fn fields(&self, sink: &mut Sink, position: &Position, row: Row<'_>, stored: Option<u32>) -> Flow {
        if sink.out.len() > sink.room {
            return sink.overflow();
        }
        let open = Open::new(sink);
        let mut flow = Ok(());
        for entry in &position.entries {
            if position.guarded && !entry.included(self.bits) {
                continue;
            }
            flow = self.entry(sink, position, entry, row, stored);
            if flow.is_err() {
                break;
            }
        }
        open.close(sink, flow)
    }

    /// One entry of an object: its key, then its value. A stored field is read from the
    /// object's row in the store; any other field is pure, and its kernel writes it here.
    ///
    /// Inlined always: this is the body of the loop every field of every object goes through.
    #[inline(always)]
    fn entry(&self, sink: &mut Sink, position: &Position, entry: &Entry, row: Row<'_>, stored: Option<u32>) -> Flow {
        sink.out.extend_from_slice(&entry.key);
        sink.cur = entry.cur;
        let start = sink.out.len();
        sink.mark = start;
        let field = &position.fields[usize::from(entry.field)];
        match field.kind {
            FieldKind::Pure(kernel) if field.plain => {
                let cx = FieldCx { field, env: self.env };
                match cx.failed() {
                    // Arguments that could not be made for this request fail the field, and
                    // its kernel is not called.
                    Some(failure) => Yield::write(sink, self, field).fail(failure.clone()),
                    None => self.kernels.pure_at(kernel).resolve(row, cx, Yield::write(sink, self, field)),
                }
            }
            FieldKind::Pure(kernel) if !field.stored => self.asked(sink, field, kernel, row),
            _ => self.stored(sink, field, stored),
        }?;
        // A kernel that returned without a value and without a violation.
        if sink.out.len() == start {
            return sink.no_value(entry.cur, start);
        }
        Ok(())
    }

    /// A pure field that rules ask about its object before, as `entry` writes one that none do.
    /// Kept out of line, for the same reason as `stored`.
    #[inline(never)]
    fn asked(&self, sink: &mut Sink, field: &Field, kernel: u32, row: Row<'_>) -> Flow {
        let cx = FieldCx { field, env: self.env };
        let failure = cx.failed().cloned().or_else(|| ask_of(&field.asks_of, row, self.env.context).err());
        match failure {
            Some(failure) => Yield::write(sink, self, field).fail(failure),
            None => self.kernels.pure_at(kernel).resolve(row, cx, Yield::write(sink, self, field)),
        }
    }

    /// Entry `index` of the root position, for a root object that is written one field at a
    /// time. Returns `None` if the request does not include the entry.
    pub(crate) fn root_entry(&self, sink: &mut Sink, pos: Pos, index: usize, row: Row<'_>, stored: Option<u32>) -> Option<Flow> {
        let position = self.plan.pos(pos);
        let entry = &position.entries[index];
        entry.included(self.bits).then(|| self.entry(sink, position, entry, row, stored))
    }

    /// A value at a level that may be nullable: if a violation escapes `body`, everything it
    /// wrote is discarded, and then `null` is written or the violation travels on.
    #[inline]
    fn level(&self, sink: &mut Sink, nullable: bool, body: impl FnOnce(&mut Sink) -> Flow) -> Flow {
        let mark = sink.out.len();
        let flow = body(sink);
        if flow.is_err() {
            // A violation leaves nothing of the value behind, whoever it is passed to.
            sink.out.truncate(mark);
            if nullable && !sink.over {
                sink.out.extend_from_slice(b"null");
                return Ok(());
            }
        }
        flow
    }

    /// The fields of `object`, at the position `field` has for it. An object that is lent
    /// is written from where it is, and its type is checked by each pure kernel that reads
    /// it. A row is written as the store has it.
    fn object(&self, sink: &mut Sink, field: &Field, object: Object<'_>) -> Flow {
        match object.what {
            What::Lent(row) => match self.plan.child_for(field, object.object, || Some(row.row_type())) {
                Ok(pos) => {
                    let position = self.plan.pos(pos);
                    match position.refuses(row, self.env.context) {
                        None => self.fields(sink, position, row, None),
                        Some(failure) => {
                            sink.record(failure.into());
                            Err(Bubble::new())
                        }
                    }
                }
                Err(error) => {
                    sink.record(Raised::new(ErrorKind::Mistake, error.at(field)));
                    Err(Bubble::new())
                }
            },
            // A row is written from the position it was filed at, if that is one of this
            // field's. Where nothing is stored there is no row to write: a list at a field
            // without a position is written so.
            What::Filed(row) => {
                let held = match self.store.map(|store| store.row(row.0)) {
                    Some((object, pos)) => self.plan.holds(field, pos).map(|()| (object, pos)),
                    None if field.children.is_empty() => Err(NoChild::Nowhere),
                    None => Err(NoChild::Elsewhere),
                };
                match held {
                    Ok((object, pos)) => self.fields(sink, self.plan.pos(pos), object, Some(row.0)),
                    Err(error) => {
                        sink.record(Raised::new(ErrorKind::Mistake, error.at(field)));
                        Err(Bubble::new())
                    }
                }
            }
        }
    }

    /// One object from a pure kernel, written in place, where the sink stands.
    #[inline]
    pub(crate) fn one(&self, sink: &mut Sink, field: &Field, object: Object<'_>) -> Flow {
        let ty = sink.cur.ty;
        if !ty.is_object() || ty.depth() != 0 {
            return sink.misplaced("an object");
        }
        self.level(sink, ty.nullable(0), |sink| self.object(sink, field, object))
    }

    /// A list from a pure kernel, written in place as `fill` gives its items. The sink
    /// stands at the list; each item is one level deeper in the declared type, with its own
    /// mark and its own path step.
    #[inline]
    pub(crate) fn list<'a>(&self, sink: &mut Sink, field: &Field, fill: impl FnOnce(&mut ItemList<'_, 'a>) -> Flow) -> Flow {
        let (list, mark, errors) = (sink.cur, sink.mark, sink.errors.len());
        if list.ty.depth() == 0 || sink.out.len() != mark {
            return sink.misplaced("a list");
        }
        sink.out.push(b'[');
        let mut items = ItemList::write(Listing { sink: &mut *sink, walk: self, field, item: list.ty.item(), count: 0, open: None, broken: false });
        // What `fill` returns is not looked at. An item that started a violation has lost
        // the list, whatever its kernel made of that, and nothing else has.
        let _ = fill(&mut items);
        let mut listing = items.written();
        listing.settle();
        let lost = listing.broken;
        self.close(sink, list, mark, errors, lost)
    }

    /// Ends a list: the sink stands at the list again, the errors of its items get the
    /// list's own step, and a list that is lost becomes `null` or travels on.
    #[inline]
    fn close(&self, sink: &mut Sink, list: Cur, mark: usize, errors: usize, lost: bool) -> Flow {
        sink.cur = list;
        sink.mark = mark;
        if sink.errors.len() != errors {
            sink.locate(errors, list.seg);
        }
        if lost {
            // The error that started the violation is recorded.
            return sink.null_after_error();
        }
        sink.out.push(b']');
        Ok(())
    }

    /// The object that is row `row` of the store, at the position it arrived at.
    #[inline]
    fn row(&self, sink: &mut Sink, store: &Store<'_>, row: u32) -> Flow {
        let (object, pos) = store.row(row);
        self.fields(sink, self.plan.pos(pos), object, Some(row))
    }

    /// A field whose result the resolve phase stored. Kept out of line: inlined, it crowds the
    /// loop in `fields` that every object's pure fields go through.
    #[inline(never)]
    fn stored(&self, sink: &mut Sink, field: &Field, row: Option<u32>) -> Flow {
        let row = row.unwrap_or_else(|| panic!("stored field `{}` on an object that is not a row of the store", field.name));
        let store = self.store.expect("a stored field implies a store");
        self.value(sink, store, field, store.slot(row, field.col))
    }

    /// A stored value, where the sink stands: a field's, or an item's of a list.
    fn value(&self, sink: &mut Sink, store: &Store<'_>, field: &Field, slot: Slot) -> Flow {
        if slot.errors != 0 {
            for error in store.errors_of(slot) {
                sink.record_at(error.raised.clone(), &error.relative);
            }
        }
        let ty = sink.cur.ty;
        match slot.value {
            Value::Bytes { start, len } => {
                sink.out.extend_from_slice(store.bytes(start, len));
                Ok(())
            }
            Value::One(_) if !ty.is_object() || ty.depth() != 0 => sink.misplaced("an object"),
            Value::One(row) => self.level(sink, ty.nullable(0), |sink| self.row(sink, store, row)),
            Value::Run { .. } | Value::Items { .. } if ty.depth() == 0 => sink.misplaced("a list"),
            Value::Run { start, len } => {
                let item = ty.item();
                if !item.is_object() || item.depth() != 0 {
                    return self.items(sink, len as usize, |sink, _| sink.misplaced("an object"));
                }
                self.items(sink, len as usize, |sink, index| self.level(sink, item.nullable(0), |sink| self.row(sink, store, start + index as u32)))
            }
            Value::Items { start, len } => {
                let items = store.items(start, len);
                self.items(sink, items.len(), |sink, index| self.value(sink, store, field, items[index]))
            }
            Value::Violation => Err(Bubble::new()),
            Value::Null if slot.errors != 0 => sink.null_after_error(),
            Value::Null => sink.null(),
            Value::Unset => match self.cut {
                Some(cut) => sink.raise(ErrorKind::Cut, unresolved(field, cut)),
                None => sink.raise(ErrorKind::Mistake, format_args!("field `{}` was not resolved", field.name)),
            },
        }
    }

    /// A stored list of `len` items, where the sink stands: `item` writes each, with the
    /// sink standing at it.
    #[inline]
    fn items(&self, sink: &mut Sink, len: usize, mut item: impl FnMut(&mut Sink, usize) -> Flow) -> Flow {
        let (list, mark, errors) = (sink.cur, sink.mark, sink.errors.len());
        let ty = list.ty.item();
        sink.out.push(b'[');
        let mut lost = false;
        for index in 0..len {
            if index > 0 {
                sink.out.push(b',');
            }
            sink.cur = Cur { ty, seg: Seg::index(index) };
            sink.mark = sink.out.len();
            if item(sink, index).is_err() {
                lost = true;
                break;
            }
        }
        self.close(sink, list, mark, errors, lost)
    }
}

/// Entry `index` of the root position `pos`, for a request that was cut short before or at
/// the entry's turn: its key, and in place of its value the error that says so. Returns
/// `None` if the request, whose true conditions are `bits`, does not include the entry.
pub(crate) fn cut_entry(plan: &Plan, bits: u64, sink: &mut Sink, pos: Pos, index: usize, cut: Cut) -> Option<Flow> {
    let position = plan.pos(pos);
    let entry = &position.entries[index];
    entry.included(bits).then(|| {
        sink.out.extend_from_slice(&entry.key);
        sink.cur = entry.cur;
        sink.mark = sink.out.len();
        sink.short = true;
        match cut {
            Cut::Bytes => sink.overflow(),
            _ => sink.raise(ErrorKind::Cut, unresolved(&position.fields[usize::from(entry.field)], cut)),
        }
    })
}

/// What is said of a field that a request did not get to before it was cut short.
fn unresolved(field: &Field, cut: Cut) -> String {
    format!("field `{}` was not resolved: {cut}", field.name)
}

/// A list that is being written: the sink, and how far the list has got.
pub(crate) struct Listing<'i> {
    sink: &'i mut Sink,
    walk: &'i Walk<'i>,
    field: &'i Field,
    /// The declared type of the items.
    item: Ty,
    count: usize,
    /// Where the item that was last asked for starts, until it is known to have been given.
    open: Option<usize>,
    /// Whether an item has started a violation. The list is lost then, and the rest of its
    /// items go nowhere.
    broken: bool,
}

impl<'i> Listing<'i> {
    /// Accounts for the item that was last asked for. One that was not given is no item.
    #[inline]
    fn settle(&mut self) {
        if let Some(start) = self.open.take() {
            if !self.broken && self.sink.out.len() == start {
                self.count -= 1;
                if self.count > 0 {
                    self.sink.out.pop();
                }
            }
        }
    }

    /// The sink stands at the next item: a comma, its path step, its type and its mark.
    #[inline]
    fn begin(&mut self) {
        self.settle();
        if self.count > 0 {
            self.sink.out.push(b',');
        }
        self.sink.cur = Cur { ty: self.item, seg: Seg::index(self.count) };
        self.sink.mark = self.sink.out.len();
        self.count += 1;
        self.open = Some(self.sink.mark);
    }

    /// Where the next item goes.
    #[inline]
    pub(crate) fn item<'a>(&mut self) -> Yield<'_, 'a> {
        if self.broken {
            return Yield::nowhere();
        }
        self.begin();
        Yield::write_item(&mut *self.sink, self.walk, self.field, &mut self.broken)
    }

    /// Objects of one type that lie together, each an item: one position for them all.
    #[inline]
    pub(crate) fn objects<C: AnyRow>(&mut self, objects: &[C]) -> Flow {
        let (walk, field, item) = (self.walk, self.field, self.item);
        let child = if item.is_object() && item.depth() == 0 { walk.plan.child_for(field, None, || Some(RowType::of::<C>())).ok() } else { None };
        // Where rules ask about each object, each comes there by itself.
        let child = child.map(|pos| walk.plan.pos(pos)).filter(|position| position.rules.is_none());
        for object in objects {
            if self.broken {
                break;
            }
            self.begin();
            let flow = match child {
                Some(position) => walk.level(self.sink, item.nullable(0), |sink| walk.fields(sink, position, Row::of(object), None)),
                // Each of them is told why it does not fit, or may not be there.
                None => walk.one(self.sink, field, object.into()),
            };
            self.broken = flow.is_err();
        }
        if self.broken { Err(Bubble::new()) } else { Ok(()) }
    }
}
