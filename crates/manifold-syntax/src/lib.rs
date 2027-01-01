//! The syntax of GraphQL, for Manifold: a text in, a [`Document`] out, and a document as text
//! again.
//!
//! This crate knows the grammar and nothing more. It has no schema, so it does not say
//! whether a field exists or a value fits its type, and it executes nothing. What it reads
//! is the whole language of the September 2026 edition of the specification: operations and
//! fragments, and the definitions and extensions of a type system.
//!
//! ```
//! use manifold_syntax::{Definition, Document, Selection};
//!
//! let document: Document = "query Hero($episode: Episode) { hero(episode: $episode) { name } }".parse()?;
//!
//! let Some(Definition::Operation(query)) = document.definitions().get(0) else { panic!() };
//! assert_eq!(query.name().unwrap(), "Hero");
//! assert_eq!(query.variable_definitions().get(0).unwrap().ty().to_string(), "Episode");
//!
//! let Some(Selection::Field(hero)) = query.selection_set().get(0) else { panic!() };
//! assert_eq!(hero.arguments().get(0).unwrap().value().to_string(), "$episode");
//! # Ok::<(), manifold_syntax::Error>(())
//! ```
//!
//! The parts, each a module with one job:
//!
//! | Module | What it is |
//! |---|---|
//! | `lex` | source text in, one token at a time out |
//! | `parse` | tokens in, the tables of a document out: one function for each production |
//! | `tree` | the document: flat tables, and the readers that walk them |
//! | `text` | what a string in the source text means, and how a value is written as one |
//! | `print` | a document as text again, in one fixed layout |
//! | `span` | where things are in the source text |
//! | `error` | why a text is not a document, and what a document may use |
//!
//! Three things bound the work a text can cause. A [`Budget`] bounds its bytes and its
//! tokens. [`Document::MAX_DEPTH`] bounds how deep it nests, for every document. And the
//! parser reads each byte once and looks one token ahead, so its work grows with the length
//! of the text and with nothing else.

/// The readme's example, so that it is compiled and run with the documentation tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

mod error;
mod lex;
mod parse;
mod print;
mod span;
mod text;
mod tree;

pub use error::{Budget, Error, ErrorKind};
pub use span::{Location, Span};
pub use text::{write_block_string, write_string};
pub use tree::{
    Argument, Definition, Directive, DirectiveDefinition, DirectiveLocation, Document, EnumValueDefinition, Field, FieldDefinition, FragmentDefinition, FragmentSpread, InlineFragment,
    InputValueDefinition, Item, Iter, List, Name, ObjectField, OperationDefinition, OperationType, RootOperationTypeDefinition, SchemaDefinition, Selection, SelectionSet, StringValue, Type,
    TypeDefinition, TypeKind, Value, ValueKind, VariableDefinition,
};
