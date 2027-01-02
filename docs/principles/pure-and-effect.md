# Two kinds of field

A pure field reads what its object already has, and runs as the response is written. An effect may
wait, or wants its parents together, and runs once for all the objects that arrived together.
Nothing is stored unless something besides the writer needs it.

## Why

Most fields of a query are plain: a name, a title, a number that is already in memory. A few reach a
database or another service.

An engine that treats both alike pays twice. Each plain field gets a future for every object. Each
field that reaches a backend calls it once per object.

The two kinds want opposite things. A plain field should cost next to nothing. A field that waits
should make as few calls as possible.

## The idea

A pure field is a synchronous function of its object, its arguments, and what is constant for the
request. It may fail. The writer, the part that writes the response, calls it on reaching the field,
and the result goes straight in.

An effect is everything else: an `async` resolver, a batch resolver, or a load, which is a request
for a record by its key. The objects that arrived together at one place in the query are a *frame*.
An effect starts once per frame and is handed every object in it. The word does not mean a side
effect. Most effects only read.

One rule says what is stored. A result is stored if something other than the writer needs it, or if
the writer cannot compute it on arrival. So what an effect gives is always stored. Everything else
is computed in place.

## Consequences

- The kind of a field follows from how its resolver is written. Nobody marks it.
- The kind belongs to the field and not to its type. One `async` field does not turn the other
  fields of its object into effects.
- A query with no effect stores nothing, starts no task, and is done the first time it is polled.
- A batch resolver is called once for a frame, whether that has one object or a thousand.
- An `async` resolver of one object is still one future for each object. A field that calls a
  backend is better written as a batch or a load.
- Pure fields run on the request's own task, after the waiting is over. A slow one does not overlap
  with the waiting. This cost is accepted.

## Not this

- A future for each object of a plain field.
- One `async` field that makes a whole type slow.
- "Effect" read as "side effect".
- A field marked by hand as batched.

See [Nothing waits on a clock](release.md) for when an effect starts, [One writer](writer.md) for
where pure fields run, and [A load is a value](../openings/a-load-is-a-value.md) for the smallest
effect.

## Spelled today

A resolver has one of four forms. `fn(&P, ..)` is pure. `async fn(&P, ..)`, `async fn(Vec<&P>, ..)`
and `fn(&P, ..) -> Load<L>` are effects: one future for each object, a batch, and a load. In the
engine the two kinds are `PureKernel` and `EffectKernel`, and an effect is handed a `Frame`. All
three are in `manifold::engine`. This section may rot; the rest must not.
