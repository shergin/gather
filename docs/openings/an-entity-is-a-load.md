# An entity is a load

In a federated graph a router answers one request out of several servers, its subgraphs. An object
that several of them have fields for is an entity, and it has a key. The router asks a subgraph for
entities by their keys, many at a time, through one field: `_entities`.

A subgraph that answers each of them on its own makes one backend call per object. The cure looks
like a new kind of batching, made for this one field. It was already there.

## The decision

[A load is a value](a-load-is-a-value.md): a resolver gives a key, and a loader finds what is under
it. And [nothing waits on a clock](../principles/release.md): keys that wait are sent together, when
nothing else can run.

Both were decided for ordinary fields, such as the author of a book.

## What it opened

A list of entities to find is a list of keys for a loader. Each thing that the router sends is read
into a key. All the keys are asked for before any of them is waited for. So all entities of a type
that are asked for by the same key fields are one call of their loader.

The loader is the one that the rest of the schema uses. If another field of the request wants the
same loader at that time, its keys are in the same call.

The answers come back in the order in which the router asked. One that is not found is null.

Some entities belong to another subgraph, and this one only adds fields to them. Such an object is
made from what the router sent, and nothing is looked up for it. Its fields load what they need, as
the fields of any object do.

The engine had nothing to learn for this. Federation is a module on top of it, which a program can
leave out.

## Spelled today

```rust
let subgraph = Subgraph::builder()
    .entity::<ReviewById>("id", |review| review.read("id"))
    .extension("id", |product| Ok(Product { id: product.read("id")? }))
    .build(b, query)?;
```

This is `manifold::federation`, with the feature `federation`. `ReviewById` is an ordinary `Loader`.
[`examples/subgraph`](../../examples/subgraph/) is a whole server.

It makes a subgraph and no more. Putting the graph together from its subgraphs, and the router, are
for other tools.

This section may rot; the rest must not.

## Not this

- A second engine for federation.
- A resolver that is called once for each entity.
- Batching that only `_entities` has.

See [A load is a value](a-load-is-a-value.md) for what a load is, and [Nothing waits on a
clock](../principles/release.md) for when the call is made.
