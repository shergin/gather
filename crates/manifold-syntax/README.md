# manifold-syntax

The syntax layer of [Manifold](https://github.com/shergin/manifold), a GraphQL engine for Rust: a
parser, the document it makes, and a printer.

It reads the whole language of the September 2026 edition of the GraphQL specification: operations
and fragments, and the definitions and extensions of a type system. `manifold-schema`,
`manifold-plan` and `manifold-http` are built on it, and it can be used on its own.

```rust
use manifold_syntax::{Definition, Document, Error, ErrorKind, Location, OperationType, Selection};

fn main() -> Result<(), Error> {
    let source = "query Hero($episode: Episode) { hero(episode: $episode) { name } }";
    let document: Document = source.parse()?;

    for definition in document.definitions() {
        let Definition::Operation(operation) = definition else { continue };
        assert_eq!(operation.operation_type(), OperationType::Query);
        assert_eq!(operation.name().unwrap(), "Hero");

        let variable = operation.variable_definitions().get(0).unwrap();
        assert_eq!(variable.name(), "episode");
        assert_eq!(variable.ty().to_string(), "Episode");

        for selection in operation.selection_set() {
            let Selection::Field(field) = selection else { continue };
            assert_eq!(field.name(), "hero");
            assert_eq!(field.span().text(source), "hero(episode: $episode) { name }");
        }
    }

    let error = "{ hero(episode: ) }".parse::<Document>().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Syntax);
    assert_eq!(error.location(), Location { line: 1, column: 17 });
    Ok(())
}
```

## What it does

- **Read.** A text becomes a `Document`, which owns a copy of the text. Everything in it is reached
  through small `Copy` readers, and has a span: where it is in the text.
- **Bound.** `Document::parse` takes a `Budget` of bytes and tokens. `str::parse` sets no such
  bound. Selection sets and values nest at most 128 levels deep in every document.
- **Print.** A document, a definition, a value or a type is written with `{}`, in one fixed layout.
  Comments are not kept.

## What it does not do

- It knows the grammar only. It has no schema, and it does not validate: a document that spreads a
  fragment it does not define is read.
- It reports one error for a text, the first it meets, and gives no document then.
- It does not read schema coordinates.
- A document is read from text. It cannot be built in code yet.

## Status

This is an early release, and the API will change.

The crate needs Rust 1.86 or later. It has no `unsafe` code, and no dependencies outside the
standard library.

## License

Licensed under either of

- [Apache License, Version 2.0](https://github.com/shergin/manifold/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/shergin/manifold/blob/main/LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
