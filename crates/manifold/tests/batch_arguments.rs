//! Batches that take their arguments by name: each way in which an argument is taken, what they
//! return, and what they take beside them. That a batch is called once for a frame, and what it may
//! return otherwise, is in `derive_methods.rs`.

mod derive_kit;
mod kit;

use std::sync::{Arc, Mutex};

use derive_kit::{Mark, check_schema, schema};
use kit::{Calls, block_on};
use manifold::*;

#[derive(Object)]
struct Query {
    posts: Vec<Post>,
}

#[derive(Object)]
struct Post {
    title: String,
}

fn posts<const N: usize>(titles: [&str; N]) -> Query {
    Query { posts: titles.map(|title| Post { title: title.to_owned() }).into() }
}

/// What the batches were called with, in order.
#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<String>>>);

impl Resource for Seen {}

impl Seen {
    fn add(&self, posts: &[&Post], with: impl std::fmt::Debug) {
        let titles: Vec<&str> = posts.iter().map(|post| &*post.title).collect();
        self.0.lock().unwrap().push(format!("{} with {with:?}", titles.join(" ")));
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// Words, which live as long as the context.
struct Shelf(Vec<String>);

impl Resource for Shelf {}

/// Finds its keys, and nothing for an empty one.
#[derive(Clone, Default)]
struct Echo(Calls);

impl Loader for Echo {
    type Key = (String, i32);
    type Value = String;

    async fn load(&self, keys: &[(String, i32)]) -> Vec<Loaded<String>> {
        self.0.record(&keys.iter().map(|(_, n)| i64::from(*n)).collect::<Vec<_>>());
        keys.iter().map(|(text, n)| if text.is_empty() { Loaded::Missing } else { Loaded::Found(format!("{text}{n}")) }).collect()
    }
}

#[derive(Enum, Clone, Copy, Debug, PartialEq)]
enum Order {
    First,
    Last,
}

#[derive(InputObject, Clone, Debug)]
struct Filter {
    #[graphql(default = 1)]
    least: i32,
    words: Option<Vec<String>>,
}

/// An error of the application's.
#[derive(Debug, PartialEq)]
struct Refused(i32);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is refused", self.0)
    }
}

// Some of the lifetimes are named though Rust would see them by itself: a method may have them.
#[resolvers]
#[allow(clippy::needless_lifetimes)]
impl Post {
    /// Each way at once, with a context value among them.
    async fn all(posts: Vec<&Self>, by: i32, text: &str, seen: &Seen, maybe: Option<&str>, numbers: &[i32]) -> Vec<String> {
        seen.add(&posts, (by, text, maybe, numbers));
        posts.iter().map(|post| format!("{}{by}{text}{}{}", post.title, maybe.unwrap_or("-"), numbers.len())).collect()
    }

    async fn values(posts: Vec<&Self>, order: Order, filter: Filter, maybe: Option<Filter>, id: Id, words: Vec<Option<String>>, seen: &Seen) -> Vec<bool> {
        let most = filter.least <= 1 && filter.words.is_none();
        seen.add(&posts, (order, filter, maybe, id.0, words));
        vec![most; posts.len()]
    }

    async fn slices(posts: Vec<&Self>, orders: &[Order], texts: &[String], holes: &[Option<i32>], seen: &Seen) -> Vec<bool> {
        seen.add(&posts, (orders, texts, holes));
        vec![false; posts.len()]
    }

    /// Defaults, a name of its own and a description.
    #[graphql(name = "given", cost = 2)]
    async fn with_defaults(
        posts: Vec<&Self>,
        /// How many times.
        #[graphql(default = 2)]
        by: u32,
        #[graphql(default = "x", name = "word")] text: &str,
        #[graphql(default = vec![1, 2])] numbers: &[i32],
        #[graphql(default = Order::Last)] order: Order,
        seen: &Seen,
    ) -> Vec<i32> {
        seen.add(&posts, (by, text, numbers, order));
        posts.iter().map(|post| post.title.len() as i32 * by as i32).collect()
    }

    /// One that fails as a whole, or for some of its objects.
    async fn checked(posts: Vec<&Self>, most: i32) -> Result<Vec<Result<Option<i32>, Refused>>, Refused> {
        if most < 0 {
            return Err(Refused(most));
        }
        Ok(posts.iter().map(|post| post.title.len() as i32).map(|len| if len > most { Err(Refused(len)) } else { Ok(Some(len)) }).collect())
    }

    /// Borrowed from the objects.
    async fn cut<'a>(posts: Vec<&'a Self>, at: u32, _mark: &Mark) -> Vec<&'a str> {
        posts.iter().map(|post| &post.title[..(at as usize).min(post.title.len())]).collect()
    }

    /// Borrowed from a context value, which has a lifetime of its own.
    async fn words<'p, 's>(posts: Vec<&'p Self>, starts: &str, shelf: &'s Shelf) -> Vec<Vec<&'s str>> {
        let word = |post: &&Post| shelf.0.iter().filter(|word| word.starts_with(starts) && word.ends_with(&*post.title)).map(String::as_str).collect();
        posts.iter().map(word).collect()
    }

    /// Borrowed from what a loader found.
    async fn echo<'a>(posts: Vec<&Self>, n: i32, echo: Lookup<'a, Echo>, fallback: Option<&str>) -> Vec<Result<Option<&'a str>, Failure>> {
        let key = |post: &&Post| echo.get((if post.title == "-" { fallback.unwrap_or_default().to_owned() } else { post.title.clone() }, n));
        futures::future::join_all(posts.iter().map(key)).await.into_iter().map(|found| Ok(found?.map(|text| &**text))).collect()
    }

    /// The objects themselves, which are of the type of the block.
    async fn itself<'a>(posts: Vec<&'a Self>, #[graphql(default = false)] reversed: bool) -> Vec<Option<&'a Self>> {
        posts.iter().map(|post| (!reversed).then_some(*post)).collect()
    }
}

struct Bench {
    service: Service,
    context: Context,
    seen: Seen,
    echo: Calls,
}

impl Bench {
    fn new(root: Query) -> Bench {
        let (seen, echo) = (Seen::default(), Echo::default());
        let shelf = Shelf(["an a", "an b", "the a", "an ccc"].map(str::to_owned).into());
        Bench {
            service: schema::<Query>().serve().query(root).build().unwrap(),
            context: Context::new().with(seen.clone()).with(echo.clone()).with(shelf).with(Mark("!")),
            seen,
            echo: echo.0,
        }
    }

    #[track_caller]
    fn run(&self, document: &str, variables: Option<&str>) -> Response {
        match block_on(self.service.execute(document, None, variables, Request::new(&self.context))) {
            Reply::Answered(response) => response,
            Reply::Refused(refusal) => panic!("{refusal:?}"),
        }
    }

    /// Checks `{ posts { <fields> } }`, given what each post has.
    #[track_caller]
    fn check<const N: usize>(&self, fields: &str, variables: Option<&str>, each: [&str; N]) {
        let declared = if variables.is_some() { "query ($by: Int!, $text: String!, $maybe: String, $numbers: [Int!]!) " } else { "" };
        let response = self.run(&format!("{declared}{{ posts {{ {fields} }} }}"), variables);
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let posts = each.map(|post| format!("{{{post}}}")).join(",");
        assert_eq!(String::from_utf8(response.data).unwrap(), format!(r#"{{"posts":[{posts}]}}"#));
    }
}

#[test]
fn what_the_schema_says_of_them() {
    check_schema::<Query>(
        r#"
type Query {
  posts: [Post!]!
}

type Post {
  title: String!
  """Each way at once, with a context value among them."""
  all(by: Int!, text: String!, maybe: String, numbers: [Int!]!): String!
  values(order: Order!, filter: Filter!, maybe: Filter, id: ID!, words: [String]!): Boolean!
  slices(orders: [Order!]!, texts: [String!]!, holes: [Int]!): Boolean!
  """Defaults, a name of its own and a description."""
  given(
    """How many times."""
    by: Int! = 2
    word: String! = "x"
    numbers: [Int!]! = [1, 2]
    order: Order! = LAST
  ): Int!
  """One that fails as a whole, or for some of its objects."""
  checked(most: Int!): Int
  """Borrowed from the objects."""
  cut(at: Int!): String!
  """Borrowed from a context value, which has a lifetime of its own."""
  words(starts: String!): [String!]!
  """Borrowed from what a loader found."""
  echo(n: Int!, fallback: String): String
  """The objects themselves, which are of the type of the block."""
  itself(reversed: Boolean! = false): Post
}

enum Order {
  FIRST
  LAST
}

input Filter {
  least: Int! = 1
  words: [String!]
}
"#,
    );
}

/// Each argument as it is taken, from the document and from variables. The batch is called once, with
/// the objects in their order.
#[test]
fn each_way_an_argument_is_taken() {
    let bench = Bench::new(posts(["a", "bb"]));
    bench.check(r#"all(by: 2, text: "t", maybe: "m", numbers: [1, 2, 3])"#, None, [r#""all":"a2tm3""#, r#""all":"bb2tm3""#]);
    assert_eq!(bench.seen.take(), [r#"a bb with (2, "t", Some("m"), [1, 2, 3])"#]);
    let all = "all(by: $by, text: $text, maybe: $maybe, numbers: $numbers)";
    bench.check(all, Some(r#"{"by": -1, "text": "", "numbers": []}"#), [r#""all":"a-1-0""#, r#""all":"bb-1-0""#]);
    bench.check(all, Some(r#"{"by": 3, "text": "é", "maybe": null, "numbers": [7]}"#), [r#""all":"a3é-1""#, r#""all":"bb3é-1""#]);
    assert_eq!(bench.seen.take(), [r#"a bb with (-1, "", None, [])"#, r#"a bb with (3, "é", None, [7])"#]);

    bench.check(r#"values(order: FIRST, filter: {}, id: 5, words: ["w", null])"#, None, [r#""values":true"#; 2]);
    bench.check(r#"values(order: LAST, filter: { least: 2, words: ["f"] }, maybe: {}, id: "i", words: [])"#, None, [r#""values":false"#; 2]);
    assert_eq!(
        bench.seen.take(),
        [
            r#"a bb with (First, Filter { least: 1, words: None }, None, "5", [Some("w"), None])"#,
            r#"a bb with (Last, Filter { least: 2, words: Some(["f"]) }, Some(Filter { least: 1, words: None }), "i", [])"#,
        ]
    );

    bench.check(r#"slices(orders: [LAST, FIRST], texts: ["t"], holes: [1, null])"#, None, [r#""slices":false"#; 2]);
    assert_eq!(bench.seen.take(), [r#"a bb with ([Last, First], ["t"], [Some(1), None])"#]);
}

/// A field that is asked for twice, with other arguments, is two calls with each its own.
#[test]
fn one_batch_with_other_arguments() {
    let bench = Bench::new(posts(["a", "bb"]));
    bench.check("given more: given(by: 3, word: \"y\", numbers: [], order: FIRST) none: given(by: 0)", None, [r#""given":2,"more":3,"none":0"#, r#""given":4,"more":6,"none":0"#]);
    assert_eq!(bench.seen.take(), [r#"a bb with (2, "x", [1, 2], Last)"#, r#"a bb with (3, "y", [], First)"#, r#"a bb with (0, "x", [1, 2], Last)"#]);
    // The cost is for each object, and each time.
    assert_eq!(bench.run("{ posts { given more: given(by: 3) } }", None).spent, 8);
}

/// An argument that its type refuses fails the field of every object, and the batch is not called.
#[test]
fn an_argument_that_is_refused() {
    let bench = Bench::new(posts(["a", "bb"]));
    let response = bench.run("{ posts { given(by: -1) } }", None);
    assert_eq!(response.data, b"null");
    assert_eq!(response.errors[0].message, "argument `by`: it is not an integer of 32 bits that is not negative");
    assert!(bench.seen.take().is_empty());
}

/// The whole batch fails, or one object of it, with an error of the application's, which is kept: once
/// for the batch, however many objects it fails.
#[test]
fn a_batch_that_fails() {
    let bench = Bench::new(posts(["a", "bb", "ccc"]));
    bench.check("checked(most: 5)", None, [r#""checked":1"#, r#""checked":2"#, r#""checked":3"#]);

    let response = bench.run("{ posts { checked(most: 1) } }", None);
    assert_eq!(response.data, br#"{"posts":[{"checked":1},{"checked":null},{"checked":null}]}"#);
    let kept: Vec<_> = response.errors.iter().map(|error| (error.path_json(), error.source::<Refused>().unwrap().0)).collect();
    assert_eq!(kept, [(r#"["posts",1,"checked"]"#.to_owned(), 2), (r#"["posts",2,"checked"]"#.to_owned(), 3)]);

    let response = bench.run("{ posts { checked(most: -1) } }", None);
    assert_eq!(response.data, br#"{"posts":[{"checked":null},{"checked":null},{"checked":null}]}"#);
    let sources: Vec<_> = response.errors.iter().map(|error| error.source.as_ref().unwrap()).collect();
    assert_eq!((sources.len(), sources[0].downcast_ref()), (3, Some(&Refused(-1))));
    assert!(sources.iter().all(|source| Arc::ptr_eq(source, sources[0])));
}

#[test]
fn a_result_that_is_borrowed() {
    let bench = Bench::new(posts(["a", "b", "ccc"]));
    bench.check("cut(at: 2)", None, [r#""cut":"a""#, r#""cut":"b""#, r#""cut":"cc""#]);
    bench.check("words(starts: \"an\")", None, [r#""words":["an a"]"#, r#""words":["an b"]"#, r#""words":["an ccc"]"#]);
    bench.check("words(starts: \"the\")", None, [r#""words":["the a"]"#, r#""words":[]"#, r#""words":[]"#]);
    bench.check(
        "itself { title } not: itself(reversed: true) { title }",
        None,
        ["a", "b", "ccc"].map(|title| format!(r#""itself":{{"title":"{title}"}},"not":null"#)).each_ref().map(String::as_str),
    );
}

/// A loader beside the arguments: the keys of all the objects go out together, also those of the same
/// field with other arguments.
#[test]
fn a_loader_beside_arguments() {
    let bench = Bench::new(posts(["a", "-", "a"]));
    bench.check(r#"echo(n: 1) other: echo(n: 2, fallback: "f")"#, None, [r#""echo":"a1","other":"a2""#, r#""echo":null,"other":"f2""#, r#""echo":"a1","other":"a2""#]);
    assert_eq!(bench.echo.get(), [[1, 1, 2, 2]]);
}
