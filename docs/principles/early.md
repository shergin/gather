# Found before it runs

A mistake is told at the first step that can see it: the compiler, then building the schema, then
checking the query, then starting the request. Each step tells everything it found.

## Why

A mistake that is found inside a resolver is found in production, by one user, with one query. A
mistake that is found when the server starts is found by the person who made it.

A step that tells only the first thing it found turns mending a schema into a loop.

## The idea

There are four steps, and each comes before any resolver runs.

1. **The compiler.** A resolver that does not fit its field does not compile: one for another parent
   type, or one that returns a list where one object is declared. An `async` resolver that cannot
   move between threads does not compile either, and for a method the compiler names the value that
   is in the way.
2. **Building the schema.** What the compiler cannot see is checked here: an object type without a
   field that its interface declares, or a resolver that reads its arguments as another type than
   the field has.
3. **Checking the query.** The query is checked by every validation rule of the specification. Then
   the variables are made into values of their types.
4. **Starting the request.** What the resolvers of this query take from the request is looked for:
   context values, and the loaders that find records by key.

A step that can go on after a mistake does, and tells all of them together.

## Consequences

- A resolver says what it needs in its parameters. It never learns halfway that one is missing.
- A request that is wrong is refused whole, and nothing has run. A mutation that is not valid
  changes nothing.
- A mistake in a schema is returned as an error. It is not a panic.
- Panics are kept for mistakes of the program. A missing context value is one. The guide
  [lists them](../guide.md#panics).
- Some mistakes can only be seen in a value, and are errors of one field. One is a number that its
  declared type cannot represent.

## Not this

- A missing context value that is found inside a resolver.
- Only the first error.
- A panic for a mistake in a schema.
- A check of the query that depends on the values of variables.

See [One schema, however it is written](schema.md) for what is built, [The plan is data](plan.md)
for why a query is checked once, and [One writer](writer.md) for what is checked as the response is
written.

## Spelled today

`SchemaBuilder::build` returns a `SchemaError` with every problem of the schema, or, if it has none,
every problem of the code for it. A request that is wrong is `Reply::Refused`, with a `Refusal` that
names the `Step`. A query that cannot be parsed has one error, the first.

A resolver takes a context value, a type that implements `Resource`, by reference, and a loader as a
`Lookup`. If the `Context` of a request lacks one, the request panics before any resolver runs and
names the first that is missing. `Service::lacking` lists all of them, for a server to ask when it
starts. This section may rot; the rest must not.
