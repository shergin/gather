//! What the tests of a schema that is a file share: a builder with the files in it, and texts in the
//! habits of servers whose schema was written first.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

#[path = "../schema_kit/mod.rs"]
mod schema_kit;

use manifold::data;
use manifold::*;
#[allow(unused_imports)]
pub use schema_kit::*;

/// The schema of a cinema, as a server had it whose types and methods a tool wrote from it: each
/// file extends the query type and none defines it, a film is extended in a file that comes before
/// its own, one file is a comment, and there are directives that only the tool reads.
pub const CINEMA: [(&str, &str); 6] = [
    ("booking.graphql", include_str!("cinema/booking.graphql")),
    ("directives.graphql", include_str!("cinema/directives.graphql")),
    ("film.graphql", include_str!("cinema/film.graphql")),
    ("notes.graphql", include_str!("cinema/notes.graphql")),
    ("person.graphql", include_str!("cinema/person.graphql")),
    ("search.graphql", include_str!("cinema/search.graphql")),
];

/// A subgraph as the first version of the federation has it, in the same habits: with its directives,
/// which no file defines or links.
pub const SHOP: [(&str, &str); 3] =
    [("notes.graphql", include_str!("shop/notes.graphql")), ("order.graphql", include_str!("shop/order.graphql")), ("user.graphql", include_str!("shop/user.graphql"))];

/// A builder whose schema is `text`, in a file named `schema.graphql`.
pub fn from(text: &str) -> SchemaBuilder {
    let mut b = Schema::builder();
    b.files([("schema.graphql", text)]);
    b
}

/// The text of the schema that `files` are, without any code.
#[track_caller]
pub fn printed(files: &[(&str, &str)]) -> String {
    let mut b = data::Schema::builder();
    b.files(files.iter().copied()).extensions_define(true);
    b.build().unwrap_or_else(|errors| panic!("the files are no schema:\n{errors}")).to_string()
}
