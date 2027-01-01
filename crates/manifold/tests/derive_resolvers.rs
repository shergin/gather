//! `#[resolvers]`: which functions of a block become fields, what they are in the schema,
//! and what reaches them from a request.

mod derive_kit;

use derive_kit::*;
use manifold::{Args, FieldCx, Id, InputType, Leaf, Loaded, Loader, Lookup, Object, Reply, Request, STRING, SchemaBuilder, Type, Value, resolvers};

#[derive(Object, Clone, Debug, PartialEq)]
struct Post {
    title: String,
}

/// What `Post` adds to a schema.
const POST: &str = "type Post {\n  title: String!\n}";

/// The struct that queries start at in these tests: each writes its own block for it.
macro_rules! query {
    () => {
        #[derive(Object)]
        #[graphql(name = "Query")]
        #[allow(dead_code)]
        struct Query {
            #[graphql(skip)]
            name: String,
            #[graphql(skip)]
            posts: Vec<Post>,
        }

        impl Query {
            #[allow(dead_code)]
            fn sample() -> Query {
                Query { name: "ada".to_owned(), posts: vec![Post { title: "a".to_owned() }, Post { title: "b".to_owned() }] }
            }
        }
    };
}

// ---- Options ----------------------------------------------------------------------------

#[test]
fn options_of_a_method() {
    query!();

    #[resolvers]
    impl Query {
        /// Said in documentation,
        /// in "two" lines.
        fn plain_name(&self) -> &str {
            &self.name
        }

        #[graphql(name = "renamed", deprecated = "it is \"old\"")]
        fn first(&self) -> i32 {
            1
        }

        #[graphql(skip)]
        fn skipped(&self) {}

        #[graphql(skip)]
        fn skipped_with_a_value(&self, _any: (i32, fn(i32) -> i32)) -> std::time::Duration {
            Default::default()
        }

        /// It is `async`, and has a cost.
        #[graphql(cost = 1_000)]
        async fn costly(&self) -> i32 {
            3
        }

        fn r#type(&self, r#in: i32) -> i32 {
            r#in
        }
    }

    check_schema::<Query>(
        r#"
type Query {
  """
  Said in documentation,
  in "two" lines.
  """
  plainName: String!
  renamed: Int! @deprecated(reason: "it is \"old\"")
  """It is `async`, and has a cost."""
  costly: Int!
  type(in: Int!): Int!
}"#,
    );
    let query = Query::sample();
    query.skipped();
    assert!(query.skipped_with_a_value((1, |n| n)).is_zero());
    check(query, "{ plainName renamed costly type(in: 4) }", r#"{"plainName":"ada","renamed":1,"costly":3,"type":4}"#);
}

/// A `description` stands in place of the documentation, of a method and of a parameter that
/// is an argument.
#[test]
fn descriptions_that_are_not_the_documentation() {
    query!();

    #[resolvers]
    impl Query {
        /// For who reads the code.
        #[graphql(description = "Said.")]
        fn pure(
            &self,
            /// For who reads the code.
            #[graphql(description = "Said of n.", default = 1)]
            n: i32,
            #[graphql(name = "other", description = "Alone.")] m: Option<i32>,
            /// For who reads the code.
            #[graphql(description = "")]
            silent: Option<&str>,
            /// For both.
            documented: Option<i32>,
        ) -> i32 {
            n + m.unwrap_or(0) + silent.map_or(0, |text| text.len() as i32) + documented.unwrap_or(0)
        }

        /// For who reads the code.
        #[graphql(cost = 1, description = "")]
        async fn silent(&self) -> i32 {
            2
        }

        #[graphql(description = "Of a batch.")]
        async fn batch(all: Vec<&Self>) -> Vec<i32> {
            vec![3; all.len()]
        }

        #[graphql(description = "Of a load.")]
        fn load(&self, posts: Lookup<PostByTitle>) -> manifold::Load<PostByTitle> {
            posts.load(self.name.clone())
        }
    }
    struct PostByTitle;
    impl Loader for PostByTitle {
        type Key = String;
        type Value = Post;
        async fn load(&self, titles: &[String]) -> Vec<Loaded<Post>> {
            titles.iter().map(|title| Loaded::Found(Post { title: title.clone() })).collect()
        }
    }
    check_schema::<Query>(&format!(
        r#"
type Query {{
  """Said."""
  pure(
    """Said of n."""
    n: Int! = 1
    """Alone."""
    other: Int
    silent: String
    """For both."""
    documented: Int
  ): Int!
  silent: Int!
  """Of a batch."""
  batch: Int!
  """Of a load."""
  load: Post
}}

{POST}"#
    ));
    check(Query::sample(), r#"{ pure(other: 10, silent: "abc", documented: 100) silent batch }"#, r#"{"pure":114,"silent":2,"batch":3}"#);
}

#[test]
fn a_cost_is_taken_from_the_budget() {
    query!();

    #[resolvers]
    impl Query {
        #[graphql(cost = 7)]
        async fn costly(&self) -> i32 {
            1
        }

        #[graphql(cost = 5)]
        async fn costly_with(&self, n: i32) -> i32 {
            n
        }

        async fn plain(&self) -> i32 {
            1
        }
    }

    let spent = |document: &str| {
        let service = schema::<Query>().serve().query(Query::sample()).build().unwrap();
        match futures::executor::block_on(service.execute(document, None, None, Request::default())) {
            Reply::Answered(response) => response.spent,
            Reply::Refused(refusal) => panic!("{refusal:?}"),
        }
    };
    let plain = spent("{ plain }");
    assert_eq!(spent("{ costly }") - plain, 7);
    assert_eq!(spent("{ costlyWith(n: 1) }") - plain, 5);
}

/// Only a resolver that is an effect has a cost: on a pure one it is a mistake.
#[test]
fn a_cost_on_a_pure_method() {
    query!();

    #[resolvers]
    impl Query {
        #[graphql(cost = 3)]
        fn pure(&self) -> i32 {
            1
        }
    }
    assert_eq!(mistake::<Query>(), "field `Query.pure` is not resolved by an effect, and only an effect has a cost");
}

/// A field of the struct and a method of the same name are one field too many.
#[test]
fn a_method_named_as_a_field() {
    #[derive(Object)]
    struct Query {
        name: String,
    }

    #[resolvers]
    impl Query {
        fn name(&self) -> &str {
            &self.name
        }
    }
    assert_eq!(mistake::<Query>(), "field `Query.name` is defined twice");
}

#[test]
fn deprecated_methods() {
    query!();

    #[resolvers]
    #[allow(dead_code)]
    impl Query {
        #[graphql(deprecated)]
        fn bare(&self) -> i32 {
            1
        }

        // Rust's own attribute is for Rust: it says nothing in the schema.
        #[deprecated]
        fn rust(&self, n: i32) -> i32 {
            n
        }
    }
    check_schema::<Query>("type Query {\n  bare: Int! @deprecated(reason: \"No longer supported\")\n  rust(n: Int!): Int!\n}");
    check(Query::sample(), "{ bare rust(n: 2) }", r#"{"bare":1,"rust":2}"#);
}

// ---- The block and its type -------------------------------------------------------------

mod types {
    #[manifold::resolvers]
    impl super::With {
        fn second(&self) -> i32 {
            self.first + 1
        }
    }

    #[derive(manifold::Object)]
    pub struct Without {
        pub first: i32,
    }

    impl Without {
        /// A block that is not marked adds nothing.
        pub fn second(&self) -> i32 {
            self.first
        }
    }
}

#[derive(Object)]
#[graphql(name = "Query")]
struct With {
    first: i32,
    without: types::Without,
}

/// A type has the fields of its block after its own, wherever the block is written, and one
/// without a block has its own and no more.
#[test]
fn a_type_with_a_block_and_types_without_one() {
    check_schema::<With>("type Query {\n  first: Int!\n  without: Without!\n  second: Int!\n}\n\ntype Without {\n  first: Int!\n}");
    let without = types::Without { first: 3 };
    assert_eq!(without.second(), 3);
    check(With { first: 1, without }, "{ first second without { first } }", r#"{"first":1,"second":2,"without":{"first":3}}"#);
}

/// A block that has no field in it is a block all the same.
#[test]
fn a_block_without_fields() {
    #[derive(Object)]
    struct Query {
        x: i32,
    }

    #[resolvers]
    impl Query {}

    check_schema::<Query>("type Query {\n  x: Int!\n}");
    check(Query { x: 1 }, "{ x }", r#"{"x":1}"#);
}

/// An object type that is written by hand puts the fields of its block where it wants them.
#[test]
fn a_block_of_a_type_written_by_hand() {
    use manifold::{INT, ObjectType, OutputType, Resolvers, object_type};

    struct Query(i32);

    impl ObjectType for Query {
        const NAME: &'static str = "Query";

        fn fields(schema: &mut SchemaBuilder, this: Type<manifold::Object<Query>>) {
            schema.field(this, "first", INT.non_null(), |query: &Query| query.0);
            Query::resolvers(schema, this);
            schema.field(this, "last", INT.non_null(), |query: &Query| query.0 + 2);
        }
    }

    impl OutputType for Query {
        type Kind = manifold::Object<Query>;

        fn ty(schema: &mut SchemaBuilder) -> Type<manifold::Object<Query>> {
            object_type::<Query>(schema)
        }
    }

    #[resolvers]
    impl Query {
        fn middle(&self, #[graphql(default = 1)] by: i32) -> i32 {
            self.0 + by
        }
    }

    check_schema::<Query>("type Query {\n  first: Int!\n  middle(by: Int! = 1): Int!\n  last: Int!\n}");
    check(Query(1), "{ first middle last }", r#"{"first":1,"middle":2,"last":3}"#);
}

// ---- What is a field --------------------------------------------------------------------

/// What does not take `&self` is left as it is, and so is what is no function.
#[test]
fn what_is_left_alone() {
    query!();

    struct Wrong;

    #[resolvers]
    #[allow(dead_code)]
    impl Query {
        const ONE: i32 = 1;
        pub const TWO: i32 = { 2 };
        const LIST: [i32; 3] = [1, 2, 3];
        const BLOCK: i32 = { 1 } + 2;
        const FUNCTION: fn(i32) -> i32 = |n| n;
        const BOTH: (fn() -> i32, i32) = (|| 1, { 2 });

        fn new(name: String) -> Query {
            Query { name, posts: Vec::new() }
        }

        fn total(a: i32, b: i32) -> i32 {
            a + b
        }

        fn nothing() {}

        fn over<const N: usize, T: Copy>(items: [T; N]) -> usize {
            items.len()
        }

        fn mapped<F: Fn(i32) -> i32, G>(f: F, _: G) -> i32
        where
            G: Fn(i32) -> i32,
        {
            f(1)
        }

        fn rename(&mut self, name: String) {
            self.name = name;
        }

        fn into_name(self) -> String {
            self.name
        }

        #[allow(clippy::boxed_local)]
        fn boxed(self: Box<Self>) -> Wrong {
            Wrong
        }

        fn field(&self) -> i32 {
            let _ = (Self::FUNCTION, Self::BOTH);
            Self::ONE + Self::TWO + Self::LIST[2] + Self::BLOCK + Self::total(1, 1) + Self::over([1, 2]) as i32 + Self::mapped(|n| n + 1, |n| n)
        }
    }

    check_schema::<Query>("type Query {\n  field: Int!\n}");
    Query::nothing();
    let mut query = Query::new("a".to_owned());
    query.rename("b".to_owned());
    assert_eq!(query.into_name(), "b");
    let _: Wrong = Box::new(Query::sample()).boxed();
    check(Query::sample(), "{ field }", r#"{"field":15}"#);
}

#[test]
fn how_a_method_may_be_written() {
    query!();

    #[resolvers]
    #[allow(clippy::needless_lifetimes)]
    impl Query {
        pub fn public(&self) -> i32 {
            1
        }

        pub(crate) const fn constant(&self) -> i32 {
            2
        }

        #[inline]
        #[must_use]
        fn inlined(&self) -> i32 {
            3
        }

        #[allow(non_snake_case)]
        fn camelAlready(&self) -> i32 {
            4
        }

        pub(crate) async fn future(&self) -> i32 {
            5
        }

        fn lent<'a>(&'a self) -> &'a str {
            &self.name
        }

        async fn lent_later<'a>(&'a self) -> &'a str {
            &self.name
        }

        fn anonymous(&'_ self, n: i32) -> i32 {
            n
        }

        fn bounded(&self) -> i32
        where
            Self: Sized,
        {
            6
        }

        fn bounded_too(&self, n: i32) -> Option<i32>
        where
            i32: Copy,
        {
            Some(n)
        }

        fn trailing(&self, n: i32) -> i32 {
            n
        }

        #[rustfmt::skip]
        fn commas(&self, n: i32, m: i32,) -> i32 { n - m }

        fn with_attributes(&self, #[allow(unused_variables)] n: i32) -> i32 {
            7
        }
    }

    check(
        Query::sample(),
        "{ public constant inlined camelAlready future lent lentLater anonymous(n: 1) bounded boundedToo(n: 2) trailing(n: 3) commas(n: 5, m: 1) withAttributes(n: 0) }",
        r#"{"public":1,"constant":2,"inlined":3,"camelAlready":4,"future":5,"lent":"ada","lentLater":"ada","anonymous":1,"bounded":6,"boundedToo":2,"trailing":3,"commas":4,"withAttributes":7}"#,
    );
}

/// Of two methods under opposite conditions one is there, with its field.
#[test]
fn methods_under_a_condition() {
    query!();

    #[resolvers]
    impl Query {
        #[cfg(test)]
        fn which(&self) -> i32 {
            1
        }

        #[cfg(not(test))]
        #[graphql(skip)]
        fn which(&self) -> i32 {
            2
        }

        #[cfg(not(test))]
        fn either(&self) -> NoSuchType {
            NoSuchType
        }

        #[inline]
        #[cfg(test)]
        #[cfg(not(any()))]
        fn either(&self, n: i32) -> i32 {
            n
        }

        #[cfg(any())]
        fn gone(&self, no: NoSuchType) -> i32 {
            1
        }
    }
    check_schema::<Query>("type Query {\n  which: Int!\n  either(n: Int!): Int!\n}");
    check(Query::sample(), "{ which either(n: 2) }", r#"{"which":1,"either":2}"#);
}

// ---- What a method returns --------------------------------------------------------------

#[test]
fn leaves() {
    query!();

    #[resolvers]
    impl Query {
        fn owned(&self) -> String {
            self.name.clone()
        }
        fn text(&self) -> &str {
            &self.name
        }
        fn string(&self) -> &String {
            &self.name
        }
        fn maybe(&self) -> Option<&str> {
            None
        }
        fn maybe_string(&self) -> Option<&String> {
            Some(&self.name)
        }
        fn fixed(&self) -> &'static str {
            "fixed"
        }
        fn float(&self) -> f64 {
            0.5
        }
        fn id(&self) -> Id {
            Id::from("1")
        }
        fn list(&self) -> Vec<&str> {
            vec![&self.name, "b"]
        }
        fn slice(&self) -> &[String] {
            &[]
        }
        fn right(&self) -> Result<&str, String> {
            Ok(&self.name)
        }
        fn wrong(&self) -> Result<Option<i32>, String> {
            Err("it is wrong".to_owned())
        }
        fn maybe_list(&self) -> Option<Vec<Option<bool>>> {
            Some(vec![Some(true), None])
        }
        fn nested(&self) -> Result<Vec<Vec<i32>>, String> {
            Ok(vec![vec![1], vec![]])
        }
        async fn later(&self) -> Result<&str, String> {
            Ok(&self.name)
        }
    }

    check_schema::<Query>(
        "
type Query {
  owned: String!
  text: String!
  string: String!
  maybe: String
  maybeString: String
  fixed: String!
  float: Float!
  id: ID!
  list: [String!]!
  slice: [String!]!
  right: String!
  wrong: Int
  maybeList: [Boolean]
  nested: [[Int!]!]!
  later: String!
}",
    );
    assert_eq!(
        ask(Query::sample(), "{ owned text string maybe maybeString fixed float id list slice right wrong maybeList nested later }"),
        r#"{"errors":[{"message":"it is wrong","locations":[{"line":1,"column":71}],"path":["wrong"]}],"data":{"owned":"ada","text":"ada","string":"ada","maybe":null,"maybeString":"ada","fixed":"fixed","float":0.5,"id":"1","list":["ada","b"],"slice":[],"right":"ada","wrong":null,"maybeList":[true,null],"nested":[[1],[]],"later":"ada"}}"#
    );
}

#[test]
fn objects() {
    query!();

    #[resolvers]
    impl Query {
        fn one(&self) -> &Post {
            &self.posts[0]
        }
        fn made(&self) -> Post {
            Post { title: "made".to_owned() }
        }
        fn first(&self) -> Option<&Post> {
            self.posts.first()
        }
        fn none(&self) -> Option<Post> {
            None
        }
        fn slice(&self) -> &[Post] {
            &self.posts
        }
        fn whole(&self) -> &Vec<Post> {
            &self.posts
        }
        fn picked(&self) -> Vec<&Post> {
            self.posts.iter().rev().collect()
        }
        fn all_made(&self) -> Vec<Post> {
            self.posts.clone()
        }
        fn holes(&self) -> Vec<Option<&Post>> {
            vec![self.posts.first(), None]
        }
        fn maybe(&self) -> Option<Vec<&Post>> {
            None
        }
        fn nested(&self) -> Vec<&[Post]> {
            vec![&self.posts, &[]]
        }
        fn tried(&self) -> Result<&Post, String> {
            Ok(&self.posts[1])
        }
        fn tried_list(&self) -> Result<&[Post], String> {
            Ok(&self.posts[1..])
        }
        fn tried_maybe(&self) -> Result<Option<Vec<Post>>, String> {
            Err("no".to_owned())
        }
        async fn later(&self) -> Option<&Post> {
            self.posts.last()
        }
        async fn later_list(&self) -> Result<Vec<&Post>, String> {
            Ok(self.posts.iter().collect())
        }
    }

    check_schema::<Query>(&format!(
        "
type Query {{
  one: Post!
  made: Post!
  first: Post
  none: Post
  slice: [Post!]!
  whole: [Post!]!
  picked: [Post!]!
  allMade: [Post!]!
  holes: [Post]!
  maybe: [Post!]
  nested: [[Post!]!]!
  tried: Post!
  triedList: [Post!]!
  triedMaybe: [Post!]
  later: Post
  laterList: [Post!]!
}}

{POST}"
    ));
    let fields = "one made first none slice whole picked allMade holes maybe nested tried triedList triedMaybe later laterList";
    let document: String = fields.split(' ').map(|field| format!("{field} {{ title }} ")).collect();
    let (a, b) = (r#"{"title":"a"}"#, r#"{"title":"b"}"#);
    assert_eq!(
        ask(Query::sample(), &format!("{{ {document} }}")),
        format!(
            r#"{{"errors":[{{"message":"no","locations":[{{"line":1,"column":215}}],"path":["triedMaybe"]}}],"data":{{"one":{a},"made":{{"title":"made"}},"first":{a},"none":null,"slice":[{a},{b}],"whole":[{a},{b}],"picked":[{b},{a}],"allMade":[{a},{b}],"holes":[{a},null],"maybe":null,"nested":[[{a},{b}],[]],"tried":{b},"triedList":[{b}],"triedMaybe":null,"later":{b},"laterList":[{a},{b}]}}}}"#
        )
    );
}

/// `Self` is the type of the block wherever a method says it, with arguments or without.
#[test]
fn methods_that_say_self() {
    #[derive(Object)]
    struct Query {
        depth: i32,
        #[graphql(skip)]
        below: Vec<Query>,
    }

    #[resolvers]
    impl Query {
        fn children(&self) -> &[Self] {
            &self.below
        }

        fn child(&self, at: i32) -> Option<&Self> {
            self.below.get(at as usize)
        }

        async fn deeper(&self, by: i32) -> Result<Vec<Self>, String> {
            Ok(vec![Self { depth: self.depth + by, below: vec![] }])
        }
    }

    check_schema::<Query>("type Query {\n  depth: Int!\n  children: [Query!]!\n  child(at: Int!): Query\n  deeper(by: Int!): [Query!]!\n}");
    let root = Query { depth: 0, below: vec![Query { depth: 1, below: vec![] }] };
    check(
        root,
        "{ children { depth } child(at: 0) { depth deeper(by: 5) { depth } } none: child(at: 1) { depth } }",
        r#"{"children":[{"depth":1}],"child":{"depth":1,"deeper":[{"depth":6}]},"none":null}"#,
    );
}

// ---- Arguments --------------------------------------------------------------------------

#[test]
fn arguments_of_each_type() {
    query!();

    #[resolvers]
    impl Query {
        fn leaves(&self, int: i32, float: f64, boolean: bool, string: String, id: Id) -> String {
            format!("{int} {float} {boolean} {string} {id}")
        }

        fn borrowed(&self, text: &str, numbers: &[i32], names: &[String], nested: &[Vec<i32>]) -> String {
            format!("{text} {numbers:?} {names:?} {nested:?}")
        }

        fn maybe(&self, n: Option<i32>, names: Option<Vec<Option<String>>>) -> String {
            format!("{n:?} {names:?}")
        }

        async fn lists(&self, ids: Vec<Id>, holes: Vec<Option<bool>>, slice: &[Option<f64>]) -> String {
            format!("{} {holes:?} {slice:?}", ids.len())
        }
    }

    check_schema::<Query>(
        "
type Query {
  leaves(int: Int!, float: Float!, boolean: Boolean!, string: String!, id: ID!): String!
  borrowed(text: String!, numbers: [Int!]!, names: [String!]!, nested: [[Int!]!]!): String!
  maybe(n: Int, names: [String]): String!
  lists(ids: [ID!]!, holes: [Boolean]!, slice: [Float]!): String!
}",
    );
    check(
        Query::sample(),
        r#"{
            leaves(id: 7, string: "s", boolean: true, float: 2, int: -1)
            borrowed(text: "t", numbers: [1, 2], names: ["a"], nested: [[1], []])
            maybe
            given: maybe(n: 1, names: ["a", null])
            null: maybe(n: null, names: null)
            lists(ids: [1, "b"], holes: [true, null], slice: [null, 0.5])
        }"#,
        r#"{"leaves":"-1 2 true s 7","borrowed":"t [1, 2] [\"a\"] [[1], []]","maybe":"None None","given":"Some(1) Some([Some(\"a\"), None])","null":"None None","lists":"2 [Some(true), None] [None, Some(0.5)]"}"#,
    );
    // The same values as variables.
    let document = "query ($i: Int!, $f: Float!, $b: Boolean!, $s: String!, $d: ID!, $n: [Int!]!, $m: Int) {
        leaves(int: $i, float: $f, boolean: $b, string: $s, id: $d) borrowed(text: $s, numbers: $n, names: [$s], nested: [$n]) maybe(n: $m)
    }";
    assert_eq!(
        ask_with(Query::sample(), document, Some(r#"{"i":-1,"f":2.5,"b":false,"s":"v","d":7,"n":[3]}"#)),
        r#"{"data":{"leaves":"-1 2.5 false v 7","borrowed":"v [3] [\"v\"] [[3]]","maybe":"None None"}}"#
    );
}

#[test]
fn integers_of_other_sizes() {
    query!();

    #[resolvers]
    impl Query {
        fn long(&self, n: i64) -> i64 {
            n * 10_000_000_000
        }

        fn count(&self, n: Option<u32>) -> Option<u32> {
            n
        }
    }
    check_schema::<Query>("type Query {\n  long(n: Int!): Int!\n  count(n: Int): Int\n}");
    assert_eq!(
        ask(Query::sample(), "{ count(n: 7) wrong: count(n: -1) }"),
        r#"{"errors":[{"message":"argument `n`: it is not an integer of 32 bits that is not negative","locations":[{"line":1,"column":15}],"path":["wrong"]}],"data":{"count":7,"wrong":null}}"#
    );
    check(Query::sample(), "{ long(n: 0) }", r#"{"long":0}"#);
}

/// An `f32` is a `Float`: as a result, as an argument, and in a list of either.
#[test]
fn floats_of_the_other_size() {
    query!();

    #[resolvers]
    impl Query {
        fn half(&self, #[graphql(default = 0.5)] of: f32) -> f32 {
            of / 2.0
        }

        async fn later(&self, of: Option<f32>) -> Option<f32> {
            of
        }

        fn list(&self, of: &[f32], more: Vec<Option<f32>>) -> Vec<Option<f32>> {
            of.iter().copied().map(Some).chain(more).collect()
        }

        /// Each as an `f32` is written, and not as the `f64` that is equal to it.
        fn written(&self, #[graphql(default = THIRD)] third: f32) -> Vec<f32> {
            vec![0.1, 1.5, third, WHOLE, f32::MAX, f32::MIN_POSITIVE]
        }

        async fn written_later(&self) -> f32 {
            0.1
        }
    }
    const THIRD: f32 = 0.3;
    // One more than an `f32` counts to in ones, so it is the number before.
    #[allow(clippy::excessive_precision)]
    const WHOLE: f32 = 16777217.0;
    check_schema::<Query>(
        r#"
type Query {
  half(of: Float! = 0.5): Float!
  later(of: Float): Float
  list(of: [Float!]!, more: [Float]!): [Float]!
  """Each as an `f32` is written, and not as the `f64` that is equal to it."""
  written(third: Float! = 0.3): [Float!]!
  writtenLater: Float!
}"#,
    );
    check(
        Query::sample(),
        "{ half quarter: half(of: 0.25) one: half(of: 2) later null: later(of: null) max: later(of: 3.4028234e38) list(of: [1, 1.5], more: [null, -0.125]) written writtenLater }",
        r#"{"half":0.25,"quarter":0.125,"one":1,"later":null,"null":null,"max":340282350000000000000000000000000000000,"list":[1,1.5,null,-0.125],"written":[0.1,1.5,0.3,16777216,340282350000000000000000000000000000000,0.000000000000000000000000000000000000011754944],"writtenLater":0.1}"#,
    );
}

/// What a `Float` of the schema holds and an `f32` does not is an error of the field.
#[test]
fn floats_that_do_not_fit() {
    query!();

    #[resolvers]
    impl Query {
        fn echo(&self, x: Option<f32>) -> Option<f32> {
            x
        }

        fn list(&self, xs: &[f32]) -> Option<i32> {
            Some(xs.len() as i32)
        }

        fn infinite(&self) -> Option<f32> {
            Some(f32::MAX * 2.0)
        }

        async fn none(&self) -> Option<f32> {
            Some(f32::NAN)
        }

        fn holes(&self) -> Vec<Option<f32>> {
            vec![Some(1.0), Some(f32::NEG_INFINITY)]
        }
    }
    // One that is too small for an `f32` is zero, as Rust has it.
    check(Query::sample(), "{ echo(x: 1e-60) }", r#"{"echo":0}"#);
    let error = |message: &str, column: usize, path: &str| format!(r#"{{"message":"{message}","locations":[{{"line":1,"column":{column}}}],"path":[{path}]}}"#);
    let answer = |errors: &[String], data: &str| format!(r#"{{"errors":[{}],"data":{data}}}"#, errors.join(","));
    let wrong = "it is not a number that an `f32` has";
    for number in ["1e39", "-1e39", "3.5e38", "1e308"] {
        assert_eq!(ask(Query::sample(), &format!("{{ echo(x: {number}) }}")), answer(&[error(&format!("argument `x`: {wrong}"), 3, r#""echo""#)], r#"{"echo":null}"#), "{number}");
    }
    assert_eq!(
        ask_with(Query::sample(), "query ($x: Float!) { list(xs: [1, $x]) }", Some(r#"{"x":1e39}"#)),
        answer(&[error(&format!("argument `xs`: in item 2, {wrong}"), 22, r#""list""#)], r#"{"list":null}"#)
    );
    assert_eq!(
        ask(Query::sample(), "{ infinite none holes }"),
        answer(
            &[
                error("Float cannot represent the value inf", 3, r#""infinite""#),
                error("Float cannot represent the value NaN", 12, r#""none""#),
                error("Float cannot represent the value -inf", 17, r#""holes",1"#)
            ],
            r#"{"infinite":null,"none":null,"holes":[1,null]}"#
        )
    );
}

/// A string that may be null, taken as it is without a copy.
#[test]
fn a_string_or_null() {
    query!();

    #[resolvers]
    impl Query {
        fn maybe(&self, text: Option<&str>, #[graphql(default = "d")] other: std::option::Option<&'_ str>) -> String {
            format!("{text:?} {other:?}")
        }

        async fn later(&self, mark: &Mark, text: Option<&str>) -> Option<&str> {
            text.map(|text| if text == mark.0 { "marked" } else { &self.name })
        }
    }
    check_schema::<Query>("type Query {\n  maybe(text: String, other: String = \"d\"): String!\n  later(text: String): String\n}");
    check(
        Query::sample(),
        r#"{ maybe given: maybe(text: "a", other: "b") null: maybe(text: null, other: null) later marked: later(text: "!") other: later(text: "?") }"#,
        r#"{"maybe":"None Some(\"d\")","given":"Some(\"a\") Some(\"b\")","null":"None None","later":null,"marked":"marked","other":"ada"}"#,
    );
}

/// What is written over a parameter describes the argument it is.
#[test]
fn descriptions_of_arguments() {
    query!();

    #[resolvers]
    impl Query {
        fn page(
            &self,
            /// How many,
            /// at "most".
            first: i32,
            /** In a block.*/
            #[graphql(name = "from", default = "start")]
            #[allow(unused_variables)]
            /// And after.
            after: &str,
            /// Not for the schema: it is no argument.
            _mark: &Mark,
            #[doc = "A list."] list: &[i32],
            plain: Option<&str>,
        ) -> i32 {
            first + list.len() as i32 + plain.map_or(0, str::len) as i32
        }
    }
    let schema = schema::<Query>();
    let page = schema.definition().query_type().field("page").unwrap();
    let found: Vec<_> = page.arguments().iter().map(|argument| (argument.name(), argument.description())).collect();
    assert_eq!(found, [("first", Some("How many,\nat \"most\".")), ("from", Some("In a block.\nAnd after.")), ("list", Some("A list.")), ("plain", None)]);
    check(Query::sample(), "{ page(first: 1, list: []) }", r#"{"page":1}"#);
}

/// Arguments of one type are told apart by their names, whatever order a request has.
#[test]
fn arguments_keep_their_order() {
    query!();

    #[resolvers]
    impl Query {
        fn pure(&self, a: i32, b: i32, c: i32) -> i32 {
            100 * a + 10 * b + c
        }

        async fn later(&self, first: &str, second: String, third: &str) -> String {
            format!("{first}-{second}-{third}")
        }
    }
    check(Query::sample(), r#"{ pure(c: 3, a: 1, b: 2) later(third: "z", second: "y", first: "x") }"#, r#"{"pure":123,"later":"x-y-z"}"#);
}

#[test]
fn names_of_arguments() {
    query!();

    #[resolvers]
    impl Query {
        fn sum(&self, first_number: i32, #[graphql(name = "Other_one")] second: i32, mut third: i32, _unused: Option<i32>, r#type: i32) -> i32 {
            third *= 100;
            first_number + 10 * second + third + 1000 * r#type
        }

        fn no_name(&self, #[graphql(name = "point")] _: i32, #[graphql(name = "list")] _: &[i32]) -> i32 {
            1
        }
    }
    check_schema::<Query>("type Query {\n  sum(firstNumber: Int!, Other_one: Int!, third: Int!, _unused: Int, type: Int!): Int!\n  noName(point: Int!, list: [Int!]!): Int!\n}");
    check(Query::sample(), "{ sum(firstNumber: 1, Other_one: 2, third: 3, type: 4) noName(point: 1, list: []) }", r#"{"sum":4321,"noName":1}"#);
}

#[test]
fn defaults() {
    query!();

    #[resolvers]
    impl Query {
        #[allow(clippy::too_many_arguments)]
        fn all(
            &self,
            #[graphql(default = 10)] int: i32,
            #[graphql(default = -3)] negative: i32,
            #[graphql(default = 1_000)] long: i32,
            #[graphql(default = 1.5)] float: f64,
            #[graphql(default = 2)] whole: f64,
            #[graphql(default = true)] yes: bool,
            #[graphql(default = "say \"hi\"")] text: &str,
            #[graphql(default = r"\n")] raw: String,
            #[graphql(default = "id", name = "key")] id: Id,
            #[graphql(default = 5)] maybe: Option<i32>,
        ) -> String {
            format!("{int} {negative} {long} {float} {whole} {yes} {text} {raw} {id} {maybe:?}")
        }

        async fn list(&self, #[graphql(default = vec![1, 2])] items: &[i32]) -> i32 {
            items.iter().sum()
        }
    }

    check_schema::<Query>(
        r#"
type Query {
  all(int: Int! = 10, negative: Int! = -3, long: Int! = 1000, float: Float! = 1.5, whole: Float! = 2, yes: Boolean! = true, text: String! = "say \"hi\"", raw: String! = "\\n", key: ID! = "id", maybe: Int = 5): String!
  list(items: [Int!]! = [1, 2]): Int!
}"#,
    );
    check(
        Query::sample(),
        r#"{ all given: all(int: 1, negative: 2, long: 3, float: 4, whole: 5, yes: false, text: "t", raw: "r", key: 6, maybe: null) list one: list(items: [1]) }"#,
        r#"{"all":"10 -3 1000 1.5 2 true say \"hi\" \\n id Some(5)","given":"1 2 3 4 5 false t r 6 None","list":3,"one":1}"#,
    );
}

/// A default that is no value of the argument's type is found when the schema is built.
#[test]
fn a_default_of_another_type() {
    query!();

    #[resolvers]
    impl Query {
        fn page(&self, #[graphql(default = "ten")] first: i32) -> i32 {
            first
        }
    }
    let mistake = mistake::<Query>();
    assert!(mistake.contains("`Query.page(first:)`") && mistake.contains(r#""ten""#), "{mistake}");
}

/// A type of the user's own as an argument, which takes some strings and no others.
#[derive(Clone)]
struct Even(String);

impl InputType for Even {
    type Kind = Leaf;

    fn ty(_: &mut SchemaBuilder) -> Type<Leaf> {
        STRING.non_null()
    }

    fn read(value: Option<&Value>) -> Result<Even, String> {
        let text = value.and_then(Value::as_str).ok_or("it is no string")?;
        if text.len() % 2 == 0 { Ok(Even(text.to_owned())) } else { Err(format!("`{text}` is of odd length")) }
    }
}

#[test]
fn a_value_that_is_refused_fails_the_field() {
    query!();

    #[resolvers]
    impl Query {
        fn even(&self, #[graphql(name = "word")] text: Even) -> Option<String> {
            Some(text.0)
        }

        async fn evens(&self, words: &[Even]) -> Option<i32> {
            Some(words.len() as i32)
        }
    }
    check_schema::<Query>("type Query {\n  even(word: String!): String\n  evens(words: [String!]!): Int\n}");
    assert_eq!(
        ask(Query::sample(), r#"{ even(word: "ab") odd: even(word: "abc") evens(words: ["ab", "", "x"]) }"#),
        r#"{"errors":[{"message":"argument `word`: `abc` is of odd length","locations":[{"line":1,"column":20}],"path":["odd"]},{"message":"argument `words`: in item 3, `x` is of odd length","locations":[{"line":1,"column":43}],"path":["evens"]}],"data":{"even":"ab","odd":null,"evens":null}}"#
    );
}

// ---- What is passed on ------------------------------------------------------------------

/// Context values and the `FieldCx` go where they are written, before, between and after
/// the arguments of the field, and are no arguments of it.
#[test]
fn context_values_among_arguments() {
    query!();

    #[resolvers]
    impl Query {
        fn alone(&self, mark: &Mark) -> &str {
            let _ = mark;
            &self.name
        }

        fn before(&self, mark: &Mark, n: i32) -> String {
            format!("{}{n}", mark.0)
        }

        fn after(&self, n: i32, mark: &Mark) -> String {
            format!("{n}{}", mark.0)
        }

        fn between(&self, a: i32, Mark(mark): &Mark, b: &str, cx: FieldCx<'_>) -> String {
            format!("{a}{mark}{b}{}", cx.context::<Mark>().0)
        }

        async fn later(&self, _: &Mark, a: i32, mark: &Mark, b: i32) -> String {
            format!("{a}{}{b}", mark.0)
        }

        fn ignored(&self, _: FieldCx<'_>, _: &Mark) -> i32 {
            1
        }
    }

    check_schema::<Query>(
        "
type Query {
  alone: String!
  before(n: Int!): String!
  after(n: Int!): String!
  between(a: Int!, b: String!): String!
  later(a: Int!, b: Int!): String!
  ignored: Int!
}",
    );
    check(
        Query::sample(),
        r#"{ alone before(n: 1) after(n: 2) between(a: 3, b: "b") later(a: 4, b: 5) ignored }"#,
        r#"{"alone":"ada","before":"!1","after":"2!","between":"3!b!","later":"4!5","ignored":1}"#,
    );
}

/// Loads the title of a number.
pub struct Titles;

impl Loader for Titles {
    type Key = i32;
    type Value = String;

    async fn load<'a>(&'a self, keys: &'a [i32]) -> Vec<Loaded<String>> {
        keys.iter().map(|key| if *key > 0 { Loaded::Found(format!("title {key}")) } else { Loaded::Missing }).collect()
    }
}

#[test]
fn a_lookup_among_arguments() {
    query!();

    #[resolvers]
    impl Query {
        async fn title(&self, titles: Lookup<'_, Titles>, id: i32, mark: &Mark) -> Result<Option<String>, manifold::Failure> {
            Ok(titles.get(id).await?.map(|title| format!("{title}{}", mark.0)))
        }

        async fn first<'a>(&'a self, titles: Lookup<'a, Titles>) -> Result<Option<&'a String>, manifold::Failure> {
            titles.get(1).await
        }
    }
    check_schema::<Query>("type Query {\n  title(id: Int!): String\n  first: String\n}");

    let service = schema::<Query>().serve().query(Query::sample()).build().unwrap();
    let context = manifold::Context::new().with(Mark("!")).with(Titles);
    let reply = futures::executor::block_on(service.execute("{ a: title(id: 7) b: title(id: 0) first }", None, None, Request::new(&context)));
    assert_eq!(String::from_utf8(reply.to_json()).unwrap(), r#"{"data":{"a":"title 7!","b":null,"first":"title 1"}}"#);
}

/// Arguments that are one value, `Args<A>`, are the field's: they are in the schema, and
/// reach the method.
#[test]
fn arguments_as_one_value() {
    query!();

    #[resolvers]
    impl Query {
        fn page(&self, Args(page): Args<Page>) -> String {
            format!("{} {:?}", page.first, page.after)
        }

        #[allow(clippy::needless_lifetimes)]
        async fn later<'a>(&'a self, mark: &Mark, args: Args<'_, Page>) -> String {
            format!("{}{}", args.0.first, mark.0)
        }
    }
    check_schema::<Query>("type Query {\n  page(first: Int! = 10, after: Int): String!\n  later(first: Int! = 10, after: Int): String!\n}");
    check(Query::sample(), "{ page some: page(first: 1, after: 2) later(first: 3) }", r#"{"page":"10 None","some":"1 Some(2)","later":"3!"}"#);
}

/// `Args<A>` is known by that name, whatever stands before it and in its brackets, and
/// `Self` is the type of the block there too.
#[test]
fn how_arguments_as_one_value_may_be_written() {
    query!();

    impl manifold::Arguments for Query {
        fn declare(_: &mut SchemaBuilder, list: &mut manifold::ArgumentList) {
            list.argument("name", STRING.non_null());
        }

        fn read(set: &manifold::ArgumentSet) -> Result<Query, String> {
            Ok(Query { name: set.get("name").and_then(Value::as_str).ok_or("no name")?.to_owned(), posts: vec![] })
        }
    }

    #[resolvers]
    impl Query {
        fn by_path(&self, manifold::Args(page): manifold::Args<'_, Page>) -> i32 {
            page.first
        }

        #[rustfmt::skip]
        fn trailing(&self, args: ::manifold::Args<'_, Page,>) -> i32 { args.0.first }

        fn of_self(&self, args: Args<Self>) -> &str {
            let _ = args.0.name;
            &self.name
        }
    }
    check_schema::<Query>("type Query {\n  byPath(first: Int! = 10, after: Int): Int!\n  trailing(first: Int! = 10, after: Int): Int!\n  ofSelf(name: String!): String!\n}");
    check(Query::sample(), r#"{ byPath trailing(first: 1) ofSelf(name: "x") }"#, r#"{"byPath":10,"trailing":1,"ofSelf":"ada"}"#);
}

/// The arguments by name say nothing of what they are, so the field has none.
#[test]
fn the_set_of_arguments() {
    query!();

    #[resolvers]
    impl Query {
        fn count(&self, Args(set): Args<manifold::ArgumentSet>) -> i32 {
            set.get("n").is_some() as i32
        }
    }
    check_schema::<Query>("type Query {\n  count: Int!\n}");
    check(Query::sample(), "{ count }", r#"{"count":0}"#);
}
