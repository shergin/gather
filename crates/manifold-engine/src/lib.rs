//! The execution core of Manifold, a GraphQL engine.
//!
//! This crate runs a [`Plan`]: what to do for one operation, as plain data. It knows nothing
//! of Rust types that back a schema, of resolvers as a user writes them, or of documents.
//! User code reaches it as *kernels* ([`PureKernel`], [`EffectKernel`]) kept in a
//! [`KernelSet`].
//!
//! The model:
//!
//! * **Resolve.** Effects run once per *frame*: the objects that arrived together at one
//!   position. Their results are stored. An effect is any field that may suspend or wants
//!   its parents together; the word means "runs once per frame", not "has side effects".
//! * **Write.** Pure fields run when the writer reaches them, straight into the response.
//!
//! A field's result is stored if something other than the writer needs it, or if it cannot
//! be computed when the writer arrives. Everything else is computed in place.
//!
//! The parts, each a module with one job:
//!
//! | Module | What it is |
//! |---|---|
//! | `plan` | positions, their fields and what is stored: immutable tables |
//! | `kernel` | the two kernel traits, batchers, and the table that holds kernels |
//! | `rule` | what has to say yes before something is read |
//! | `row` | objects with their Rust type erased, checked when read |
//! | `owners` | the values a request keeps until it ends |
//! | `store` | what the resolve phase found: one table of rows, a slot per stored field |
//! | `tasks` | work that is waiting, each with a waker of its own |
//! | `driver` | the resolve phase: frames, and the rule for when work starts |
//! | `frame` | what a kernel sees of all that |
//! | `spare` | the vectors of a scope, kept by a thread for the next one |
//! | `spawn` | futures as tasks |
//! | `ty` | declared types |
//! | `sink` | bytes out, and the declared type enforced |
//! | `json` | JSON text: writing it and checking it |
//! | `writer` | the write phase |
//! | `scope` | the request's context values, and what one execution shares |
//! | `exec` | a request in, a response out |
//! | `observe` | what an observer is told of a request |

mod driver;
mod exec;
mod frame;
pub mod json;
mod kernel;
mod observe;
mod owners;
mod plan;
mod row;
mod rule;
mod scope;
mod sink;
mod spare;
mod spawn;
mod store;
mod tasks;
mod ty;
mod writer;

pub use exec::{Budget, Cut, Error, PathStep, Request, Response, Stop, execute, execute_serial};
pub use frame::{Encoded, Frame, ItemList, Needed, Object, Raw, ResultId, RowId, Scope, Target, Yield};
pub use kernel::{Batcher, EffectKernel, FieldCx, Kernel, KernelId, KernelSet, Manifest, PureKernel, Requirement};
pub use observe::{Observer, Span, Work, WorkKind};
pub use owners::{KeptId, OwnerSet};
pub use plan::{Field, FieldId, FieldRef, ObjectId, Place, Plan, PlanBuilder, Pos, Recipe, When};
pub use row::{AnyRow, Row, RowType};
pub use rule::{ObjectRule, RequestRule, RuleKernel};
pub use scope::Context;
pub use sink::{Bubble, ErrorKind, Failure, Flow, Sink, Source};
pub use tasks::Task;
pub use ty::{Enumeration, Ty};
