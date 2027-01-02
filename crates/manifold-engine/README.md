# manifold-engine

The execution core of [Manifold](https://github.com/shergin/manifold), a GraphQL engine for Rust.

Most users want the [`manifold`](https://crates.io/crates/manifold) crate instead. It is the typed
layer for writing resolvers, it builds on the public interface of this crate, and it re-exports
this crate as `manifold::engine`.

This crate runs a plan: what to do for one operation, as plain data. It does so in two phases.

- **Resolve.** Effects, which are anything that may suspend or wants its parents together, run once
  per frame: the objects that arrived together at one position. Their results are stored.
- **Write.** Pure fields run when the writer reaches them, straight into the response.

The engine knows nothing of the Rust types that back a schema, of resolvers as a user writes them,
or of GraphQL documents. User code reaches it as *kernels*: resolvers with their types erased, which
implement `PureKernel` or `EffectKernel` and are kept in a `KernelSet`.

## What a kernel fails with

A kernel fails a value with a `Failure`. Anything that can be displayed, is `Send` and `Sync` and
borrows nothing is made one by `into()` or by `?`. What it displays is the message of the `Error` in
the `Response`, and the value itself is kept with the error, for the layer that writes the response
to make extensions of, or to log: `Error::source` gives it back. A `String` and a `&'static str` are
a message and nothing else. One failure that is given to many rows is one value, which their errors
share.

## What has to say yes

A plan can say who may read something. A rule is asked before that is read, and says yes, or no and
why. There are two kinds, each a trait, and `RuleKernel` is either of them:

| | Asks about | At a field it is asked |
|---|---|---|
| `RequestRule` | the request, by its `Context` | once, before the arguments of the field are made |
| `ObjectRule` | one row | about each row of the frame |

`FieldRef::rules` gives a field its rules. A no of the first kind fails the field for every row. A
no of the second fails it for that row, and an effect is started with the others. What a kernel is
not called for is not charged for either.

`PlanBuilder::rules` gives a position its rules, and both kinds are asked there about each object
that comes to it, in whichever way: from a field, in a list, as one of the types of an abstract
field, shared by several rows, or as the object that the plan starts at. An object that is told no
is not there. Where it would have been is an error, and nothing below it runs.

Every error that a rule fails with is of kind `Denied`, and has what the rule failed with as its
`source`. A rule does not wait, and cannot ask a batcher. A field that has rules anywhere below it
does not take JSON text in the place of its objects, since the rules would not be asked about what
is in the text.

## One result for many rows

What a batcher found for several rows need not be stored for each. It reports it for the first, as
any kernel does, and asks for what that row has then (`Frame::result`). The others are given the
same (`Frame::share`): a leaf, null, a failure, an object or a list of objects. The rows then share
the objects, so that an effect below them runs once for each object, and only the first takes room
of the request's budget. Two fields can share a result if they are alike (`Frame::alike`): they are
declared as one type, and their objects go to the same positions. Only of objects, and of lists of
them, may the one be null and the other not. To share one object among the items of lists there is
`Frame::file`.

## A request that is cut short

A request has a `Budget` and may have a `Stop`. It is cut short in one of two ways:

| | It has not the points for what is to start | It is stopped, or has an object or a byte too many |
|---|---|---|
| An effect, or what a batcher holds | does not start, whatever it costs | does not start |
| A task in flight | goes on to its end | is dropped |
| The objects that a task brings | are taken, within the budget | there are none |
| Pure fields that are stored | are computed | are left as they are |
| A field that was not resolved | has an error of kind `Cut` | has an error of kind `Cut` |

A request that has run out of points can still be stopped, or gather an object too many. It ends
where it is then, and that is the reason that `Response::cut` gives. No request is charged more than
its budget has.

A task may wait for a batcher that is not released any more. So each batcher that holds something is
told, with `Batcher::refuse`, in the place of `release`. It tells the futures that wait for it, with
a failure of kind `Cut`, and holds nothing any more. Rows that it held may be left as they are. It
is called again if something waits again. A batcher that does not write `refuse` still holds what it
had. What is in flight may wait for that for ever, so the request ends where it is, as one that is
stopped does.

## What an observer is told

A `Request` may have an `Observer`, for a host that times what a request waits for, or draws it. It
is told of each piece of work that the request is made of, when that starts:

| `WorkKind` | What it is | Its name | Its size |
|---|---|---|---|
| `Operation` | a plan, from the first poll of the request to its written response | what `PlanBuilder::name` said, or nothing | 1 |
| `Effect` | the effect of one field on one frame | what `FieldRef::name` said, or the field's key in the response | the rows of the frame |
| `Batch` | what a batcher started in one go | what `Batcher::name` returns, which is the name of its type unless it says otherwise | what `Batcher::waiting` returned |

What `Observer::work` returns is a `Span`. It is kept for as long as the work goes on, and dropped
when that has ended: when it is done, and also when the request is stopped before that or dropped,
and when a kernel panics. Each part of the work runs inside `Span::run`, the first when it starts,
and one each time that a task that it left behind is woken. With `None` nothing more is heard of
that work.

- The operation is around everything else. Effects and batches are beside each other in it, and none
  is in another: what one effect yields is gathered with what others did before anything below it
  starts.
- An effect has ended when everything that it spawned has. One that only gives a batcher its rows
  has ended long before these have results.
- Pure fields are computed inside the operation, and are not work of their own. Neither is an effect
  that does not start, because its arguments fail, because a rule says no to all of its rows, or
  because the request has not the points for it.
- `Observer::frame` is told of each frame as it is opened, with its position and its rows.

`Batcher::waiting` says how many things wait to be started, such as the keys of a loader, and 0 if
nothing does. A request that has an observer asks for it before a batch, and a patient one asks
whether there is anything to let company arrive for.

An observer changes nothing of what a request answers. There is a call for each piece of work and
for each part of it, and none for a row.

## Status

This is an early release, and the API will change. This crate has no parser, schema, validation or
planner, and is not a GraphQL server by itself. A plan is built by hand with `PlanBuilder`, or from
a document and a schema by `manifold-plan`, a crate of the same project.

The crate needs Rust 1.86 or later. It has no `unsafe` code, and no dependencies outside the
standard library.

## License

Licensed under either of

- [Apache License, Version 2.0](https://github.com/shergin/manifold/blob/HEAD/LICENSE-APACHE)
- [MIT license](https://github.com/shergin/manifold/blob/HEAD/LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
