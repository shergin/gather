# A stopped request still answers

A request takes too long, or asks for too much. The usual choices are to let it run, or to drop it
and answer with an error and no data.

There is a third: stop looking, and answer with what there is.

## The decision

A request runs in two phases. First come the effects: the fields that may wait, or that want many
objects at once. Their results are stored. Then the writer, the one part that writes the response,
goes through the query and writes it. These are [two kinds of
field](../principles/pure-and-effect.md) and [one writer](../principles/writer.md).

This was decided so that batching and the rules of a GraphQL response would each have one place.

## What it opened

The first phase can end early, and the second still works. The writer writes what was found. A field
that was not reached is null, or what its type makes of that, with an error that says why. Plain
fields of the objects that did arrive are still computed.

A deadline is then a timer of the host that stops the request. The engine has no timer.

A budget works the same way:

- **Points** are what fields and loads cost. When there are too few for the next piece of work,
  nothing new starts. What has started was paid for, and may finish.
- **Objects** are how many the first phase may gather. One too many ends it there.
- **Bytes** are how long the data may be. This is the exception: if it is too long, `data` is null.
  Half a response, cut at some byte, would mean nothing to a client.
- **Errors** are how many are listed. The rest are counted, and nothing is stopped.

These limits are in the engine, so they hold on every transport.

Stopping has a limit. A resolver that computes for a long time without waiting is not interrupted:
the stop takes effect when it returns.

## Spelled today

`Stop::now` stops a request, from any thread. `Budget` has the fields `points`, `objects`, `bytes`
and `errors`. `Response::cut` tells the host why something is missing: `Cut::Stop`, `Cut::Points`,
`Cut::Objects` or `Cut::Bytes`. The errors are of kind `ErrorKind::Cut`, and their messages tell the
client. `Response::spent` is the points that were charged. [The guide](../guide.md#limits) has a
program.

This section may rot; the rest must not.

## Not this

- A request that can only be dropped, with no answer.
- Half a JSON document.
- A limit that holds on one transport only.

See [One writer](../principles/writer.md) for the rules that a cut response still keeps, and [No I/O
in the engine](../principles/no-io.md) for why the timer is the host's.
