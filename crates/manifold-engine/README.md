# manifold-engine

The execution core of [Manifold](https://github.com/shergin/manifold), a GraphQL engine for Rust.

Most users want the [`manifold`](https://crates.io/crates/manifold) crate instead. It is the typed
layer for writing resolvers, it builds on the public interface of this crate, and it re-exports
this crate as `manifold::engine`.

This crate runs a plan: what to do for one operation, as plain data. It does so in two phases.

- **Resolve.** Effects, which are anything that may suspend or wants its parents together, run once
  per frame: the objects that arrived together at one position. Their results are stored.
- **Write.** Pure fields run when the writer reaches them, straight into the response.

The engine knows nothing of the Rust types that back a schema, of resolvers as a user writes them,
or of GraphQL documents. User code reaches it as *kernels*: resolvers with their types erased, which
implement `PureKernel` or `EffectKernel` and are kept in a `KernelSet`.

## What an observer is told

A `Request` may have an `Observer`, for a host that times what a request waits for, or draws it. It
is told of each piece of work that the request is made of, when that starts:

| `WorkKind` | What it is | Its name | Its size |
|---|---|---|---|
| `Operation` | a plan, from the first poll of the request to its written response | what `PlanBuilder::name` said, or nothing | 1 |
| `Effect` | the effect of one field on one frame | what `FieldRef::name` said, or the field's key in the response | the rows of the frame |
| `Batch` | what a batcher started in one go | what `Batcher::name` returns, which is the name of its type unless it says otherwise | what `Batcher::waiting` returned |

What `Observer::work` returns is a `Span`. It is kept for as long as the work goes on, and dropped
when that has ended: when it is done, and also when the request is cut short or dropped, and when a
kernel panics. Each part of the work runs inside `Span::run`, the first when it starts, and one each
time that a task that it left behind is woken. With `None` nothing more is heard of that work.

- The operation is around everything else. Effects and batches are beside each other in it, and none
  is in another: what one effect yields is gathered with what others did before anything below it
  starts.
- An effect has ended when everything that it spawned has. One that only gives a batcher its rows
  has ended long before these have results.
- Pure fields are computed inside the operation, and are not work of their own. Neither is an effect
  that does not start, because its arguments fail or because the request has not the points for it.
- `Observer::frame` is told of each frame as it is opened, with its position and its rows.

`Batcher::waiting` says how many things wait to be started, such as the keys of a loader, and 0 if
nothing does. A request that has an observer asks for it before a batch, and a patient one asks
whether there is anything to let company arrive for.

An observer changes nothing of what a request answers. There is a call for each piece of work and
for each part of it, and none for a row.

## Status

This is an early release, and the API will change. This crate has no parser, schema, validation or
planner, and is not a GraphQL server by itself. A plan is built by hand with `PlanBuilder`, or from
a document and a schema by `manifold-plan`, a crate of the same project.

The crate needs Rust 1.86 or later. It has no `unsafe` code, and no dependencies outside the
standard library.

## License

Licensed under either of

- [Apache License, Version 2.0](https://github.com/shergin/manifold/blob/HEAD/LICENSE-APACHE)
- [MIT license](https://github.com/shergin/manifold/blob/HEAD/LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
