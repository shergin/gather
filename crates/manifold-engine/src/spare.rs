//! Working memory that outlives a scope.
//!
//! A scope works in a handful of vectors: its rows and their slots, its frames, what it has
//! encoded, what waits. A small request spends more on getting that memory and giving it
//! back than on using it. So a thread keeps the vectors of the scopes that ended on it,
//! emptied, for the scopes that start on it.
//!
//! What a thread keeps is bounded: a few sets, and no vector that has grown large. A scope
//! that finds no set starts with empty vectors, and nothing else about it differs.

use std::cell::RefCell;

use crate::frame::Target;
use crate::plan::Pos;
use crate::store::{Slot, Stored};

/// How many sets a thread keeps. Scopes that are in flight together each have their own, so
/// this is how many of them can end and still find their vectors kept.
const SETS: usize = 8;

/// A vector with room for more elements than this is not kept, nor are more bytes than
/// [`BYTES`] of what was encoded. A set is then some twenty kilobytes at most, and usually
/// a few hundred bytes: it is the small requests that this is for.
const SMALL: usize = 128;
const BYTES: usize = 4096;

/// The vectors of one scope, with nothing in them.
#[derive(Default)]
pub(crate) struct Spare {
    pub(crate) rows: Vec<Stored<'static>>,
    pub(crate) slots: Vec<Slot>,
    pub(crate) frames: Vec<u32>,
    pub(crate) waiting: Vec<(u32, u32)>,
    pub(crate) encoded: Vec<u8>,
    pub(crate) items: Vec<Slot>,
    pub(crate) pending: Vec<Slot>,
    pub(crate) dirty: Vec<Pos>,
    pub(crate) deferred: Vec<Target>,
    pub(crate) woken: Vec<u32>,
    pub(crate) yielded: Vec<u32>,
}

thread_local! {
    static KEPT: RefCell<Vec<Spare>> = const { RefCell::new(Vec::new()) };
}

impl Spare {
    /// A set this thread kept, or an empty one.
    pub(crate) fn take() -> Spare {
        // While a thread ends it has nothing kept any more: the scope starts empty.
        KEPT.try_with(|kept| kept.borrow_mut().pop()).ok().flatten().unwrap_or_default()
    }

    /// Keeps the set for a scope that starts on this thread. Every vector is empty.
    pub(crate) fn keep(mut self) {
        small(&mut self.rows, SMALL);
        small(&mut self.slots, SMALL);
        small(&mut self.frames, SMALL);
        small(&mut self.waiting, SMALL);
        small(&mut self.encoded, BYTES);
        small(&mut self.items, SMALL);
        small(&mut self.pending, SMALL);
        small(&mut self.dirty, SMALL);
        small(&mut self.deferred, SMALL);
        small(&mut self.woken, SMALL);
        small(&mut self.yielded, SMALL);
        // While a thread ends, or when it has its sets, this one is dropped.
        let _ = KEPT.try_with(|kept| {
            let mut kept = kept.borrow_mut();
            if kept.len() < SETS {
                kept.push(self);
            }
        });
    }
}

/// Lets go of a vector that has grown beyond `most` elements.
fn small<T>(vector: &mut Vec<T>, most: usize) {
    debug_assert!(vector.is_empty(), "what is kept for another scope holds nothing of this one");
    if vector.capacity() > most {
        *vector = Vec::new();
    }
}

/// `vector`, emptied, as a vector of another type of the same layout: of rows that live for
/// another scope. Its memory goes with it where the standard library collects in place,
/// which it does for a mapping that keeps the layout; where it does not, the result is
/// simply a new empty vector.
pub(crate) fn emptied<T, U>(mut vector: Vec<T>) -> Vec<U> {
    vector.clear();
    vector.into_iter().map(|_| unreachable!("the vector is empty")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_emptied_vector_keeps_its_memory() {
        let mut rows: Vec<(u64, u32)> = Vec::with_capacity(100);
        rows.push((1, 2));
        let (at, room) = (rows.as_ptr() as usize, rows.capacity());
        let again: Vec<(u64, u32)> = emptied(rows);
        assert!(again.is_empty());
        assert_eq!((again.as_ptr() as usize, again.capacity()), (at, room));
    }

    #[test]
    fn a_thread_keeps_a_few_small_sets() {
        std::thread::spawn(|| {
            assert_eq!(Spare::take().slots.capacity(), 0);
            let set = |room| Spare { slots: Vec::with_capacity(room), ..Spare::default() };
            // A small one is kept as it is; one that has grown large is kept without what grew.
            set(100).keep();
            assert!(Spare::take().slots.capacity() >= 100);
            set(SMALL + 1).keep();
            assert_eq!(Spare::take().slots.capacity(), 0);
            // No more than `SETS` are kept.
            for _ in 0..SETS + 3 {
                set(100).keep();
            }
            let kept = (0..SETS + 3).filter(|_| Spare::take().slots.capacity() >= 100).count();
            assert_eq!(kept, SETS);
        })
        .join()
        .unwrap();
    }
}
