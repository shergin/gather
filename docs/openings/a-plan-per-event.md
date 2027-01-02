# A subscription is a plan per event

A subscription is often a third way to run a query, with code of its own beside queries and
mutations. It has to batch, limit and report errors again, in its own way.

Here the engine has no notion of a subscription. It did not need one.

## The decision

A query is compiled once into a plan: what to do for it, as data. [The plan is
data](../principles/plan.md), and it holds nothing of any request. The engine is given a plan and an
object to start from, and runs the one on the other.

This was decided so that a plan could be kept and used again for the next request with the same
query.

## What it opened

A subscription is a stream of events. For each event the plan runs again, with the event as the
value of the subscription's field. The answer is sent, and the next event is taken. To the engine
this is one more request.

One plan serves every subscriber that sent the same query, on one thread or on many.

Each event is a run of its own. Its loads are batched within it. It has the whole budget of the
request. A field that fails for one event says nothing of the next, and what one event loaded is
dropped before the next event is taken.

What the fields need is looked for when the subscription is opened. A missing loader is found then,
and not when the first event arrives hours later.

A mutation is the same thought. Each of its root fields is resolved and written before the next one
starts, so the second sees what the first has changed.

There is a limit. Events of one subscription are answered one at a time, in order. A slow answer
holds back the next one.

## Spelled today

A method of the subscription type returns an `EventStream`. It is made with `of`, `from_fn`,
`unfold` or `poll_fn`. `Service::subscribe` opens a `Subscription`, and each call of its `next`
takes one event and gives one `Reply`. A mutation uses `execute_serial` of the engine.

`manifold::server` sends the replies as server-sent events, or over a WebSocket in the protocol
`graphql-transport-ws`. [The guide](../guide.md#subscriptions) has a program.

This section may rot; the rest must not.

## Not this

- An engine for subscriptions beside the one for queries.
- State that the engine carries from one event to the next.
- A plan for each subscriber.

See [The plan is data](../principles/plan.md) for the rule, and [A stopped request still
answers](a-stopped-request-answers.md) for the limits that each event has.
