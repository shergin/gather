# gather-plan

Binding for [Gather](https://github.com/shergin/gather), a GraphQL engine for Rust: a document,
checked against a schema by every validation rule of the specification, and resolved to it.

`gather-syntax` reads a document, and `gather-schema` holds a schema. This crate puts the two
together. It follows the September 2026 edition of the GraphQL specification. The planner, which
will turn a bound operation into a plan for the engine, is not in it yet, and the engine crates of
Gather do not use it yet.

```rust
use gather_plan::{Budget, Input, OperationSet, Selection};
use gather_schema::Schema;
use gather_syntax::Document;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema: Schema = "
        type Query { user(id: ID!): User }
        type User { name: String! posts(first: Int = 10): [Post!]! }
        type Post { title: String }
    "
    .parse()?;

    // Names become numbers of the schema.
    let document: Document = "query Author($id: ID!) { author: user(id: $id) { name } }".parse()?;
    let set = OperationSet::bind(&schema, &document, Budget::UNLIMITED)?;
    let operation = set.operation(Some("Author"))?;
    assert_eq!(operation.variables()[0].name(), "id");
    for selection in operation.selection_set().selections() {
        let Selection::Field(field) = selection else { continue };
        assert_eq!(field.key(), "author");
        assert_eq!(schema.field(field.definition()).name(), "user");
        assert_eq!(field.arguments()[0].value(), &Input::Variable("id".into()));
    }

    // What is wrong, and where.
    let document: Document = "{ user(id: 1) { name name: posts { title } } }".parse()?;
    let errors = OperationSet::bind(&schema, &document, Budget::UNLIMITED).unwrap_err();
    assert!(errors[0].message().contains("cannot be merged"));
    assert_eq!(errors[0].location().unwrap().column, 22);
    Ok(())
}
```

## What it does

- **Check.** A document is checked by every validation rule of the specification before its
  operations are handed out, so an `OperationSet` that exists is valid for its schema. All errors
  come back together, and one about the text says where in it.
- **Resolve.** Fields, arguments, directives and types are numbers of the schema. A field is that of
  the type it is written in: in an interface, the interface's.
- **Keep the shape.** Selections, arguments and directives stay in the order they are written, and
  values stay as they are written. A fragment that is spread in several places is one selection set.
- **Bound.** `OperationSet::bind` takes a `Budget` of work and of errors. A small document can ask
  for much work, by spreading fragments in fragments. Give a budget for documents that come from
  outside. Fields nest at most 128 levels deep in every document.

## What it does not do

- It reads no variable values. A document is bound once, for every request that sends it.
- It does not execute anything.
- It does not coerce values. It checks that they can be coerced: an integer given for a `Float` is
  still an integer.
- It does not merge fields or open fragments. It checks that the fields can be merged.
- The values of a custom scalar are not checked: only the code of the scalar knows what they are.

## Status

This is an early release, and the API will change.

The crate needs Rust 1.86 or later. It has no `unsafe` code, and its only dependencies are
`gather-syntax` and `gather-schema`, the parser and the type system of the same project.

## License

Licensed under either of

- [Apache License, Version 2.0](https://github.com/shergin/gather/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/shergin/gather/blob/main/LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
