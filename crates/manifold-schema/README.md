# manifold-schema

The type system layer of [Manifold](https://github.com/shergin/manifold), a GraphQL engine for Rust:
a schema as data, built in code or read from the type system's language (SDL), checked, and printed.

A schema holds types, fields, arguments, directives and root types, as the September 2026 edition
of the GraphQL specification describes them. It holds no code and knows no Rust type.
`manifold-plan` and `manifold` are built on it, and it can be used on its own.

```rust
use manifold_schema::{ErrorList, Schema, TypeId, TypeKind, TypeRef, Value};

fn main() -> Result<(), ErrorList> {
    // Read from text.
    let schema: Schema = "
        type Query { user(id: ID!): User }
        type User { name: String! posts(first: Int = 10): [Post!]! }
        type Post { title: String }
    "
    .parse()?;

    let user = schema.type_named("User").unwrap();
    assert_eq!(user.kind(), TypeKind::Object);
    let posts = user.field("posts").unwrap();
    assert_eq!(schema.written(posts.ty()).to_string(), "[Post!]!");
    assert_eq!(posts.argument("first").unwrap().default_value(), Some(&Value::from(10)));

    // What is wrong, and where.
    let errors = "type Query { user: User }".parse::<Schema>().unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].to_string(), "type `User` is not defined, at line 1, column 20");

    // Said in code.
    let mut builder = Schema::builder();
    let mut query = builder.define(TypeKind::Object, "Query");
    query.field("hello", TypeRef::new(TypeId::STRING).non_null()).argument("name", TypeRef::new(TypeId::STRING)).default_value("world");
    let schema = builder.build()?;
    assert_eq!(schema.to_string(), "type Query {\n  hello(name: String = \"world\"): String!\n}");
    Ok(())
}
```

## What it does

- **Read.** A text of definitions and extensions becomes a `Schema`. `SchemaBuilder::files` takes
  several texts, each with a name, which an error in it has. The order does not matter, in a text or
  among them. An extension of what nothing defines is an error, or its definition if
  `SchemaBuilder::extensions_define` says so. Code and text can be mixed in one builder.
- **Check.** Every rule of the specification's type system section is checked before a schema is
  handed out, so a `Schema` that exists is valid. All errors come back together, and one about a
  text says where in it.
- **Look up.** Everything in a schema is reached through small `Copy` readers, by name or in the
  order given. Types, fields, input values, enum values and directives have numbers with no gaps,
  for tables kept beside the schema.
- **Print.** A schema is written with `{}`, in one fixed layout. What the specification defines is
  left out.
- **Compare.** `contract.changes_to(&schema)` lists every difference between two schemas. Each has
  the coordinate of what is different (`User.posts(first:)`), and what it does to a client of the
  first schema: `Safe`, `Dangerous` if an operation may be answered with something new or mean
  something else, `Breaking` if one is refused. So a server that is to take the place of another
  has one test: the schema of its code breaks no client of the schema that was there.
- **Hold code to a schema.** `code.build_as(contract, missing)` takes two builders: what a server's
  code says of itself, and the schema that it is to serve. It returns the schema of `contract`, or
  everything in which the code does not fit it. A field of the code may promise more than the schema
  asks, and an argument may take more. What the code does not have yet is named in `missing`.
  `manifold` serves a schema of files with this.
- **Hold directives to what is behind them.** `SchemaBuilder::enforce` says that code has a rule for
  a directive, and then it can be applied to object types, interfaces and their fields, and nowhere
  else. A schema that code is held to can apply no directive that nothing is said of: each is
  enforced, ignored (`SchemaBuilder::ignore`), or named in `missing` with its `@`. Otherwise a
  permission that is written in a schema could have nothing behind it.

Every schema has the five built-in scalars, the five built-in directives and the types of
introspection.

## What it does not do

- It does not execute anything. What enforces a directive is code somewhere else.
- It does not validate operations against the schema.
- It has no resolvers, for introspection or for anything else. The meta-fields `__typename`,
  `__schema` and `__type` are fields of the schema that no type lists: `TypeDefinition::selects`
  finds them.
- A schema does not change once it is built.
- The values of a custom scalar are not checked, unless it is given a check (`TypeDraft::check`):
  only the code of the scalar knows what they are.

## Status

This is an early release, and the API will change.

The crate needs Rust 1.86 or later. It has no `unsafe` code, and its only dependency is
`manifold-syntax`, the parser of the same project.

## License

Licensed under either of

- [Apache License, Version 2.0](https://github.com/shergin/manifold/blob/HEAD/LICENSE-APACHE)
- [MIT license](https://github.com/shergin/manifold/blob/HEAD/LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
