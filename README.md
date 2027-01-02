# Manifold

**GraphQL engine for your Rust rewrite**

Manifold is modern and built for performance at scale. It batches and deduplicates the calls to your
backends, compiles each query once, and streams the data that matters first. Federation and
extensions are part of the engine, and your schema is plain Rust.

It is at an early stage, and the API will change.

```sh
cargo add manifold
```

Manifold was called Gather before version 0.2.0. Version 0.1.0 of `manifold` on crates.io is a
geometry library, from before the name was given to this project.

## Quick start

A struct is an object type, its fields are fields, and the methods of an `impl` block are fields
with resolvers.

```rust
use futures::executor::block_on;
use manifold::{Object, Request, Schema, resolvers};

#[derive(Object)]
struct Query { users: Vec<User> }

/// Someone who writes.
#[derive(Object)]
struct User { name: String, posts: Vec<Post> }

#[derive(Object)]
struct Post { title: String }

#[resolvers]
impl Query {
    /// The user of this name.
    fn user(&self, name: &str) -> Option<&User> {
        self.users.iter().find(|user| user.name == name)
    }
}

#[resolvers]
impl User {
    async fn karma(&self) -> i32 { 42 }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let schema = b.build()?;

    let ada = User { name: "Ada".into(), posts: vec![Post { title: "Notes".into() }] };
    let service = schema.serve().query(Query { users: vec![ada] }).build()?;

    let document = "query ($name: String!) { user(name: $name) { name karma posts { title } } }";
    let variables = r#"{ "name": "Ada" }"#;
    let reply = block_on(service.execute(document, None, Some(variables), Request::default()));
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        r#"{"data":{"user":{"name":"Ada","karma":42,"posts":[{"title":"Notes"}]}}}"#
    );
    Ok(())
}
```

`register` adds a type and every type its fields refer to. `build` checks the schema and its code,
and returns everything that is wrong with the schema, or if nothing is, with the code. `serve` makes
a `Service`, which is shared by every request. `execute` takes the document, the name of an
operation if the document has several, the variables as JSON, and a `Request`, which has what the
engine is told of this one request.

The answer is a `Reply`. It is `Refused` if the request was wrong and nothing ran, or `Answered`.
`to_json` writes either as a GraphQL response. The service keeps the plans of the documents it has
seen, and answers introspection from the schema. `SchemaBuilder::introspection(false)` turns that
off: a request that selects `__schema` or `__type` is then refused before anything runs, and
`__typename` is answered either way.

The examples take `block_on` from the `futures` crate, which the libraries do not depend on. The
future of a request is not tied to a runtime.

## Writing resolvers

The form of a resolver is read from its signature. Nothing else marks it.

| Written as | Runs | In `#[resolvers]` |
|---|---|---|
| `fn(&P, ..)` | pure: when the writer reaches the field, for each object | yes |
| `async fn(&P, ..)` | one future for each object | yes |
| `async fn(Vec<&P>, ..)` | a batch: one call for all the objects that arrived together | yes |
| `fn(&P, ..) -> Load<L>` | a load: only a key, and no future for each object | yes |

The fields of the subscription type are apart: their methods return a stream of events
([Subscriptions](#subscriptions)).

In a block, a batch is an `async` function that takes `Vec<&Self>` first. Any of the four can also
be added with `SchemaBuilder::field`, to a type that derives `Object` or to one that is declared by
hand. This program has all four, with a load that finds one object and one that finds many:

```rust
use std::collections::HashMap;

use futures::executor::block_on;
use manifold::{
    Args, Arguments, Context, Failure, Load, Loaded, Loader, Lookup, Object, Request, Resource,
    Schema, resolvers,
};

#[derive(Object)]
struct Query { #[graphql(skip)] posts: Vec<Post> }

#[derive(Object)]
struct Post { id: i64, title: String, #[graphql(skip)] author_id: i64 }

#[derive(Object)]
struct User { id: i64, name: String }

#[derive(Object)]
struct Comment { text: String }

/// The arguments of `Query.posts`, as one value.
#[derive(Arguments)]
struct Page {
    #[graphql(default = 0)]
    skip: u32,
    #[graphql(default = 10)]
    first: u32,
}

#[resolvers]
impl Query {
    /// Pure, with its arguments as one value.
    fn posts(&self, Args(page): Args<Page>) -> Vec<&Post> {
        self.posts.iter().skip(page.skip as usize).take(page.first as usize).collect()
    }
}

/// A context value: what a resolver takes as `&Cdn`.
struct Cdn { host: String }

impl Resource for Cdn {}

#[resolvers]
impl User {
    /// Pure, with an argument by name and a context value.
    fn avatar(&self, #[graphql(default = 64)] px: i32, cdn: &Cdn) -> String {
        format!("https://{}/{}-{px}.png", cdn.host, self.id)
    }
}

#[resolvers]
impl Post {
    /// Called for each post, and awaits a load.
    #[graphql(cost = 1)]
    async fn byline(&self, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
        let author = users.get(self.author_id).await?;
        Ok(author.map(|user| format!("{} by {}", self.title, user.name)))
    }

    /// A load: the key of the post's author. The field is `author: User`.
    fn author(&self, users: Lookup<UserById>) -> Load<UserById> {
        users.load(self.author_id)
    }

    /// A load that finds many. The field is `comments: [Comment!]!`.
    fn comments(&self, comments: Lookup<CommentsByPost>) -> Load<CommentsByPost> {
        comments.load(self.id)
    }

    /// A batch: called once, with every post.
    #[graphql(cost = 5)]
    async fn headline(posts: Vec<&Self>, length: u32) -> Vec<String> {
        posts.iter().map(|post| post.title.chars().take(length as usize).collect()).collect()
    }
}

struct UserById { names: HashMap<i64, String> }

impl Loader for UserById {
    type Key = i64;
    type Value = User;

    async fn load(&self, ids: &[i64]) -> Vec<Loaded<User>> {
        let find = |id: &i64| match self.names.get(id) {
            Some(name) => Loaded::Found(User { id: *id, name: name.clone() }),
            None => Loaded::Missing,
        };
        ids.iter().map(find).collect()
    }
}

struct CommentsByPost { texts: HashMap<i64, Vec<String>> }

impl Loader for CommentsByPost {
    type Key = i64;
    type Value = Vec<Comment>;

    async fn load(&self, posts: &[i64]) -> Vec<Loaded<Vec<Comment>>> {
        let comment = |text: &String| Comment { text: text.clone() };
        let find = |post: &i64| match self.texts.get(post) {
            Some(texts) => Loaded::Found(texts.iter().map(comment).collect()),
            None => Loaded::Missing,
        };
        posts.iter().map(find).collect()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let schema = b.build()?;

    let post = |id, title: &str, author_id| Post { id, title: title.into(), author_id };
    let posts = vec![post(1, "Zero", 1), post(2, "Notes", 1), post(3, "Letters", 2)];
    let service = schema.serve().query(Query { posts }).build()?;

    let users = UserById { names: HashMap::from([(1, "Ada".into())]) };
    let texts = HashMap::from([(2, vec!["More!".into(), "Yes".into()])]);
    let comments = CommentsByPost { texts };
    let cdn = Cdn { host: "cdn.example".into() };
    let context = Context::new().with(users).with(comments).with(cdn);
    let document = "{
        posts(skip: 1) {
            byline headline(length: 3) author { name avatar(px: 32) } comments { text }
        }
    }";
    let reply = block_on(service.execute(document, None, None, Request::new(&context)));
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        concat!(
            r#"{"data":{"posts":["#,
            r#"{"byline":"Notes by Ada","headline":"Not","#,
            r#""author":{"name":"Ada","avatar":"https://cdn.example/1-32.png"},"#,
            r#""comments":[{"text":"More!"},{"text":"Yes"}]},"#,
            r#"{"byline":null,"headline":"Let","author":null,"comments":[]}]}}"#
        )
    );
    Ok(())
}
```

**A batch** returns one result for each parent, in order, or that `Vec` in a `Result`: an `Err`
fails the field for every parent. If the `Vec` has another length, no result can be told to belong
to a parent: the field fails for every one of them, with an error of kind `Mistake`, and the request
goes on.

**A load** is a key, and its field is resolved with what the loader finds under that key, as by a
method that returns a reference to it. So the loader's values say the type of the field:

| `Loader::Value` | The field |
|---|---|
| `User` | `User` |
| `Vec<Comment>` | `[Comment!]!` |
| `Arc<User>`, `Vec<Arc<User>>` | `User`, `[User!]!` |
| `i32` | `Int` |
| an enum that derives `Union` or `Interface` | the union, the interface |

Where a loader finds nothing under a key, it says `Loaded::Missing`. The field is null then, and a
field that is a list is empty. This is why a field that is loaded and is not a list is nullable.
`users.none()` is the same nothing, for an object that has no key. For a list that may be null the
loader's values are `Option<Vec<Comment>>`, and it finds `None` where it is.

Objects that ask for the same key share what was found. An effect of an object that was found runs
once, however many objects refer to it, alone or in a list.

**A loader** receives the keys that every field asked for since its last call. They are distinct
unless it sets `SHARED` to `false`, and then nothing that it finds is shared. It returns one result
for each key, in order. A lookup that fails for a key is `Loaded::Failed`, with
[what it failed with](#what-holds-today). Every object that asked for the key gets the error. A
loader that returns another number of results than it was given keys fails every object that asked,
as a batch does. Inside an `async` resolver, `users.get(key).await` joins the same queue, and gives
what was found by reference: this is for a field that makes something else of it, and a loader that
is only asked this way may find anything. If the load failed, the resolver is handed the `Failure`. It
can fail with it, or look at it and go on: `failure.source::<E>()` is the value that the loader failed
with, and `failure.kind()` is `ErrorKind::Cut` for a load that was never made.

**Context values** and loaders are given to the request. A type that is a context value says so with
`Resource`. An `Arc` of one is one too, taken as `&Arc<Store>`. If an operation selects a field
whose resolver takes one that the request does not bring, that is a panic, before any resolver runs.
`Service::lacking` tells a server so when it starts: it lists everything that the schema's resolvers
take and a given context does not have.

**Arguments** of a method are its parameters by name, or one value that it takes as `Args<A>`. For a
function that is given to `SchemaBuilder::field`, the field is told its arguments:
`.args::<Page>()`, or `.argument("px", INT)` for each, which the function reads by name from
`Args<ArgumentSet>`. Such a function takes up to four parameters after its parent.

An argument may be read as a Rust type that takes less than its GraphQL type does, such as `u32` for
`Int`. The request is checked against the GraphQL type. The Rust type is read when the arguments of
the field are, so `first: -1` for a `u32` is an error of that field, and the request is not refused.

**A struct with type parameters** is an object type for each type that it is used with. GraphQL has
no parameters, so each has a name of its own, which starts with the parameter's:

```rust
use manifold::{Object, ObjectType, Schema, resolvers};

#[derive(Object)]
struct Review { stars: i32 }

#[derive(Object)]
struct Page<T: ObjectType> { items: Vec<T>, next: Option<String> }

#[resolvers]
impl<T: ObjectType> Page<T> {
    fn count(&self) -> i32 { self.items.len() as i32 }
}

#[derive(Object)]
struct Query { reviews: Page<Review> }

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let schema = b.build()?;
    let page = "type ReviewPage {\n  items: [Review!]!\n  next: String\n  count: Int!\n}";
    assert!(schema.definition().to_string().contains(page));
    Ok(())
}
```

`#[graphql(name = "PageOf{T}")]` on the struct puts the parameter's name elsewhere. A parameter that
is no type of the schema, such as the store in `struct Query<S: Store>`, is left out of a name that
is given without braces.

**A directive** of the schema's own is applied with `#[graphql(directives = [..])]`, to a type, a field,
an argument or a value of an enum. Each is a `Directive`, which is a value that a function can make:
`fn key(fields: &str) -> Directive { Directive::new("key").argument("fields", fields) }`. What the
directive is, and where it may stand, is said once, with `SchemaBuilder::data`.

**A cost** is what a field takes from a request's budget for each object. Only a field that is not
pure can have one. See [Limits](#limits).

The module documentation of `manifold::resolve` lists what a resolver may return: objects by
reference or by value, lists, `Option`, `Result`, `Box` and `Arc`. The [README of
`manifold-macros`](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-macros/README.md)
has the options of the macros. Interfaces, unions, enums, input objects and scalars are derived from
Rust types, with `Interface`, `Union`, `Enum`, `InputObject` and `Scalar`, or declared with
`SchemaBuilder`. `Arguments` is derived for a struct of arguments.

## Subscriptions

A method of the subscription type returns an `EventStream`: the events of one subscription. Each
event is the value of the field for one answer, so a stream of `Tick`s is a field of type `Tick!`.

```rust
use futures::executor::block_on;
use manifold::{EventStream, Object, Request, Schema, resolvers};

#[derive(Object)]
struct Query { version: i32 }

#[derive(Object)]
struct Tick { number: i32 }

#[resolvers]
impl Tick {
    fn odd(&self) -> bool { self.number % 2 == 1 }
}

/// The object that subscriptions start at.
#[derive(Object)]
struct Subscription;

#[resolvers]
impl Subscription {
    /// Two numbers, starting with `from`.
    fn ticks(&self, from: i32) -> EventStream<Tick> {
        EventStream::of((from..from + 2).map(|number| Tick { number }))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<Subscription>();
    let service = b.build()?.serve();
    let service = service.query(Query { version: 1 }).subscription(Subscription).build()?;

    let document = "subscription { ticks(from: 7) { number odd } }";
    let started = block_on(service.subscribe(document, None, None, Request::default()));
    let mut subscription = started.map_err(|refusal| refusal.errors)?;
    let mut replies = Vec::new();
    while let Some(reply) = block_on(subscription.next()) {
        replies.push(String::from_utf8(reply.to_json())?);
    }
    assert_eq!(
        replies,
        [
            r#"{"data":{"ticks":{"number":7,"odd":true}}}"#,
            r#"{"data":{"ticks":{"number":8,"odd":false}}}"#,
        ]
    );
    Ok(())
}
```

A stream is made in one of four ways:

- `EventStream::of(events)`, from events that are there already: anything that can be iterated over.
- `EventStream::from_fn(next)`, from a function that returns the future of the next event, or of
  `None` when there are no more. It is called again when an event was handed over.
- `EventStream::unfold(state, next)`, from something that is waited on for each event, such as the
  receiving end of a channel. `next` takes the state and returns the future of the next event with
  the state to go on from, or of `None`. The future may borrow from the state while it waits, so
  whatever else an event needs, such as an argument of the field, goes into the state as well: an
  `async` closure cannot lend what it captured.
- `EventStream::poll_fn(poll)`, from a function that is polled: a channel's `poll_recv`, or the
  `poll_next` of a stream of another library.

The method is called once, when the subscription starts. It takes what any resolver of one object
does: arguments, context values and loaders. It may be `async`, and it may return a `Result` of the
stream. An `Err` refuses the subscription, as `Step::Source`, with what it says. An event is `Send +
Sync + 'static`. The macro goes by the name `EventStream` in the return type, and does not see
through a type alias. Without the macro, `SchemaBuilder::subscribe` adds such a field.

`next` asks for one event, runs the operation for it and gives the reply. Events are answered one at
a time, in order. Each is a run of its own: loaders are called again, the whole budget of the
`Request` is there again, and a field that fails for one event says nothing of the next. Dropping
the `Subscription` drops the stream. So does a stop of the request ([Limits](#limits)): `next` then
returns `None`, at once if it was waiting for an event. A request that is stopped before its
subscription has opened is refused, as `Step::Source`.

`subscribe` takes a query or a mutation too, which has one reply. `execute` refuses a subscription.

## Over HTTP

A server comes with the feature `server`, which is not on by default:

```sh
cargo add manifold --features server
cargo add tokio --features macros,rt-multi-thread,net,signal
```

`manifold::server` is that server, on tokio and hyper. It serves queries, mutations and
subscriptions over HTTP/1.1 and HTTP/2, with server-sent events and WebSockets:

```rust,ignore
use manifold::server::{Endpoint, Handler, Server};

let handler = Handler::builder(Endpoint::new(service)).gate(context).build();
let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
let shutdown = async { tokio::signal::ctrl_c().await.expect("the process can be told to end") };
Server::new(handler).serve(listener, shutdown).await;
```

It answers at `/graphql`, and stops a request that takes longer than 30 seconds. A `Context` as the
gate lets everyone in. An application that asks who its callers are implements `Gate`, and gives
each of them a context, a budget and a time if theirs differ, and an
[observer](#observing-a-request) if one is to be told of their requests. Layers of tower go around
the handler with `Server::wrap`: CORS, compression, a log of requests. A `Handler` is also a service
of tower and of hyper, and can be mounted in a server that is there already, such as a router of
axum. What a `Gate` and a `Handler` take and give are the requests and responses of the crate
`http`, which is there as `manifold::server::http`. The [README of
`manifold-server`](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-server/README.md),
the crate that `manifold::server` is, has the settings, and says what the server does not do.

`manifold::http` is what it is built on, for whoever has another stack. With the feature `http` it
comes alone, without tokio and hyper. It answers GraphQL requests over HTTP and is not a server. An
`Endpoint` holds a `Service`. It takes the method, the query of the URL, two headers and the body,
and gives the status, the content type and the body to send back. It can be told what an error and a
response have as their `extensions`. A request may name its document and not bring it, if the
endpoint is given `Endpoint::documents`, a function that finds one by its id, and
`Endpoint::ad_hoc(false)` has no other documents answered. A subscription is answered with
server-sent events, or over a WebSocket in the protocol `graphql-transport-ws`, for which a `Socket`
says what to send for the messages that come. The [README of
`manifold-http`](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-http/README.md), the
crate that `manifold::http` is, has examples, and says what it does and does not do.

[`examples/server`](https://github.com/shergin/manifold/tree/HEAD/examples/server) is a small
lending library, served with `manifold::server`. It uses every part of the typed front end: each
derive, each form of a resolver, loaders, context values, a subscription, limits and codes of
errors. `cargo run -p manifold-example` starts it, and its README has requests to send.
[`examples/rick-and-morty`](https://github.com/shergin/manifold/tree/HEAD/examples/rick-and-morty)
is a public API that exists, rewritten: its real data, the answers that it gives, and a Dockerfile.

## A subgraph of a federated graph

In a federated graph a router answers each request out of several servers, its subgraphs. With the
feature `federation`, which is not on by default, `manifold::federation` makes a schema one of them.
This one has the reviews of a shop, and takes a field of its products over from the subgraph
`products`, which is written in something else:

```rust,ignore
use std::collections::HashMap;

use futures::executor::block_on;
use manifold::federation::{Subgraph, overrides};
use manifold::{Context, Id, Loaded, Loader, Object, Request, Schema, resolvers};

#[derive(Object)]
struct Query { version: i32 }

/// This subgraph has the reviews.
#[derive(Object)]
struct Review { id: Id, stars: i32, product: Product }

/// The subgraph `products` has the products, and this one adds to them.
#[derive(Object)]
struct Product { id: Id }

#[resolvers]
impl Product {
    /// The router asked `products` for this until now.
    #[graphql(directives = overrides("products"))]
    fn reviews_url(&self) -> String {
        format!("https://shop.example/{}/reviews", self.id.0)
    }
}

/// The stars of each review, and the product that it is of.
struct ReviewById(HashMap<&'static str, (i32, &'static str)>);

impl Loader for ReviewById {
    type Key = Id;
    type Value = Review;

    async fn load(&self, ids: &[Id]) -> Vec<Loaded<Review>> {
        let find = |id: &Id| {
            let &(stars, product) = self.0.get(id.0.as_str())?;
            Some(Review { id: id.clone(), stars, product: Product { id: product.into() } })
        };
        ids.iter().map(|id| find(id).map_or(Loaded::Missing, Loaded::Found)).collect()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    let query = b.register::<Query>();
    let subgraph = Subgraph::builder()
        .entity::<ReviewById>("id", |review| review.read("id"))
        .extension("id", |product| Ok(Product { id: product.read("id")? }))
        .build(b, query)?;
    // What the graph is composed from.
    assert!(subgraph.sdl().contains(r#"reviewsUrl: String! @override(from: "products")"#));

    // What a router sends.
    let service = subgraph.into_schema().serve().query(Query { version: 1 }).build()?;
    let document = "query ($representations: [_Any!]!) {
        _entities(representations: $representations) {
            ... on Review { stars product { id } }
            ... on Product { reviewsUrl }
        }
    }";
    let variables = r#"{ "representations": [
        { "__typename": "Product", "id": "kettle" },
        { "__typename": "Review", "id": "7" },
        { "__typename": "Review", "id": "8" }
    ] }"#;
    let context = Context::new().with(ReviewById(HashMap::from([("7", (5, "teapot"))])));
    let reply = block_on(service.execute(document, None, Some(variables), Request::new(&context)));
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        concat!(
            r#"{"data":{"_entities":[{"reviewsUrl":"https://shop.example/kettle/reviews"},"#,
            r#"{"stars":5,"product":{"id":"teapot"}},null]}}"#
        )
    );
    Ok(())
}
```

The router finds an object of such a type by its key, in one of two ways:

- **An `entity`** is what this server has. A [loader](#writing-resolvers) finds it, or says that it
  is missing, and the function beside it makes the loader's key of what the router sends. However
  many are asked for by one key of their type, they are one call of the loader.
- **An `extension`** is what another subgraph has and this one adds fields to. The function makes
  the object itself of what the router sends, and nothing is looked up for it. What its fields need
  they load, as those of any object do.

`build` takes the schema's builder and the query type. It adds the fields `_service` and
`_entities`, defines the directives of the federation that the schema uses, and links the first
version 2 that has them. The directives are functions, such as `external`, `requires` and
`shareable`. A type that is only referred to, and that has no fields here but its key, has the
directive `reference` and is neither of the two above.

`Subgraph::sdl` is the text that a graph is composed from, and `_service` answers with the same.
Anyone who can send the server a request can read it, and ask for any entity by its key, so such a
server is for the router to reach, and not for the clients of the graph.

Composition is not here, and neither is a router: both are other programs. Subgraphs written by this
module have been composed with Apollo's composition library, version 2.14.5 of `@apollo/composition`.
No router has asked one for anything yet.
[`examples/subgraph`](https://github.com/shergin/manifold/tree/HEAD/examples/subgraph) takes the
reviews of a shop over from an older server, and is served with `manifold::server`.

## The model

Manifold runs a plan in two phases.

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

## Executors

The request future runs on any executor and uses none itself. Loads written as data and batch
resolvers are batched the same on every executor.

`get(key).await` joins the call that goes out when nothing of the request can run. So what a
resolver awaits first decides which call that is. A key that is asked for after the call has gone
out goes with a later one.

On an executor that runs tasks in the order they became ready, nothing more is needed: answers that
are ready together reach the request together. Tokio's multi-thread runtime runs a woken task next,
ahead of the tasks that bring the other answers, and a loader may be called for one key at a time.
Make the request patient there, with `Request::new(&context).patient()`.

When a patient request was woken, has more in flight and is about to start what waits, it goes back
to its executor once. Then it starts what waits, whether or not more has arrived. Such a turn costs
next to nothing on an idle executor. On a busy one it takes as long as the work that is queued
before the request.

Tokio limits what one task does with Tokio's channels and timers per poll. Beyond the limit they are
not ready, even when they are. If a frame has more than about a hundred objects that each wait for
one, the limit splits their loads into several calls, patient or not. Wrap the request in
`tokio::task::unconstrained` then, which lifts it.

`manifold::server` runs every request patient and unconstrained.

## Limits

A host can stop a request, and the request still answers with what it has. A budget bounds what one
request may use. Both are part of the `Request`:

```rust
use std::thread;
use std::time::Duration;

use futures::executor::block_on;
use manifold::{Budget, Cut, Object, Reply, Request, Schema, Stop, resolvers};

#[derive(Object)]
struct Query { version: i32 }

#[resolvers]
impl Query {
    #[graphql(cost = 5)]
    async fn report(&self) -> Option<i32> { Some(1) }

    /// Never answers.
    async fn stuck(&self) -> Option<i32> {
        std::future::pending().await
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = b.build()?.serve().query(Query { version: 7 }).build()?;

    // Stopped from outside, here by another thread.
    let stop = Stop::new();
    let reply = thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(Duration::from_millis(20));
            stop.now();
        });
        block_on(service.execute("{ version stuck }", None, None, Request::default().stop(&stop)))
    });
    let Reply::Answered(response) = reply else { unreachable!() };
    assert_eq!(response.data, br#"{"version":7,"stuck":null}"#);
    assert_eq!(response.cut, Some(Cut::Stop));

    // The report costs more than the request has, so its resolver is not called.
    let budget = Budget { points: 4, ..Budget::UNLIMITED };
    let request = Request::default().budget(budget);
    let reply = block_on(service.execute("{ version report }", None, None, request));
    let Reply::Answered(response) = reply else { unreachable!() };
    assert_eq!(response.data, br#"{"version":7,"report":null}"#);
    assert_eq!((response.cut, response.spent), (Some(Cut::Points), 0));
    Ok(())
}
```

`stop.now()` may be called from any thread. The engine has no timer. A host that has one races it
against the answer, calls `stop.now()` when the timer is first, and awaits the same future again:
its next poll completes it. What was in flight is dropped and nothing else starts. Dropping the
future instead ends the request with no answer.

The fields of a `Budget`:

- `points` is how much the request's work may cost.
- `objects` is how many objects the resolve phase may gather. A list that does not fit is not kept
  in part.
- `bytes` is how long `data` may be.
- `errors` is how many errors are listed. `Response::unlisted` counts the rest.

There is no bound on what a request uses while it runs unless one is given. What a document may cost
before it runs, to read, to check and to plan, is bounded by the service, and `ServiceBuilder`
changes those bounds. The length of the variables is the caller's to bound.

What a point stands for is up to the schema. The cost of a field is charged for every parent of a
frame, before the resolver is called. A frame is paid for whole or not at all: if the request has
not that many points left, the resolver is not called for any of its parents. A field that says
nothing is free. A schema in which a pure field has a cost is refused when it is built.

A loader says what a key costs with `const COST: u32`, next to `SHARED`. Every key of a call is
charged before the call is made, and without the points the call is not made. This comes on top of
the cost of the field that asked. A batcher or a kernel written by hand charges what it knows its
work comes to with `engine::Scope::charge`.

When a request has not the points for what is about to start, nothing more of it starts: no
resolver, no batch and no call of a loader, whatever they cost. What has started was paid for, and
goes on to its end. What it brings is in the response, objects with their pure fields. A resolver
that is waiting for a loader which is not called, or asks it later, is told: `get(key).await` gives
it a `Failure` of kind `Cut`. With `?` its field fails with that, and a resolver that can do without
goes on. A batcher written by hand tells those who wait for it in `engine::Batcher::refuse`. Without
that the request ends where it is, and what is in flight is dropped.

A stop ends a request where it is, and so does an object or a byte too many. What is in flight is
then dropped, also if the points had run out before.

`Response::spent` is how many points the request was charged, with or without a bound. It is what a
rate limiter bills. It is never more than the budget. Points are counted as the work starts: nothing
estimates what a request will cost before it runs.

`Response::cut` says why the response lacks something, if it does: `Cut::Stop`, `Cut::Points`,
`Cut::Objects` or `Cut::Bytes`. After a stop, or when the points or the objects are spent, each
stored field that was not resolved is `null`, or what its type makes of that, with an error of kind
`Cut`. Pure fields of the objects that did arrive are still computed. A response that is too long is
not delivered: `data` is `null`, with an error of kind `Cut`. A request whose response lacks nothing
has `None`, though it was stopped or had no points left. In a mutation, the points and the objects
are for all root fields together, and no root field runs after the one that was cut short.

Some things the engine does not bound. A stop takes effect between polls, so a resolver that does
not return is not interrupted. A loader is given every key that waits in one call; one that must not
ask for so many at once splits them itself. Objects that are written in place are not gathered, and
only `bytes` bounds them.

Objects and lists together nest at most `Plan::MAX_DEPTH` deep. A service refuses an operation that
goes deeper before it runs.

## Observing a request

A `Request` may have an `Observer`, which is told of each piece of the request's work when it
starts: the operation, by the name that the document gives it; each run of an effect, by the field's
name in the schema, with the number of objects it is for; and each call of a loader, by the loader's
type, with the number of keys. What `Observer::work` returns is a `Span`. It is dropped when that
piece has ended, however it ends, so a span that remembers when it was made knows how long the work
took. Every part of the work runs inside `Span::run`, where a library for traces puts its own span
in place.

Pure fields are not work of their own, and nothing is called for an object. `manifold::server` takes
an observer from the gate. The [README of
`manifold-server`](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-server/README.md#observing-requests)
has one that writes a log, and one for `tracing`.

## What holds today

- **No `unsafe` in the library crates.** The workspace forbids it, and all eight inherit that. The
  benchmark package has `unsafe` of its own.
- **The request future is `Send`.** An `async` resolver whose future is not `Send` does not compile.
  For a method in a `#[resolvers]` block the compiler names what is held over an `.await`, such as
  the guard of a lock.
- **A document is valid before anything runs.** It is checked by every validation rule of the
  specification, and the variables are made into values of their types. A request that is wrong is
  refused with every error found at that step.
- **The response is valid JSON of the declared shape, or the field has an error with a path.**
  Lists, objects, leaves and nullability are enforced as values are written, and a null in a
  non-null place moves up to the nearest nullable level. A leaf is held to its declared type, so a
  string returned for an `Int` field is an error. An enum's value is checked both ways: a name that
  the enum does not have is refused in a request, and is an error of the field that returns it.
  There are two limits. A `Json` value, which delivers a leaf or a whole object or list as text, is
  checked to be JSON but not to be of the declared type. And a custom scalar is checked on the way
  in only, by `ScalarType::read` or by the check that `SchemaBuilder::check` gives it, if it has
  either: what it writes is its own.
- **A resolver that does not fit its field does not compile.** This covers a resolver for another
  parent type, objects of another type than the field's, a list where one object is declared, and
  objects where a leaf is declared. Which leaf type is declared is not part of this check. For an
  interface or a union whose object types are different Rust types, the objects are checked when
  they arrive.
- **What the compiler cannot see is checked when the schema is built.** A resolver that takes its
  arguments as another type than its field has them is refused there, and so are an object type
  without a field that its interface declares, and a kernel written by hand for rows of another
  type.
- **An error says what kind of thing it is, and has the value it came from.** `Error::kind` tells a
  failure of a resolver from a null where none may be, from a number that its type cannot represent,
  and from a mistake of a resolver or a plan. A resolver can say otherwise of its own failure, with
  `Failure::of_kind`. A resolver fails with any value that implements `Display`, `Send` and `Sync` and
  borrows nothing: as the `E` of its `Result`, or of a `Result` in a list, or made a `Failure` by
  `?`, where it may fail with several. What the value displays is the message, and the value itself
  is kept, for the code that writes the response to make [extensions](#extensions) of, or to log:
  `Error::source` gives it back. A `String` and a `&'static str` are a message and nothing else. The
  rows of a batch that failed as a whole share one value, and so do the objects that asked a loader
  for a key that failed.
- **An error says where its field is.** `Reply::to_json` writes the message, the line and the column
  of the field in the document as `locations`, and the `path` in the response. A field that is
  selected several times is where the first selection is that the request includes. The `extensions`
  of an error are the host's to give ([Extensions](#extensions)).

### Extensions

`Reply::to_json_with` takes a function that is called for each listed error of a request that ran,
and for the error that a subscription could not be opened for. If it returns an object, that is
written as the error's `extensions`. Every other error of a request that was refused is the
library's own, and has none. The second argument is the `extensions` of the response itself, an
object or `None`, which is written after the `data`. An `Endpoint` of `manifold::http` is given a
function for each of the two, with `Endpoint::error_extensions` and `Endpoint::reply_extensions`.

```rust
use std::fmt;

use futures::executor::block_on;
use manifold::{Error, Object, Request, Schema, Value, resolvers};

/// The error of an application.
struct Denied { code: &'static str }

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "this is not yours to read")
    }
}

#[derive(Object)]
struct Query { version: i32 }

#[resolvers]
impl Query {
    fn secret(&self) -> Result<Option<String>, Denied> {
        Err(Denied { code: "FORBIDDEN" })
    }
}

/// The code of an error that has one.
fn extensions(error: &Error) -> Option<Value> {
    let denied = error.source::<Denied>()?;
    Some([("code", denied.code)].into())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = b.build()?.serve().query(Query { version: 7 }).build()?;

    let reply = block_on(service.execute("{ version secret }", None, None, Request::default()));
    let own = Value::from([("server", "north")]);
    assert_eq!(
        String::from_utf8(reply.to_json_with(&extensions, Some(&own)))?,
        concat!(
            r#"{"errors":[{"message":"this is not yours to read","#,
            r#""locations":[{"line":1,"column":11}],"path":["secret"],"#,
            r#""extensions":{"code":"FORBIDDEN"}}],"#,
            r#""data":{"version":7,"secret":null},"#,
            r#""extensions":{"server":"north"}}"#
        )
    );
    Ok(())
}
```

### Panics

Manifold catches no panic. A panic in a resolver unwinds through the request's future, and
everything the request kept is dropped on the way. To isolate it is the host's choice.
`manifold::server` contains one: the request is answered with 500, or its stream or its WebSocket
is ended, and the server goes on.

What is wrong with a schema is returned by `build`. The libraries panic for these mistakes of the
program: a request that lacks a context value or a loader that the operation needs; a type that is
used with a schema builder it does not belong to; a kernel that breaks the engine's own rules, such
as a row of the wrong Rust type or a row index out of range; and, in a plan built by hand, a mistake
in how it is put together, such as positions that form a cycle, nesting deeper than
`Plan::MAX_DEPTH`, or a cost on a pure field.

A value that does not fit the declared type is an error of its field. Its kind is `Mistake` if it is
of another shape or kind than declared, `Null` for a null where none may be, and `Unrepresentable`
for a number out of range. A batch or a loader that returns a wrong number of results is an error of
kind `Mistake` as well, at every field that waited for it.

## Under a schema

A plan can also be built by hand, one field at a time, and run without a schema or a document. This
is for code that has a planner of its own, and for running a fixed operation.

```rust
use futures::executor::block_on;
use manifold::{Operation, Request, Ty, by_ref};

struct User { id: i64, name: String, posts: Vec<Post> }
struct Post { title: String }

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

let posts = vec![Post { title: "Notes".into() }];
let ada = User { id: 1, name: "Ada".into(), posts };
let response = block_on(operation.execute(user, &ada, Request::default()));
assert_eq!(response.data, br#"{"id":1,"name":"Ada","posts":[{"title":"Notes"}],"karma":42}"#);
assert!(response.errors.is_empty());
```

`field` takes the same resolvers as a schema does. `id`, `name`, `posts` and `title` are pure.
`karma` is an effect because it is `async`. `by_ref` is needed only for a closure that returns a
borrow of its argument. `execute_serial` runs an operation as a mutation does, one root field after
another.

`.args(value)` gives a field the same arguments in every request. `.args_from(recipe)` makes them
for each request from its context, when the field is first resolved; the documentation of
`manifold::param::Args` has an example.

## Layout

```text
crates/manifold/          the typed side: a schema as Rust types, resolvers, typed parameters, loads
crates/manifold-macros/   the derives and #[resolvers]
crates/manifold-server/   a server on tokio and hyper, around an endpoint of manifold-http
crates/manifold-http/     GraphQL over HTTP, without a server
crates/manifold-plan/     validation, planning, introspection, variables, and the service
crates/manifold-schema/   a schema as data, built in code or read from SDL, and checked
crates/manifold-syntax/   the lexer, the parser and the printer of GraphQL documents and SDL
crates/manifold-engine/   the untyped core: runs a plan, knows nothing of resolvers as written
examples/server/          a lending library on manifold::server, with every part of the typed side
examples/rick-and-morty/  the Rick and Morty API, rewritten: a public API on its real data
examples/subgraph/        the reviews of a shop, as a subgraph of its federated graph
benches/                  a benchmark against hand-written executors; not part of the library
check/                    a reference executor and a fuzzer that compares the engine with it
```

`manifold` uses only the public interfaces of the crates below it. It re-exports `manifold-engine`
as `manifold::engine`, `manifold-plan` as `manifold::plan`, `manifold-schema` as `manifold::data`,
and the macros; with the feature `http`, `manifold-http` as `manifold::http`; and with the feature
`server`, which turns `http` on, `manifold-server` as `manifold::server`. Neither of these two
needs `manifold`, so a schema that is made without the typed side can be served with them too. The
feature `federation` adds `manifold::federation`, which is a module of `manifold` and no crate.
Each crate but `manifold` has a README in its directory, and the crate documentation of
`manifold-engine` lists its modules.

## Building and testing

```sh
cargo test --workspace --exclude manifold-benches
cargo +nightly miri test -p manifold-engine
```

`rust-toolchain.toml` selects stable. The libraries need Rust 1.86 or later, for trait upcasting.
Miri needs a nightly toolchain with the `miri` component. It cannot run all of `manifold`'s tests:
five of the test files start `cargo`.

`check/` makes up plans, data and schedules, and compares what the engine answers with what a naive
executor does. A few thousand cases run with the other tests; for longer campaigns, on one thread
per request or with wake-ups from other threads:

```sh
cargo run --release -p manifold-check -- --cases 1000000 --seed 1
cargo run --release -p manifold-check -- --cases 100000 --seed 1 --mode threaded
```

`check/tests/runtime.rs` runs requests on Tokio's runtimes and says which loads share a call there.
It runs with the other tests.

The benchmark compares the engine with baseline executors on synthetic data. To run one scenario and
print tab-separated samples:

```sh
cargo bench -p manifold-benches --bench exec -- flat
```

`benches/run.sh` runs every scenario three times on the system allocator and on mimalloc. It writes
to the directory named by `BENCH_DATA`, by default one that git ignores, and overwrites earlier
samples there. `benches/icount.sh` counts instructions instead of time, on macOS only. The baselines
are hand-written executors that imitate designs. They are not published libraries, and the results
say nothing about any published library's speed.

A second benchmark takes the same scenarios the whole way, from the text of a document to the bytes
of a reply: with the plan in the cache, with no cache, and each step alone, from parsing to writing.
It has documents of several sizes too, and prints the same rows:

```sh
cargo bench -p manifold-benches --bench pipeline -- flat
```

`benches/run.sh pipeline` runs all of it, and `benches/icount.sh -b pipeline` counts its
instructions.

A third measures requests over sockets. Its client keeps every connection to a server busy, and
prints how many requests a second were answered and the percentiles of their latency. The server is
the example, or one that the client starts for itself: the example without its log, whose lines cost
time, or hyper alone with the same answers.

```sh
ADDRESS=127.0.0.1:8080 cargo run --release -p manifold-example 2> /dev/null
cargo bench -p manifold-benches --bench sockets -- query --address 127.0.0.1:8080
cargo bench -p manifold-benches --bench sockets -- query --start bare
```

The first of these goes on until Ctrl-C, so the others are for another terminal. The requests are
`query`, `loads` and `mutation`, and `--streams 16` sends them over HTTP/2. `benches/sockets.sh` runs
all of them against all three servers, three times.

## Not there yet

- Incremental delivery: `@defer` and `@stream`.
- A load that always finds something, for a field such as `author: User!`.
- An estimate of what a request will cost, made before it runs.
- A server on anything but tokio and hyper. `manifold::http` is what one is made with.
- Composition of a federated graph, and a router. `manifold::federation` makes a subgraph, and the
  rest is for other tools.
- TLS in `manifold::server`, and WebSockets over HTTP/2. A proxy before it ends TLS.
- A panic policy in the engine. A panic in a resolver unwinds through the request.
- The writer as an explicit stack. It is recursive now, and how deep it goes is bounded when a plan
  is built.

## License

Licensed under either of

- [Apache License, Version 2.0](https://github.com/shergin/manifold/blob/HEAD/LICENSE-APACHE)
- [MIT license](https://github.com/shergin/manifold/blob/HEAD/LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.

## Special thanks

Our warmest thanks go to [Faisal Arshed](https://farshed.me/), who graciously donated the crate name
`manifold` to this project. It was a kind and generous gift, and we are honored to carry the name
forward.
