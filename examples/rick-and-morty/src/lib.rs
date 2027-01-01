//! The Rick and Morty API, rewritten: the schema and the answers of a public GraphQL API, from its
//! own data, which is compiled in.
//!
//! | Module | What it is |
//! |---|---|
//! | [`schema`] | the types of the schema and their resolvers: what this example is about |
//! | [`filter`] | the three filters, and how they match text |
//! | [`archive`] | the data: a table for each type, with its rows by number |
//! | [`app`] | the handler, and what one answer may use |

pub mod app;
pub mod archive;
pub mod filter;
pub mod schema;
