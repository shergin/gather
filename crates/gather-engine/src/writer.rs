//! The write phase: one pass over the plan in response order. Pure fields are computed here,
//! straight into the response; stored results are copied out. Key order, conditions,
//! nullability and error paths are applied here and nowhere else.

use crate::frame::{Items, Object, What, Yield};
use crate::kernel::{FieldCx, Kernels};
use crate::plan::{Entry, Field, FieldKind, Plan, Pos, Position};
use crate::row::{AnyRow, Row};
use crate::scope::Env;
use crate::sink::{Bubble, Cur, Flow, Seg, Sink};
use crate::store::{Item, Store, Value};
use crate::ty::Ty;

/// What the write phase reads. Nothing here changes while a response is written; what
/// changes is the sink, which is handed along.
pub(crate) struct Walk<'w> {
    pub(crate) plan: &'w Plan,
    pub(crate) kernels: &'w Kernels,
    pub(crate) env: &'w Env<'w>,
    /// What the resolve phase stored. `None` for a plan in which nothing is stored.
    pub(crate) store: Option<&'w Store<'w>>,
    /// The request's true conditions.
    pub(crate) bits: u64,
}

/// Objects where the declared type has none, or a list of them where it has one object or a
/// leaf: a mistake of the resolver, reported like any other failure of the field.
#[cold]
#[inline(never)]
fn misplaced(sink: &mut Sink, field: &Field, what: &str) -> Flow {
    sink.error(format_args!("the resolver returned {what} where the field is declared as `{}`", field.ty))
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
        if self.fields(sink, pos, row, stored).is_err() {
            sink.out.clear();
            sink.out.extend_from_slice(b"null");
        }
    }

    /// The fields of one object, in emission order.
    fn fields(&self, sink: &mut Sink, pos: Pos, row: Row<'_>, stored: Option<u32>) -> Flow {
        let position = self.plan.pos(pos);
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
            FieldKind::Pure(kernel) if !field.stored => self.kernels.pure_at(kernel).resolve(row, FieldCx { field, env: self.env }, Yield::write(sink, self, field)),
            _ => self.stored(sink, field, stored),
        }?;
        // A kernel that returned without a value and without a violation.
        if sink.out.len() == start {
            return sink.no_value(entry.cur, start);
        }
        Ok(())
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
            if nullable {
                sink.out.extend_from_slice(b"null");
                return Ok(());
            }
        }
        flow
    }

    /// A list of objects that was stored: a mark for the list, and a mark and a path step
    /// for each item. The list's own step is added to the errors of its items afterwards.
    #[inline]
    fn items(&self, sink: &mut Sink, ty: Ty, len: usize, mut item: impl FnMut(&mut Sink, usize) -> Flow) -> Flow {
        let item_nullable = ty.nullable(1);
        self.level(sink, ty.nullable(0), |sink| {
            let (key, errors) = (sink.cur.seg, sink.errors.len());
            sink.out.push(b'[');
            let mut flow = Ok(());
            for index in 0..len {
                if index > 0 {
                    sink.out.push(b',');
                }
                sink.cur.seg = Seg::index(index);
                flow = self.level(sink, item_nullable, |sink| item(sink, index));
                if flow.is_err() {
                    break;
                }
            }
            if sink.errors.len() != errors {
                sink.locate(errors, key);
            }
            flow?;
            sink.out.push(b']');
            Ok(())
        })
    }

    /// The fields of `object`, at the position `field` has for it. An object that is lent
    /// is written from where it is, and its type is checked by each pure kernel that reads
    /// it. A row is written as the store has it.
    fn object(&self, sink: &mut Sink, field: &Field, object: Object<'_>) -> Flow {
        match object.what {
            What::Lent(row) => match self.plan.child_for(field, object.object) {
                Ok(pos) => self.fields(sink, pos, row, None),
                Err(error) => {
                    sink.record(error.at(field));
                    Err(Bubble::new())
                }
            },
            What::Filed(row) => self.row(sink, self.store.expect("a row was yielded in a scope that stores nothing"), row.0),
        }
    }

    /// One object from a pure field, written in place.
    #[inline]
    pub(crate) fn one(&self, sink: &mut Sink, field: &Field, object: Object<'_>) -> Flow {
        if !field.ty.is_object() || field.ty.depth() != 0 {
            return misplaced(sink, field, "an object");
        }
        self.level(sink, field.ty.nullable(0), |sink| self.object(sink, field, object))
    }

    /// A list of objects from a pure field, written in place as `fill` gives its items.
    #[inline]
    pub(crate) fn list<'a>(&self, sink: &mut Sink, field: &Field, fill: impl FnOnce(&mut Items<'_, 'a>) -> Flow) -> Flow {
        if !field.ty.is_object() || field.ty.depth() != 1 {
            return misplaced(sink, field, "a list of objects");
        }
        self.level(sink, field.ty.nullable(0), |sink| {
            let (key, errors) = (sink.cur.seg, sink.errors.len());
            sink.out.push(b'[');
            let mut items = Items::write(Listing { sink: &mut *sink, walk: self, field, count: 0, broken: false });
            let flow = fill(&mut items);
            // An item that started a violation has lost the list, whatever its kernel made
            // of that.
            let broken = items.written().broken;
            if sink.errors.len() != errors {
                sink.locate(errors, key);
            }
            if broken || flow.is_err() {
                return Err(Bubble::new());
            }
            sink.out.push(b']');
            Ok(())
        })
    }

    /// The object that is row `row` of the store, at the position it arrived at.
    #[inline]
    fn row(&self, sink: &mut Sink, store: &Store<'_>, row: u32) -> Flow {
        let (object, pos) = store.row(row);
        self.fields(sink, pos, object, Some(row))
    }

    /// One item of a list that was stored item by item. A null or failed item is reported
    /// as a violation, which the caller turns into `null` if items are nullable.
    fn item(&self, sink: &mut Sink, store: &Store<'_>, ty: Ty, item: Item) -> Flow {
        match item {
            Item::Row(row) => self.row(sink, store, row),
            Item::Failed(error) => {
                sink.record_at(&store.error(error).message, &[]);
                Err(Bubble::new())
            }
            Item::Null => {
                if !ty.nullable(1) {
                    sink.record("a non-null list item resolved to null".to_owned());
                }
                Err(Bubble::new())
            }
        }
    }

    /// A field whose result the resolve phase stored. Kept out of line: inlined, it crowds the
    /// loop in `fields` that every object's pure fields go through.
    #[inline(never)]
    fn stored(&self, sink: &mut Sink, field: &Field, row: Option<u32>) -> Flow {
        let row = row.unwrap_or_else(|| panic!("stored field `{}` on an object that is not a row of the store", field.name));
        let store = self.store.expect("a stored field implies a store");
        let slot = store.slot(row, field.col);
        if slot.errors != 0 {
            for error in store.errors_of(slot) {
                sink.record_at(&error.message, &error.relative);
            }
        }
        match slot.value {
            Value::Bytes { start, len } => {
                sink.out.extend_from_slice(store.bytes(start, len));
                Ok(())
            }
            Value::One(_) if !field.ty.is_object() || field.ty.depth() != 0 => misplaced(sink, field, "an object"),
            Value::Run { .. } | Value::Items { .. } if !field.ty.is_object() || field.ty.depth() != 1 => misplaced(sink, field, "a list of objects"),
            Value::One(row) => self.level(sink, field.ty.nullable(0), |sink| self.row(sink, store, row)),
            Value::Run { start, len } => self.items(sink, field.ty, len as usize, |sink, index| self.row(sink, store, start + index as u32)),
            Value::Items { start, len } => {
                let items = store.items(start, len);
                self.items(sink, field.ty, items.len(), |sink, index| self.item(sink, store, field.ty, items[index]))
            }
            Value::Violation => Err(Bubble::new()),
            Value::Null if slot.errors != 0 => sink.null_after_error(),
            Value::Null => sink.null(),
            Value::Unset => {
                sink.record(format!("field `{}` was not resolved", field.name));
                sink.null_after_error()
            }
        }
    }
}

/// A list of objects that is being written: the sink, and how far the list has got.
pub(crate) struct Listing<'i> {
    sink: &'i mut Sink,
    walk: &'i Walk<'i>,
    field: &'i Field,
    count: usize,
    /// Whether an item has started a violation. The list is lost then, and the rest of its
    /// items go nowhere.
    broken: bool,
}

impl Listing<'_> {
    /// The next item: a comma, its path step, and its own level of the declared type.
    #[inline]
    fn item(&mut self, body: impl FnOnce(&Walk<'_>, &mut Sink) -> Flow) -> Flow {
        if self.broken {
            return Err(Bubble::new());
        }
        if self.count > 0 {
            self.sink.out.push(b',');
        }
        self.sink.cur.seg = Seg::index(self.count);
        self.count += 1;
        let walk = self.walk;
        let flow = walk.level(self.sink, self.field.ty.nullable(1), |sink| body(walk, sink));
        self.broken = flow.is_err();
        flow
    }

    #[inline]
    pub(crate) fn object(&mut self, object: Object<'_>) -> Flow {
        let field = self.field;
        self.item(|walk, sink| walk.object(sink, field, object))
    }

    /// Objects of one type that lie together: one position for them all.
    #[inline]
    pub(crate) fn objects<C: AnyRow>(&mut self, objects: &[C]) -> Flow {
        let (walk, field) = (self.walk, self.field);
        match walk.plan.child_for(field, None) {
            Ok(pos) => objects.iter().try_for_each(|object| self.item(|walk, sink| walk.fields(sink, pos, Row::of(object), None))),
            // Each of them is told why.
            Err(_) => objects.iter().try_for_each(|object| self.object(object.into())),
        }
    }

    pub(crate) fn null(&mut self) -> Flow {
        let nullable = self.field.ty.nullable(1);
        self.item(|_, sink| {
            if !nullable {
                sink.record("a non-null list item resolved to null".to_owned());
            }
            Err(Bubble::new())
        })
    }

    pub(crate) fn fail(&mut self, error: String) -> Flow {
        self.item(|_, sink| {
            sink.record(error);
            Err(Bubble::new())
        })
    }
}
