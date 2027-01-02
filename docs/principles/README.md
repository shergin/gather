# Principles

These are the rules that the design of Manifold holds to, one file for each. Every file ends with a
section called "Spelled today", which has the names in the code. Those names may rot. The rest must
not. Decisions, and what they made possible, are in [openings](../openings/).

- [The plan is data](plan.md): a query is compiled once, and every request runs the same plan.
- [Two kinds of field](pure-and-effect.md): plain fields run as the response is written, and the
  others run for many objects together.
- [Nothing waits on a clock](release.md): work that waits for company starts when nothing else can
  run.
- [One writer](writer.md): the rules of a response are applied in one place.
- [One schema, however it is written](schema.md): derives, code and `.graphql` files make the same
  value.
- [Found before it runs](early.md): a mistake is told at the first step that can see it.
- [No I/O in the engine](no-io.md): a request in, a response out, on any executor.
- [Safe Rust only](safe.md): no `unsafe`, and speed from doing less work.

To learn how to use the library, read [the guide](../guide.md).
