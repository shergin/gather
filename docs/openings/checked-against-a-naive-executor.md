# Checked against a naive executor

There is a slow, obvious way to run a query: walk through it, call each field, and build a tree of
values. It is easy to get right.

Manifold does not work that way. It batches calls, stores some results, and writes bytes directly.
That is harder to trust. So the obvious way is kept too, as a judge.

## The decision

[The plan is data](../principles/plan.md): what to do for one query, as plain tables. And there is
[no I/O in the engine](../principles/no-io.md): it runs on any executor and has no timer.

The first was decided so that a plan could be used again, and the second so that the engine would
fit into any server.

## What it opened

A plan can be made without a query, so a program can make up plans. The engine brings no runtime, so
a test can play that part, and decide what wakes and in which order.

The checker does both. It turns a string of bytes into a case: what is asked for, and the data. Then
it makes up one or more ways to compute that case. A field may be a plain function, an `async` one,
a batch or a load. Each way has its own order in which things wake.

The order of work must never change the answer. So every way has to give the same response, and it
has to be the response of the naive executor. Limits, costs and observers are part of the cases.

A case is only bytes, and the bytes come from a seed. A case that fails can be run again exactly.
The checker also makes it smaller, so that a person can read it.

A few thousand cases run with the tests. Longer campaigns are started by hand.

The checker starts at the plan. Reading a query and making its plan have tests of their own.

## Spelled today

The checker is the package `manifold-check`, in [`check/`](../../check/). It is not published.

```sh
cargo run --release -p manifold-check -- --cases 1000000 --seed 1
cargo run --release -p manifold-check -- --cases 100000 --seed 1 --mode threaded
```

The second wakes things from other threads. `--bytes` runs one case again. The module `model` is
what a case asks for, `render` is one way to compute it, `reference` is the naive executor, and
`shrink` makes a case smaller. `reference` shares one type with the engine: a step in the path of an
error.

This section may rot; the rest must not.

## Not this

- Trusting the fast way because the tests of single features pass.
- A naive executor that is built from the engine's code.
- Random cases without a seed.

See [The plan is data](../principles/plan.md) and [No I/O in the engine](../principles/no-io.md) for
the two rules.
