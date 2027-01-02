# A schema made at run time

Some servers learn their schema when they start: from the tables of a database, from a
configuration, from a content system. No Rust type exists for its objects.

A library whose schema is made of Rust types often has a second, "dynamic" interface for this, with
an engine of its own. The two do not mix. Here the same engine runs both.

## The decision

[One schema, however it is written](../principles/schema.md). Rust types, calls of a builder and the
text of a `.graphql` file all make the same value. In it every type and every field has a number,
and the engine goes by the numbers.

This was decided so that there would be one engine to check and to trust.

## What it opened

The name of a type or a field can be any string, also one that was read from a file a moment ago. A
program can add an object type for each table, with a field for each column.

One Rust type can stand behind all of them: a record with named values, say. Where a field may give
objects of several types, each record says which type it is of. The Rust type could not tell.

Such records and ordinary Rust structs fit in one schema. One query can ask for both, and one plan
answers it: what to do for the query, as data. The same loaders serve both, in the same calls, and
the same limits hold.

There are limits:

- A loader is found by its Rust type. Tables known only at run time share one loader, and the table
  is part of the key.
- The compiler cannot check what it does not see. A record that holds a string where a number is
  declared is an error of that field when the query runs.

## Spelled today

`SchemaBuilder::object::<Record>(name)` adds an object type, and `field` adds a field to it. The
derives fill the same builder, with `register`. For an interface or a union there are `interface_of`
and `union_of`, for a Rust type that implements `Typed`:

```rust
impl Typed for Dynamic {
    fn object(&self) -> ObjectId {
        self.object
    }
}
```

This is from `crates/manifold/tests/dynamic_schema.rs`, which goes one level lower: it makes its
plans by hand, with `Operation::builder`.

The schema can be the text of `.graphql` files too, read when the server starts.
`SchemaBuilder::files` takes the texts, and the types that are added after that are held to them.

This section may rot; the rest must not.

## Not this

- A second engine for schemas that are made at run time.
- One Rust type required for each object type.
- A step that generates Rust code from the schema.

See [One schema, however it is written](../principles/schema.md) for the rule, and [A rewrite held
to its contract](a-rewrite-held-to-its-contract.md) for another use of it.
