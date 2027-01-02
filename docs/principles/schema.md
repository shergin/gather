# One schema, however it is written

A schema is a value: tables of types and fields. Derives, the builder and `.graphql` files all make
that same value. The engine is not generic over Rust types: it goes by numbers. And the typed layer
uses only what is public below it.

## Why

An executor can be generic code over the user's Rust types, written out by macros. Then compile time
grows with the schema. A schema that is known only at run time does not fit, and needs a second
engine beside the first. The two come to differ in small ways.

There is a second trap. If the typed layer has private access to the engine, code written by hand
cannot do what the macros do.

## The idea

A schema is data: types, fields, arguments and directives. The code is a table beside it, with a
resolver for each field.

Every way of writing a schema ends at the same builder, and the builder gives the same value. A
macro writes calls of that builder and thin adapters around the user's methods. It never writes an
executor.

The engine runs the same code for every schema. It finds types, fields and resolvers by number. It
carries an object without knowing its Rust type, and the resolver gets it back as the type it
expects, checked. Of a Rust type the engine has only an id, to compare with another.

Each crate uses only the public interface of the crates below it.

## Consequences

- A schema can be printed, read from text, and compared with another.
- Types known when the program is compiled and types known only when it runs can be in one schema.
- One Rust type can stand behind several object types.
- What a derive does can be written by hand, and runs the same way.
- The engine also runs with no schema at all, on a plan built by hand. A plan is what to do for one
  query, as data.

## Not this

- A second engine for schemas made at run time.
- Macros that generate executors.
- A private door into the engine for the typed layer.
- Rust that is generated from a schema file again and again.

See [The plan is data](plan.md) for the same idea one step later, [Found before it runs](early.md)
for how a schema is checked, [A schema made at run time](../openings/a-schema-at-run-time.md), and
[A rewrite held to its contract](../openings/a-rewrite-held-to-its-contract.md) for what comparing
two schemas is good for.

## Spelled today

`Schema::builder()` gives a `SchemaBuilder`. `#[derive(Object)]` and `#[resolvers]` write calls of
it. The schema as data is the `Schema` of `manifold::data`, which is the crate `manifold-schema`.
`Schema::definition` gives it, and a text in the schema language is parsed into the same type.

`SchemaBuilder::files` takes `.graphql` files as the schema that is served, and `build` holds the
Rust types to it. `changes_to`, a method of the schema as data, compares two schemas in a test. This
section may rot; the rest must not.
