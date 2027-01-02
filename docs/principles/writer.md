# One writer

Resolvers hand over values. One writer puts them into the response and applies its rules: order,
aliases, nulls, error paths. The answer is valid JSON of the declared shape, or a field has an error
with a path.

## Why

The rules of a GraphQL response are easy to get slightly wrong. Keys come in the order of the query.
A null in a place that may not be null moves up to the nearest place that may. An error of a field
has a path.

If each resolver applies these rules, each applies them a little differently. Then a mistake in one
resolver becomes a broken response.

Building a tree of values first, and printing it afterwards, costs memory for every value. The rules
still have to be applied somewhere.

## The idea

One writer walks the plan, which says what is selected at each place, in the order of the response.
At each field it does one of two things. It calls the resolver of a plain field, or it copies out a
result that was stored earlier.

A resolver does not write JSON. It hands its value to a *sink*, which knows the type that is
declared at that place. The sink turns the value into bytes. If the value does not fit the type, the
field has an error and nothing of the value is left in the response.

Each value becomes bytes once. There is no tree of values.

## Consequences

- A resolver that returns the wrong thing cannot break the response. A single value where a list is
  declared, no value, or two values are errors of the field, in every build.
- Numbers and the values of enums are checked on the way out.
- A null moves up by the same code for every field.
- An error of a field has a path, its place in the query, and a kind. It keeps the value it came
  from, so that the host can log it or make an error code of it.
- There are two limits. A value that is handed over as ready JSON is checked to be JSON, and not to
  be of the declared type. And a custom scalar writes what it likes.

## Not this

- A tree of values that is printed afterwards.
- A resolver that has to know how a null moves up.
- A check that runs only in debug builds.
- Code that edits the response after it is written.

See [Two kinds of field](pure-and-effect.md) for which results are stored, and
[A stopped request still answers](../openings/a-stopped-request-answers.md) for what the writer does
when some are missing.

## Spelled today

`Sink` turns values into bytes, and `Yield` is where the resolver of a field puts its result. Both
are in `manifold::engine`. A type that can be the value of a leaf implements `Output`. `Json` is a
value that is JSON already. `Error::kind` is an `ErrorKind`, and `Error::source` gives back the
value that an error came from. `Reply::to_json` puts the written data and the errors into one
response. Code written by hand can skip the check of ready JSON with `Sink::json_trusted`, and then
answers for it. This section may rot; the rest must not.
