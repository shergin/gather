//! Measures the whole way of a request in one process: the text of a document in, the bytes of a
//! reply out, through `Service::execute` and `Reply::to_json`. There is no HTTP in it: that is
//! for `sockets`. The scenarios, their data and their resolvers are those of `exec`, each with a
//! schema and a document (`schemas.rs`), and some documents of several sizes are added
//! (`documents.rs`), since what reads and plans a document depends on nothing else.
//!
//! `cargo bench -p manifold-benches --bench pipeline [-- <scenario>]` prints the same rows as
//! `exec`, and takes the same variables of the environment: `SAMPLES`, `SAMPLE_MS`,
//! `PROFILE_EXECUTOR`, `COUNT_EXECUTOR`, which the head of `exec/main.rs` explains. These are its
//! executors:
//!
//! * `cached`: a request whose plan is in the cache, as nearly every request of a server is.
//! * `uncached`: the same with no cache (`ServiceBuilder::cache(0, 0)`), so that every request is
//!   parsed, checked and planned.
//! * `(engine)`: what `exec` calls `manifold`, on the same data: a plan that was put together by
//!   hand, and a response that is the data alone. What `cached` takes more is what the service
//!   adds to the engine.
//!
//! And the steps, each alone (`steps.rs`):
//!
//! * `(find)`: `Service::prepare` for a document whose plan is in the cache.
//! * `(parse)`: `Document::parse`.
//! * `(bind)`: `OperationSet::bind`, which is validation.
//! * `(plan)`: `KernelMap::plan`.
//! * `(variables)`: `VariableSet::read`, from the JSON of a request, or from `null` if it has none.
//! * `(run)`: `OperationPlan::execute`, with a copy of variables that were read before.
//! * `(write)`: `Reply::to_json`.
//!
//! A step is timed with the release of what it made, which a request pays for too. Where `n` is
//! the number of rows, the document is the same for every `n`, and what does not depend on the
//! rows is measured at the first `n` only.

#[path = "../exec/alloc.rs"]
mod alloc;
#[cfg(feature = "attribution")]
#[path = "../exec/attribution.rs"]
mod attribution;
#[path = "../exec/clock.rs"]
mod clock;
#[path = "../exec/data.rs"]
mod data;
mod documents;
#[path = "../exec/harness.rs"]
mod harness;
#[path = "../exec/manifold.rs"]
mod plans;
mod schemas;
mod steps;

use harness::{Case, SIZES, Scenario, block_on, case};

#[global_allocator]
static ALLOC: alloc::Counting = alloc::Counting;

const SCENARIOS: &[Scenario] = &[
    // As `exec` has them: `n` is the number of rows.
    ("flat", schemas::flat, SIZES),
    ("nested-pure", schemas::nested_pure, SIZES),
    ("async-leaf", schemas::async_leaf, SIZES),
    ("async-list", schemas::async_list, SIZES),
    ("async-list-yield", schemas::async_list_yield, SIZES),
    ("load", schemas::load, SIZES),
    ("deep-single-pure", schemas::deep_pure, &[1]),
    ("deep-single-async", schemas::deep_async, &[1]),
    ("staggered", schemas::staggered, SIZES),
    ("staggered-each", schemas::staggered_each, &[1, 10, 100, 1000]),
    ("mixed", schemas::mixed, SIZES),
    ("load-two", schemas::load_two, SIZES),
    // `n` values in the arguments of a field, and as many rows.
    ("arguments-written", documents::arguments_written, SIZES),
    ("arguments-given", documents::arguments_given, SIZES),
    // `n` is what the document has of something, and the data is one row.
    ("document-fields", documents::fields, &[10, 100, 1000, 10_000]),
    ("document-fragments", documents::fragments, &[1, 10, 100, 1000]),
    ("document-repeated", documents::repeated, SIZES),
    ("document-spreads", documents::spreads, &[1, 10, 100]),
];

fn main() {
    harness::run(SCENARIOS);
}
