//! `#[resolvers]`: methods that return a load, and `async` functions that take every object
//! at once. What fields they are in the schema, how often they are called and with what, and
//! which functions of a block look like one and are none.

mod derive_kit;
mod kit;

use std::fmt::Write;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use derive_kit::{Mark, Page, check_schema, schema};
use futures::executor::block_on;
use kit::Calls;
use manifold::{
    Args, Arguments, Budget, Context, Cut, Enum, ErrorKind, Failure, FieldCx, Id, Load, Loaded, Loader, Lookup, Object, ObjectType, Reply, Request, Resource, Response, Schema, Union,
    resolvers,
};

// ---- What the tests share ---------------------------------------------------------------

// In most schemas here nothing refers to users but the loads that find them. (This is no
// documentation, which would be in every schema.)
#[derive(Object, Clone, Debug, PartialEq)]
struct User {
    id: i32,
    name: String,
}

fn user(id: i32) -> User {
    User { id, name: format!("u{id}") }
}

/// What `User` adds to a schema.
const USER: &str = "type User {\n  id: Int!\n  name: String!\n}";

/// Finds user `k` for key `k`. Key 0 is missing, and a negative one fails.
#[derive(Clone, Default)]
struct UserById(Calls);

impl Loader for UserById {
    type Key = i64;
    type Value = User;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
        self.0.record(keys);
        let find = |&key: &i64| match key {
            0 => Loaded::Missing,
            ..0 => Loaded::Failed(format!("no user {key}").into()),
            _ => Loaded::Found(user(key as i32)),
        };
        keys.iter().map(find).collect()
    }
}

/// The calls of the batches of a test, in order, each as what it says of itself.
#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<String>>>);

impl Resource for Seen {}

impl Seen {
    fn add(&self, call: impl Into<String>) {
        self.0.lock().unwrap().push(call.into());
    }

    /// Records a call for these posts by their titles.
    fn titles<'a>(&self, titles: impl IntoIterator<Item = &'a str>) {
        self.add(titles.into_iter().collect::<Vec<_>>().join(" "));
    }

    fn get(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

/// `Query` and its posts: each test writes its own blocks for them.
macro_rules! posts {
    () => {
        #[derive(Object)]
        struct Query {
            posts: Vec<Post>,
        }

        #[derive(Object)]
        #[allow(dead_code)]
        struct Post {
            title: String,
            #[graphql(skip)]
            author_id: i64,
        }

        #[allow(dead_code)]
        fn posts<const N: usize>(posts: [(&str, i64); N]) -> Query {
            Query { posts: posts.map(|(title, author_id)| Post { title: title.to_owned(), author_id }).into() }
        }
    };
}

/// The schema of [`posts!`] whose `Post` has these fields after its own, and then the types
/// that they refer to.
#[track_caller]
fn check_post<T: ObjectType>(fields: &str, types: &str) {
    check_schema::<T>(&format!("type Query {{\n  posts: [Post!]!\n}}\n\ntype Post {{\n  title: String!\n{fields}\n}}\n\n{types}"));
}

/// The context of a request, with what every test here may look at afterwards.
struct Bench {
    users: Calls,
    seen: Seen,
    context: Context,
}

impl Bench {
    fn new() -> Bench {
        let (users, seen) = (UserById::default(), Seen::default());
        Bench { users: users.0.clone(), seen: seen.clone(), context: Context::new().with(users).with(seen).with(Mark("!")) }
    }

    #[track_caller]
    fn run_within<T: ObjectType>(&self, root: T, document: &str, budget: Budget) -> Response {
        let service = schema::<T>().serve().query(root).build().unwrap_or_else(|errors| panic!("{errors}"));
        match block_on(service.execute(document, None, None, Request::new(&self.context).budget(budget))) {
            Reply::Answered(response) => response,
            Reply::Refused(refusal) => panic!("{refusal:?}"),
        }
    }

    #[track_caller]
    fn run<T: ObjectType>(&self, root: T, document: &str) -> Response {
        self.run_within(root, document, Budget::UNLIMITED)
    }

    /// Checks the data of a response that has no errors.
    #[track_caller]
    fn check<T: ObjectType>(&self, root: T, document: &str, data: &str) {
        answers(&self.run(root, document), data, &[]);
    }
}

/// Checks the data, and each error as its message, its kind and its path.
#[track_caller]
fn answers(response: &Response, data: &str, errors: &[(&str, ErrorKind, &str)]) {
    assert_eq!(String::from_utf8_lossy(&response.data), data);
    let found: Vec<_> = response.errors.iter().map(|error| (error.message.to_string(), error.kind, error.path_json())).collect();
    let expected: Vec<_> = errors.iter().map(|(message, kind, path)| (message.to_string(), *kind, path.to_string())).collect();
    assert_eq!(found, expected);
}

#[derive(Enum, Clone, Copy, Debug, PartialEq)]
enum Size {
    Short,
    VeryLong,
}

/// Arguments that are one value, by the derive.
#[derive(Arguments)]
struct Times {
    /// How many times.
    #[graphql(default = 2)]
    by: i32,
    plus: Option<i32>,
}

// ---- Loads ------------------------------------------------------------------------------

/// A load is of the type of what its loader finds, and may be null. The type comes into the
/// schema with the field.
#[test]
fn a_load_is_a_field_of_what_its_loader_finds() {
    posts!();

    #[resolvers]
    #[allow(clippy::needless_lifetimes)]
    impl Post {
        /// Who wrote it,
        /// if they are known.
        fn author(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(self.author_id)
        }

        #[graphql(name = "by", deprecated = "use `author`")]
        fn renamed<'a>(&'a self, users: Lookup<'a, UserById>) -> Load<UserById> {
            users.load(self.author_id)
        }

        #[graphql(cost = 3)]
        fn costly(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(self.author_id)
        }

        #[graphql(skip)]
        fn skipped(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.none()
        }

        #[cfg(any())]
        fn gone(&self, users: Lookup<NoSuchLoader>) -> Load<NoSuchLoader> {
            users.none()
        }

        #[cfg(not(any()))]
        fn here(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(self.author_id + 1)
        }
    }
    let _ = Post::skipped;

    check_post::<Query>(
        r#"  """
  Who wrote it,
  if they are known.
  """
  author: User
  by: User @deprecated(reason: "use `author`")
  costly: User
  here: User"#,
        USER,
    );
    let bench = Bench::new();
    let document = "{ posts { title author { id name } by { name } here { name } } }";
    bench.check(
        posts([("a", 1), ("b", 2)]),
        document,
        r#"{"posts":[{"title":"a","author":{"id":1,"name":"u1"},"by":{"name":"u1"},"here":{"name":"u2"}},{"title":"b","author":{"id":2,"name":"u2"},"by":{"name":"u2"},"here":{"name":"u3"}}]}"#,
    );
    assert_eq!(bench.users.get(), [[1, 2, 3]], "one call, for the three fields of both posts");
}

/// The loader is called once for all the objects of a frame, with each key once, and not at
/// all if there is no key. What it does not find is null, and what fails is an error.
#[test]
fn what_a_load_may_ask_for_and_find() {
    posts!();

    #[resolvers]
    impl Post {
        fn author(&self, users: Lookup<UserById>) -> Load<UserById> {
            match self.author_id {
                100 => users.none(),
                200 => users.fail(format!("`{}` has no author", self.title)),
                id => users.load(id),
            }
        }
    }

    let bench = Bench::new();
    let root = posts([("a", 2), ("b", 1), ("c", 2), ("d", 0), ("e", -1), ("f", 100), ("g", 200)]);
    answers(
        &bench.run(root, "{ posts { author { name } } }"),
        r#"{"posts":[{"author":{"name":"u2"}},{"author":{"name":"u1"}},{"author":{"name":"u2"}},{"author":null},{"author":null},{"author":null},{"author":null}]}"#,
        &[("no user -1", ErrorKind::Failed, r#"["posts",4,"author"]"#), ("`g` has no author", ErrorKind::Failed, r#"["posts",6,"author"]"#)],
    );
    assert_eq!(bench.users.get(), [[2, 1, 0, -1]]);

    let bench = Bench::new();
    bench.check(posts([("a", 100), ("b", 100)]), "{ posts { author { name } } }", r#"{"posts":[{"author":null},{"author":null}]}"#);
    assert!(bench.users.get().is_empty());
}

/// A loader that returns another number of results fails every object that asked.
#[test]
fn a_loader_with_a_wrong_number_of_results() {
    posts!();

    /// Returns the first of the users it is asked for.
    struct First;

    impl Loader for First {
        type Key = i64;
        type Value = User;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            vec![Loaded::Found(user(keys[0] as i32))]
        }
    }

    #[resolvers]
    impl Post {
        fn author(&self, users: Lookup<First>) -> Load<First> {
            users.load(self.author_id)
        }
    }

    let bench = Bench { context: Context::new().with(First), ..Bench::new() };
    let mistake = "loader `derive_methods::a_loader_with_a_wrong_number_of_results::First` returned 1 results for 2 keys";
    answers(
        &bench.run(posts([("a", 1), ("b", 2), ("c", 1)]), "{ posts { title author { id } } }"),
        r#"{"posts":[{"title":"a","author":null},{"title":"b","author":null},{"title":"c","author":null}]}"#,
        &[(mistake, ErrorKind::Mistake, r#"["posts",0,"author"]"#), (mistake, ErrorKind::Mistake, r#"["posts",1,"author"]"#), (mistake, ErrorKind::Mistake, r#"["posts",2,"author"]"#)],
    );
}

/// A load takes arguments as any method does: by name, or as one value. It is one call of
/// the loader either way, since the method says a key and does not wait.
#[test]
fn a_load_with_arguments() {
    posts!();

    #[resolvers]
    impl Post {
        fn by_name(
            &self,
            users: Lookup<UserById>,
            /// How far.
            #[graphql(default = 1)]
            next: i32,
            mark: &Mark,
            only: Option<&str>,
        ) -> Load<UserById> {
            assert_eq!(mark.0, "!");
            if only.is_some_and(|only| only != self.title) { users.none() } else { users.load(self.author_id + i64::from(next)) }
        }

        fn as_one(&self, Args(times): Args<Times>, users: Lookup<UserById>) -> Load<UserById> {
            users.load(self.author_id * i64::from(times.by) + i64::from(times.plus.unwrap_or(0)))
        }

        fn marked(&self, mark: &Mark, cx: FieldCx<'_>, users: Lookup<UserById>) -> Load<UserById> {
            assert_eq!(cx.context::<Mark>().0, mark.0);
            users.load(mark.0.len() as i64)
        }
    }

    check_post::<Query>(
        r#"  byName(
    """How far."""
    next: Int! = 1
    only: String
  ): User
  asOne(
    """How many times."""
    by: Int! = 2
    plus: Int
  ): User
  marked: User"#,
        USER,
    );
    let bench = Bench::new();
    bench.check(
        posts([("a", 1), ("b", 5)]),
        r#"{ posts { byName { id } some: byName(next: 10, only: "b") { id } asOne { id } more: asOne(by: 3, plus: 1) { id } marked { id } } }"#,
        r#"{"posts":[{"byName":{"id":2},"some":null,"asOne":{"id":2},"more":{"id":4},"marked":{"id":1}},{"byName":{"id":6},"some":{"id":15},"asOne":{"id":10},"more":{"id":16},"marked":{"id":1}}]}"#,
    );
    assert_eq!(bench.users.get().len(), 1);
    assert_eq!(kit::sorted(bench.users.flat()), [1, 2, 4, 6, 10, 15, 16]);
}

/// The keys of a method that returns a load, of one that awaits it, of a batch, and of a
/// resolver that was added by hand go to the loader together.
#[test]
fn one_call_for_every_way_to_ask() {
    posts!();

    #[resolvers]
    impl Post {
        fn author(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(self.author_id)
        }

        async fn byline(&self, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
            Ok(users.get(self.author_id).await?.map(|user| format!("by {}", user.name)))
        }

        async fn editor(posts: Vec<&Self>, users: Lookup<'_, UserById>) -> Vec<Result<Option<i32>, Failure>> {
            let asked: Vec<_> = posts.iter().map(|post| users.get(post.author_id + 10)).collect();
            futures::future::join_all(asked).await.into_iter().map(|found| Ok(found?.map(|user| user.id))).collect()
        }
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    let (post, user) = (b.register::<Post>(), b.register::<User>());
    b.field(post, "byHand", user, |post: &Post, users: Lookup<UserById>| users.load(post.author_id + 1));
    let service = b.build().unwrap().serve().query(posts([("a", 1), ("b", 2)])).build().unwrap();
    let bench = Bench::new();
    let reply = block_on(service.execute("{ posts { author { id } byline editor byHand { id } } }", None, None, Request::new(&bench.context)));
    assert_eq!(
        String::from_utf8(reply.to_json()).unwrap(),
        r#"{"data":{"posts":[{"author":{"id":1},"byline":"by u1","editor":11,"byHand":{"id":2}},{"author":{"id":2},"byline":"by u2","editor":12,"byHand":{"id":3}}]}}"#
    );
    assert_eq!(bench.users.get().len(), 1);
    assert_eq!(kit::sorted(bench.users.flat()), [1, 2, 3, 11, 12]);
}

/// A loader may find objects of the type whose block it is loaded in, which the block says
/// as `Self` too.
#[test]
fn a_load_of_the_type_itself() {
    struct NodeById(Calls);

    #[derive(Object)]
    struct Query {
        id: i32,
    }

    impl Loader for NodeById {
        type Key = i64;
        type Value = Query;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<Query>> {
            self.0.record(keys);
            keys.iter().map(|&id| if id < 3 { Loaded::Found(Query { id: id as i32 }) } else { Loaded::Missing }).collect()
        }
    }

    impl Query {
        const STEP: i32 = 1;
    }

    #[resolvers]
    impl Query {
        fn next(&self, nodes: Lookup<NodeById>) -> Load<NodeById> {
            nodes.load((self.id + Self::STEP).into())
        }

        async fn twice(nodes: Vec<&Self>) -> Vec<i32> {
            nodes.iter().map(|node| node.id * 2).collect()
        }
    }

    check_schema::<Query>("type Query {\n  id: Int!\n  next: Query\n  twice: Int!\n}");
    let calls = Calls::default();
    let bench = Bench { context: Context::new().with(NodeById(calls.clone())), ..Bench::new() };
    bench.check(Query { id: 0 }, "{ twice next { id twice next { twice next { twice } } } }", r#"{"twice":0,"next":{"id":1,"twice":2,"next":{"twice":4,"next":null}}}"#);
    assert_eq!(calls.get(), [[1], [2], [3]]);
}

// ---- Batches ----------------------------------------------------------------------------

/// A batch is called once for all the objects of a frame, in their order, and its results
/// are theirs by position.
#[test]
fn a_batch_is_called_once_for_a_frame() {
    posts!();

    #[resolvers]
    impl Post {
        /// How long the title is.
        async fn title_length(posts: Vec<&Self>, seen: &Seen) -> Vec<i32> {
            seen.titles(posts.iter().map(|post| &*post.title));
            posts.iter().map(|post| post.title.len() as i32).collect()
        }

        /// Where it stands among those that were asked for.
        async fn place(posts: Vec<&Self>) -> Vec<String> {
            posts.iter().enumerate().map(|(at, post)| format!("{at}{}", post.title)).collect()
        }
    }

    check_post::<Query>("  \"\"\"How long the title is.\"\"\"\n  titleLength: Int!\n  \"\"\"Where it stands among those that were asked for.\"\"\"\n  place: String!", "");
    let bench = Bench::new();
    bench.check(
        posts([("ccc", 0), ("a", 0), ("bb", 0), ("a", 0)]),
        "{ posts { titleLength title place } }",
        r#"{"posts":[{"titleLength":3,"title":"ccc","place":"0ccc"},{"titleLength":1,"title":"a","place":"1a"},{"titleLength":2,"title":"bb","place":"2bb"},{"titleLength":1,"title":"a","place":"3a"}]}"#,
    );
    assert_eq!(bench.seen.get(), ["ccc a bb a"]);

    // Of no objects it is not called.
    let bench = Bench::new();
    bench.check(posts([]), "{ posts { titleLength } }", r#"{"posts":[]}"#);
    assert!(bench.seen.get().is_empty());
}

/// Another number of results than there are objects belongs to no object.
#[test]
fn a_batch_with_a_wrong_number_of_results() {
    posts!();

    #[resolvers]
    impl Post {
        async fn fewer(posts: Vec<&Self>) -> Vec<Option<i32>> {
            posts.iter().skip(1).map(|_| Some(1)).collect()
        }

        async fn more(posts: Vec<&Self>) -> Vec<Option<User>> {
            posts.iter().chain(&posts).map(|_| Some(user(1))).collect()
        }
    }

    let (fewer, more) = ("a batch resolver returned 1 results for 2 parents", "a batch resolver returned 4 results for 2 parents");
    answers(
        &Bench::new().run(posts([("a", 0), ("b", 0)]), "{ posts { fewer title more { id } } }"),
        r#"{"posts":[{"fewer":null,"title":"a","more":null},{"fewer":null,"title":"b","more":null}]}"#,
        &[
            (fewer, ErrorKind::Mistake, r#"["posts",0,"fewer"]"#),
            (more, ErrorKind::Mistake, r#"["posts",0,"more"]"#),
            (fewer, ErrorKind::Mistake, r#"["posts",1,"fewer"]"#),
            (more, ErrorKind::Mistake, r#"["posts",1,"more"]"#),
        ],
    );
}

/// The type of the field is that of one result, whatever a result is.
#[test]
fn what_a_batch_may_return() {
    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        users: Vec<User>,
    }

    #[derive(Union)]
    enum Found {
        User(User),
        Tag(Tag),
    }

    #[derive(Union)]
    enum Lent<'a> {
        User(&'a User),
        Query(&'a Query),
    }

    #[derive(Object)]
    struct Tag {
        text: String,
    }

    #[resolvers]
    #[allow(clippy::needless_lifetimes)]
    impl Query {
        async fn int(all: Vec<&Self>) -> Vec<i32> {
            all.iter().map(|_| 1).collect()
        }
        async fn maybe(all: Vec<&Self>) -> Vec<Option<String>> {
            all.iter().map(|_| None).collect()
        }
        async fn id(all: Vec<&Self>) -> Vec<Id> {
            all.iter().map(|_| Id::from("1")).collect()
        }
        async fn right(all: Vec<&Self>) -> Vec<Result<f64, String>> {
            all.iter().map(|_| Ok(0.5)).collect()
        }
        async fn wrong(all: Vec<&Self>) -> Vec<Result<Option<i32>, Failure>> {
            all.iter().map(|_| Err(Failure::from("it is wrong".to_owned()))).collect()
        }
        async fn name<'a>(all: Vec<&'a Self>) -> Vec<&'a str> {
            all.iter().map(|query| &*query.users[0].name).collect()
        }
        async fn fixed(all: Vec<&Self>) -> Vec<&'static str> {
            all.iter().map(|_| "fixed").collect()
        }
        async fn list(all: Vec<&Self>) -> Vec<Vec<i32>> {
            all.iter().map(|_| vec![1, 2]).collect()
        }
        async fn size(all: Vec<&Self>) -> Vec<Size> {
            all.iter().map(|_| Size::VeryLong).collect()
        }
        async fn sizes(all: Vec<&Self>) -> Vec<Vec<Option<Size>>> {
            all.iter().map(|_| vec![Some(Size::Short), None]).collect()
        }
        async fn made(all: Vec<&Self>) -> Vec<User> {
            all.iter().map(|_| user(7)).collect()
        }
        async fn shared(all: Vec<&Self>) -> Vec<Arc<User>> {
            all.iter().map(|_| Arc::new(user(8))).collect()
        }
        async fn first<'a>(all: Vec<&'a Self>) -> Vec<&'a User> {
            all.iter().map(|query| &query.users[0]).collect()
        }
        // With one reference among the parameters Rust says the lifetime itself.
        async fn left_out(all: Vec<&Self>) -> Vec<Option<&User>> {
            all.iter().map(|query| query.users.last()).collect()
        }
        async fn tried<'a>(all: Vec<&'a Self>) -> Vec<Result<&'a User, String>> {
            all.iter().map(|query| query.users.get(1).ok_or("there is one".to_owned())).collect()
        }
        async fn slice<'a>(all: Vec<&'a Self>) -> Vec<&'a [User]> {
            all.iter().map(|query| &query.users[1..]).collect()
        }
        async fn picked<'a>(all: Vec<&'a Self>) -> Vec<Vec<&'a User>> {
            all.iter().map(|query| query.users.iter().rev().collect()).collect()
        }
        async fn itself<'a>(all: Vec<&'a Self>) -> Vec<&'a Self> {
            all
        }
        async fn found(all: Vec<&Self>) -> Vec<Found> {
            all.iter().map(|_| Found::Tag(Tag { text: "t".to_owned() })).collect()
        }
        async fn found_all(all: Vec<&Self>) -> Vec<Vec<Found>> {
            all.iter().map(|_| vec![Found::User(user(9)), Found::Tag(Tag { text: "s".to_owned() })]).collect()
        }
        async fn lent<'a>(all: Vec<&'a Self>) -> Vec<Option<Lent<'a>>> {
            let lend = |(at, query): (usize, &'a Self)| if at == 0 { Lent::User(&query.users[0]) } else { Lent::Query(query) };
            all.into_iter().enumerate().map(|one| Some(lend(one))).collect()
        }
    }

    check_schema::<Query>(&format!(
        "
type Query {{
  int: Int!
  maybe: String
  id: ID!
  right: Float!
  wrong: Int
  name: String!
  fixed: String!
  list: [Int!]!
  size: Size!
  sizes: [Size]!
  made: User!
  shared: User!
  first: User!
  leftOut: User
  tried: User!
  slice: [User!]!
  picked: [User!]!
  itself: Query!
  found: Found!
  foundAll: [Found!]!
  lent: Lent
}}

enum Size {{
  SHORT
  VERY_LONG
}}

{USER}

union Found = User | Tag

type Tag {{
  text: String!
}}

union Lent = User | Query"
    ));
    answers(
        &Bench::new().run(
            Query { users: vec![user(1), user(2)] },
            "{ int maybe id right wrong name fixed list size sizes made { id } shared { id } first { id } leftOut { id } tried { id } slice { id } picked { id }
                itself { int } found { __typename ... on Tag { text } } foundAll { ... on User { id } ... on Tag { text } } lent { __typename ... on User { id } } }",
        ),
        r#"{"int":1,"maybe":null,"id":"1","right":0.5,"wrong":null,"name":"u1","fixed":"fixed","list":[1,2],"size":"VERY_LONG","sizes":["SHORT",null],"made":{"id":7},"shared":{"id":8},"first":{"id":1},"leftOut":{"id":2},"tried":{"id":2},"slice":[{"id":2}],"picked":[{"id":2},{"id":1}],"itself":{"int":1},"found":{"__typename":"Tag","text":"t"},"foundAll":[{"id":9},{"text":"s"}],"lent":{"__typename":"User","id":1}}"#,
        &[("it is wrong", ErrorKind::Failed, r#"["wrong"]"#)],
    );
}

/// One object's failure is its own: the results beside it stand.
#[test]
fn a_failure_among_the_results_of_a_batch() {
    posts!();

    #[resolvers]
    impl Post {
        async fn checked(posts: Vec<&Self>) -> Vec<Result<&str, String>> {
            posts.iter().map(|post| if post.author_id > 0 { Ok(&*post.title) } else { Err(format!("`{}` is nobody's", post.title)) }).collect()
        }

        async fn maybe(posts: Vec<&Self>) -> Vec<Option<Result<i64, String>>> {
            posts.iter().map(|post| (post.author_id != 1).then(|| if post.author_id > 0 { Ok(post.author_id) } else { Err("none".to_owned()) })).collect()
        }
    }

    check_post::<Query>("  checked: String!\n  maybe: Int", "");
    answers(
        &Bench::new().run(posts([("a", 1), ("b", 0), ("c", 2)]), "{ posts { maybe } }"),
        r#"{"posts":[{"maybe":null},{"maybe":null},{"maybe":2}]}"#,
        &[("none", ErrorKind::Failed, r#"["posts",1,"maybe"]"#)],
    );
    // In a place that may not be null the error takes the list with it.
    answers(&Bench::new().run(posts([("a", 1), ("b", 0)]), "{ posts { checked } }"), "null", &[("`b` is nobody's", ErrorKind::Failed, r#"["posts",1,"checked"]"#)]);
    Bench::new().check(posts([("a", 1), ("c", 2)]), "{ posts { checked } }", r#"{"posts":[{"checked":"a"},{"checked":"c"}]}"#);
}

/// After its objects a batch takes what the engine hands over, and its arguments as one value.
#[test]
fn what_a_batch_takes_besides_its_objects() {
    posts!();

    #[resolvers]
    impl Post {
        async fn times(posts: Vec<&Self>, Args(times): Args<'_, Times>) -> Vec<i32> {
            posts.iter().map(|post| post.title.len() as i32 * times.by + times.plus.unwrap_or(0)).collect()
        }

        async fn page(posts: Vec<&Self>, page: manifold::Args<'_, Page>, mark: &Mark) -> Vec<String> {
            posts.iter().map(|post| format!("{}{}{}{:?}", post.title, mark.0, page.0.first, page.0.after)).collect()
        }

        async fn all_four<'a>(posts: Vec<&'a Self>, users: Lookup<'a, UserById>, cx: FieldCx<'a>, Args(times): Args<'a, Times>, seen: &'a Seen) -> Vec<Option<&'a str>> {
            seen.titles(posts.iter().map(|post| &*post.title));
            assert_eq!(cx.context::<Mark>().0, "!");
            let asked: Vec<_> = posts.iter().map(|post| users.get(post.author_id * i64::from(times.by))).collect();
            futures::future::join_all(asked).await.into_iter().map(|found| found.unwrap().map(|user| &*user.name)).collect()
        }
    }

    check_post::<Query>(
        r#"  times(
    """How many times."""
    by: Int! = 2
    plus: Int
  ): Int!
  page(first: Int! = 10, after: Int): String!
  allFour(
    """How many times."""
    by: Int! = 2
    plus: Int
  ): String"#,
        "",
    );
    let bench = Bench::new();
    bench.check(
        posts([("a", 1), ("bb", 0), ("c", 1)]),
        "{ posts { times more: times(by: 10, plus: 1) page(first: 1, after: 2) allFour(by: 3) } }",
        r#"{"posts":[{"times":2,"more":11,"page":"a!1Some(2)","allFour":"u3"},{"times":4,"more":21,"page":"bb!1Some(2)","allFour":null},{"times":2,"more":11,"page":"c!1Some(2)","allFour":"u3"}]}"#,
    );
    assert_eq!((bench.seen.get(), bench.users.get()), (vec!["a bb c".to_owned()], vec![vec![3, 0]]));
}

#[test]
fn options_of_a_batch() {
    posts!();

    #[resolvers]
    impl Post {
        #[graphql(name = "len", deprecated = "count it")]
        async fn title_length(posts: Vec<&Self>) -> Vec<i32> {
            posts.iter().map(|post| post.title.len() as i32).collect()
        }

        #[graphql(deprecated)]
        #[allow(clippy::unused_async)]
        pub(crate) async fn r#type(posts: Vec<&Self>) -> Vec<Option<i32>> {
            posts.iter().map(|_| None).collect()
        }

        /// Not for the schema.
        #[graphql(skip)]
        async fn total(posts: Vec<&Self>, by: usize) -> usize {
            posts.len() * by
        }

        #[cfg(any())]
        async fn gone(posts: Vec<&Self>) -> Vec<NoSuchType> {
            vec![]
        }

        #[cfg(test)]
        async fn either(posts: Vec<&Self>) -> Vec<i32> {
            vec![1; posts.len()]
        }

        #[cfg(not(test))]
        async fn either(posts: Vec<&Self>) -> Vec<String> {
            vec![]
        }
    }

    check_post::<Query>("  len: Int! @deprecated(reason: \"count it\")\n  type: Int @deprecated(reason: \"No longer supported\")\n  either: Int!", "");
    let root = posts([("abc", 0)]);
    assert_eq!(block_on(Post::total(root.posts.iter().collect(), 3)), 3);
    Bench::new().check(root, "{ posts { len type either } }", r#"{"posts":[{"len":3,"type":null,"either":1}]}"#);
}

/// A cost is charged for every object of the frame before the method is called: without the
/// points for all of them it is called for none.
#[test]
fn a_cost_is_charged_for_every_object() {
    posts!();

    #[resolvers]
    impl Post {
        #[graphql(cost = 5)]
        async fn batch(posts: Vec<&Self>, seen: &Seen) -> Vec<Option<i32>> {
            seen.titles(posts.iter().map(|post| &*post.title));
            vec![Some(1); posts.len()]
        }

        #[graphql(cost = 2)]
        fn author(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(self.author_id)
        }
    }

    let root = || posts([("a", 1), ("b", 1), ("c", 2)]);
    for (document, cost) in [("{ posts { batch } }", 15), ("{ posts { author { id } } }", 6)] {
        let bench = Bench::new();
        let response = bench.run_within(root(), document, Budget { points: cost, ..Budget::UNLIMITED });
        assert_eq!((response.spent, response.cut, response.errors.len()), (cost, None, 0), "{document}");
        assert_eq!(bench.seen.get().len() + bench.users.get().len(), 1);

        let bench = Bench::new();
        let response = bench.run_within(root(), document, Budget { points: cost - 1, ..Budget::UNLIMITED });
        assert_eq!((response.spent, response.cut), (0, Some(Cut::Points)), "{document}");
        assert!(bench.seen.get().is_empty() && bench.users.get().is_empty());
        let field = if cost == 15 { "batch" } else { "author" };
        let spent = format!("field `{field}` was not resolved: the request had not enough points left");
        let paths = [0, 1, 2].map(|at| format!(r#"["posts",{at},"{field}"]"#));
        answers(&response, &format!(r#"{{"posts":[{{"{field}":null}},{{"{field}":null}},{{"{field}":null}}]}}"#), &paths.each_ref().map(|path| (&*spent, ErrorKind::Cut, &**path)));
    }
}

/// `Self` or the name of the type, with a lifetime or without, under any name.
#[test]
fn how_the_objects_of_a_batch_may_be_written() {
    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        n: i32,
    }

    #[resolvers]
    #[allow(clippy::needless_lifetimes)]
    impl Query {
        async fn a(all: Vec<&Self>) -> Vec<i32> {
            all.iter().map(|one| one.n).collect()
        }

        async fn b<'a>(all: Vec<&'a Self>) -> Vec<i32> {
            all.iter().map(|one| one.n + 1).collect()
        }

        async fn c(all: Vec<&Query>) -> Vec<i32> {
            all.iter().map(|one| one.n + 2).collect()
        }

        async fn d<'all>(all: Vec<&'all Query>) -> Vec<i32> {
            all.iter().map(|one| one.n + 3).collect()
        }

        async fn e(mut all: Vec<&'_ Self>) -> Vec<i32> {
            all.drain(..).map(|one| one.n + 4).collect()
        }

        async fn f(_: Vec<&Self>) -> Vec<i32> {
            vec![6]
        }

        async fn g(#[allow(unused_variables)] all: Vec<&Self>, _: &Mark) -> Vec<i32>
        where
            Self: Sized,
        {
            vec![7]
        }
    }

    check_schema::<Query>("type Query {\n  a: Int!\n  b: Int!\n  c: Int!\n  d: Int!\n  e: Int!\n  f: Int!\n  g: Int!\n}");
    Bench::new().check(Query { n: 1 }, "{ a b c d e f g }", r#"{"a":1,"b":2,"c":3,"d":4,"e":5,"f":6,"g":7}"#);
}

/// A type with a raw name, and parts of the types that a `macro_rules!` was given.
#[test]
fn a_batch_of_a_raw_name_and_of_a_given_type() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(non_camel_case_types)]
    struct r#type {
        #[graphql(skip)]
        n: i32,
    }

    macro_rules! block {
        ($of:ty, $one:ty) => {
            #[resolvers]
            impl $of {
                async fn given(all: Vec<&$of>) -> Vec<$one> {
                    all.iter().map(|one| Some(one.n)).collect()
                }

                async fn raw(all: Vec<&r#type>) -> Vec<$one> {
                    all.iter().map(|_| None).collect()
                }
            }
        };
    }
    block!(r#type, Option<i32>);

    check_schema::<r#type>("type Query {\n  given: Int\n  raw: Int\n}");
    Bench::new().check(r#type { n: 1 }, "{ given raw }", r#"{"given":1,"raw":null}"#);
}

/// The objects of one position are one frame, whatever lists they came from. A place that is
/// asked for twice is two positions.
#[test]
fn a_batch_in_nested_lists() {
    posts!();

    #[resolvers]
    impl Query {
        async fn count(blogs: Vec<&Self>, seen: &Seen) -> Vec<i32> {
            seen.add(format!("{} blogs", blogs.len()));
            blogs.iter().map(|blog| blog.posts.len() as i32).collect()
        }
    }

    #[resolvers]
    impl Post {
        async fn title_length(posts: Vec<&Self>, seen: &Seen) -> Vec<i32> {
            seen.titles(posts.iter().map(|post| &*post.title));
            posts.iter().map(|post| post.title.len() as i32).collect()
        }

        fn author(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(self.author_id)
        }
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        lists: Vec<Vec<Post>>,
    }

    let bench = Bench::new();
    let root = Root { lists: vec![posts([("a", 1), ("bb", 2)]).posts, vec![], posts([("ccc", 1)]).posts] };
    bench.check(
        root,
        "{ lists { titleLength author { id } } }",
        r#"{"lists":[[{"titleLength":1,"author":{"id":1}},{"titleLength":2,"author":{"id":2}}],[],[{"titleLength":3,"author":{"id":1}}]]}"#,
    );
    assert_eq!((bench.seen.get(), bench.users.get()), (vec!["a bb ccc".to_owned()], vec![vec![1, 2]]));

    let bench = Bench::new();
    bench.check(
        posts([("a", 1), ("bb", 1)]),
        "{ count one: posts { titleLength } two: posts { titleLength author { id } } }",
        r#"{"count":2,"one":[{"titleLength":1},{"titleLength":2}],"two":[{"titleLength":1,"author":{"id":1}},{"titleLength":2,"author":{"id":1}}]}"#,
    );
    let mut seen = bench.seen.get();
    seen.sort();
    assert_eq!(seen, ["1 blogs", "a bb", "a bb"]);
}

/// Objects that one loader found for many are one object to a batch: it is called for each
/// that was found, not for each place it goes to.
#[test]
fn a_batch_below_a_load() {
    #[derive(Object)]
    struct Query {
        posts: Vec<Post>,
    }

    #[derive(Object)]
    struct Post {
        #[graphql(skip)]
        writer: i64,
    }

    #[derive(Object)]
    struct Writer {
        id: i32,
    }

    struct WriterById(Calls);

    impl Loader for WriterById {
        type Key = i64;
        type Value = Writer;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<Writer>> {
            self.0.record(keys);
            keys.iter().map(|&key| Loaded::Found(Writer { id: key as i32 })).collect()
        }
    }

    #[resolvers]
    impl Post {
        fn writer(&self, writers: Lookup<WriterById>) -> Load<WriterById> {
            writers.load(self.writer)
        }
    }

    #[resolvers]
    impl Writer {
        async fn karma(writers: Vec<&Self>, seen: &Seen) -> Vec<i32> {
            seen.add(format!("{:?}", writers.iter().map(|writer| writer.id).collect::<Vec<_>>()));
            writers.iter().map(|writer| writer.id * 100).collect()
        }
    }

    let (calls, seen) = (Calls::default(), Seen::default());
    let bench = Bench { context: Context::new().with(WriterById(calls.clone())).with(seen.clone()), ..Bench::new() };
    let root = Query { posts: [2, 1, 2].map(|writer| Post { writer }).into() };
    bench.check(root, "{ posts { writer { id karma } } }", r#"{"posts":[{"writer":{"id":2,"karma":200}},{"writer":{"id":1,"karma":100}},{"writer":{"id":2,"karma":200}}]}"#);
    assert_eq!((calls.get(), seen.get()), (vec![vec![2, 1]], vec!["[2, 1]".to_owned()]));
}

/// A field that a condition leaves out is not resolved, for any object.
#[test]
fn a_batch_and_a_load_under_a_condition() {
    posts!();

    #[resolvers]
    impl Post {
        async fn title_length(posts: Vec<&Self>, seen: &Seen) -> Vec<i32> {
            seen.titles(posts.iter().map(|post| &*post.title));
            posts.iter().map(|post| post.title.len() as i32).collect()
        }

        fn author(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(self.author_id)
        }
    }

    let service = schema::<Query>().serve().query(posts([("a", 1), ("bb", 2)])).build().unwrap();
    let document = "query ($no: Boolean!) { posts { title titleLength @skip(if: $no) author @include(if: $no) { id } } }";
    for (no, expected, batches, loads) in [
        (true, r#"{"data":{"posts":[{"title":"a","author":{"id":1}},{"title":"bb","author":{"id":2}}]}}"#, 0, 1),
        (false, r#"{"data":{"posts":[{"title":"a","titleLength":1},{"title":"bb","titleLength":2}]}}"#, 1, 0),
    ] {
        let bench = Bench::new();
        let reply = block_on(service.execute(document, None, Some(&format!(r#"{{"no":{no}}}"#)), Request::new(&bench.context)));
        assert_eq!(String::from_utf8(reply.to_json()).unwrap(), expected);
        assert_eq!((bench.seen.get().len(), bench.users.get().len()), (batches, loads), "@skip(if: {no})");
    }
}

/// The root fields of a mutation run one after another, and what is below each of them is
/// done before the next one starts.
#[test]
fn batches_and_loads_in_a_mutation() {
    posts!();

    #[derive(Object)]
    struct Mutation {
        #[graphql(skip)]
        blog: Query,
    }

    #[resolvers]
    impl Mutation {
        async fn publish<'a>(all: Vec<&'a Self>, Args(times): Args<'a, Times>, seen: &'a Seen) -> Vec<&'a [Post]> {
            seen.add(format!("publish {} for {}", times.by, all.len()));
            all.iter().map(|one| &*one.blog.posts).collect()
        }

        fn ban(&self, users: Lookup<UserById>, id: i32, seen: &Seen) -> Load<UserById> {
            seen.add(format!("ban {id}"));
            users.load(id.into())
        }
    }

    #[resolvers]
    impl Post {
        async fn title_length(posts: Vec<&Self>, seen: &Seen) -> Vec<i32> {
            seen.titles(posts.iter().map(|post| &*post.title));
            posts.iter().map(|post| post.title.len() as i32).collect()
        }
    }

    let mut b = manifold::Schema::builder();
    b.register::<Query>();
    b.register::<Mutation>();
    let service = b.build().unwrap().serve().query(posts([])).mutation(Mutation { blog: posts([("a", 1), ("bb", 2)]) }).build().unwrap();
    let bench = Bench::new();
    let document = "mutation { a: publish(by: 1) { titleLength } ban(id: 5) { name } again: ban(id: 6) { name } b: publish(by: 2) { title } }";
    let reply = block_on(service.execute(document, None, None, Request::new(&bench.context)));
    assert_eq!(
        String::from_utf8(reply.to_json()).unwrap(),
        r#"{"data":{"a":[{"titleLength":1},{"titleLength":2}],"ban":{"name":"u5"},"again":{"name":"u6"},"b":[{"title":"a"},{"title":"bb"}]}}"#
    );
    assert_eq!(bench.seen.get(), ["publish 1 for 1", "a bb", "ban 5", "ban 6", "publish 2 for 1"]);
    assert_eq!(bench.users.get(), [[5], [6]], "a load of one root field is not kept for the next");
}

// ---- What is no batch -------------------------------------------------------------------

/// A function that takes something else first, or takes every object and is not `async`, is
/// left as it is.
#[test]
fn what_looks_like_a_batch_and_is_none() {
    posts!();

    #[resolvers]
    impl Post {
        fn total(posts: Vec<&Self>) -> usize {
            posts.iter().map(|post| post.title.len()).sum()
        }

        fn lengths(posts: Vec<&Self>) -> Vec<i32> {
            posts.iter().map(|post| post.title.len() as i32).collect()
        }

        #[allow(clippy::manual_async_fn)]
        fn later<'a>(posts: Vec<&'a Self>, by: usize) -> impl Future<Output = usize> + 'a {
            async move { posts.len() * by }
        }

        async fn of_others(blogs: Vec<&Query>) -> Vec<i32> {
            blogs.iter().map(|blog| blog.posts.len() as i32).collect()
        }

        async fn by_value(posts: Vec<Self>) -> Vec<i32> {
            Self::lengths(posts.iter().collect())
        }

        async fn of_a_slice(posts: &[&Self]) -> Vec<i32> {
            Self::lengths(posts.to_vec())
        }

        async fn of_an_option(post: Option<&Self>) -> Vec<i32> {
            Self::lengths(post.into_iter().collect())
        }

        async fn nested(posts: Vec<Vec<&Self>>) -> Vec<i32> {
            Self::lengths(posts.concat())
        }

        async fn second(_by: i32, posts: Vec<&Self>) -> Vec<i32> {
            Self::lengths(posts)
        }

        async fn nothing() -> Vec<i32> {
            vec![]
        }

        /// A helper of this form says that it is no field.
        #[graphql(skip)]
        async fn helper(posts: Vec<&Self>, by: usize) -> usize {
            posts.len() * by
        }

        #[graphql(skip)]
        async fn silent(posts: Vec<&Self>) {
            drop(posts);
        }

        async fn field(posts: Vec<&Self>) -> Vec<i32> {
            let (total, helped) = (Self::total(posts.clone()), Self::helper(posts.clone(), 10).await);
            posts.iter().map(|_| (total + helped) as i32).collect()
        }
    }

    check_post::<Query>("  field: Int!", "");
    let root = posts([("a", 0), ("bb", 0)]);
    let all = || root.posts.iter().collect::<Vec<_>>();
    assert_eq!(block_on(Post::later(all(), 2)), 4);
    assert_eq!(block_on(Post::of_others(vec![&root])), [2]);
    assert_eq!(block_on(Post::of_a_slice(&all())), [1, 2]);
    assert_eq!(block_on(Post::of_an_option(root.posts.last())), [2]);
    assert_eq!(block_on(Post::nested(vec![all(), all()])), [1, 2, 1, 2]);
    assert_eq!(block_on(Post::second(1, all())), [1, 2]);
    assert!(block_on(Post::nothing()).is_empty());
    block_on(Post::silent(all()));
    assert_eq!(block_on(Post::by_value(posts([("ccc", 0)]).posts)), [3]);
    Bench::new().check(root, "{ posts { field } }", r#"{"posts":[{"field":23},{"field":23}]}"#);
}

// ---- Whole blocks -----------------------------------------------------------------------

/// A block of batches alone, one of loads alone, and a type that is written by hand with a
/// block of both.
#[test]
fn blocks_of_one_form() {
    #[derive(Object)]
    struct Query {
        only_batches: Batches,
        only_loads: Loads,
        by_hand: Hand,
    }

    #[derive(Object)]
    struct Batches {
        n: i32,
    }

    #[resolvers]
    impl Batches {
        async fn next(all: Vec<&Self>) -> Vec<i32> {
            all.iter().map(|one| one.n + 1).collect()
        }
    }

    // It has no field of its own either.
    #[derive(Object)]
    struct Loads {}

    #[resolvers]
    impl Loads {
        fn first(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(1)
        }
    }

    struct Hand;

    impl ObjectType for Hand {
        const NAME: &'static str = "Hand";

        fn fields(schema: &mut manifold::SchemaBuilder, this: manifold::Type<manifold::Object<Hand>>) {
            use manifold::Resolvers;
            Hand::resolvers(schema, this);
        }
    }

    impl manifold::OutputType for Hand {
        type Kind = manifold::Object<Hand>;

        fn ty(schema: &mut manifold::SchemaBuilder) -> manifold::Type<manifold::Object<Hand>> {
            manifold::object_type::<Hand>(schema)
        }
    }

    #[resolvers]
    impl Hand {
        async fn one(all: Vec<&Self>) -> Vec<i32> {
            vec![1; all.len()]
        }

        fn second(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(2)
        }
    }

    check_schema::<Query>(&format!(
        "type Query {{\n  onlyBatches: Batches!\n  onlyLoads: Loads!\n  byHand: Hand!\n}}\n\ntype Batches {{\n  n: Int!\n  next: Int!\n}}\n\ntype Loads {{\n  first: User\n}}\n\n{USER}\n\ntype Hand {{\n  one: Int!\n  second: User\n}}"
    ));
    let bench = Bench::new();
    bench.check(
        Query { only_batches: Batches { n: 1 }, only_loads: Loads {}, by_hand: Hand },
        "{ onlyBatches { n next } onlyLoads { first { name } } byHand { one second { id } } }",
        r#"{"onlyBatches":{"n":1,"next":2},"onlyLoads":{"first":{"name":"u1"}},"byHand":{"one":1,"second":{"id":2}}}"#,
    );
    assert_eq!(bench.users.get(), [[1, 2]]);
}

/// The program of the guide that has all four forms of a resolver, as methods.
mod all_four_forms {
    use std::collections::HashMap;

    use futures::executor::block_on;
    use manifold::{Args, ArgumentList, ArgumentSet, Arguments, Context, Failure, INT, Load, Loaded, Loader, Lookup, Object, Request, Resource, Schema, SchemaBuilder, resolvers};

    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        posts: Vec<Post>,
    }

    #[derive(Object)]
    struct Post {
        title: String,
        #[graphql(skip)]
        author_id: i64,
    }

    #[derive(Object)]
    struct User {
        id: i64,
        name: String,
    }

    /// The arguments of `Query.posts`, as one value.
    struct Page {
        skip: usize,
        first: usize,
    }

    impl Arguments for Page {
        fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
            arguments.argument_or("skip", INT.non_null(), 0).argument_or("first", INT.non_null(), 10);
        }

        fn read(arguments: &ArgumentSet) -> Result<Page, String> {
            let number = |name| {
                let value = arguments.get(name).and_then(|value| value.as_i32());
                value.and_then(|value| usize::try_from(value).ok()).ok_or(format!("`{name}` is negative"))
            };
            Ok(Page { skip: number("skip")?, first: number("first")? })
        }
    }

    #[resolvers]
    impl Query {
        /// Pure, with its arguments as one value.
        fn posts(&self, Args(page): Args<Page>) -> Vec<&Post> {
            self.posts.iter().skip(page.skip).take(page.first).collect()
        }
    }

    /// A context value: what a resolver takes as `&Cdn`.
    struct Cdn {
        host: String,
    }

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

        /// A load: the key of the post's author.
        fn author(&self, users: Lookup<UserById>) -> Load<UserById> {
            users.load(self.author_id)
        }

        /// A batch: called once, with every post.
        #[graphql(cost = 5)]
        async fn title_length(posts: Vec<&Self>) -> Vec<i32> {
            posts.iter().map(|post| post.title.len() as i32).collect()
        }
    }

    struct UserById {
        names: HashMap<i64, String>,
    }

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

    #[test]
    fn all_four_forms_together() -> Result<(), Box<dyn std::error::Error>> {
        let mut b = Schema::builder();
        b.register::<Query>();
        let schema = b.build()?;

        let post = |title: &str, author_id| Post { title: title.into(), author_id };
        let posts = vec![post("Zero", 1), post("Notes", 1), post("Letters", 2)];
        let service = schema.serve().query(Query { posts }).build()?;

        let users = UserById { names: HashMap::from([(1, "Ada".into())]) };
        let context = Context::new().with(users).with(Cdn { host: "cdn.example".into() });
        let document = "{ posts(skip: 1) { byline titleLength author { name avatar(px: 32) } } }";
        let reply = block_on(service.execute(document, None, None, Request::new(&context)));
        assert_eq!(
            String::from_utf8(reply.to_json())?,
            concat!(
                r#"{"data":{"posts":["#,
                r#"{"byline":"Notes by Ada","titleLength":5,"#,
                r#""author":{"name":"Ada","avatar":"https://cdn.example/1-32.png"}},"#,
                r#"{"byline":null,"titleLength":7,"author":null}]}}"#
            )
        );
        Ok(())
    }
}

// ---- What does not compile --------------------------------------------------------------

/// What stands before each place in a program where an error has to point.
const HERE: &str = "/*^*/";

/// What every program starts with. The block of `Query` that a case is follows it.
const PRELUDE: &str = "#![allow(dead_code, unused_variables)]
use manifold::*;
fn main() {}
#[derive(Object)] struct Post { title: String }
#[derive(Object)] struct Query { title: String }
struct Mark; impl Resource for Mark {}
struct Count(std::sync::Mutex<i32>); impl Resource for Count {}
async fn later() {}
#[derive(InputObject, Clone)] struct Filter { x: i32 }
#[derive(Enum, Clone, Copy)] enum Size { Short }
#[derive(Union)] enum Found { Post(Post), Query(Query) }
struct Times;
impl Loader for Times {
    type Key = i32;
    type Value = std::time::Duration;
    async fn load(&self, keys: &[i32]) -> Vec<Loaded<std::time::Duration>> { vec![] }
}
struct By<T>(std::marker::PhantomData<fn() -> T>);
impl<T: Send + Sync + 'static> Loader for By<T> {
    type Key = i32;
    type Value = T;
    async fn load(&self, keys: &[i32]) -> Vec<Loaded<T>> { vec![] }
}
";

const NO_VEC: &str = "a batch returns one result for each object, in a `Vec`: `async fn lengths(posts: Vec<&Self>) -> Vec<i32>`; a function that is no field is marked `#[graphql(skip)]`";
const NO_GENERICS: &str = "a method with a type or a constant as a parameter of its own cannot also take arguments by name yet: take them as one value, `Args<A>`";
const NO_RETURN: &str = "a method that resolves a field returns the field's value; one that is no field is marked `#[graphql(skip)]`";
const NO_FIELD: &str = "`name` is said of a field, and a function that does not take `&self` is none";
const NO_BATCH: &str = "`name` is said of a field, and a function that takes `Vec<&Self>` is one only if it is `async`";
const NO_CHANGE: &str = "a batch is lent its objects, and does not change them: `Vec<&Self>`; a function that is no field is marked `#[graphql(skip)]`";

/// Blocks that the macro refuses, each with what it says at each [`HERE`], and nothing else.
const REFUSED: &[(&str, &str, &[&str])] = &[
    (
        "arguments_by_name_and_as_one",
        "async fn a(all: Vec<&Self>, n: i32, /*^*/args: Args<'_, ArgumentSet>) -> Vec<i32> { vec![] }",
        &["a method takes its arguments by name, each as a parameter, or all of them as one value, `Args<A>`: not both"],
    ),
    ("one_result", "async fn /*^*/a(all: Vec<&Self>) -> i32 { 1 }", &[NO_VEC]),
    ("an_option_of_results", "async fn /*^*/a(all: Vec<&Self>) -> Option<Vec<i32>> { None }", &[NO_VEC]),
    ("a_slice_of_results", "async fn /*^*/a(all: Vec<&Self>) -> &'static [i32] { &[] }", &[NO_VEC]),
    ("no_results", "async fn /*^*/a(all: Vec<&Self>) {}", &[NO_RETURN]),
    // What a function has besides is not looked at once it returns no `Vec`.
    ("a_helper_that_is_not_skipped", "async fn /*^*/a(all: Vec<&Self>, by: usize) -> usize { by }", &[NO_VEC]),
    ("an_option_of_a_sync_function", "#[graphql(/*^*/name = \"b\")] fn a(all: Vec<&Self>) -> Vec<i32> { vec![] }", &[NO_BATCH]),
    ("an_option_of_a_sync_function_that_changes_them", "#[graphql(/*^*/name = \"b\")] fn a(all: Vec<&mut Self>) -> Vec<i32> { vec![] }", &[NO_BATCH]),
    ("an_option_of_a_function_of_others", "#[graphql(/*^*/name = \"b\")] async fn a(all: Vec<&Post>) -> Vec<i32> { vec![] }", &[NO_FIELD]),
    ("an_option_of_a_function_of_values", "#[graphql(/*^*/name = \"b\")] async fn a(all: Vec<Self>) -> Vec<i32> { vec![] }", &[NO_FIELD]),
    ("an_option_of_a_function_of_a_slice", "#[graphql(/*^*/name = \"b\")] async fn a(all: &[&Self]) -> Vec<i32> { vec![] }", &[NO_FIELD]),
    ("a_function_that_changes_them", "async fn /*^*/a(all: Vec<&mut Self>) -> Vec<i32> { vec![] }", &[NO_CHANGE]),
    ("an_option_of_a_function_that_changes_them", "#[graphql(name = \"b\")] async fn /*^*/a(all: Vec<&mut Query>) -> Vec<i32> { vec![] }", &[NO_CHANGE]),
    (
        "an_unknown_option",
        "#[graphql(/*^*/batch)] async fn a(all: Vec<&Self>) -> Vec<i32> { vec![] }",
        &["`batch` is not an option here: there is `name`, `description`, `directives`, `rule`, `skip`, `deprecated`, `cost`"],
    ),
    (
        "a_name_of_a_context_value",
        "async fn a(all: Vec<&Self>, #[graphql(/*^*/name = \"m\")] mark: &Mark) -> Vec<i32> { vec![] }",
        &["`name` is said of an argument, and this parameter is none: the engine hands it over by its type"],
    ),
    (
        "all_arguments_under_a_condition",
        "async fn a(all: Vec<&Self>, #[cfg(all())] /*^*/args: Args<'_, ArgumentSet>) -> Vec<i32> { vec![] }",
        &["the parameter that takes a field's arguments cannot be under a `cfg`: say the condition of the method"],
    ),
    (
        "several_mistakes",
        "async fn /*^*/a<T: Into<i32>>(all: Vec<&Self>, n: i32) -> Vec<i32> { vec![] }
    async fn /*^*/b(all: Vec<&Self>, n: i32) -> i32 { 1 }
    async fn c(all: Vec<&Self>) -> Vec<i32> { Self::a::<i32>(all.clone(), Self::b(all, 1).await).await }
    #[graphql(/*^*/costs = 1)] fn d(&self, posts: Lookup<By<Post>>) -> Load<By<Post>> { posts.load(1) }",
        &[NO_GENERICS, NO_VEC, "`costs` is not an option here"],
    ),
];

const OBJECT: &str = "this does not resolve a field of `Query` declared as `manifold::Object<Post>`";
const NO_TYPE: &str = "`Duration` has no GraphQL type as the result of a field";

/// Blocks that the macro takes and the compiler refuses. It says this among other things.
/// A method that resolves no field of the type it returns is told of at its name.
const REFUSED_BY_THE_COMPILER: &[(&str, &str, &[&str])] = &[
    ("a_load_of_no_type", "fn a(&self, all: Lookup<Times>) -> Load<Times> { all.load(1) }", &[NO_TYPE]),
    ("a_batch_of_no_type", "async fn a(all: Vec<&Self>) -> Vec</*^*/std::time::Duration> { vec![] }", &[NO_TYPE]),
    ("a_load_of_a_list_of_no_type", "fn a(&self, all: Lookup<By<Vec<std::time::Duration>>>) -> Load<By<Vec<std::time::Duration>>> { all.load(1) }", &[NO_TYPE]),
    // A loader says itself which keys failed, with `Loaded::Failed`.
    ("a_load_of_a_result", "fn /*^*/a(&self, all: Lookup<By<Result<Post, String>>>) -> Load<By<Result<Post, String>>> { all.load(1) }", &[OBJECT]),
    ("a_load_that_is_async", "async fn /*^*/a(&self, all: Lookup<'_, By<Post>>) -> Load<By<Post>> { all.load(1) }", &[OBJECT]),
    ("a_load_in_a_result", "fn /*^*/a(&self, all: Lookup<By<Post>>) -> Result<Load<By<Post>>, String> { Ok(all.load(1)) }", &[OBJECT]),
    // That a future is not `Send` is asked for by itself, beside the field that it does not resolve. What
    // it holds, which is said further down, is in `does_not_compile.rs`.
    ("a_lock_held_over_an_await", "async fn a(&self, count: &Count) -> i32 { let held = count.0.lock().unwrap(); later().await; *held }", &["future returned by `a` is not `Send`"]),
    (
        "a_lock_held_by_a_batch",
        "async fn a(all: Vec<&Self>, count: &Count) -> Vec<i32> { let held = count.0.lock().unwrap(); later().await; vec![*held; all.len()] }",
        &["future returned by `a` is not `Send`"],
    ),
    (
        "a_lock_held_by_a_method_with_an_argument",
        "async fn a(&self, n: i32, count: &Count, text: &str) -> i32 { let held = count.0.lock().unwrap(); later().await; *held + n }",
        &["future returned by `a` is not `Send`"],
    ),
    (
        "a_lock_held_by_a_batch_with_an_argument",
        "async fn a(all: Vec<&Self>, n: i32, count: &Count) -> Vec<i32> { let held = count.0.lock().unwrap(); later().await; vec![*held + n; all.len()] }",
        &["future returned by `a` is not `Send`"],
    ),
    (
        "a_lock_held_by_a_method_with_a_lifetime",
        "async fn a<'c>(&self, first: bool, count: &'c Count) -> Option<&'c str> { let held = count.0.lock().unwrap(); later().await; None }",
        &["future returned by `a` is not `Send`"],
    ),
    // An input object is an argument, and those are taken by value.
    ("an_input_by_reference", "fn /*^*/a(&self, filter: &Filter) -> i32 { filter.x }", &["`Filter` is not a context value"]),
    ("an_input_by_reference_in_a_batch", "async fn /*^*/a(all: Vec<&Self>, filter: &Filter) -> Vec<i32> { vec![filter.x; all.len()] }", &["`Filter` is not a context value"]),
    ("an_input_by_reference_beside_an_argument", "fn a(&self, filter: &Filter, n: i32) -> i32 { filter.x + n }", &["`Filter` is not a context value"]),
    ("a_batch_of_loads", "async fn /*^*/a(all: Vec<&Self>, posts: Lookup<'_, By<Post>>) -> Vec<Load<By<Post>>> { vec![] }", &[OBJECT]),
];

/// Checks each block of `Query` as a program of its own, all in one crate that is written
/// under the `target` directory, and returns its errors: `line:column: message`. `None`, with a
/// word about it, if there is no `cargo` to run.
fn errors_of(crate_name: &str, programs: &[(&str, String)]) -> Option<Vec<Vec<String>>> {
    let manifold = env!("CARGO_MANIFEST_DIR");
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(crate_name);
    let _ = std::fs::remove_dir_all(root.join("src"));
    std::fs::create_dir_all(root.join("src")).unwrap();
    let mut manifest =
        format!("[package]\nname = \"{crate_name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\nautobins = false\n\n[dependencies]\nmanifold = {{ path = {manifold:?} }}\n\n[workspace]\n");
    for (name, source) in programs {
        writeln!(manifest, "[[bin]]\nname = \"{name}\"\npath = \"src/{name}.rs\"").unwrap();
        std::fs::write(root.join(format!("src/{name}.rs")), source).unwrap();
    }
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    // The versions this test itself was built with, which are there without a network.
    std::fs::copy(Path::new(manifold).join("../../Cargo.lock"), root.join("Cargo.lock")).unwrap();
    let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo.args(["check", "--offline", "--bins", "--keep-going", "--message-format=short", "--color=never"]);
    cargo.current_dir(&root).env("CARGO_TARGET_DIR", root.with_file_name("derive_methods_target"));
    // What a run of the tests is told by its own `cargo`, or by the user, is not for these.
    for name in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"] {
        cargo.env_remove(name);
    }
    let Ok(output) = cargo.output() else {
        eprintln!("skipped: there is no `cargo` to check the programs with");
        return None;
    };
    let said = String::from_utf8(output.stderr).unwrap();
    let of = |name: &str| {
        let file = format!("src/{name}.rs:");
        said.lines().filter_map(|line| line.strip_prefix(&*file)).filter(|line| line.contains(": error")).map(str::to_owned).collect()
    };
    let errors: Vec<Vec<String>> = programs.iter().map(|(name, _)| of(name)).collect();
    // The errors are of these programs, and the run had no other reason to fail.
    assert_eq!(output.status.success(), errors.iter().all(Vec::is_empty), "{said}");
    Some(errors)
}

/// The program with a block of `Query`, given as what is in it. If that has no place, the
/// attribute of the block is the place.
fn program(block: &str) -> String {
    let of = if block.contains(HERE) { "" } else { HERE };
    format!("{PRELUDE}{of}#[resolvers]\nimpl Query {{\n    {block}\n}}\n")
}

/// Checks that each block has an error at each of its places, and, unless `and_more`, no other.
#[track_caller]
fn check_refused(crate_name: &str, cases: &[(&str, &str, &[&str])], and_more: bool) {
    let programs: Vec<_> = cases.iter().map(|(name, block, _)| (*name, program(block))).collect();
    let Some(found) = errors_of(crate_name, &programs) else { return };
    let mut wrong = String::new();
    for (((name, _, says), (_, source)), errors) in cases.iter().zip(&programs).zip(&found) {
        let place = |(at, _): (usize, &str)| {
            let before = &source[..at + HERE.len()];
            let column = before.len() - before.rfind('\n').unwrap();
            format!("{}:{column}: ", before.matches('\n').count() + 1)
        };
        let places: Vec<_> = source.match_indices(HERE).map(place).collect();
        assert_eq!(places.len(), says.len(), "`{name}` has a place for each thing it says");
        let is_there = |(at, says): (&String, &&str)| errors.iter().any(|error| error.starts_with(at) && error.contains(says));
        if !places.iter().zip(*says).all(is_there) || !and_more && errors.len() != says.len() {
            writeln!(wrong, "{name}: expected {says:#?} at {places:?}, found {errors:#?}").unwrap();
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

#[test]
#[cfg_attr(miri, ignore = "it starts `cargo`")]
fn what_the_macro_refuses() {
    check_refused("methods_refused", REFUSED, false);
}

#[test]
#[cfg_attr(miri, ignore = "it starts `cargo`")]
fn what_the_compiler_refuses() {
    check_refused("methods_refused_by_the_compiler", REFUSED_BY_THE_COMPILER, true);
}
