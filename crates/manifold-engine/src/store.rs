//! The store: what the resolve phase found, for the write phase to read.
//!
//! Objects that need something stored are *rows*, numbered in the order they arrive, whatever
//! their position. For each row the store holds the object, its position, and one [`Slot`]
//! per stored field of that position. A frame is a list of row numbers.
//!
//! Everything is addressed by numbers, so nothing here refers to anything else by reference
//! except the rows themselves, and the whole store is a handful of vectors.

use crate::plan::{Plan, Pos};
use crate::row::Row;
use crate::sink::{Raised, Rel, Sink};
use crate::spare::{Spare, emptied};

/// What a stored field holds for one row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Value {
    /// Not resolved.
    Unset,
    Null,
    /// A non-null violation inside the value: it leaves no value and travels on.
    Violation,
    /// An encoded value: where it is in the store's bytes.
    Bytes {
        start: u32,
        len: u32,
    },
    /// One object: a row.
    One(u32),
    /// A list of objects that are rows one after another: the first, and how many.
    Run {
        start: u32,
        len: u32,
    },
    /// A list item by item: where its items are in the store's items. An item is a value
    /// like a field's: null, failed, encoded, an object, or a list again.
    Items {
        start: u32,
        len: u32,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Slot {
    pub(crate) value: Value,
    /// The first error stored for this slot, as its index plus one; 0 if there is none.
    pub(crate) errors: u32,
}

pub(crate) const UNSET: Slot = Slot { value: Value::Unset, errors: 0 };

/// An error raised while a field was resolved, kept until the writer reaches the field and
/// knows the path that leads to it.
pub(crate) struct StoredError {
    pub(crate) raised: Raised,
    /// The path below the field, outermost first.
    pub(crate) relative: Vec<Rel>,
    /// Whether the next stored error belongs to the same slot.
    more: bool,
}

/// No row.
const NONE: u32 = u32::MAX;

/// One row of the scope.
pub(crate) struct Stored<'s> {
    row: Row<'s>,
    pos: Pos,
    /// Where the row's slots start.
    slots: u32,
    /// The next row of the same position that is in no frame yet.
    next: u32,
}

pub(crate) struct Store<'s> {
    /// Every row, in arrival order.
    rows: Vec<Stored<'s>>,
    /// Every slot. A row's slots are consecutive.
    slots: Vec<Slot>,
    /// Row numbers, frame by frame: every row in the frame that it arrived for, and again in each
    /// part of that frame that was made for one field.
    frames: Vec<u32>,
    /// By position: the first and the last of its rows that are in no frame yet.
    waiting: Vec<(u32, u32)>,
    /// Encodes the leaf values of stored fields. Its buffer holds them all.
    pub(crate) encoder: Sink,
    /// The items of the lists that are stored item by item. A list's items are consecutive.
    items: Vec<Slot>,
    /// The items of the lists that are being filled, innermost last: a list's items move to
    /// `items` together when it is complete, so that lists inside it do not come between.
    pending: Vec<Slot>,
    errors: Vec<StoredError>,
}

impl<'s> Store<'s> {
    /// A store for a scope of `plan`, in the vectors of `spare`, which are empty.
    pub(crate) fn new(plan: &Plan, spare: &mut Spare) -> Self {
        // Room for one row at every position: what a request needs that touches one object
        // per level.
        let positions = plan.positions.len();
        let width = plan.positions.iter().map(|position| position.width).sum();
        let mut store = Store {
            rows: std::mem::take(&mut spare.rows),
            slots: std::mem::take(&mut spare.slots),
            frames: std::mem::take(&mut spare.frames),
            waiting: std::mem::take(&mut spare.waiting),
            encoder: Sink::new(0),
            items: std::mem::take(&mut spare.items),
            pending: std::mem::take(&mut spare.pending),
            errors: Vec::new(),
        };
        store.encoder.out = std::mem::take(&mut spare.encoded);
        store.encoder.enumerations.clone_from(&plan.enumerations);
        store.rows.reserve(positions);
        store.slots.reserve(width);
        store.frames.reserve(positions);
        store.waiting.resize(positions, (NONE, NONE));
        store
    }

    /// Hands the store's vectors to `spare`, emptied, for another scope. The store is not
    /// used again.
    pub(crate) fn give(&mut self, spare: &mut Spare) {
        fn empty<T>(vector: &mut Vec<T>) -> Vec<T> {
            vector.clear();
            std::mem::take(vector)
        }
        spare.rows = emptied(std::mem::take(&mut self.rows));
        spare.slots = empty(&mut self.slots);
        spare.frames = empty(&mut self.frames);
        spare.waiting = empty(&mut self.waiting);
        spare.encoded = empty(&mut self.encoder.out);
        spare.items = empty(&mut self.items);
        spare.pending = empty(&mut self.pending);
    }

    /// How many rows there are.
    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    /// `row` arrives at `pos`, whose rows have `width` slots each. Returns its number, and
    /// whether the position had no rows waiting for a frame until now.
    pub(crate) fn arrive(&mut self, pos: Pos, width: usize, row: Row<'s>) -> (u32, bool) {
        let (number, slots) = (self.rows.len(), self.slots.len());
        assert!(number < (NONE - 1) as usize && slots < NONE as usize - width, "too many rows in one scope");
        self.slots.extend(std::iter::repeat_n(UNSET, width));
        self.rows.push(Stored { row, pos, slots: slots as u32, next: NONE });
        let number = number as u32;
        let waiting = &mut self.waiting[pos.index()];
        let newly = waiting.0 == NONE;
        if newly {
            waiting.0 = number;
        } else {
            self.rows[waiting.1 as usize].next = number;
        }
        self.waiting[pos.index()].1 = number;
        (number, newly)
    }

    /// Like [`arrive`](Self::arrive), for rows that arrive together. Returns the number of
    /// the first; the others follow it.
    pub(crate) fn arrive_all(&mut self, pos: Pos, width: usize, rows: impl ExactSizeIterator<Item = Row<'s>>) -> (u32, bool) {
        let (first, slots, count) = (self.rows.len(), self.slots.len(), rows.len());
        if count == 0 {
            return (first as u32, false);
        }
        assert!(first + count < NONE as usize && slots + count * width < NONE as usize, "too many rows in one scope");
        self.slots.resize(slots + count * width, UNSET);
        // Each row is chained to the one after it; the last one's link is cut below.
        let stored = |(at, row)| Stored { row, pos, slots: (slots + at * width) as u32, next: (first + at + 1) as u32 };
        self.rows.extend(rows.enumerate().map(stored));
        let (first, last) = (first as u32, self.rows.len() as u32 - 1);
        self.rows[last as usize].next = NONE;
        let waiting = &mut self.waiting[pos.index()];
        let newly = waiting.0 == NONE;
        if newly {
            waiting.0 = first;
        } else {
            self.rows[waiting.1 as usize].next = first;
        }
        self.waiting[pos.index()].1 = last;
        (first, newly)
    }

    /// Makes a frame of the rows of `pos` that are in none yet. Returns where the frame
    /// starts in the list of frames, and how many rows it has.
    pub(crate) fn open(&mut self, pos: Pos) -> (u32, u32) {
        let start = self.frames.len();
        // Every row ends up in one frame, so this is all the room the list still needs, but for
        // parts of frames. Those that were made already are more than rows, and count against it.
        self.frames.reserve(self.rows.len().saturating_sub(start));
        let mut row = std::mem::replace(&mut self.waiting[pos.index()], (NONE, NONE)).0;
        while row != NONE {
            self.frames.push(row);
            row = self.rows[row as usize].next;
        }
        (start as u32, (self.frames.len() - start) as u32)
    }

    /// Makes a frame of `rows`, which are some of the rows of another frame, for the work of one
    /// field. Returns where it starts in the list of frames.
    pub(crate) fn part(&mut self, rows: &[u32]) -> u32 {
        let start = self.frames.len();
        self.frames.extend_from_slice(rows);
        u32::try_from(start).expect("too many rows in the frames of one scope")
    }

    /// The row number at place `at` of the list of frames.
    #[inline]
    pub(crate) fn framed(&self, at: u32) -> u32 {
        self.frames[at as usize]
    }

    /// Row number `row`: the object, and its position.
    #[inline]
    pub(crate) fn row(&self, row: u32) -> (Row<'s>, Pos) {
        let stored = &self.rows[row as usize];
        (stored.row, stored.pos)
    }

    /// The position that row number `row` arrived at.
    #[inline]
    pub(crate) fn at(&self, row: u32) -> Pos {
        self.rows[row as usize].pos
    }

    #[inline]
    pub(crate) fn slot(&self, row: u32, col: usize) -> Slot {
        self.slots[self.rows[row as usize].slots as usize + col]
    }

    #[inline]
    fn slot_mut(&mut self, row: u32, col: usize) -> &mut Slot {
        &mut self.slots[self.rows[row as usize].slots as usize + col]
    }

    /// Stores what one field holds for one row.
    #[inline]
    pub(crate) fn set(&mut self, row: u32, col: usize, slot: Slot) {
        *self.slot_mut(row, col) = slot;
    }

    /// Stores the errors that were raised while one value was resolved, in order. Returns
    /// what the value's slot says of them.
    pub(crate) fn errors(&mut self, errors: impl Iterator<Item = (Raised, Vec<Rel>)>) -> u32 {
        let first = self.errors.len();
        self.errors.extend(errors.map(|(raised, relative)| StoredError { raised, relative, more: true }));
        if self.errors.len() == first {
            return 0;
        }
        self.errors.last_mut().expect("an error was just stored").more = false;
        u32::try_from(first + 1).expect("too many errors")
    }

    /// Adds errors to a value that was just made. They follow the errors it has, which are
    /// the last ones stored.
    pub(crate) fn more_errors(&mut self, slot: &mut Slot, errors: impl Iterator<Item = (Raised, Vec<Rel>)>) {
        let first = self.errors.len();
        let added = self.errors(errors);
        if added == 0 {
            return;
        }
        if slot.errors == 0 {
            slot.errors = added;
        } else {
            self.errors[first - 1].more = true;
        }
    }

    /// The errors stored for `slot`, in the order they were raised.
    pub(crate) fn errors_of(&self, slot: Slot) -> impl Iterator<Item = &StoredError> {
        let first = (slot.errors as usize).checked_sub(1);
        let mut more = first.is_some();
        self.errors[first.unwrap_or(self.errors.len())..].iter().take_while(move |error| std::mem::replace(&mut more, error.more))
    }

    /// The encoded value at `start`.
    #[inline]
    pub(crate) fn bytes(&self, start: u32, len: u32) -> &[u8] {
        &self.encoder.out[start as usize..][..len as usize]
    }

    /// How many items are pending: where the items of a list that starts now begin.
    pub(crate) fn pending(&self) -> usize {
        self.pending.len()
    }

    /// The next item of the list that is being filled.
    pub(crate) fn pend(&mut self, item: Slot) {
        self.pending.push(item);
    }

    /// `count` rows from `first` on, as the next items of the list that is being filled.
    pub(crate) fn pend_rows(&mut self, first: u32, count: usize) {
        self.pending.extend((first..first + count as u32).map(|row| Slot { value: Value::One(row), errors: 0 }));
    }

    /// The list whose pending items start at `base` is complete: its items are stored.
    /// Returns the list as a value.
    pub(crate) fn settle(&mut self, base: usize) -> Value {
        let start = u32::try_from(self.items.len()).expect("too many list items");
        let len = u32::try_from(self.pending.len() - base).expect("too many list items");
        self.items.extend(self.pending.drain(base..));
        Value::Items { start, len }
    }

    pub(crate) fn items(&self, start: u32, len: u32) -> &[Slot] {
        &self.items[start as usize..][..len as usize]
    }
}
