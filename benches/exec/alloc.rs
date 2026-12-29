//! A counting global allocator. Counting is off while timing, so that the timed runs pay
//! only for one predictable branch per call. The benchmark is single-threaded, so plain
//! load + store on relaxed atomics is exact.

// `GlobalAlloc` is an unsafe trait.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[cfg(feature = "mimalloc")]
static INNER: mimalloc::MiMalloc = mimalloc::MiMalloc;
#[cfg(not(feature = "mimalloc"))]
static INNER: std::alloc::System = std::alloc::System;

pub const NAME: &str = if cfg!(feature = "mimalloc") { "mimalloc" } else { "system" };

static ON: AtomicBool = AtomicBool::new(false);
static CALLS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

pub struct Counting;

#[inline]
fn note(size: usize) {
    if ON.load(Relaxed) {
        CALLS.store(CALLS.load(Relaxed) + 1, Relaxed);
        BYTES.store(BYTES.load(Relaxed) + size as u64, Relaxed);
        #[cfg(feature = "attribution")]
        {
            // What the record itself allocates is neither counted nor recorded.
            ON.store(false, Relaxed);
            crate::attribution::record(size);
            ON.store(true, Relaxed);
        }
    }
}

// SAFETY: every call is forwarded unchanged to `INNER`.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        unsafe { INNER.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        unsafe { INNER.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        note(size);
        unsafe { INNER.realloc(ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { INNER.dealloc(ptr, layout) }
    }
}

/// Allocator calls (`alloc` + `realloc`) and bytes requested by one run of `f`.
pub fn count(mut f: impl FnMut()) -> (u64, u64) {
    f(); // Any lazily initialised state is created here.
    CALLS.store(0, Relaxed);
    BYTES.store(0, Relaxed);
    ON.store(true, Relaxed);
    f();
    ON.store(false, Relaxed);
    (CALLS.load(Relaxed), BYTES.load(Relaxed))
}
