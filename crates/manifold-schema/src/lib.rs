//! The type system of GraphQL, for Manifold: a [`Schema`] as data.
//!
//! A schema here is what the specification's type system section describes, and nothing
//! else: types, fields, arguments, directives, and the types that operations start at. It
//! holds no code and knows no Rust type. What resolves a schema keeps its own tables beside
//! it, by the numbers the schema gives ([`TypeId`], [`FieldId`]).
//!
//! A schema is made in one of two ways, which can be mixed:
//!
//! - read from the language of a type system, definitions and extensions:
//!   `text.parse::<Schema>()`, or [`SchemaBuilder::files`] for several texts;
//! - said in code, a type and a field at a time: [`Schema::builder`].
//!
//! Either way it is checked whole, by every rule the specification has for a schema, before
//! it is handed out, and every error comes back together ([`ErrorList`]). A `Schema` that
//! exists is valid.
//!
//! ```
//! use manifold_schema::{Schema, TypeKind};
//!
//! let schema: Schema = "
//!     type Query { node(id: ID!): Node }
//!     interface Node { id: ID! }
//!     type User implements Node { id: ID! name: String }
//! ".parse()?;
//!
//! let node = schema.type_named("Node").unwrap();
//! assert_eq!(node.kind(), TypeKind::Interface);
//! assert_eq!(node.possible_types().get(0).unwrap().name(), "User");
//!
//! let errors = "type Query { user: User }".parse::<Schema>().unwrap_err();
//! assert_eq!(errors[0].message(), "type `User` is not defined");
//! # Ok::<(), manifold_schema::ErrorList>(())
//! ```
//!
//! The parts, each a module with one job:
//!
//! | Module | What it is |
//! |---|---|
//! | `schema` | the schema: flat tables, and the readers that walk them |
//! | `build` | the builder: a schema while it is put together, and how its tables are laid out |
//! | `sdl` | reading a schema from the language of a type system |
//! | `validate` | the checks: what the specification asks of a schema |
//! | `print` | writing a schema in the language of a type system |
//! | `change` | what is different between two schemas, and what it does to a client |
//! | `fit` | whether the code of a server fits the schema that it is to serve |
//! | `behind` | whether something is behind each directive that a schema applies |
//! | `value` | constant values: defaults, and the arguments of applied directives |
//! | `input` | the rules for input, once, for every form a value comes in |
//! | `ty` | numbers for the things of a schema, and a type where it is referred to |
//! | `builtin` | what every schema has: the specification's own definitions |
//! | `error` | what is wrong with a schema: every reason, together |

/// The readme's example, so that it is compiled and run with the documentation tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

mod behind;
mod build;
mod builtin;
mod change;
mod error;
mod fit;
mod input;
mod print;
mod schema;
mod sdl;
mod ty;
mod validate;
mod value;

pub use build::{AppliedDraft, DirectiveDraft, EnumValueDraft, FieldDraft, InputValueDraft, SchemaBuilder, TypeDraft};
pub use change::{Change, Impact};
pub use error::{Error, ErrorList};
// What of the syntax shows in this crate's own interface.
pub use input::{Input, Json, Mismatch, Shape, Usage};
pub use manifold_syntax::{DirectiveLocation, Document, Location, OperationType, Span, TypeKind};
pub use schema::{Argument, Directive, DirectiveDefinition, EnumValueDefinition, FieldDefinition, InputValueDefinition, Item, Iter, List, MetaField, Schema, TypeDefinition};
pub use ty::{DirectiveId, EnumValueId, FieldId, InputValueId, TypeId, TypeRef};
pub use value::Value;
