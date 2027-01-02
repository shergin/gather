# Contributing

## Layout

```text
crates/manifold/          the typed side: a schema as Rust types, resolvers, typed parameters, loads
crates/manifold-macros/   the derives and #[resolvers]
crates/manifold-server/   a server on tokio and hyper, around an endpoint of manifold-http
crates/manifold-http/     GraphQL over HTTP, without a server
crates/manifold-plan/     validation, planning, introspection, variables, and the service
crates/manifold-schema/   a schema as data, built in code or read from SDL, and checked
crates/manifold-syntax/   the lexer, the parser and the printer of GraphQL documents and SDL
crates/manifold-engine/   the untyped core: runs a plan, knows nothing of resolvers as written
examples/server/          a lending library on manifold::server, with every part of the typed side
examples/rick-and-morty/  the Rick and Morty API, rewritten: a public API on its real data
examples/subgraph/        the reviews of a shop, as a subgraph of its federated graph
docs/guide.md             how all of it works, for who uses it
benches/                  a benchmark against hand-written executors; not part of the library
check/                    a reference executor and a fuzzer that compares the engine with it
```

`manifold` uses only the public interfaces of the crates below it. It re-exports `manifold-engine`
as `manifold::engine`, `manifold-plan` as `manifold::plan`, `manifold-schema` as `manifold::data`,
and the macros; with the feature `http`, `manifold-http` as `manifold::http`; and with the feature
`server`, which turns `http` on, `manifold-server` as `manifold::server`. Neither of these two
needs `manifold`, so a schema that is made without the typed side can be served with them too. The
feature `federation` adds `manifold::federation`, which is a module of `manifold` and no crate.
Each crate but `manifold` has a README in its directory, and the crate documentation of
`manifold-engine` lists its modules.

## Building and testing

```sh
cargo test --workspace --exclude manifold-benches
cargo +nightly miri test -p manifold-engine
```

`rust-toolchain.toml` selects stable. The libraries need Rust 1.86 or later, for trait upcasting.
Miri needs a nightly toolchain with the `miri` component. It cannot run all of `manifold`'s tests:
five of the test files start `cargo`.

`check/` makes up plans, data and schedules, and compares what the engine answers with what a naive
executor does. A few thousand cases run with the other tests; for longer campaigns, on one thread
per request or with wake-ups from other threads:

```sh
cargo run --release -p manifold-check -- --cases 1000000 --seed 1
cargo run --release -p manifold-check -- --cases 100000 --seed 1 --mode threaded
```

`check/tests/runtime.rs` runs requests on Tokio's runtimes and says which loads share a call there.
It runs with the other tests.

The benchmark compares the engine with baseline executors on synthetic data. To run one scenario and
print tab-separated samples:

```sh
cargo bench -p manifold-benches --bench exec -- flat
```

`benches/run.sh` runs every scenario three times on the system allocator and on mimalloc. It writes
to the directory named by `BENCH_DATA`, by default one that git ignores, and overwrites earlier
samples there. `benches/icount.sh` counts instructions instead of time, on macOS only. The baselines
are hand-written executors that imitate designs. They are not published libraries, and the results
say nothing about any published library's speed.

A second benchmark takes the same scenarios the whole way, from the text of a document to the bytes
of a reply: with the plan in the cache, with no cache, and each step alone, from parsing to writing.
It has documents of several sizes too, and prints the same rows:

```sh
cargo bench -p manifold-benches --bench pipeline -- flat
```

`benches/run.sh pipeline` runs all of it, and `benches/icount.sh -b pipeline` counts its
instructions.

A third measures requests over sockets. Its client keeps every connection to a server busy, and
prints how many requests a second were answered and the percentiles of their latency. The server is
the example, or one that the client starts for itself: the example without its log, whose lines cost
time, or hyper alone with the same answers.

```sh
ADDRESS=127.0.0.1:8080 cargo run --release -p manifold-example 2> /dev/null
cargo bench -p manifold-benches --bench sockets -- query --address 127.0.0.1:8080
cargo bench -p manifold-benches --bench sockets -- query --start bare
```

The first of these goes on until Ctrl-C, so the others are for another terminal. The requests are
`query`, `loads` and `mutation`, and `--streams 16` sends them over HTTP/2. `benches/sockets.sh` runs
all of them against all three servers, three times.

## License of contributions

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed under the
[Apache License, Version 2.0](LICENSE-APACHE) and the [MIT license](LICENSE-MIT), without any
additional terms or conditions.
