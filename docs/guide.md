# The Manifold guide

How Manifold works, part by part. For what it is and a first server, see the
[README](https://github.com/shergin/manifold#readme).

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

## Starting from schema files

If there is a schema already, in `.graphql` files, it can stay the schema. `SchemaBuilder::files`
takes the name and the text of each file. What is served is then the schema of the files, with their
descriptions, defaults and directives, and the Rust types are what stands behind it:

```rust
use futures::executor::block_on;
use manifold::{Id, Object, Request, Schema, SchemaError, resolvers};

// In a program of your own: `include_str!("../schema/user.graphql")`.
const USER: &str = r#"
"Someone who writes."
type User { id: ID!  name: String }
type Query { user(id: ID!): User }
"#;
const POST: &str = "
type Post { title: String! }
extend type User { posts(first: Int! = 10): [Post!]! }
extend type Query { search(word: String!): [Post!] }
";

#[derive(Object)]
struct Query { #[graphql(skip)] users: Vec<User> }

#[derive(Object)]
struct User { id: Id, name: String, #[graphql(skip)] posts: Vec<Post> }

#[derive(Object)]
struct Post { title: String }

#[resolvers]
impl Query {
    fn user(&self, id: Id) -> Option<&User> {
        self.users.iter().find(|user| user.id == id)
    }
}

#[resolvers]
impl User {
    fn posts(&self, first: u32) -> Vec<&Post> {
        self.posts.iter().take(first as usize).collect()
    }
}

fn schema(missing: &[&str]) -> Result<Schema, SchemaError> {
    let mut b = Schema::builder();
    b.files([("user.graphql", USER), ("post.graphql", POST)]);
    b.missing(missing);
    b.register::<Query>();
    b.build()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The files have a field that the code has not.
    assert_eq!(
        schema(&[]).unwrap_err().to_string(),
        "field `Query.search` is in the schema, and not in the code, \
         in post.graphql at line 4, column 21"
    );

    // It is said to be missing, and the rest is served.
    let posts = vec![Post { title: "Notes".into() }];
    let ada = User { id: "1".into(), name: "Ada".into(), posts };
    let query = Query { users: vec![ada] };
    let service = schema(&["Query.search"])?.serve().query(query).build()?;
    let document = "{ user(id: 1) { name posts { title } } search(word: \"a\") { title } }";
    let reply = block_on(service.execute(document, None, None, Request::default()));
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        concat!(
            r#"{"errors":[{"message":"nothing resolves `Query.search` yet","#,
            r#""locations":[{"line":1,"column":40}],"path":["search"]}],"#,
            r#""data":{"user":{"name":"Ada","posts":[{"title":"Notes"}]},"search":null}}"#
        )
    );
    Ok(())
}
```

The files come before the first Rust type. Their order says nothing, and neither does what is in
which: a type may be extended in one file and defined in a later one. `build` holds the Rust types
to the files and returns everything that does not fit, each with its place in them if it has one:

- **Names** are the same in both: of types, fields, arguments and values of enums, and which object
  types a union or an interface has. What only the code has is refused too, since no client would
  see it.
- **A field** is of the same type. The code may promise more: a `String` is good for `String!` and
  for `String`, and an `Option<String>` for `String` alone.
- **An argument**, and a field of an input object, takes null wherever the files let one through.
  `first: Int! = 10` is read by a `u32`. `first: Int = 10` is read by an `Option<u32>`, since null
  can be given for it.
- **A default** is the one of the files, and the code need not say it again. If it does, it says the
  same.
- **A scalar** that the files define has a Rust type behind it too. That may be [a type of a common
  crate](#scalars), which is given [the name](#another-name-for-a-scalar) that the files have, or [one
  of your own](#a-scalar-of-your-own).

Descriptions and deprecations of the Rust types are not looked at, nor are their directives, but for
those that stand for a rule. Their [rules](#rules) hold as they do without files.

**A directive** that the files apply does something, or is said to do nothing. Otherwise a
permission that is written in them could be lost, and nothing would tell. So `build` refuses each
that nothing is said of, with the place where it is applied first. There are three things to say:

- `b.directive("hasRole", has_role)` gives it [a rule](#a-directive-that-is-a-rule).
- `b.ignored(["team"])` says that it does nothing here. It is for somebody else who reads the files,
  a tool or a client, or for the server that they were written for.
- `b.missing(["@own"])`, with the `@`, says that its rule is not written yet. What the files apply
  it to is then kept from everybody.

Both lists are held to be exact. A name that the files do not define is refused, and so is one that
has a rule. A directive that clients write in their documents does nothing here, so one that the
files define for that has to be ignored. What the specification defines need not be named. In a
subgraph neither do the directives of the federation. Those that say who may read something, such as
`@authenticated`, are for the router to enforce.

It is the files that apply a directive. If a Rust type applies one that stands for a rule, the files
have to apply it there too, with the same arguments. `build` refuses it otherwise.

**To move one type at a time**, name what is not there yet with `missing`: an object type, `Post`,
or a field of one, `Query.search`. Clients see the whole schema, and what is missing is an error for
who asks for it. The list is held to be exact. What is missing and not named is an error of `build`,
and so is what is named and is there. So it is the list of what is left to do, and when it is empty
the move is over. A type that only missing fields lead to need not be named. The query type cannot
be missing. Nor can an argument, a value of an enum or a field of an input object, where the field
or the type that has it is there.

**An extension of what nothing defines** is refused, as the specification has it. Some tools take an
`extend type Query` in every file and a `type Query` in none. For files that were written for one of
them, `b.files(..).extensions_define(true)` makes such an extension the definition.

**A subgraph** can be made of files too, as they are written for the federation: an `extend type`
needs no definition there, and the graph is composed of the files as they are. It is built as [any
other subgraph](#a-subgraph-of-a-federated-graph), from a builder that was given the files.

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

Where there always is something to find, the method returns a `Find<L>`, which `users.find(key)`
makes, and the field is non-null: `author: User!`. It is the field that promises this and not the
loader, which other fields may ask with `load`. If the loader finds nothing all the same, that is a
null where none may be: an error, and the null moves up.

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

A back end returns rows in an order of its own, and nothing for a key that has none.
`Loaded::one_by_key` and `Loaded::all_by_key` put them in the order of the keys, one row to a key or
all the rows of it. Each is given a function that reads the key of a row. `Loaded::fail_all` is for
a back end that did not answer:

```rust
use futures::executor::block_on;
use manifold::{
    Context, Find, Load, Loaded, Loader, Lookup, Object, Request, Schema, resolvers,
};

#[derive(Object)]
struct Post { title: String, #[graphql(skip)] author_id: i64 }

#[derive(Object)]
struct User { id: i64, name: String }

/// A database, which has its rows in an order of its own.
struct Db;

impl Db {
    async fn users(&self, _ids: &[i64]) -> Result<Vec<User>, String> {
        Ok(vec![User { id: 2, name: "Bob".into() }, User { id: 1, name: "Ada".into() }])
    }

    async fn posts_by(&self, _authors: &[i64]) -> Result<Vec<Post>, String> {
        let post = |title: &str, author_id| Post { title: title.into(), author_id };
        Ok(vec![post("Zero", 1), post("Letters", 2), post("Notes", 1)])
    }
}

struct UserById(Db);

impl Loader for UserById {
    type Key = i64;
    type Value = User;
    /// The database takes no more in one query.
    const MOST: usize = 1_000;

    async fn load(&self, ids: &[i64]) -> Vec<Loaded<User>> {
        match self.0.users(ids).await {
            Ok(users) => Loaded::one_by_key(ids, users, |user| user.id),
            Err(error) => Loaded::fail_all(ids, error),
        }
    }
}

struct PostsByAuthor(Db);

impl Loader for PostsByAuthor {
    type Key = i64;
    type Value = Vec<Post>;

    async fn load(&self, authors: &[i64]) -> Vec<Loaded<Vec<Post>>> {
        match self.0.posts_by(authors).await {
            Ok(posts) => Loaded::all_by_key(authors, posts, |post| post.author_id),
            Err(error) => Loaded::fail_all(authors, error),
        }
    }
}

#[resolvers]
impl Post {
    /// Every post has one: the field is `author: User!`.
    fn author(&self, users: Lookup<UserById>) -> Find<UserById> {
        users.find(self.author_id)
    }
}

#[resolvers]
impl User {
    fn posts(&self, posts: Lookup<PostsByAuthor>) -> Load<PostsByAuthor> {
        posts.load(self.id)
    }
}

#[derive(Object)]
struct Query { latest: Post }

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let latest = Post { title: "Notes".into(), author_id: 1 };
    let service = b.build()?.serve().query(Query { latest }).build()?;

    let context = Context::new().with(UserById(Db)).with(PostsByAuthor(Db));
    let document = "{ latest { author { name posts { title } } } }";
    let reply = block_on(service.execute(document, None, None, Request::new(&context)));
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        concat!(
            r#"{"data":{"latest":{"author":{"name":"Ada","#,
            r#""posts":[{"title":"Zero"},{"title":"Notes"}]}}}}"#
        )
    );
    Ok(())
}
```

A call has every key that waits. For a back end that takes only so many at once, `const MOST: usize`
says how many, and what is beyond that goes out in further calls, which do not wait for one another.

**Context values** and loaders are given to the request. A type that is a context value says so with
`Resource`. An `Arc` of one is one too, taken as `&Arc<Store>`. If an operation selects a field
whose resolver or [rule](#rules) takes one that the request does not bring, that is a panic, before
any resolver runs. `Service::lacking` tells a server so when it starts: it lists everything that the
schema's resolvers and rules take and a given context does not have.

**Arguments** of a method are its parameters by name, or one value that it takes as `Args<A>`. For a
function that is given to `SchemaBuilder::field`, the field is told its arguments:
`.args::<Page>()`, or `.argument("px", INT)` for each, which the function reads by name from
`Args<ArgumentSet>`. Such a function takes up to four parameters after its parent.

An argument may be read as a Rust type that takes less than its GraphQL type does, such as `u32` for
`Int`. The request is checked against the GraphQL type. The Rust type is read when the arguments of
the field are, so `first: -1` for a `u32` is an error of that field, and the request is not refused.

An `Option` is `None` for an argument that is null and for one that was left out, and mostly the two
mean the same. A `Maybe` tells them apart, for a mutation that changes a part of something: what is
left out stays as it is, and null takes it away.

```rust
use std::sync::Mutex;

use futures::executor::block_on;
use manifold::{Maybe, Object, Request, Schema, resolvers};

#[derive(Object)]
struct Query { version: i32 }

#[derive(Object)]
struct Mutation { #[graphql(skip)] phone: Mutex<Option<String>> }

#[resolvers]
impl Mutation {
    /// Changes the number, and returns what it is then.
    fn change(&self, phone: Maybe<String>) -> Option<String> {
        let mut kept = self.phone.lock().unwrap();
        match phone {
            Maybe::Omitted => {}
            Maybe::Null => *kept = None,
            Maybe::Given(number) => *kept = Some(number),
        }
        kept.clone()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<Mutation>();
    let mutation = Mutation { phone: Mutex::new(None) };
    let service = b.build()?.serve().query(Query { version: 1 }).mutation(mutation).build()?;

    let document = r#"mutation { a: change(phone: "555") b: change c: change(phone: null) }"#;
    let reply = block_on(service.execute(document, None, None, Request::default()));
    assert_eq!(reply.to_json(), br#"{"data":{"a":"555","b":"555","c":null}}"#);
    Ok(())
}
```

A field of an input object may be a `Maybe` as well. In the schema it is nullable, as an `Option`
is, so a resolver that has no use for null refuses `Maybe::Null` itself. What has a default is never
`Omitted`. For a library that takes the change of a column as an `Option<Option<T>>`, a `Maybe`
turns into one with `into()`.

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

**A directive** of the schema's own is applied with `#[graphql(directives = [..])]`, to a type, a
field, an argument or a value of an enum. Each is a `Directive`, which is a value that a function
can make: `fn key(fields: &str) -> Directive { Directive::new("key").argument("fields", fields) }`.
What the directive is, and where it may stand, is said once, with `SchemaBuilder::data`. Such a
directive is a remark, and does nothing. One that does something stands for [a
rule](#a-directive-that-is-a-rule).

**A cost** is what a field takes from a request's budget for each object. Only a field that is not
pure can have one. See [Limits](#limits).

The module documentation of `manifold::resolve` lists what a resolver may return: objects by
reference or by value, lists, `Option`, `Result`, `Box` and `Arc`. The [README of
`manifold-macros`](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-macros/README.md)
has the options of the macros. Interfaces, unions, enums, input objects and scalars are derived from
Rust types, with `Interface`, `Union`, `Enum`, `InputObject` and `Scalar`, or declared with
`SchemaBuilder`. `Arguments` is derived for a struct of arguments.

## Scalars

The types of some common crates are scalars: a field returns one, and an argument is one, as with an
`i32`. Each crate has a feature of its name, and none is on by default:

```sh
cargo add manifold --features chrono,uuid,rust_decimal
```

| Scalar | Written as | Feature | Types |
|---|---|---|---|
| `Time` | `"2027-01-02T15:04:05.25Z"` | `chrono` | `DateTime<Utc>`, `DateTime<FixedOffset>` |
| | | `jiff` | `Timestamp` |
| | | `time` | `OffsetDateTime`, `UtcDateTime` |
| `Date` | `"2027-01-02"` | `chrono` | `NaiveDate` |
| | | `jiff` | `civil::Date` |
| | | `time` | `Date` |
| `Duration` | `"P1DT2H30M"` | none | `std::time::Duration` |
| | | `chrono` | `TimeDelta`, which is also `chrono::Duration` |
| | | `jiff` | `SignedDuration` |
| | | `time` | `Duration` |
| `UUID` | `"550e8400-e29b-41d4-a716-446655440000"` | `uuid` | `Uuid` |
| `URL` | `"https://example.com/"` | `url` | `Url` |
| `Decimal` | `"12.50"` | `rust_decimal` | `Decimal` |

```rust
use std::time::Duration;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use futures::executor::block_on;
use manifold::{Object, Request, Schema, resolvers};
use rust_decimal::Decimal;
use uuid::Uuid;

#[derive(Object)]
struct Query { #[graphql(skip)] posts: Vec<Post> }

#[derive(Object)]
struct Post { id: Uuid, published: DateTime<Utc>, reading: Duration, price: Decimal }

#[resolvers]
impl Query {
    fn post(&self, id: Uuid) -> Option<&Post> {
        self.posts.iter().find(|post| post.id == id)
    }

    /// The posts of this day and of those after it.
    fn since(&self, day: NaiveDate) -> Vec<&Post> {
        self.posts.iter().filter(|post| post.published.date_naive() >= day).collect()
    }

    /// The posts that take no longer to read.
    fn short(&self, #[graphql(default = "PT5M")] most: Duration) -> Vec<&Post> {
        self.posts.iter().filter(|post| post.reading <= most).collect()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let schema = b.build()?;
    let definition = schema.definition().to_string();
    assert!(definition.contains("since(day: Date!): [Post!]!"));
    assert!(definition.contains(r#"short(most: Duration! = "PT5M"): [Post!]!"#));

    let post = Post {
        id: "550e8400-e29b-41d4-a716-446655440000".parse()?,
        published: Utc.with_ymd_and_hms(2027, 1, 2, 15, 4, 5).unwrap(),
        reading: Duration::from_secs(90 * 60),
        price: Decimal::new(1250, 2),
    };
    let service = schema.serve().query(Query { posts: vec![post] }).build()?;

    let document = "query ($day: Date!) {
        since(day: $day) { id published reading price }
        short { id }
    }";
    let day = r#"{ "day": "2027-01-02" }"#;
    let reply = block_on(service.execute(document, None, Some(day), Request::default()));
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        concat!(
            r#"{"data":{"since":[{"id":"550e8400-e29b-41d4-a716-446655440000","#,
            r#""published":"2027-01-02T15:04:05Z","reading":"PT1H30M","price":"12.50"}],"#,
            r#""short":[]}}"#
        )
    );

    // There is no such day, so the request is refused and nothing runs.
    let document = r#"{ since(day: "2027-02-30") { id } }"#;
    let reply = block_on(service.execute(document, None, None, Request::default()));
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        concat!(
            r#"{"errors":[{"message":"`\"2027-02-30\"` is not a value of `Date!`: "#,
            r#"it is not a date, such as `2027-01-02`","locations":[{"line":1,"column":14}]}]}"#
        )
    );
    Ok(())
}
```

The application depends on the crates too, at the version that Manifold has: `chrono` 0.4, `jiff` 1,
`rust_decimal` 1, `time` 0.3, `url` 2, `uuid` 1. Without the feature, or with another version, the
compiler says that the type "has no GraphQL type".

A scalar is written in one way, whichever type it comes from, and one schema may have several of
them. A value that any of them has is then a value of the scalar. Where it is given to one that has
it not, that is an error of the field: `-PT1M` to a `std::time::Duration`, in a schema that has a
`TimeDelta` too.

What may be different from what you expect:

- **A `Time` needs its offset.** A text without one is refused. A time is written with the offset
  that the value has, and with `Z` for none: a `DateTime<Utc>` is in UTC, whatever was given for it.
  A type that has no offset is no scalar, such as `NaiveDateTime`, since nobody can say which moment
  it is. The resolver says it, with `at.and_utc()`. A `DateTime<Local>` is returned as `at.to_utc()`
  or `at.fixed_offset()`.
- **A `Duration` has days, and nothing above them.** A day is 24 hours. Ten days are written `P10D`,
  and 36 hours `P1DT12H`. Weeks are read: `P1W3D` is ten days. Years and months are refused, since
  not all of them are as long. So are `"30s"` and `30`.
- **A `Decimal` is a string**, since many clients read a number of JSON as a float, and lose digits.
  It is read from a string or from a number, and keeps its digits: `12.50` is not `12.5`. One with
  more digits than the type has room for is refused, and not rounded.
- **A `URL` is normalized.** `https://example.com` comes back as `https://example.com/`. One without
  its scheme is refused.
- **A default is its text**, as `"PT5M"` above, and not a value of the Rust type. `build` refuses one
  that the scalar does not read.

### Another name for a scalar

Clients name a scalar where they declare a variable, so a schema that they know keeps its names. If
its [files](#starting-from-schema-files) have a `DateTime` and a `Uuid`, `register_scalar_as` gives
the Rust types those names:

```rust
use chrono::{DateTime, Utc};
use manifold::{Object, Schema};
use uuid::Uuid;

const BLOG: &str = "
scalar DateTime
scalar Uuid
type Query { latest: Post! }
type Post { id: Uuid!  published: DateTime! }
";

#[derive(Object)]
struct Query { latest: Post }

#[derive(Object)]
struct Post { id: Uuid, published: DateTime<Utc> }

fn main() -> Result<(), manifold::SchemaError> {
    let mut b = Schema::builder();
    b.files([("blog.graphql", BLOG)]);
    b.register_scalar_as::<DateTime<Utc>>("DateTime");
    b.register_scalar_as::<Uuid>("Uuid");
    b.register::<Query>();
    b.build()?;
    Ok(())
}
```

It comes after the files, and before the first type that has such a value. Each Rust type is told its
name: a `DateTime<FixedOffset>` in the same schema is a `Time` until it is told too. Only the name is
another. The values are written as the table has them. A schema without files is told in the same way.

A Rust type has one name in a schema. If the files have a `DateTime` and a `Timestamp`, one of them
is [a type of your own](#a-scalar-of-your-own) around a `DateTime<Utc>`, which reads with
`ScalarType::read(value).map(Timestamp)` and writes with `ScalarType::write(&self.0, sink)`.

`ID` is built in, and is no name for another type. If a row has a `Uuid` and the files have
`id: ID!`, a method makes the one from the other: `fn id(&self) -> Id { Id(self.id.to_string()) }`.

### A scalar of your own

For any other type, and for another way to write one of these, derive `Scalar` and implement
`ScalarType`: the name, how a value is read and how it is written. These are two that schemas often
have, an integer of 64 bits and a value of any shape:

```rust
use futures::executor::block_on;
use manifold::{Flow, Object, Request, Scalar, ScalarType, Schema, Sink, Value, resolvers};

const COUNTER: &str = "
scalar Int64
scalar Any
type Query { views(more: Int64! = 0): Int64!  echo(value: Any): Any }
";

#[derive(Scalar, Clone)]
struct Int64(i64);

impl ScalarType for Int64 {
    const NAME: &'static str = "Int64";

    fn read(value: &Value) -> Result<Int64, String> {
        let number = match value {
            Value::Int(digits) | Value::String(digits) => digits.parse().ok(),
            _ => None,
        };
        number.map(Int64).ok_or("it is not an integer of 64 bits".to_owned())
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.int(self.0)
    }
}

#[derive(Scalar, Clone)]
struct Any(Value);

impl ScalarType for Any {
    const NAME: &'static str = "Any";

    fn read(value: &Value) -> Result<Any, String> {
        Ok(Any(value.clone()))
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.json(&json(&self.0))
    }
}

/// `value` as JSON. Written with `{}` it is a literal of the schema's language.
fn json(value: &Value) -> String {
    match value {
        Value::Enum(name) => format!("\"{name}\""),
        Value::List(items) => {
            let items: Vec<String> = items.iter().map(json).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(fields) => {
            let field = |(name, value): &(Box<str>, Value)| {
                format!("{}:{}", Value::String(name.clone()), json(value))
            };
            let fields: Vec<String> = fields.iter().map(field).collect();
            format!("{{{}}}", fields.join(","))
        }
        // The rest is the same in both.
        plain => plain.to_string(),
    }
}

#[derive(Object)]
struct Query { #[graphql(skip)] views: i64 }

#[resolvers]
impl Query {
    fn views(&self, more: Int64) -> Int64 { Int64(self.views + more.0) }

    fn echo(&self, value: Option<Any>) -> Option<Any> { value }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.files([("counter.graphql", COUNTER)]);
    b.register::<Query>();
    let query = Query { views: 9_007_199_254_740_992 };
    let service = b.build()?.serve().query(query).build()?;

    let document = "query ($any: Any) { views(more: 1) echo(value: $any) }";
    let any = r#"{ "any": { "tags": ["a \"b\"", null], "size": 1.50 } }"#;
    let reply = block_on(service.execute(document, None, Some(any), Request::default()));
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        concat!(
            r#"{"data":{"views":9007199254740993,"#,
            r#""echo":{"tags":["a \"b\"",null],"size":1.50}}}"#
        )
    );
    Ok(())
}
```

**`Int` has 32 bits**, as the specification has it. A resolver may return an `i64` for one, and a
number that does not fit is an error of the field. So a number that may be larger has its own scalar.
This one is written as a number. A client that reads the numbers of JSON as floats, as JavaScript
does, loses digits beyond 2^53: the number above is one less there. For such clients write it as a
string, `sink.str(&self.0.to_string())`. It is read from either.

**Any value** is read as the `Value` that it is, and written as JSON, which `Sink::json` checks. A
`Map` is the same with a `read` that refuses what is no `Value::Object`. For a `serde_json::Value`,
`read` is `serde_json::from_str(&json(value))`, and `write` is `sink.json(&self.0.to_string())`.

The [README of
`manifold-macros`](https://github.com/shergin/manifold/blob/HEAD/crates/manifold-macros/README.md#enums-scalars-input-objects-and-arguments)
says what else `ScalarType` has: the URL of a specification, and a description.

## Rules

A rule says who may read what. It is a question with a yes or a no for an answer, asked before
something is read. It does not see what is read, and does not change it: what makes another value of
something is a resolver. A rule is written as a resolver is, and its form is read from its
signature:

| Written as | Asks about | Is asked at a field |
|---|---|---|
| `fn(&Viewer, ..)` | the request | once, before anything is done for the field |
| `fn(&Reader, &Viewer, ..)` | the object that the field is of | for each object |

```rust
use futures::executor::block_on;
use manifold::{Context, ErrorKind, Object, Reply, Request, Resource, Schema, resolvers};

/// Who is asking: a context value, which the host gives each request.
struct Viewer { id: i32, librarian: bool }

impl Resource for Viewer {}

/// About the request.
fn librarian(viewer: &Viewer) -> Result<(), &'static str> {
    if viewer.librarian { Ok(()) } else { Err("this is for librarians") }
}

/// About a reader: for themselves, and for librarians.
fn own(reader: &Reader, viewer: &Viewer) -> bool {
    viewer.librarian || viewer.id == reader.id
}

/// About a loan: for who has the book, and for librarians.
fn borrower(loan: &Loan, viewer: &Viewer) -> bool {
    viewer.librarian || viewer.id == loan.reader
}

#[derive(Object)]
struct Reader {
    id: i32,
    #[graphql(rule = own)]
    email: Option<String>,
}

/// The rule stands before every loan, in whichever way it is reached.
#[derive(Object)]
#[graphql(rule = borrower)]
struct Loan { id: i32, #[graphql(skip)] reader: i32 }

#[derive(Object)]
struct Query {
    #[graphql(skip)]
    readers: Vec<Reader>,
    #[graphql(skip)]
    loans: Vec<Loan>,
}

#[resolvers]
impl Query {
    fn reader(&self, id: i32) -> Option<&Reader> {
        self.readers.iter().find(|reader| reader.id == id)
    }

    fn loan(&self, id: i32) -> Option<&Loan> {
        self.loans.iter().find(|loan| loan.id == id)
    }

    #[graphql(rule = librarian)]
    fn loans(&self) -> Option<&[Loan]> { Some(&self.loans) }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let schema = b.build()?;
    // Which fields no rule stands before.
    let open: Vec<&str> = schema.rules().open().collect();
    assert_eq!(open, ["Query.reader", "Query.loan", "Reader.id"]);

    let reader = |id, email: &str| Reader { id, email: Some(email.into()) };
    let readers = vec![reader(1, "ada@example.com"), reader(2, "bob@example.com")];
    let loans = vec![Loan { id: 7, reader: 2 }];
    let service = schema.serve().query(Query { readers, loans }).build()?;

    let context = Context::new().with(Viewer { id: 1, librarian: false });
    let document = "{
        mine: reader(id: 1) { email }
        other: reader(id: 2) { id email }
        loan(id: 7) { __typename id }
        loans { id }
    }";
    let reply = block_on(service.execute(document, None, None, Request::new(&context)));
    let Reply::Answered(response) = reply else { unreachable!() };
    assert_eq!(
        String::from_utf8(response.data)?,
        concat!(
            r#"{"mine":{"email":"ada@example.com"},"other":{"id":2,"email":null},"#,
            r#""loan":null,"loans":null}"#
        )
    );
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Denied));
    let messages: Vec<&str> = response.errors.iter().map(|error| &*error.message).collect();
    assert_eq!(messages, ["not allowed", "not allowed", "this is for librarians"]);
    Ok(())
}
```

**A rule takes** references to context values, up to four, after the object if it asks about one. It
does not take the arguments of a field. **It returns** a `bool`, or a `Result<(), E>` or
`Result<bool, E>` whose error says why not. Only a yes lets anything through. An error that says
that the question could not be answered is a no too.

**A rule is given** to a field with `#[graphql(rule = own)]` on a member of a struct or on a method,
and to a type with the same on the struct. An `enum` that derives `Interface` takes one too, about
the request. A builder is told with `rule`: `b.field(..).rule(own)` for a field, and
`b.rule(reader, own)` for a type. Several are a list, `rule = [signed_in, own]`. All of them have to
say yes, those of the field and those of its type. There is no "or" for rules: that is a function
with `||` in it.

**What a rule says no to** is null, with an error of kind `ErrorKind::Denied`, whatever the rule
failed with. What it failed with is the `source` of the error, for the code that gives an error its
[extensions](#extensions). A `false` is the message "not allowed". The resolver of a field is not
called for an object that it says no to, and nothing is charged for that object. A batch is given
the others. At a field of the subscription type a rule is asked when a subscription is opened, which
is refused if it says no, and then for each event.

Where null may not be, it moves up, as any null does: if `email` were a `String!`, a no would take
the whole reader away. So a field with a rule is best nullable. A member of a struct is an `Option`
then, and a method returns one. A `Load` of a list makes a field that is never null. An `async`
method that returns what `get` gives, `Result<Option<&'a Vec<Loan>>, Failure>`, makes one that may
be.

### A rule on a type

It holds for every object of the type, in whichever way one is reached: as a field, in a list, as
one of an interface or a union, from a load, as an event of a subscription, as an entity of a
federated graph, or as the object that an operation starts at. Both kinds of rule are asked about
each object that arrives. One that is told no is not there, and neither its id nor its `__typename`
is told.

A rule on an interface holds for each object type that implements it, also where one is returned as
itself. So does a rule on a field of an interface, for that field of each of them. A union has no
rules. They stand before its object types, or before the fields that return it.

A rule about the request is also asked before each field that is declared as the type. If it says
no, the field's resolver is not called: nothing is looked up, and a mutation does not run. A field
that is declared as an interface or a union may return several types. The rule is asked before it if
it stands before all of them, as one on the interface does. Otherwise the field is resolved first,
since it is not known before what it returns.

### What a rule does not do

- **It makes no list shorter.** An item that it says no to is null, with an error, and in a
  `[Loan!]` it takes the whole list with it. To leave out what somebody may not see is the work of
  the resolver that finds the list.
- **It takes nothing back.** A rule about an object that a mutation returns is asked when the
  mutation has happened, and then what it did is done. What must not happen takes a rule on the
  field of the mutation.
- **It does not hide that there is something.** An error for one id and null for another tell which
  of them exists. Where that is not to be told, the resolver returns `None`.
- **It does not wait.** A rule is no `async` function and takes no `Lookup`. What takes a lookup for
  the request, such as the roles of the caller, is for the host to find before the request runs:
  with `manifold::server`, in the [gate](#over-http), which is `async`. What takes a lookup for one
  object is for the resolver.

### A directive that is a rule

`SchemaBuilder::directive` says which rule a directive stands for. Wherever the schema applies the
directive, the rule holds: at an object type, at a field of one, and at an interface or a field of
one for each object type that implements it. The rule takes the arguments that the directive is
applied with as one value:

```rust
use futures::executor::block_on;
use manifold::{
    Args, Arguments, Context, Enum, Object, Request, Resource, Schema, SchemaBuilder, SchemaError,
};

const LIBRARY: &str = r#"
directive @hasRole(role: Role!) on FIELD_DEFINITION | OBJECT
directive @own on OBJECT
directive @team(name: String!) on FIELD_DEFINITION
enum Role { READER LIBRARIAN }
type Query {
  books: Int! @team(name: "catalogue")
  lent: Int @hasRole(role: LIBRARIAN)
  latest: Loan
}
type Loan @own { id: Int! }
"#;

#[derive(Enum, Clone, Copy, PartialEq, PartialOrd)]
enum Role { Reader, Librarian }

struct Viewer { role: Role }

impl Resource for Viewer {}

#[derive(Arguments)]
struct HasRole { role: Role }

fn has_role(Args(asked): Args<HasRole>, viewer: &Viewer) -> bool {
    viewer.role >= asked.role
}

#[derive(Object)]
struct Query { books: i32, lent: i32, latest: Option<Loan> }

#[derive(Object)]
struct Loan { id: i32 }

fn schema(say: impl FnOnce(&mut SchemaBuilder)) -> Result<Schema, SchemaError> {
    let mut b = Schema::builder();
    b.files([("library.graphql", LIBRARY)]);
    b.directive("hasRole", has_role);
    say(&mut b);
    b.register::<Query>();
    b.build()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The files apply two directives that nothing is said of.
    assert_eq!(
        schema(|_| {}).unwrap_err().to_string(),
        "directive `@team` is applied to field `Query.books`, and the code has no rule for it: \
         it needs one, or is to be `missing` or `ignored`, in library.graphql at line 7, column 15\n\
         directive `@own` is applied to type `Loan`, and the code has no rule for it: \
         it needs one, or is to be `missing` or `ignored`, in library.graphql at line 11, column 11"
    );

    let schema = schema(|b| {
        // For a tool that reads the files. It does nothing here.
        b.ignored(["team"]);
        // Its rule is not written yet.
        b.missing(["@own"]);
    })?;
    assert_eq!(
        schema.rules().to_string(),
        "Query.books: open\n\
         Query.lent: @hasRole(role: LIBRARIAN)\n\
         Query.latest: open\n\
         Loan: @own\n\
         Loan.id: @own\n"
    );

    let query = Query { books: 12, lent: 3, latest: Some(Loan { id: 7 }) };
    let service = schema.serve().query(query).build()?;
    let context = Context::new().with(Viewer { role: Role::Librarian });
    let document = "{ books lent latest { id } }";
    let reply = block_on(service.execute(document, None, None, Request::new(&context)));
    assert_eq!(
        String::from_utf8(reply.to_json())?,
        concat!(
            r#"{"errors":[{"message":"nothing enforces `@own` yet","#,
            r#""locations":[{"line":1,"column":14}],"path":["latest"]}],"#,
            r#""data":{"books":12,"lent":3,"latest":null}}"#
        )
    );
    Ok(())
}
```

The files define the directive, and the rule has to take the arguments that they give it. In a
schema that Rust types make, `directive` defines it, and a type or a field applies it as [any
other](#writing-resolvers), here with a function that makes it:

```rust,ignore
fn for_role(role: Role) -> Directive { Directive::new("hasRole").argument("role", role) }

#[graphql(directives = for_role(Role::Librarian))]
fn lend(&self, book: Id) -> Option<Loan> { .. }
```

The rule of a directive asks about the request. One that asks about an object is given for each type
that the directive is applied to, or that has a field that it is applied to:
`b.directive_on(loan, "own", borrower)`. If one of them has none, that is an error of `build`. So is
a directive with a rule that the schema applies where no rule can stand, such as at an argument.

### The list of rules

`Schema::rules()` has every object type that a rule stands before, and every field of every object
type, each with the names of its rules. Written with `{}` it is a line for each, as above. A rule is
called by the directive as it is applied, or by the path of its function. So a function is better
here than a closure, whose path says little. `RuleList::open` gives the fields alone that no rule
stands before.

A list that is kept in the repository is what a review reads, and a test holds the schema to it:

```rust,ignore
assert_eq!(schema.rules().to_string(), include_str!("rules.txt"));
```

A field that somebody adds without a rule fails that test as `open`, and somebody has to say that it
is meant to be. What a field returns is not said at the field: `Query.latest` is open above, and a
`Loan` is not.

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
derive, each form of a resolver, loaders, context values, rules, a subscription, limits and codes of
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
  many a request asks for by one key of their type, they are one call of the loader.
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

A router is not like the other clients of `manifold::server`. Unless it is told otherwise, the
server lists 64 errors of an answer, and to a router an entity that is null without an error is one
that is not there. So a subgraph lists them all:
`Handler::builder(endpoint).budget(Budget::UNLIMITED)`. The server also takes a body of 1 MiB at
most, and none that is compressed. The documentation of `manifold::federation` says what to do about
that, under "Behind a router".

Composition is not here, and neither is a router: both are other programs. Subgraphs written by this
module have been composed with Apollo's composition library, version 2.14.5 of `@apollo/composition`.
One of them passes Apollo's compatibility suite for subgraph libraries, version 3.0.1, but for
federated tracing, which is not there. The suite was run with the Apollo Router, versions 2.16.1 and
2.19.2.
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

The [principles](https://github.com/shergin/manifold/tree/HEAD/docs/principles) say why it is built
this way, one rule to a file, and the
[openings](https://github.com/shergin/manifold/tree/HEAD/docs/openings) say what those rules made
possible.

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
not return is not interrupted. A loader is given every key that waits: its `MOST` bounds how many go
in one call, and not how many there are. Objects that are written in place are not gathered, and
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
  failure of a resolver from what a rule said no to, from a null where none may be, from a number
  that its type cannot represent, and from a mistake of a resolver or a plan. A resolver can say
  otherwise of its own failure, with `Failure::of_kind`. A resolver fails with any value that
  implements `Display`, `Send` and `Sync` and borrows nothing: as the `E` of its `Result`, or of a
  `Result` in a list, or made a `Failure` by `?`, where it may fail with several. What the value
  displays is the message, and the value itself is kept, for the code that writes the response to
  make [extensions](#extensions) of, or to log: `Error::source` gives it back. A `String` and a
  `&'static str` are a message and nothing else. The rows of a batch that failed as a whole share
  one value, and so do the objects that asked a loader for a key that failed.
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
struct Closed { code: &'static str }

impl fmt::Display for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the library is closed today")
    }
}

#[derive(Object)]
struct Query { version: i32 }

#[resolvers]
impl Query {
    fn lend(&self) -> Result<Option<String>, Closed> {
        Err(Closed { code: "CLOSED" })
    }
}

/// The code of an error that has one.
fn extensions(error: &Error) -> Option<Value> {
    let closed = error.source::<Closed>()?;
    Some([("code", closed.code)].into())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = b.build()?.serve().query(Query { version: 7 }).build()?;

    let reply = block_on(service.execute("{ version lend }", None, None, Request::default()));
    let own = Value::from([("server", "north")]);
    assert_eq!(
        String::from_utf8(reply.to_json_with(&extensions, Some(&own)))?,
        concat!(
            r#"{"errors":[{"message":"the library is closed today","#,
            r#""locations":[{"line":1,"column":11}],"path":["lend"],"#,
            r#""extensions":{"code":"CLOSED"}}],"#,
            r#""data":{"version":7,"lend":null},"#,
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
used with a schema builder it does not belong to; files that a schema builder is given after a Rust
type; a kernel that breaks the engine's own rules, such as a row of the wrong Rust type or a row
index out of range; and, in a plan built by hand, a mistake in how it is put together, such as
positions that form a cycle, nesting deeper than `Plan::MAX_DEPTH`, or a cost on a pure field.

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

## Not there yet

- Incremental delivery: `@defer` and `@stream`.
- Rules that wait: `async` ones, and ones that ask a loader.
- Rules about the arguments of a field, and about the values of an input object.
- A schema that looks different to different callers.
- Ready scalars for an integer of 64 bits and for JSON of any shape. Both are [written in the
  guide](#a-scalar-of-your-own). Nor are there any for a time without an offset and for a time of day.
- An estimate of what a request will cost, made before it runs.
- A server on anything but tokio and hyper. `manifold::http` is what one is made with.
- Composition of a federated graph, and a router. `manifold::federation` makes a subgraph, and the
  rest is for other tools.
- Federated tracing: how long each field of a subgraph took, in its answer, for a router that asks.
- TLS in `manifold::server`, and WebSockets over HTTP/2. A proxy before it ends TLS.
- A panic policy in the engine. A panic in a resolver unwinds through the request.
- The writer as an explicit stack. It is recursive now, and how deep it goes is bounded when a plan
  is built.
