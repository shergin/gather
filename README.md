# Gather

Gather is a GraphQL execution engine for Rust, at an early stage. What exists is the execution core
and a typed layer for writing resolvers. There is no parser, no schema, no validation, no planner
that starts from a document, no derive macros and no HTTP. A plan, which says what to do for one
operation, is built by hand with a builder. Version 0.0.1 of `gather` and `gather-engine` is an
early release. The API will change, and Gather is not usable as a GraphQL server yet.

```sh
cargo add gather
```

## The model

Gather runs a plan in two phases.

- **Resolve.** Effects run once per frame, and their results are stored.
- **Write.** Pure fields run when the writer reaches them, straight into the response.

| Term | Meaning |
|---|---|
| Plan | What to do for one operation, as plain data. Immutable, and shared by every request that runs it. |
| Position | A place in the response where objects of one object type appear under one merged selection, with the fields selected there. |
| Frame | The objects that arrived together at one position. |
| Pure field | A synchronous function of one object. |
| Effect | A field that runs once per frame, because it may suspend or wants its parents together: an `async` resolver, a batch, a load. The word does not mean a side effect: most effects only read. |

A field's result is stored if something other than the writer needs it, or if it cannot be computed
when the writer arrives. The result of an effect is always stored. Everything else is computed in
place. A plan in which nothing is stored runs the writer alone, and its future completes on the
first poll.

One rule decides when work starts: do everything that can be done now; then start, together,
everything that was waiting for company. Objects waiting to become a frame, and keys waiting for a
loader, are released when the driver has nothing else to run. There are no timers.

## Example

```rust
use futures::executor::block_on;
use gather::{Operation, Request, Ty, by_ref};

struct User { id: i64, name: String, posts: Vec<Post> }
struct Post { title: String, author_id: i64 }

impl User {
    fn posts(&self) -> &[Post] { &self.posts }
    async fn karma(&self) -> i64 { 42 }
}

let mut b = Operation::builder();
let (user, post) = (b.position::<User>(), b.position::<Post>());
b.field(user, "id", Ty::INT, |u: &User| u.id);
b.field(user, "name", Ty::STRING, by_ref(|u: &User| &u.name));
b.field(user, "posts", post.list(), User::posts);
b.field(user, "karma", Ty::INT, User::karma);
b.field(post, "title", Ty::STRING, by_ref(|p: &Post| &p.title));
let operation = b.build();

let posts = vec![Post { title: "Notes".into(), author_id: 1 }];
let ada = User { id: 1, name: "Ada".into(), posts };
let response = block_on(operation.execute(user, &ada, Request::default()));
assert_eq!(response.data, br#"{"id":1,"name":"Ada","posts":[{"title":"Notes"}],"karma":42}"#);
assert!(response.errors.is_empty());
```

`id`, `name`, `posts` and `title` are pure. `karma` is an effect because it is `async`. Its form is
read from its signature; nothing else marks it. `by_ref` is needed only for a closure that returns a
borrow of its argument.

`block_on` comes from the `futures` crate, which the libraries do not depend on. The future is not
tied to a runtime. An operation can be run any number of times. `execute_serial` runs it as a
mutation does, one root field after another.

The snippets below add fields to the same builder, before `build`.

### A batch

A resolver that takes `Vec<&P>` is called once per frame, with every parent. It returns one result
per parent, in order. If the `Vec` has another length, no result can be told to belong to a parent:
the field fails for every one of them, with an error of kind `Mistake`, and the request goes on.

```rust
async fn post_counts(users: Vec<&User>) -> Vec<i64> {
    users.iter().map(|u| u.posts.len() as i64).collect()
}

b.field(user, "postCount", Ty::INT, post_counts);
```

### A load

A resolver that needs a keyed lookup returns a `Load`, which is only a key. No future exists per
object.

```rust
use gather::{Load, Lookup};

fn author(post: &Post, users: Lookup<UserById>) -> Load<UserById> {
    users.one(post.author_id)
}

let writer = b.position::<User>();
b.field(writer, "name", Ty::STRING, by_ref(|u: &User| &u.name));
b.field(post, "author", writer.object(), author);
```

`writer` is a second position of the same Rust type, because the author is another place in the
response with its own selection.

The loader receives the keys that every frame and position asked for since its last call. They are
distinct unless it sets `SHARED` to `false`. It returns one result per key, in order.

```rust
use gather::{Loaded, Loader};
use std::collections::HashMap;

struct UserById { names: HashMap<i64, String> }

impl Loader for UserById {
    type Key = i64;
    type Value = User;

    async fn load(&self, ids: &[i64]) -> Vec<Loaded<User>> {
        let find = |id: &i64| match self.names.get(id) {
            Some(name) => Loaded::Found(User { id: *id, name: name.clone(), posts: vec![] }),
            None => Loaded::Missing,
        };
        ids.iter().map(find).collect()
    }
}
```

A lookup that fails for a key is `Loaded::Failed`, with a message or with a
[`Failure`](#what-holds-today) that keeps a value. Every object that asked for the key gets the error,
and they share that value. A loader that returns another number of results than it was given keys
fails every object that asked, as a batch does.

Inside an `async` resolver, `users.get(key).await` joins the same queue. There the parameter is
written with its lifetime: `Lookup<'_, UserById>`.

### Executors

The request future runs on any executor and uses none itself. Loads written as data and batch
resolvers are batched the same on every executor.

`get(key).await` joins the call that goes out when nothing of the request can run. So what a resolver
awaits first decides which call that is. A key that is asked for after the call has gone out goes
with a later one.

On an executor that runs tasks in the order they became ready, nothing more is needed: answers that
are ready together reach the request together. Tokio's multi-thread runtime runs a woken task next,
ahead of the tasks that bring the other answers, and a loader may be called for one key at a time.
Make the request patient there:

```rust
let request = Request::new(&context).patient();
```

When a patient request was woken, has more in flight and is about to start what waits, it goes back to
its executor once. Then it starts what waits, whether or not more has arrived. Such a turn costs next
to nothing on an idle executor. On a busy one it takes as long as the work that is queued before the
request.

Tokio limits what one task does with Tokio's channels and timers per poll. Beyond the limit they are
not ready, even when they are. If a frame has more than about a hundred objects that each wait for
one, the limit splits their loads into several calls, patient or not. Wrap the request in
`tokio::task::unconstrained` then, which lifts it.

### Limits

A host can stop a request, and the request still answers with what it has.

```rust
use gather::Stop;

let stop = Stop::new();
let request = Request::new(&context).stop(&stop);
let answer = operation.execute(user, &ada, request);
```

`stop.now()` may be called from any thread. The engine has no timer. A host that has one races it
against `answer`, calls `stop.now()` when the timer is first, and awaits the same future again: its
next poll completes it. What was in flight is dropped and nothing else starts. Dropping the future
instead ends the request with no answer.

A budget bounds what one request may use:

```rust
use gather::Budget;

let budget = Budget { points: 1_000, objects: 10_000, ..Budget::UNLIMITED };
let request = Request::new(&context).budget(budget);
```

- `points` is how much the request's work may cost.
- `objects` is how many objects the resolve phase may gather. A list that does not fit is not kept in
  part.
- `bytes` is how long `data` may be.
- `errors` is how many errors are listed. `Response::unlisted` counts the rest.

There is no bound unless one is given.

Points are what work costs in the terms of the schema. What a point stands for is up to the schema. A
field that is an effect, such as an `async` resolver, a batch or a load, says what it costs:

```rust
b.field(user, "postCount", Ty::INT, post_counts).cost(5);
```

The cost is charged for every parent of a frame, before the resolver is called. A frame is paid for
whole or not at all: if the request has not that many points left, the resolver is not called for any
of its parents, and nothing else starts. A field that says nothing is free. A pure field cannot have
a cost, and giving it one is a panic.

A loader says what a key costs with `const COST: u32`, next to `SHARED`. Every key of a call is
charged before the call is made, and without the points the call is not made. This comes on top of
the cost of the field that asked. A batcher or a kernel written by hand charges what it knows its
work comes to with `engine::Scope::charge`.

`Response::spent` is how many points the request was charged, with or without a bound. It is what a
rate limiter bills. It is never more than the budget. The engine counts points as the work starts: an
estimate of what a request will cost, made before it runs, is a planner's job and is not there yet.

`Response::cut` says why the response lacks something, if it does: `Cut::Stop`, `Cut::Points`,
`Cut::Objects` or `Cut::Bytes`. After a stop, or when the points or the objects are spent, each
stored field that was not resolved is `null`, or what its type makes of that, with an error of kind
`Cut`. Pure fields of the objects that did arrive are still computed. A response that is too long is
not delivered: `data` is `null`, with an error of kind `Cut`. A request that was stopped with nothing
of its response missing has `None`. In `execute_serial`, the points and the objects are for all root
fields together, and no root field runs after the one that was cut short.

Some things the engine does not bound. A stop takes effect between polls, so a resolver that does
not return is not interrupted. A loader is given every key that waits in one call; one that must not
ask for so many at once splits them itself. Objects that are written in place are not gathered, and
only `bytes` bounds them.

Objects and lists together nest at most `Plan::MAX_DEPTH` deep. A plan that goes deeper is refused
when it is built.

### A context value

A parameter `&T` is the request's context value of type `T`. The type opts in with `Resource`.

```rust
use gather::Resource;

struct Cdn { host: String }
impl Resource for Cdn {}

fn avatar(user: &User, cdn: &Cdn) -> String {
    format!("https://{}/{}.png", cdn.host, user.id)
}

b.field(user, "avatar", Ty::STRING, avatar);
```

Context values and loaders are given to the request:

```rust
use gather::Context;

let users = UserById { names: HashMap::from([(1, "Ada".into())]) };
let context = Context::new().with(users).with(Cdn { host: "cdn.example".into() });
let response = block_on(operation.execute(user, &ada, Request::new(&context)));
```

A value or loader that a resolver takes as a parameter and the request does not bring is a panic
when `execute` is called, before any resolver runs. A resolver takes up to four parameters after its
parent. The field's arguments are one of them, as `Args<A>`.

### Arguments made per request

`.args(value)` gives a field the same arguments in every request. A plan is shared, so arguments
that depend on a request's variables are given as a `Recipe`: plain data kept with the plan, which
makes them from the context. They are made once per request, or per root field of
`execute_serial`, when the field first asks for them. The resolver takes `Args<A>` either way.

```rust
use gather::{Args, Manifest, Recipe};

struct Size { px: i64 }
struct Variables { size: i64 }

/// `icon(px: $size)`: where the argument comes from.
struct PxFromSize;

impl Recipe for PxFromSize {
    type Args = Size;

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Variables>();
    }

    fn make(&self, context: &Context) -> Size {
        Size { px: context.get::<Variables>().expect("checked before the request ran").size }
    }
}

fn icon(user: &User, Args(size): Args<Size>) -> String {
    format!("{}-{}.png", user.id, size.px)
}

b.field(user, "icon", Ty::STRING, icon).args_from(PxFromSize);

let context = Context::new().with(Variables { size: 64 });
```

## What holds today

- **No `unsafe` in the library crates.** The workspace forbids it, and both crates inherit that. The
  benchmark package has `unsafe` of its own.
- **The request future is `Send`.** An `async` resolver whose future is not `Send` does not compile.
- **The response is valid JSON of the declared shape, or the field has an error with a path.**
  Lists, objects, leaves and nullability are enforced as values are written, and a null in a
  non-null place moves up to the nearest nullable level. A leaf is held to its declared type, so a
  string returned for an `Int` field is an error. There is one limit: a `Json` value, which
  delivers a scalar or a whole object or list as text, is checked to be JSON but not to be of the
  declared type.
- **A resolver that does not fit its field does not compile.** This covers a resolver for another
  parent type, objects sent to a position of another type, a list where one object is declared, and
  objects where a leaf is declared. Which leaf type is declared is not part of this check. Kernels
  written by hand against `gather-engine` are checked when the plan is built instead.
- **An error says what kind of thing it is, and may carry the value it came from.** `Error::kind`
  tells a failure of a resolver from a null where none may be, from a number that its type cannot
  represent, and from a mistake of a resolver or a plan. A resolver can say otherwise of its own
  failure, with `Failure::kind`. Whatever a resolver fails with becomes the
  message if it implements `Display`. `Failure::of` also keeps the value itself, for the code that
  writes the response to make extensions of, or to log. The rows of a batch that failed as a whole
  share one value.

```rust
use gather::Failure;

#[derive(Debug)]
struct Denied { role: &'static str }

impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "only for the role {}", self.role)
    }
}

fn email(_: &User) -> Result<String, Failure> {
    Err(Failure::of(Denied { role: "admin" }))
}

for error in &response.errors {
    if let Some(denied) = error.source::<Denied>() {
        println!("{} needs the role {}", error.path_json(), denied.role);
    }
}
```

### Panics

The engine catches no panic. A panic in a resolver unwinds through the request's future, and
everything the request kept is dropped on the way. To isolate it is the host's choice.

The libraries panic for these mistakes of the program, at the earliest point where they can be seen:
a mistake in how a plan is put together, such as positions that form a cycle, or objects and lists
that together nest more than `Plan::MAX_DEPTH` deep; a request that lacks a context value that the
plan needs; and a kernel that breaks the engine's own rules, such as a row of the wrong Rust type or
a row index out of range. A value that does not fit the declared type is an error of its field. Its
kind is `Mistake` if it is of another shape or kind than declared, `Null` for a null where none may
be, and `Unrepresentable` for a number out of range. A batch or a loader that returns a wrong number
of results is an error of kind `Mistake` as well, at every field that waited for it.

## Layout

```text
crates/gather-engine/   the untyped core: runs a plan, knows nothing of resolvers as written
crates/gather/          the typed side: resolvers, typed parameters, loads, the builder
benches/                a benchmark against hand-written executors; not part of the library
check/                  a reference executor and a fuzzer that compares the engine with it
```

`gather` uses only the public interface of `gather-engine`, and re-exports it as `gather::engine`.

The modules of `gather-engine`:

| Module | What it is |
|---|---|
| `plan` | positions, their fields and what is stored: immutable tables |
| `kernel` | the two kernel traits, batchers, and the table that holds kernels |
| `row` | objects with their Rust type erased, checked when read |
| `owners` | the values a request keeps until it ends |
| `store` | what the resolve phase found: one table of rows, a slot per stored field |
| `tasks` | work that is waiting, each with a waker of its own |
| `driver` | the resolve phase: frames, and the rule for when work starts |
| `frame` | what a kernel sees of all that |
| `scope` | the request's context values, and what one execution shares |
| `spawn` | futures as tasks |
| `sink` | bytes out, and the declared type enforced |
| `ty` | declared types |
| `json` | JSON text: writing it and checking it |
| `writer` | the write phase |
| `exec` | a request in, a response out |

A *kernel* is a resolver as the engine sees it, with its types erased.

## Building and testing

```sh
cargo test --workspace --exclude gather-benches
cargo +nightly miri test -p gather-engine -p gather
```

`rust-toolchain.toml` selects stable. The libraries need Rust 1.86 or later, for trait upcasting.
Miri needs a nightly toolchain with the `miri` component.

`check/` makes up plans, data and schedules, and compares what the engine answers with what a naive
executor does. A few thousand cases run with the other tests; for longer campaigns, on one thread
per request or with wake-ups from other threads:

```sh
cargo run --release -p gather-check -- --cases 1000000 --seed 1
cargo run --release -p gather-check -- --cases 100000 --seed 1 --mode threaded
```

`check/tests/runtime.rs` runs requests on Tokio's runtimes and says which loads share a call there. It
runs with the other tests.

The benchmark compares the engine with baseline executors on synthetic data. To run one scenario and
print tab-separated samples:

```sh
cargo bench -p gather-benches --bench exec -- flat
```

`benches/run.sh` runs every scenario three times on the system allocator and on mimalloc. It writes
to the directory named by `BENCH_DATA`, by default one that git ignores, and overwrites earlier
samples there. `benches/icount.sh` counts instructions instead of time, on macOS only. The baselines
are hand-written executors that imitate designs. They are not published libraries, and the results
say nothing about any published library's speed.

## Not there yet

- A parser, a schema, validation, and a planner from a document to a plan.
- An estimate of what a request will cost, made before it runs. That is the planner's job too.
- Derive macros.
- HTTP, and the response envelope: `Response` holds the JSON of `data` and a list of errors.
- A panic policy. A panic in a resolver unwinds through the request.
- The writer as an explicit stack. It is recursive now, and how deep it goes is bounded when a plan is
  built.
- Incremental delivery (`@defer`, `@stream`).
- Subscriptions and sources as parts of the library. Both can be built on the public
  interface today, and the tests `events.rs` and `raw_source.rs` do so; but a source is
  handed its selection by hand, because there is no planner to give it one.

## License

Licensed under either of

- [Apache License, Version 2.0](https://github.com/shergin/gather/blob/main/LICENSE-APACHE)
- [MIT license](https://github.com/shergin/gather/blob/main/LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
