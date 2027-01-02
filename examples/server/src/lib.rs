//! A library that lends books, as a GraphQL server: its schema, its data, and what it tells
//! `manifold::server` to serve them.
//!
//! | Module | What it is |
//! |---|---|
//! | [`schema`] | the types of the schema and their resolvers: what this example is about |
//! | [`rules`] | who is asking, and who may read what |
//! | [`loaders`] | the lookups by key that resolvers share |
//! | [`date`] | a scalar of the schema's own |
//! | [`store`] | the data, in memory |
//! | [`app`] | the handler, who is let in, what each request is told, and what an error says |

pub mod app;
pub mod date;
pub mod loaders;
pub mod rules;
pub mod schema;
pub mod store;
