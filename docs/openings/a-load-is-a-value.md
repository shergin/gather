# A load is a value

A query asks for books, each with its author. The resolver that comes to mind fetches the author of
its book. A hundred books then make a hundred queries to the database.

The usual cure is a loader object that collects keys for a short time and then fetches them
together. Every resolver has to remember to go through it, and somebody has to choose how long it
waits. Neither is needed if the resolver does not fetch at all.

## The decision

A resolver may say what it wants and leave how to get it to the engine. It returns a key, as a plain
value, and its return type names the loader: the code that finds things by their keys.

This was decided so that a field that loads would not need a future for each object. It rests on
[two kinds of field](../principles/pure-and-effect.md) and on [nothing waits on a
clock](../principles/release.md).

## What it opened

The engine holds the keys before any call goes out. They come from all the objects of a list, and
from every other place in the query that uses the same loader. When nothing else can run, the engine
makes one call, with each key once.

Objects that ask for the same key share what was found, and the work below it runs once.

The loader says the type of the field. It can find an object, a list, a number, or one of a union.

The engine makes the call, so it knows about the call. It can charge for each key, and tell an
observer how many there were. It also looks for the loaders of a query before any resolver runs.

A resolver that needs the value itself can await it. Its key joins the same queue.

There are limits. A key that becomes known after a call has gone out goes with a later one. A loader
may take only so many keys at once, and then there is more than one call. And a loader may find
nothing, so a field that loads one object is nullable. A resolver can promise that there always is
one. Then the field is not nullable, and finding nothing is an error.

## Spelled today

```rust
fn author(&self, authors: Lookup<AuthorById>) -> Load<AuthorById> {
    authors.load(self.author_id)
}
```

`AuthorById` implements `Loader`. Its `load` takes the keys and returns a `Loaded` for each:
`Found`, `Missing` or `Failed`. `Lookup::load` makes the `Load`, and `Lookup::get` is the form to
await. `Lookup::find` makes a `Find`, which is a load with that promise. `Loader::MOST` is how many
keys a loader takes at once. The [README](../../README.md#walkthrough) has the whole program.

This section may rot; the rest must not.

## Not this

- A loader object that each resolver has to remember to use.
- A timer that decides how long to collect keys.
- A cache that outlives the request. What a loader found is dropped with the request.

See [Nothing waits on a clock](../principles/release.md) for when a call goes out, and [An entity is
a load](an-entity-is-a-load.md) for the same thing asked by a router.
