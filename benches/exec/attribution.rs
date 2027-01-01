//! Where one request spends: every allocation with its call site, and, with a tracer loaded,
//! the address of every instruction. Built only with the feature `attribution`; run by
//! `attribution/run.sh`, which also makes tables of what is printed here.

// The tracer is loaded with `dlopen` and called through function pointers.
#![allow(unsafe_code)]

use std::backtrace::Backtrace;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::hint::black_box;
use std::sync::Mutex;

use crate::harness::{Scenario, env, select};

static RECORDS: Mutex<Vec<(usize, Backtrace)>> = Mutex::new(Vec::new());

/// Called by the counting allocator, with counting off, for each allocation it counts.
pub fn record(size: usize) {
    RECORDS.lock().unwrap().push((size, Backtrace::force_capture()));
}

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// The functions `trace_begin` and `trace_end` of the library `STEP_LIB`.
fn tracer(path: &str) -> [extern "C" fn(); 2] {
    let path = CString::new(path).unwrap();
    // SAFETY: the library is `attribution/step.c`, whose two functions have this type.
    unsafe {
        let library = dlopen(path.as_ptr(), 2);
        assert!(!library.is_null(), "cannot load {path:?}");
        [c"trace_begin", c"trace_end"].map(|name: &CStr| {
            let function = dlsym(library, name.as_ptr());
            assert!(!function.is_null(), "no {name:?} in {path:?}");
            std::mem::transmute::<*mut c_void, extern "C" fn()>(function)
        })
    }
}

/// Prints the allocations of one request. With `STEP_LIB` set, traces `STEP_REQUESTS` requests
/// in a row instead (default 1), after `STEP_WARMUP` more (default 1000): in a process of its
/// own, because the records would leave the heap in another state than the benchmark does.
pub fn attribute(scenarios: &[Scenario], executor: &str, scenario: Option<&str>) {
    let number = |name, default| env(name, default) as usize;
    let case = select(scenarios, scenario, number("COUNT_N", 1), executor).unwrap_or_else(|e| panic!("{e}"));
    let Ok(library) = std::env::var("STEP_LIB") else {
        // `count` runs the case twice, and counts the second time only.
        let (calls, bytes) = crate::alloc::count(|| drop(black_box((case.run)())));
        println!("total\t{calls}\t{bytes}");
        for (size, trace) in RECORDS.lock().unwrap().iter() {
            println!("allocation\t{size}\n{trace}");
        }
        return;
    };
    let [begin, end] = tracer(&library);
    for _ in 0..number("STEP_WARMUP", 1000) {
        drop(black_box((case.run)()));
    }
    let requests = number("STEP_REQUESTS", 1);
    begin();
    for _ in 0..requests {
        drop(black_box((case.run)()));
    }
    end();
}
