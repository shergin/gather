# Nothing waits on a clock

Do everything that can be done now. Then start, together, everything that was waiting for company.
That is the one rule for when work starts.

## Why

To make one call for many objects, something has to decide when the group is complete.

A timer can decide: wait two milliseconds, then go. It adds its wait to every request, it still
splits a group when the machine is slow, and somebody has to tune it.

Counting the levels of the query can decide. That works until objects arrive at different times.
Then a slow branch holds back the ones beside it.

## The idea

The engine polls the tasks of a request itself. So it knows the moment when nothing of the request
can run.

Two things wait for that moment. Objects wait to become a *frame*, which is the group that arrived
together at one place in the query. Keys wait for a *loader*, which finds many records in one call.
At that moment the groups are as complete as they can be without waiting longer. The engine starts
them and goes on.

Frames come first, because the objects in them may ask for more keys. Loaders are called when there
are no more frames to start. Keys for one loader share a call, wherever in the query they came from,
unless there are more than the loader takes at once. Objects that come later do not hold the earlier
ones back.

## Consequences

- There is nothing to tune, and no time is added to a request.
- Loads and batch resolvers are grouped the same in a test on `block_on` and in a server.
- An `async` resolver can ask a loader too. What it awaits first decides which call its key joins.
- The rule promises "as together as they arrived", and not "one call". Things that arrive at
  different times go in different calls.
- Some runtimes run a woken task ahead of the others. Answers can then reach a request one at a
  time, even when several are ready. For that a request can be patient: when it was woken and has
  more in flight, it goes back to its executor once before it starts what waits. That is one turn,
  and not a timer.

## Not this

- A batching window in milliseconds.
- Counting the levels of a query.
- Waiting for a whole wave of work to finish before the next starts.
- A setting to tune.

See [Two kinds of field](pure-and-effect.md) for what a frame is for,
[No I/O in the engine](no-io.md) for why the engine has no timer,
[A load is a value](../openings/a-load-is-a-value.md) and
[An entity is a load](../openings/an-entity-is-a-load.md) for what the rule gives.

## Spelled today

A `Loader` finds the records, and a resolver reaches it through a `Lookup`. In the engine, whatever
waits for company is a `Batcher`, and the engine calls its `release` when nothing else can run. The
queue of a loader is one. `Request::patient` makes a request patient, and `manifold::server` runs
every request so. [Executors](../guide.md#executors) in the guide has the details for Tokio. This
section may rot; the rest must not.
