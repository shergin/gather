# The plan is data

A query is compiled once into a plan. The plan is plain tables, with no resolver in it and no
request. Every request that sends the same query runs the same plan.

## Why

An executor can walk the syntax of the query for each request. It then repeats the same work every
time: it finds each field, merges the fields that were selected twice, and checks types. It also
decides things late, so a field that is selected in two fragments can be resolved twice.

Compiling the query helps only if the result can be kept. A plan that is made of closures cannot be
printed or compared. A plan that holds the values of one request cannot be shared with the next.

## The idea

A plan says what to do for one query. For each place in the response it has the fields that are
selected there, their order, and which of them have to wait for something.

The resolvers are not in the plan. They are in a table beside it, and the plan names each by its
number.

The values of variables are not in the plan either. Where an argument comes from a variable, the
plan says which one. `@skip` and `@include` become conditions: the plan carries them, and each
request answers them. So one plan serves every value of every variable.

## Consequences

- A query is checked once. If it has a plan, it is valid.
- Every request and every thread shares one plan. Nothing in it changes.
- Plans are cached by the text of the query. A persisted document is an id that stands for a text,
  so it finds its plan in the same cache.
- Two queries that differ only in a value written in the text are two plans. Clients that use
  variables get one.
- Fields that are selected twice are merged when the plan is made, so each runs once.
- A plan can be printed, and a test can compare what is printed.
- A plan can be built by hand, with no schema and no query. The guide shows this in
  [Under a schema](../guide.md#under-a-schema).

## Not this

- Running a request from the syntax tree.
- A new plan for each value of a variable.
- A resolver inside a plan.
- A plan that remembers a request.

See [Two kinds of field](pure-and-effect.md) for what the plan tells apart,
[A subscription is a plan per event](../openings/a-plan-per-event.md) for a second use of one plan,
and [Checked against a naive executor](../openings/checked-against-a-naive-executor.md) for how
plans are tested.

## Spelled today

`manifold::Service` makes the plans and has the cache. `Service::prepare` gives the plan of a query,
an `OperationPlan` of `manifold::plan`. `Endpoint::documents` finds the text of a persisted
document. In the engine the plan is a `Plan`, made with `PlanBuilder`, and the resolvers are in a
`KernelSet`. Arguments that depend on a request are kept as a `Recipe`, which says how to make them.
`Operation::builder()` builds a plan by hand, with its resolvers beside it. A plan has room for 63
different conditions, and a query that needs more is refused. This section may rot; the rest must
not.
