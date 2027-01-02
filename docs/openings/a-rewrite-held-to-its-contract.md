# A rewrite held to its contract

A server is rewritten from another language. Its clients exist, and they will not all change. The
new server has to answer every query that the old one did.

The old server has its schema in `.graphql` files. The usual ways are to compare by eye, or to run a
separate tool. A test in the repository can do it, because both schemas are the same kind of value.

## The decision

[One schema, however it is written](../principles/schema.md). Rust types, calls of a builder and the
text of a `.graphql` file all make the same value.

This was decided so that one engine could serve them all.

## What it opened

Two schemas can be compared. Read the old file, build the new schema from the Rust types, and ask
for the changes from the one to the other. Each change says what it does to the old clients:

- **Safe**: every old query means what it meant. A new field is safe.
- **Dangerous**: every old query is valid, and one may get an answer that could not come before. A
  new value of an enum that a field returns is dangerous.
- **Breaking**: some old query is refused, or is answered with a value of another type. A field that
  is gone is breaking.

These are definitions, and not a list of known cases. What counts is what can happen to a query that
was valid.

So a test fails on a breaking change and names it, before anything ships. After the rewrite the same
test guards the next version.

There are limits. The comparison does not know which queries the clients send, so it speaks of every
query that they could send. Three rare cases are passed over, in which an old query is refused and
the change is not called breaking. The documentation of `changes_to` lists them. And it compares
schemas, not answers: a field of the right type can still hold the wrong value.

## Spelled today

```rust
let contract: data::Schema = include_str!("schema.graphql").parse()?;
let changes = contract.changes_to(schema.definition());
assert!(changes.iter().all(|change| change.impact() < Impact::Breaking), "{changes:#?}");
```

`data` is `manifold::data`, which has `Change` and `Impact` too. A `Change` has an `impact`, a
`coordinate` such as `User.name`, and a `message`. [`examples/server`](../../examples/server/) has
this test, and a second one that fails if its contract file is out of date.

The old files can also be the schema that the new server serves. `SchemaBuilder::files` takes them,
and `build` names every place where the Rust types do not fit. `SchemaBuilder::missing` lists what
has no code yet, so the rewrite can go one type at a time. The comparison is then for the next
version of the files.

This section may rot; the rest must not.

## Not this

- A list of breaking changes, kept by hand.
- A tool that runs apart from the tests.
- Rust code generated from the file.

See [One schema, however it is written](../principles/schema.md) for the rule, and [Found before it
runs](../principles/early.md) for why a mistake should be told this early.
