//! Shared by the tests of what changes between two schemas and of what fits one: random schemas
//! with random changes, and random code for them (`schemas`), operations that use everything of a
//! schema once (`operations`), and a run of one operation on two schemas, which tells whether they
//! answer it alike (`running`).
//!
//! A test file that includes this includes `common` as well.

#![allow(dead_code)]

mod operations;
mod running;
mod schemas;

pub use operations::*;
#[allow(unused_imports)]
pub use running::*;
pub use schemas::*;
