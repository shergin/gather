//! Binding for Gather: a GraphQL document meets a schema.
//!
//! [`OperationSet::bind`] takes a document, as `gather-syntax` reads it, and a schema, as
//! `gather-schema` holds it. It checks the document by every validation rule of the
//! specification and resolves every name in it, and returns the document's operations with
//! fields as numbers of the schema, or everything that is wrong ([`ErrorList`]).
//!
//! What comes out is still shaped as it was written: selection sets of fields and
//! fragments. It reads no variable values, so it is made once for a document.
//!
//! The parts, each a module with one job:
//!
//! | Module | What it is |
//! |---|---|
//! | `bind` | the walk that checks a document and puts what is right of it on record |
//! | `merge` | whether the fields that share a key can be merged |
//! | `operation` | the bound operations: tables, and the readers that walk them |
//! | `error` | what is wrong with a document for a schema, and what binding may use |

/// The readme's example, so that it is compiled and run with the documentation tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

mod bind;
mod error;
mod merge;
mod operation;

pub use error::{Budget, Error, ErrorList};
pub use operation::{Argument, Condition, Directive, Field, Fragment, Input, Operation, OperationSet, Selection, SelectionSet, VariableDefinition};
