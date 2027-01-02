//! What the tests of `_entities` share: a service for a subgraph, what a router sends it, and
//! what it answers.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

#[path = "../schema_kit/mod.rs"]
mod schema_kit;

use manifold::federation::*;
use manifold::*;
pub use schema_kit::*;

/// What a router sends: its field is at column 23.
pub fn document(selection: &str) -> String {
    format!("query($r: [_Any!]!) {{ _entities(representations: $r) {{ {selection} }} }}")
}

/// The response with these errors, each with the number of its representation, and these
/// entities.
pub fn answer(errors: &[(&str, usize)], entities: &str) -> String {
    if errors.is_empty() {
        return format!(r#"{{"data":{{"_entities":{entities}}}}}"#);
    }
    let paths: Vec<String> = errors.iter().map(|(_, index)| format!(r#"["_entities",{index}]"#)).collect();
    let errors: Vec<(&str, u32, &str)> = errors.iter().zip(&paths).map(|((message, _), path)| (*message, 23, &**path)).collect();
    failed(&errors, &format!(r#"{{"_entities":{entities}}}"#))
}

/// Variables that name things of type `ty` by these ids.
pub fn named(ty: &str, ids: &[&str]) -> String {
    let named: Vec<String> = ids.iter().map(|id| format!(r#"{{"__typename":"{ty}","id":"{id}"}}"#)).collect();
    format!(r#"{{"r":[{}]}}"#, named.join(","))
}

/// A service of a subgraph with these entities, whose queries start at `query`.
#[track_caller]
pub fn served_from<Q: ObjectType>(query: Q, subgraph: SubgraphBuilder) -> Service {
    let mut b = Schema::builder();
    let ty = b.register::<Q>();
    let subgraph = subgraph.build(b, ty).unwrap_or_else(|error| panic!("{error}"));
    serve(subgraph.into_schema().serve().query(query))
}
