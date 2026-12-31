//! A library that lends books, as a GraphQL server: its schema and its data, and a small
//! HTTP server on the standard library to serve them.
//!
//! | Module | What it is |
//! |---|---|
//! | [`schema`] | the types of the schema and their resolvers: what this example is about |
//! | [`loaders`] | the lookups by key that resolvers share |
//! | [`date`] | a scalar of the schema's own |
//! | [`store`] | the data, in memory |
//! | [`app`] | the endpoint, what each request is told, and what an error says |
//! | [`server`] | HTTP on `std::net`, and the executor that runs a request |

pub mod app;
pub mod date;
pub mod loaders;
pub mod schema;
pub mod server;
pub mod store;
