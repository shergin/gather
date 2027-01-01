//! `derive(Arguments)`: the arguments of a field as one struct, which a resolver of any form
//! takes as `Args<A>`.

mod derive_kit;

use derive_kit::*;
use futures::executor::block_on;
use manifold::{Args, ArgumentSet, Arguments, Context, Enum, Failure, INT, InputObject, Load, Loaded, Loader, Lookup, Object, Request, STRING, Schema, resolvers};

#[derive(Enum, Clone, Copy, Debug, PartialEq)]
enum Order {
    Newest,
    MostRead,
}

#[derive(InputObject, Clone, Debug)]
#[allow(dead_code)]
struct Range {
    #[graphql(default = 0)]
    from: i32,
    to: Option<i32>,
}

/// Which numbers are wanted: this is said of the struct, and of nothing in the schema.
#[derive(Arguments, Debug)]
#[allow(dead_code)]
struct Slice {
    /// How many of them.
    #[graphql(default = 2)]
    first: i32,
    #[graphql(name = "after")]
    start_after: Option<u32>,
    /** In
    two lines. */
    #[graphql(default = Order::MostRead, name = "by")]
    order: Order,
    #[graphql(skip)]
    hidden: std::time::Duration,
    in_ranges: Option<Vec<Range>>,
    r#type: Option<String>,
}

#[derive(Object)]
struct Query {
    x: i32,
}

#[resolvers]
impl Query {
    fn pure(&self, Args(slice): Args<Slice>) -> String {
        format!("{slice:?}")
    }

    async fn later(&self, mark: &Mark, args: Args<'_, Slice>) -> String {
        format!("{}{}", args.0.first, mark.0)
    }
}

const QUERY: Query = Query { x: 0 };

#[test]
fn options_and_types() {
    let arguments = r#"(
    """How many of them."""
    first: Int! = 2
    after: Int
    """
    In
        two lines.
    """
    by: Order! = MOST_READ
    inRanges: [Range!]
    type: String
  )"#;
    check_schema::<Query>(&format!(
        "type Query {{
  x: Int!
  pure{arguments}: String!
  later{arguments}: String!
}}

enum Order {{
  NEWEST
  MOST_READ
}}

input Range {{
  from: Int! = 0
  to: Int
}}"
    ));
    check(
        QUERY,
        r#"{ x pure all: pure(first: 1, after: 3, by: NEWEST, inRanges: {to: 4}, type: "t") later(first: 5) }"#,
        r#"{"x":0,"pure":"Slice { first: 2, start_after: None, order: MostRead, hidden: 0ns, in_ranges: None, type: None }","all":"Slice { first: 1, start_after: Some(3), order: Newest, hidden: 0ns, in_ranges: Some([Range { from: 0, to: Some(4) }]), type: Some(\"t\") }","later":"5!"}"#,
    );
    assert_eq!(
        ask_with(QUERY, "query ($n: Int!, $o: Order!, $r: [Range!]) { pure(first: $n, by: $o, inRanges: $r) }", Some(r#"{"n":7,"o":"NEWEST","r":[]}"#)),
        r#"{"data":{"pure":"Slice { first: 7, start_after: None, order: Newest, hidden: 0ns, in_ranges: Some([]), type: None }"}}"#
    );
}

/// A `description` stands in place of the documentation of an argument.
#[test]
fn descriptions_that_are_not_the_documentation() {
    #[derive(Arguments)]
    struct Page {
        /// For who reads the code.
        #[graphql(description = "Said.", default = 3)]
        said: i32,
        #[graphql(name = "other", description = "Alone.")]
        alone: Option<i32>,
        /// For who reads the code.
        #[graphql(description = "")]
        silent: Option<i32>,
        /// For both.
        documented: Option<i32>,
    }
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn sum(&self, Args(page): Args<Page>) -> i32 {
            page.said + page.alone.unwrap_or(0) + page.silent.unwrap_or(0) + page.documented.unwrap_or(0)
        }
    }
    check_schema::<Query>(
        r#"
type Query {
  sum(
    """Said."""
    said: Int! = 3
    """Alone."""
    other: Int
    silent: Int
    """For both."""
    documented: Int
  ): Int!
}"#,
    );
    check(Query, "{ sum(other: 10, silent: 100, documented: 1000) }", r#"{"sum":1113}"#);
}

#[test]
fn what_is_refused() {
    let of = |document| refused(QUERY, document, None);
    assert_eq!(of("{ pure(first: null) }"), "Validation: 1:15: `null` is not a value of `Int!`: `Int!` cannot be null");
    assert_eq!(of(r#"{ pure(first: "1") }"#), r#"Validation: 1:15: `"1"` is not a value of `Int!`: a string is not a value of `Int`"#);
    assert_eq!(of("{ pure(by: OLDEST) }"), "Validation: 1:12: `OLDEST` is not a value of `Order!`: `Order` has no value `OLDEST`");
    assert_eq!(of("{ pure(hidden: 1) }"), "Validation: 1:8: field `Query.pure` has no argument `hidden`");
    // What the schema takes and the Rust type does not fails the field.
    assert_eq!(
        ask(QUERY, "{ pure(after: -1) }"),
        r#"{"errors":[{"message":"argument `after`: it is not an integer of 32 bits that is not negative","locations":[{"line":1,"column":3}],"path":["pure"]}],"data":null}"#
    );
}

#[test]
fn a_struct_without_arguments() {
    #[derive(Arguments)]
    struct Nothing {}

    #[derive(Arguments)]
    struct Hidden {
        #[graphql(skip)]
        x: i32,
    }

    #[derive(Object)]
    struct Query {
        x: i32,
    }
    #[resolvers]
    impl Query {
        fn a(&self, Args(Nothing {}): Args<Nothing>) -> i32 {
            1
        }

        fn b(&self, Args(hidden): Args<Hidden>) -> i32 {
            hidden.x
        }
    }
    check_schema::<Query>("type Query {\n  x: Int!\n  a: Int!\n  b: Int!\n}");
    check(Query { x: 3 }, "{ x a b }", r#"{"x":3,"a":1,"b":0}"#);
}

// ---- Resolvers of every form ------------------------------------------------------------

#[derive(Object)]
#[graphql(name = "Query")]
struct Root {
    posts: Vec<Post>,
}

#[derive(Object)]
struct Post {
    id: i32,
}

#[derive(Arguments)]
struct Times {
    #[graphql(default = 10)]
    by: i32,
}

/// Answers a key with the post of ten times the key.
struct Tens;

impl Loader for Tens {
    type Key = i32;
    type Value = Post;

    async fn load(&self, keys: &[i32]) -> Vec<Loaded<Post>> {
        keys.iter().map(|key| Loaded::Found(Post { id: key * 10 })).collect()
    }
}

fn pure(post: &Post, Args(times): Args<Times>) -> i32 {
    post.id * times.by
}

async fn later(post: &Post, tens: Lookup<'_, Tens>, Args(times): Args<'_, Times>) -> Result<Option<i32>, Failure> {
    tens.get(post.id * times.by).await.map(|found| found.map(|post| post.id))
}

async fn batch(posts: Vec<&Post>, Args(times): Args<'_, Times>) -> Vec<i32> {
    posts.iter().map(|post| post.id * times.by + posts.len() as i32).collect()
}

fn load(post: &Post, tens: Lookup<Tens>, Args(times): Args<Times>) -> Load<Tens> {
    tens.load(post.id + times.by)
}

#[test]
fn resolvers_given_to_a_builder() {
    let mut b = Schema::builder();
    b.register::<Root>();
    let post = b.register::<Post>();
    b.field(post, "pure", INT.non_null(), pure).args::<Times>();
    b.field(post, "later", INT, later).args::<Times>();
    b.field(post, "batch", INT.non_null(), batch).args::<Times>();
    b.field(post, "load", post, load).args::<Times>();
    let schema = b.build().unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        schema.definition().to_string().trim(),
        "type Query {
  posts: [Post!]!
}

type Post {
  id: Int!
  pure(by: Int! = 10): Int!
  later(by: Int! = 10): Int
  batch(by: Int! = 10): Int!
  load(by: Int! = 10): Post
}"
    );
    let service = schema.serve().query(Root { posts: vec![Post { id: 1 }, Post { id: 2 }] }).build().unwrap();
    let context = Context::new().with(Tens);
    let reply = block_on(service.execute("{ posts { pure later batch load { id } two: batch(by: 2) six: load(by: 6) { id } } }", None, None, Request::new(&context)));
    assert_eq!(
        String::from_utf8(reply.to_json()).unwrap(),
        r#"{"data":{"posts":[{"pure":10,"later":100,"batch":12,"load":{"id":110},"two":4,"six":{"id":70}},{"pure":20,"later":200,"batch":22,"load":{"id":120},"two":6,"six":{"id":80}}]}}"#
    );
}

#[test]
#[should_panic = "field `pure` was told already what its arguments are read as"]
fn a_field_told_its_arguments_twice() {
    let mut b = Schema::builder();
    let post = b.register::<Post>();
    b.field(post, "pure", INT.non_null(), pure).args::<Times>().args::<Times>();
}

/// What is wrong with the schema and its code for a field `f` that `tell` adds.
fn wrong(tell: impl FnOnce(&mut manifold::SchemaBuilder, manifold::Type<manifold::Object<Query>>)) -> String {
    let mut b = Schema::builder();
    let query = b.register::<Query>();
    tell(&mut b, query);
    b.build().expect_err("the schema is wrong").to_string()
}

/// A resolver that takes its arguments as another type than its field has them.
#[test]
fn arguments_of_another_type() {
    fn f(_: &Query, _: Args<Times>) -> i32 {
        1
    }
    let by_name = "the kernel of field `Query.f` reads its arguments as `derive_arguments::Times`, and the field's arguments are read as `manifold_plan::arguments::ArgumentSet`";
    assert_eq!(
        wrong(|b, query| _ = b.field(query, "f", INT.non_null(), f).args::<Page>()),
        "the kernel of field `Query.f` reads its arguments as `derive_arguments::Times`, and the field's arguments are read as `derive_arguments::derive_kit::Page`"
    );
    assert_eq!(wrong(|b, query| _ = b.field(query, "f", INT.non_null(), f)), by_name);
    assert_eq!(wrong(|b, query| _ = b.field(query, "f", INT.non_null(), f).argument("by", INT)), by_name);
}

/// A field may have arguments by name beside those of the struct, which the struct does not
/// read, and not one name twice.
#[test]
fn arguments_beside_the_structs() {
    fn f(_: &Query, Args(times): Args<Times>) -> i32 {
        times.by
    }
    let mut b = Schema::builder();
    let query = b.register::<Query>();
    b.field(query, "f", INT.non_null(), f).args::<Times>().argument("note", STRING);
    let schema = b.build().unwrap();
    assert!(schema.definition().to_string().contains("f(by: Int! = 10, note: String): Int!"));

    assert_eq!(wrong(|b, query| _ = b.field(query, "f", INT.non_null(), f).args::<Times>().argument("by", INT)), "argument `Query.f(by:)` is defined twice");

    #[derive(Arguments)]
    #[allow(dead_code)]
    struct Twice {
        min_length: i32,
        #[graphql(name = "minLength")]
        length: i32,
    }
    fn g(_: &Query, _: Args<Twice>) -> i32 {
        1
    }
    assert_eq!(wrong(|b, query| _ = b.field(query, "g", INT.non_null(), g).args::<Twice>()), "argument `Query.g(minLength:)` is defined twice");
}

/// A set of arguments that is read by hand, without a field.
#[test]
fn arguments_read_by_hand() {
    assert_eq!(<Times as Arguments>::read(&ArgumentSet::default()).map(|times| times.by), Err("argument `by`: it is not an integer of 32 bits".to_owned()));
}

// ---- What Rust lets one write -----------------------------------------------------------

/// Visibilities, attributes, conditions, and fields named as what the macro writes is.
#[test]
fn how_arguments_may_be_written() {
    #[derive(Clone, Debug, Default, manifold::Arguments, PartialEq)]
    #[repr(C)]
    #[must_use]
    pub(crate) struct Written
    where
        i32: Copy,
    {
        pub open: Option<i32>,
        #[cfg(not(test))]
        gone: NoSuchType,
        #[cfg(test)]
        #[cfg_attr(test, graphql(name = "conditional"))]
        pub(crate) here: Option<i32>,
        schema: Option<i32>,
        list: Option<i32>,
        #[graphql(default = 1 << 4, name = "sixteen")]
        set: i32,
        #[graphql(default = Self::OWN)]
        ty: i32,
        // No comma after the last.
        #[rustfmt::skip]
        wrong: Option<i32>,
    }
    impl Written {
        const OWN: i32 = 9;
    }

    #[derive(Object)]
    struct Query {
        x: i32,
    }
    #[resolvers]
    impl Query {
        fn f(&self, Args(written): Args<Written>) -> bool {
            self.x == 0 && *written == Written { open: Some(1), here: Some(2), schema: Some(3), list: Some(4), set: 16, ty: 9, wrong: Some(5) }
        }
    }
    check_schema::<Query>("type Query {\n  x: Int!\n  f(open: Int, conditional: Int, schema: Int, list: Int, sixteen: Int! = 16, ty: Int! = 9, wrong: Int): Boolean!\n}");
    check(Query { x: 0 }, "{ f(open: 1, conditional: 2, schema: 3, list: 4, wrong: 5) }", r#"{"f":true}"#);
}
