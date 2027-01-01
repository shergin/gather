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
