# Safe Rust only

The library has no `unsafe`. Speed comes from doing less work: compile once, call a backend once,
write the bytes once.

## Why

A common way to make an engine fast is to keep all the data of a request in one region of memory.
Everything points into it, and `unsafe` holds it together.

Then every part rests on promises that the compiler cannot check: what may be shared between
threads, what outlives what, and where a value is found again. Each new part has to keep them all. A
mistake is memory corruption, in a server that takes queries from anyone.

## The idea

`unsafe` is forbidden in every crate of the library. Where a trick would have been, there is a plain
structure.

- The values that a request keeps are in a list. The list only grows, it never moves a value, and it
  is dropped after everything that refers to it.
- Most other data is in vectors, and is found by number.
- An object travels without its Rust type. It is read back by a cast that is checked.

This has a cost, and it is accepted: a few allocations where a field waits for something or is
resolved for many objects together.

Speed is looked for in the shape of the work. A query is compiled once. Keys are collected, so that
a backend gets fewer calls. A value is turned into bytes once, with no tree in between. Most
requests wait for other services, and there a call that is not made saves more than an allocation.

## Consequences

- The compiler itself checks that the future of a request can move between threads.
- A resolver that is wired to the wrong type of object is a panic that names both types. It is never
  a wrong read of memory.
- The tests of the engine can be run under Miri, which looks for undefined behaviour.
- The rule is for the library's own code. The crates it depends on have rules of their own, and so
  has the benchmark package, which is not part of the library.
- When a plain structure and a faster trick disagree, the plain one stays.

## Not this

- One region of memory that everything lives in, held together by `unsafe`.
- `unsafe` for the last nanoseconds.
- A support crate of our own that hides the `unsafe`.

See [The plan is data](plan.md) and [Two kinds of field](pure-and-effect.md) for where the speed
comes from.

## Spelled today

The `Cargo.toml` of the workspace has `unsafe_code = "forbid"`, and every library crate inherits it.
In `manifold::engine`, `OwnerSet` is the list of kept values, and `Row` is an object without its
type. `Row::get` is the checked cast. `cargo +nightly miri test -p manifold-engine` runs the
engine's tests under Miri. This section may rot; the rest must not.
