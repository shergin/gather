//! Owners: the values a request keeps until it ends.
//!
//! An effect returns objects by value. Something has to own them while frames, futures and
//! the writer refer to them, and it has to take new values while those references are live.
//! [`OwnerSet`] is that: an append-only list. A value is added through a shared reference, is
//! never moved afterwards, and is dropped when the list is. The list can be read from any
//! thread, which is what lets a resolver's future borrow from it wherever it is polled.

use std::any::Any;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

type Kept = Box<dyn Any + Send + Sync>;

/// The size of the first bucket. Each bucket is eight times as large as the one before it,
/// so a value's place follows from its number, no bucket ever moves, and there are few of
/// them to set up and to look through for a request that keeps little.
const FIRST: usize = 8;
const BUCKETS: usize = 11;

/// The values a request keeps. Declared before everything that borrows from it, and so
/// dropped after.
pub struct OwnerSet {
    buckets: [OnceLock<Box<[OnceLock<Kept>]>>; BUCKETS],
    len: AtomicUsize,
}

/// A kept value, named by its number. For something that cannot hold a reference to the
/// value, because its own type must not carry the request's lifetime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeptId(u32);

impl Default for OwnerSet {
    fn default() -> Self {
        Self::new()
    }
}

impl OwnerSet {
    pub fn new() -> Self {
        OwnerSet { buckets: [const { OnceLock::new() }; BUCKETS], len: AtomicUsize::new(0) }
    }

    /// The bucket of value number `index`, and its place in that bucket.
    fn place(index: usize) -> (usize, usize) {
        // Bucket `b` holds `FIRST * 8^b` values, and the buckets before it `FIRST * (8^b - 1) / 7`.
        let bucket = ((7 * (index / FIRST) + 1).ilog2() / 3) as usize;
        (bucket, index - FIRST * ((1 << (3 * bucket)) - 1) / 7)
    }

    /// Keeps `value` until the owners are dropped. The reference is to where the value will
    /// stay.
    pub fn keep<T: Any + Send + Sync>(&self, value: T) -> &T {
        self.keep_with_id(value).1
    }

    /// Like [`keep`](Self::keep), and also says how to find the value again by number.
    pub fn keep_with_id<T: Any + Send + Sync>(&self, value: T) -> (KeptId, &T) {
        let index = self.len.fetch_add(1, Relaxed);
        let (bucket, offset) = Self::place(index);
        assert!(bucket < BUCKETS && index < u32::MAX as usize, "too many kept values");
        let slots = self.buckets[bucket].get_or_init(|| (0..FIRST << (3 * bucket)).map(|_| OnceLock::new()).collect());
        let boxed: Kept = Box::new(value);
        if slots[offset].set(boxed).is_err() {
            unreachable!("a number is handed out once");
        }
        let kept = slots[offset].get().and_then(|kept| kept.downcast_ref()).expect("the value was just stored as this type");
        (KeptId(index as u32), kept)
    }

    /// The value kept under `id`, if it is a `T`.
    pub fn get<T: Any>(&self, id: KeptId) -> Option<&T> {
        let (bucket, offset) = Self::place(id.0 as usize);
        self.buckets.get(bucket)?.get()?.get(offset)?.get()?.downcast_ref()
    }
}
