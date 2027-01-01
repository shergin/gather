//! Binding and planning for Manifold: a GraphQL document meets a schema, and then the code
//! that resolves it.
//!
//! **Binding.** [`OperationSet::bind`] takes a document, as `manifold-syntax` reads it, and a
//! schema, as `manifold-schema` holds it. It checks the document by every validation rule of
//! the specification and resolves every name in it, and returns the document's operations
//! with fields as numbers of the schema, or everything that is wrong ([`ErrorList`]). What
//! comes out is still shaped as it was written: selection sets of fields and fragments.
//!
//! **Planning.** A [`KernelMap`] is the code of a schema: a kernel of `manifold-engine` for
//! each field of each object type. [`KernelMap::plan`] makes of a bound operation an
//! [`OperationPlan`]: for every object type at every place in the response, the fields
//! selected there and the kernels that resolve them, as the engine executes it.
//!
//! Neither reads anything of a request, so both are done once for a document and serve
//! every request that sends it. What a request brings is its variables
//! ([`VariableSet`]), which are checked and made into values before anything runs, and
//! from which the arguments of each field are made ([`ArgumentSet`]).
//!
//! ```text
//! text --parse--> Document --bind--> OperationSet --plan--> OperationPlan --execute--> Response
//!                             ^                      ^                        ^
//!                           Schema               KernelMap               VariableSet
//! ```
//!
//! The parts, each a module with one job:
//!
//! | Module | What it is |
//! |---|---|
//! | `bind` | the walk that checks a document and puts what is right of it on record |
//! | `merge` | whether the fields that share a key can be merged |
//! | `operation` | the bound operations: tables, and the readers that walk them |
//! | `kernels` | the code of a schema: a kernel for each field, a row type for each object type |
//! | `introspection` | the kernels every schema has: it answers questions about itself |
//! | `plan` | the planner, and a plan with what a request needs to run it |
//! | `service` | a request in, a response out: the steps together, with a cache of plans |
//! | `variables` | the variables of a request, made into values of their types |
//! | `arguments` | the arguments of a field, and how a plan makes them for a request |
//! | [`json`] | the JSON that a request gives its variables in, and JSON read as a value |
//! | `error` | what is wrong, and what binding and planning may use |

/// The readme's example, so that it is compiled and run with the documentation tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

mod arguments;
mod bind;
mod error;
mod introspection;
pub mod json;
mod kernels;
mod merge;
mod operation;
mod plan;
mod service;
mod subscription;
mod variables;

pub use arguments::ArgumentSet;
pub use error::{Budget, Error, ErrorList};
// What of the schema's language shows in this crate's own interface: the value of an
// argument, and what an error is given as its extensions.
pub use manifold_schema::Value;
// What of the syntax shows in this crate's own interface.
pub use kernels::{KernelMap, KernelMapBuilder, object_id};
pub use manifold_syntax::{Location, OperationType, Span};
pub use operation::{Argument, Condition, Directive, Field, Fragment, Input, Operation, OperationSet, Selection, SelectionSet, VariableDefinition};
pub use plan::OperationPlan;
pub use service::{Refusal, Reply, Service, ServiceBuilder, Step, Subscription};
pub use subscription::{Event, EventSource, Opening};
pub use variables::VariableSet;
