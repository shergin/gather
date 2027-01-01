//! Object types with parameters, `struct Page<T: ObjectType>`: the type that one is for each
//! type it is used with, its name, and the fields of its one `#[resolvers]` block.

// Types that are deep, and names that are written as the language's own, are what some of
// these tests are about.
#![allow(clippy::redundant_allocation, clippy::type_complexity, clippy::vec_box, non_camel_case_types)]

mod derive_kit;

use std::any::type_name;
use std::marker::PhantomData;
use std::sync::Arc;

use derive_kit::{check, check_schema, mistake, schema};
use futures::executor::block_on;
use manifold::*;

#[derive(Object, Clone)]
struct Review {
    stars: i32,
}

#[derive(Object, Clone)]
struct User {
    name: String,
}

/// What a search finds.
#[derive(Union, Clone)]
enum Found {
    Review(Arc<Review>),
    User(Arc<User>),
}

#[derive(Object, Clone)]
struct Book {
    id: i32,
    title: String,
}

/// What has a number.
#[derive(Interface, Clone)]
#[graphql(fields = ["id"])]
enum Node {
    Book(Box<Book>),
}

const REVIEW: &str = "type Review {\n  stars: Int!\n}";
const USER: &str = "type User {\n  name: String!\n}";

fn review(stars: i32) -> Review {
    Review { stars }
}

fn user(name: &str) -> User {
    User { name: name.to_owned() }
}

fn book(id: i32) -> Book {
    Book { id, title: format!("book {id}") }
}

/// A type of the schema as it prints, from its name to its last brace.
#[track_caller]
fn printed(schema: &Schema, name: &str) -> String {
    let text = format!("\n{}", schema.definition());
    let start = text.find(&format!("\ntype {name} ")).unwrap_or_else(|| panic!("there is no type `{name}` in{text}"));
    text[start + 1..].split("\n}").next().unwrap().to_owned() + "\n}"
}

/// What is wrong with a schema that has the Rust types `A` and `B`, in that order, as its
/// object type `name`.
fn two_rust_types<A, B>(name: &str) -> String {
    format!("object type `{name}` is two Rust types, `{}` and `{}`: one of them has to have another name", type_name::<A>(), type_name::<B>())
}

/// The reply to one request on `root`, with everything in `context` that its methods take.
#[track_caller]
fn ask_with<T: ObjectType>(root: T, context: &Context, document: &str) -> String {
    let service = schema::<T>().serve().query(root).build().unwrap_or_else(|errors| panic!("{errors}"));
    assert_eq!(service.lacking(context), [""; 0]);
    String::from_utf8(block_on(service.execute(document, None, None, Request::new(context))).to_json()).unwrap()
}

/// What a method borrows its results from, which is no row.
struct Shelf<T>(Vec<T>);

impl<T: Send + Sync + 'static> Resource for Shelf<T> {}

// ---- One struct, many types -------------------------------------------------------------

/// One page of a list.
#[derive(Object)]
struct Page<T: ObjectType> {
    /// What is on it.
    items: Vec<T>,
    #[graphql(name = "nextPage", deprecated = "count them")]
    next: Option<String>,
    #[graphql(skip)]
    #[allow(dead_code)]
    hidden: PhantomData<T>,
}

#[resolvers]
impl<T: ObjectType> Page<T> {
    fn count(&self) -> i32 {
        self.items.len() as i32
    }

    fn last(&self) -> Option<&T> {
        self.items.last()
    }
}

fn page<T: ObjectType>(items: Vec<T>) -> Page<T> {
    let next = (items.len() > 1).then(|| items.len().to_string());
    Page { items, next, hidden: PhantomData }
}

/// Each type that the struct is used with has its own, with its own rows, and a type that is
/// met again is the one that is there.
#[test]
fn one_struct_is_a_type_for_each_that_it_is_used_with() {
    #[derive(Object)]
    struct Query {
        reviews: Page<Review>,
        users: Page<User>,
        more: Option<Page<Review>>,
    }
    let of = |name: &str| {
        format!(
            r#""""One page of a list."""
type {name}Page {{
  """What is on it."""
  items: [{name}!]!
  nextPage: String @deprecated(reason: "count them")
  count: Int!
  last: {name}
}}"#
        )
    };
    check_schema::<Query>(&format!("type Query {{\n  reviews: ReviewPage!\n  users: UserPage!\n  more: ReviewPage\n}}\n\n{}\n\n{REVIEW}\n\n{}\n\n{USER}", of("Review"), of("User")));
    check(
        Query { reviews: page(vec![review(4), review(5)]), users: page(vec![user("ann")]), more: Some(page(vec![])) },
        "{ reviews { __typename items { stars } nextPage count last { stars } } users { __typename items { name } nextPage count last { name } } more { items { stars } count last { stars } } }",
        concat!(
            r#"{"reviews":{"__typename":"ReviewPage","items":[{"stars":4},{"stars":5}],"nextPage":"2","count":2,"last":{"stars":5}},"#,
            r#""users":{"__typename":"UserPage","items":[{"name":"ann"}],"nextPage":null,"count":1,"last":{"name":"ann"}},"#,
            r#""more":{"items":[],"count":0,"last":null}}"#
        ),
    );
    let mut b = Schema::builder();
    let (reviews, users) = (b.register::<Page<Review>>(), b.register::<Page<User>>());
    assert_ne!(reviews.id(), users.id());
    assert_eq!(reviews.id(), b.register::<Page<Review>>().id());
}

/// The parameter in everything that a field may be in.
#[test]
fn a_parameter_anywhere_in_a_field() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Every<T: ObjectType> {
        alone: T,
        maybe: Option<T>,
        list: Vec<T>,
        boxed: Box<T>,
        shared: Arc<T>,
        maybe_shared: Option<Arc<T>>,
        list_of_maybe: Vec<Option<T>>,
        lists: Option<Vec<Vec<Arc<T>>>>,
        deep: Arc<Vec<Option<Box<Vec<Arc<T>>>>>>,
    }

    #[resolvers]
    impl<T: ObjectType> Every<T> {
        fn lent(&self) -> &T {
            &self.alone
        }

        fn lent_list(&self) -> Result<&[T], String> {
            Ok(&self.list)
        }

        fn lent_each(&self) -> Vec<Option<&T>> {
            self.list_of_maybe.iter().map(Option::as_ref).collect()
        }

        fn given(&self) -> Arc<T> {
            self.shared.clone()
        }
    }

    check_schema::<Every<Review>>(&format!(
        "type Query {{
  alone: Review!
  maybe: Review
  list: [Review!]!
  boxed: Review!
  shared: Review!
  maybeShared: Review
  listOfMaybe: [Review]!
  lists: [[Review!]!]
  deep: [[Review!]]!
  lent: Review!
  lentList: [Review!]!
  lentEach: [Review]!
  given: Review!
}}

{REVIEW}"
    ));
    let shared = |stars| Arc::new(review(stars));
    let every = Every {
        alone: review(1),
        maybe: None,
        list: vec![review(2), review(3)],
        boxed: Box::new(review(4)),
        shared: shared(5),
        maybe_shared: Some(shared(6)),
        list_of_maybe: vec![None, Some(review(7))],
        lists: Some(vec![vec![], vec![shared(8), shared(9)]]),
        deep: Arc::new(vec![None, Some(Box::new(vec![shared(10)]))]),
    };
    check(
        every,
        "{ alone { stars } maybe { stars } list { stars } boxed { stars } shared { stars } maybeShared { stars } listOfMaybe { stars } lists { stars } deep { stars }
           lent { stars } lentList { stars } lentEach { stars } given { stars } }",
        concat!(
            r#"{"alone":{"stars":1},"maybe":null,"list":[{"stars":2},{"stars":3}],"boxed":{"stars":4},"shared":{"stars":5},"maybeShared":{"stars":6},"#,
            r#""listOfMaybe":[null,{"stars":7}],"lists":[[],[{"stars":8},{"stars":9}]],"deep":[null,[{"stars":10}]],"#,
            r#""lent":{"stars":1},"lentList":[{"stars":2},{"stars":3}],"lentEach":[null,{"stars":7}],"given":{"stars":5}}"#
        ),
    );
}

/// No arguments, said by a type that has a parameter.
struct Nothing<T>(PhantomData<fn() -> T>);

impl<T: 'static> Arguments for Nothing<T> {
    fn declare(_: &mut SchemaBuilder, _: &mut ArgumentList) {}

    fn read(_: &ArgumentSet) -> Result<Self, String> {
        Ok(Nothing(PhantomData))
    }
}

/// `Self` is the type with its parameters, wherever it is written.
#[test]
fn self_in_a_type_with_parameters() {
    #[derive(Object)]
    struct Tree<T: ObjectType>
    where
        Self: Sized,
    {
        value: T,
        first: Option<Box<Self>>,
        rest: Vec<Self>,
    }

    #[resolvers]
    impl<T: ObjectType> Tree<T>
    where
        Self: Sized,
    {
        const STEP: i32 = 2;

        fn twice(by: i32) -> i32 {
            by * 2
        }

        fn itself(&self) -> &Self {
            self
        }

        fn all(&self) -> Vec<Option<&Self>> {
            [self.first.as_deref()].into_iter().chain(self.rest.iter().map(Some)).collect()
        }

        fn steps(&self, #[graphql(default = Self::STEP)] by: i32, #[graphql(default = <Self>::twice(Self::STEP + 1))] and: i32) -> i32 {
            by * Self::STEP + and
        }

        async fn later(&self, #[graphql(default = vec![Self::STEP, 1])] numbers: &[i32]) -> i32 {
            numbers.iter().sum()
        }

        async fn sizes(trees: Vec<&Self>, #[graphql(default = Self::STEP)] by: i32) -> Result<Vec<i32>, String> {
            Ok(trees.iter().map(|tree| tree.rest.len() as i32 * by).collect())
        }

        fn kept<'a>(&self, at: i32, shelf: &'a Shelf<Self>) -> Option<&'a Self> {
            shelf.0.get(at as usize)
        }

        async fn kept_later(&self, shelf: &Shelf<Self>, _args: Args<'_, Nothing<Self>>) -> i32 {
            shelf.0.len() as i32
        }
    }

    #[derive(Object)]
    struct Query {
        tree: Tree<Review>,
    }

    check_schema::<Query>(&format!(
        "type Query {{\n  tree: ReviewTree!\n}}

type ReviewTree {{
  value: Review!
  first: ReviewTree
  rest: [ReviewTree!]!
  itself: ReviewTree!
  all: [ReviewTree]!
  steps(by: Int! = 2, and: Int! = 6): Int!
  later(numbers: [Int!]! = [2, 1]): Int!
  sizes(by: Int! = 2): Int!
  kept(at: Int!): ReviewTree
  keptLater: Int!
}}

{REVIEW}"
    ));
    let leaf = |stars| Tree { value: review(stars), first: None, rest: vec![] };
    let root = Query { tree: Tree { value: review(1), first: Some(Box::new(leaf(2))), rest: vec![leaf(3)] } };
    let document = "{ tree { first { value { stars } } rest { value { stars } sizes } itself { value { stars } } all { value { stars } }
        steps small: steps(by: 1, and: 0) later sizes(by: 7) kept(at: 1) { value { stars } } keptLater } }";
    assert_eq!(
        ask_with(root, &Context::new().with(Shelf(vec![leaf(4), leaf(5)])), document),
        concat!(
            r#"{"data":{"tree":{"first":{"value":{"stars":2}},"rest":[{"value":{"stars":3},"sizes":0}],"itself":{"value":{"stars":1}},"#,
            r#""all":[{"value":{"stars":2}},{"value":{"stars":3}}],"steps":10,"small":2,"later":3,"sizes":7,"kept":{"value":{"stars":5}},"keptLater":2}}}"#
        )
    );
}

/// A type with a parameter that is read from a request too, as an argument of its own methods.
#[test]
fn self_as_an_argument() {
    #[derive(Object, Clone)]
    #[graphql(name = "Query")]
    struct Step<const BY: i32> {
        at: i32,
    }

    impl<const BY: i32> InputType for Step<BY> {
        type Kind = Leaf;

        fn ty(_: &mut SchemaBuilder) -> Type<Leaf> {
            INT.non_null()
        }

        fn read(value: Option<&Value>) -> Result<Self, String> {
            value.and_then(Value::as_i32).map(|at| Step { at: at * BY }).ok_or("it is no step".to_owned())
        }
    }

    #[resolvers]
    impl<const BY: i32> Step<BY> {
        fn sum(&self, all: &[Self], other: Self, maybe: Option<Self>) -> i32 {
            all.iter().chain([&other]).chain(&maybe).map(|step| step.at).sum::<i32>() + self.at
        }

        async fn later(&self, all: &[Self], by_name: Vec<Step<BY>>) -> i32 {
            (all.len() * 10 + by_name.len()) as i32
        }
    }

    check_schema::<Step<2>>("type Query {\n  at: Int!\n  sum(all: [Int!]!, other: Int!, maybe: Int): Int!\n  later(all: [Int!]!, byName: [Int!]!): Int!\n}");
    check(Step::<3> { at: 1 }, "{ at sum(all: [1, 2], other: 3) more: sum(all: [], other: 1, maybe: 1) later(all: [1, 2], byName: 1) }", r#"{"at":1,"sum":19,"more":7,"later":21}"#);
}

// ---- Parameters -------------------------------------------------------------------------

/// A bound is the same one in the brackets and after `where`, on the struct and on the block.
#[test]
fn bounds_after_where() {
    #[derive(Object)]
    #[allow(clippy::multiple_bound_locations)]
    struct Pair<A, B: ObjectType>
    where
        A: ObjectType + Clone,
        B: Clone,
        Vec<A>: Clone,
        for<'a> &'a B: Send,
    {
        one: A,
        other: B,
    }

    #[resolvers]
    impl<A: ObjectType, B> Pair<A, B>
    where
        A: Clone,
        B: ObjectType + Clone,
        Vec<A>: Clone,
        for<'a> &'a B: Send,
    {
        fn copies(&self, n: i32) -> Vec<A> {
            vec![self.one.clone(); n as usize]
        }

        async fn others(pairs: Vec<&Self>, n: i32) -> Vec<Vec<B>> {
            pairs.iter().map(|pair| vec![pair.other.clone(); n as usize]).collect()
        }
    }

    #[derive(Object)]
    struct Query {
        pair: Pair<User, Review>,
        back: Pair<Review, User>,
    }

    let schema = schema::<Query>();
    assert_eq!(printed(&schema, "UserReviewPair"), "type UserReviewPair {\n  one: User!\n  other: Review!\n  copies(n: Int!): [User!]!\n  others(n: Int!): [Review!]!\n}");
    assert_eq!(printed(&schema, "ReviewUserPair"), "type ReviewUserPair {\n  one: Review!\n  other: User!\n  copies(n: Int!): [Review!]!\n  others(n: Int!): [User!]!\n}");
    check(
        Query { pair: Pair { one: user("ann"), other: review(4) }, back: Pair { one: review(5), other: user("bob") } },
        "{ pair { one { name } other { stars } copies(n: 1) { name } others(n: 2) { stars } } back { one { stars } others(n: 1) { name } } }",
        r#"{"pair":{"one":{"name":"ann"},"other":{"stars":4},"copies":[{"name":"ann"}],"others":[{"stars":4},{"stars":4}]},"back":{"one":{"stars":5},"others":[{"name":"bob"}]}}"#,
    );
}

/// A constant is passed through, and a parameter may be left to its default. Neither is in
/// the name of the type.
#[test]
fn constants_and_defaults() {
    #[derive(Object)]
    struct Few<T: ObjectType = Review, const N: usize = 2, const DEEP: bool = { 1 > 2 }, const BY: i32 = -1> {
        all: Vec<T>,
    }

    #[resolvers]
    impl<T: ObjectType, const N: usize, const DEEP: bool, const BY: i32> Few<T, N, DEEP, BY> {
        fn few(&self) -> &[T] {
            &self.all[..N]
        }

        fn deep(&self) -> bool {
            DEEP
        }

        // A constant is a default of an argument like any other.
        async fn times(&self, #[graphql(default = BY)] by: i32) -> i32 {
            N as i32 * by
        }

        async fn sizes(all: Vec<&Few<T, N, DEEP, BY>>) -> Vec<i32> {
            vec![N as i32; all.len()]
        }
    }

    #[derive(Object)]
    struct Query {
        plain: Few,
        users: Few<User, 1, true, 5>,
    }

    let schema = schema::<Query>();
    let of = |name: &str, by: i32| format!("type {name}Few {{\n  all: [{name}!]!\n  few: [{name}!]!\n  deep: Boolean!\n  times(by: Int! = {by}): Int!\n  sizes: Int!\n}}");
    assert_eq!(printed(&schema, "ReviewFew"), of("Review", -1));
    assert_eq!(printed(&schema, "UserFew"), of("User", 5));
    check(
        Query { plain: Few { all: (1..=3).map(review).collect() }, users: Few { all: vec![user("ann"), user("bob")] } },
        "{ plain { few { stars } deep times sizes } users { few { name } deep times sizes } }",
        r#"{"plain":{"few":[{"stars":1},{"stars":2}],"deep":false,"times":-2,"sizes":2},"users":{"few":[{"name":"ann"}],"deep":true,"times":5,"sizes":1}}"#,
    );

    // Two types that a constant alone tells apart are two of one name.
    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct Both {
        two: Few<User, 2>,
        three: Few<User, 3>,
    }
    assert_eq!(mistake::<Both>(), two_rust_types::<Few<User, 2>, Few<User, 3>>("UserFew"));
}

/// A union and an interface as a parameter. What such a bound does not say of the type, the
/// struct does: an object is kept, and sent between threads.
#[test]
fn unions_and_interfaces_as_parameters() {
    #[derive(Object)]
    struct Results<U: UnionType + Send + Sync + 'static, N>
    where
        N: InterfaceType + Send + Sync + 'static,
    {
        found: Vec<U>,
        best: Option<U>,
        node: N,
        nodes: Arc<Vec<Option<N>>>,
    }

    #[resolvers]
    impl<U: UnionType + Send + Sync + 'static, N: InterfaceType + Send + Sync + 'static> Results<U, N> {
        fn first(&self) -> Option<&U> {
            self.found.first()
        }

        async fn lent_nodes(&self, first: i32) -> Vec<&N> {
            self.nodes.iter().flatten().take(first as usize).collect()
        }
    }

    #[derive(Object)]
    struct Query {
        results: Results<Found, Node>,
    }

    assert_eq!(
        printed(&schema::<Query>(), "FoundNodeResults"),
        "type FoundNodeResults {\n  found: [Found!]!\n  best: Found\n  node: Node!\n  nodes: [Node]!\n  first: Found\n  lentNodes(first: Int!): [Node!]!\n}"
    );
    let node = |id| Node::Book(Box::new(book(id)));
    check(
        Query {
            results: Results {
                found: vec![Found::User(Arc::new(user("ann"))), Found::Review(Arc::new(review(4)))],
                best: None,
                node: node(1),
                nodes: Arc::new(vec![None, Some(node(2)), Some(node(3))]),
            },
        },
        "{ results { found { ...F } best { ...F } first { ...F } node { id } nodes { id ... on Book { title } } lentNodes(first: 1) { __typename id } } }
         fragment F on Found { ... on User { name } ... on Review { stars } }",
        concat!(
            r#"{"results":{"found":[{"name":"ann"},{"stars":4}],"best":null,"first":{"name":"ann"},"node":{"id":1},"#,
            r#""nodes":[null,{"id":2,"title":"book 2"},{"id":3,"title":"book 3"}],"lentNodes":[{"__typename":"Book","id":2}]}}"#
        ),
    );
}

/// Where the data is, which is no type of the schema.
trait Store: Send + Sync + 'static {
    fn stars(&self) -> Vec<i32>;
}

struct Memory(Vec<i32>);

impl Store for Memory {
    fn stars(&self) -> Vec<i32> {
        self.0.clone()
    }
}

struct Empty;

impl Store for Empty {
    fn stars(&self) -> Vec<i32> {
        vec![]
    }
}

/// A parameter that the schema has nothing of is left out of a name without braces.
#[test]
fn a_parameter_that_is_no_type_of_the_schema() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root<S: Store> {
        #[graphql(skip)]
        store: S,
        version: i32,
    }

    #[resolvers]
    impl<S: Store> Root<S> {
        fn reviews(&self) -> Vec<Review> {
            self.store.stars().into_iter().map(review).collect()
        }

        async fn sum(&self, #[graphql(default = 1)] times: i32) -> i32 {
            self.store.stars().iter().sum::<i32>() * times
        }
    }

    let expected = format!("type Query {{\n  version: Int!\n  reviews: [Review!]!\n  sum(times: Int! = 1): Int!\n}}\n\n{REVIEW}");
    check_schema::<Root<Memory>>(&expected);
    check_schema::<Root<Empty>>(&expected);
    check(Root { store: Memory(vec![4, 5]), version: 1 }, "{ version reviews { stars } sum(times: 2) }", r#"{"version":1,"reviews":[{"stars":4},{"stars":5}],"sum":18}"#);
    check(Root { store: Empty, version: 2 }, "{ version reviews { stars } sum }", r#"{"version":2,"reviews":[],"sum":0}"#);

    // One of each: the braces say which of them is in the name.
    #[derive(Object)]
    #[graphql(name = "Stored{T}")]
    #[allow(dead_code)]
    struct Stored<S: Store, T: ObjectType> {
        #[graphql(skip)]
        store: S,
        item: T,
    }
    assert_eq!(Stored::<Memory, Review>::NAME, "StoredReview");
}

// ---- Names ------------------------------------------------------------------------------

#[derive(Object)]
#[graphql(name = "PageOf{T}")]
#[allow(dead_code)]
struct Of<T: ObjectType> {
    items: Vec<T>,
}

#[derive(Object)]
#[graphql(name = "{U}By{T}_{T}")]
#[allow(dead_code)]
struct Both<T: ObjectType, U: UnionType + Send + Sync + 'static> {
    found: Vec<U>,
    by: T,
}

/// Said to have another name than it has in Rust.
#[derive(Object)]
#[graphql(name = "Person")]
#[allow(dead_code)]
struct Renamed {
    name: String,
}

#[derive(Object)]
#[allow(dead_code)]
struct r#type<r#in: ObjectType> {
    r#for: r#in,
}

/// The name of a type is a constant, for an object type with parameters as for any other.
#[test]
fn names() {
    const PAGE: &str = Page::<Review>::NAME;
    static NESTED: &str = <Page<Page<Page<User>>> as ObjectType>::NAME;
    assert_eq!(PAGE, "ReviewPage");
    assert_eq!(NESTED, "UserPagePagePage");
    assert_eq!(Of::<User>::NAME, "PageOfUser");
    assert_eq!(Of::<Of<User>>::NAME, "PageOfPageOfUser");
    // In another order, and one of them twice.
    assert_eq!(Both::<Review, Found>::NAME, "FoundByReview_Review");
    // What a parameter is called is what it says it is, not what it is in Rust.
    assert_eq!(Page::<Renamed>::NAME, "PersonPage");
    assert_eq!(Of::<Renamed>::NAME, "PageOfPerson");
    assert_eq!(Page::<Both<Renamed, Found>>::NAME, "FoundByPerson_PersonPage");
    assert_eq!(r#type::<Renamed>::NAME, "Persontype");

    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct Names {
        of: Of<Renamed>,
        both: Both<Review, Found>,
        raw: r#type<User>,
    }
    let schema = schema::<Names>();
    assert_eq!(printed(&schema, "Query"), "type Query {\n  of: PageOfPerson!\n  both: FoundByReview_Review!\n  raw: Usertype!\n}");
    assert_eq!(printed(&schema, "PageOfPerson"), "type PageOfPerson {\n  items: [Person!]!\n}");
    assert_eq!(printed(&schema, "FoundByReview_Review"), "type FoundByReview_Review {\n  found: [Found!]!\n  by: Review!\n}");
    assert_eq!(printed(&schema, "Usertype"), "type Usertype {\n  for: User!\n}");
}

/// A name of 256 bytes is the longest there is, and is all there. That a longer one is an
/// error is for `derive_errors.rs`.
#[test]
fn the_longest_name() {
    #[derive(Object)]
    #[graphql(name = "{T}{T}{T}{T}")]
    #[allow(dead_code)]
    struct Four<T: ObjectType> {
        x: T,
    }
    #[derive(Object)]
    #[graphql(name = "É123456789_123456789_123456789_123456789_123456789_123456789_12")]
    #[allow(dead_code)]
    struct Part {
        x: i32,
    }
    assert_eq!(Part::NAME.len(), 64);
    assert_eq!(Four::<Part>::NAME.len(), 256);
    assert_eq!(Four::<Part>::NAME, Part::NAME.repeat(4));
}

/// Two Rust types of one name are an error of the schema: with one name for every parameter,
/// with a struct that is called what the other comes to, and with types of one name.
#[test]
fn two_types_of_one_name() {
    #[derive(Object)]
    #[graphql(name = "Page")]
    #[allow(dead_code)]
    struct Same<T: ObjectType> {
        items: Vec<T>,
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct One {
        reviews: Same<Review>,
        again: Same<Review>,
    }
    // One of them is a type like any other.
    check_schema::<One>(&format!("type Query {{\n  reviews: Page!\n  again: Page!\n}}\n\ntype Page {{\n  items: [Review!]!\n}}\n\n{REVIEW}"));

    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct Two {
        reviews: Same<Review>,
        users: Same<User>,
    }
    assert_eq!(mistake::<Two>(), two_rust_types::<Same<Review>, Same<User>>("Page"));

    #[derive(Object)]
    #[allow(dead_code)]
    struct ReviewPage {
        x: i32,
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct Three {
        reviews: Page<Review>,
        other: ReviewPage,
    }
    assert_eq!(mistake::<Three>(), two_rust_types::<Page<Review>, ReviewPage>("ReviewPage"));
}

/// Types of one name are registered and asked for like any other, each as often as it is met,
/// and every one that comes after another is said once. A constant that tells two apart is
/// in what is said.
#[test]
fn types_of_one_name_are_said_when_the_schema_is_built() {
    #[derive(Object)]
    #[allow(dead_code)]
    struct Some<T: ObjectType, const N: usize> {
        items: Vec<T>,
        next: Option<Box<Self>>,
    }

    #[resolvers]
    impl<T: ObjectType, const N: usize> Some<T, N> {
        fn first(&self, n: i32) -> Option<&T> {
            self.items.get(n as usize)
        }
    }

    #[derive(Object)]
    #[allow(dead_code)]
    struct Query {
        one: Some<Review, 1>,
        two: Option<Vec<Some<Review, 2>>>,
        again: Some<Review, 1>,
        and_again: Vec<Some<Review, 2>>,
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    let (one, two) = (b.register::<Some<Review, 1>>(), b.register::<Some<Review, 2>>());
    assert_eq!(one.id(), b.register::<Some<Review, 1>>().id());
    assert_eq!(two.id(), object_type::<Some<Review, 2>>(&mut b).id());
    b.describe(two, "Said of it all the same.");
    assert_eq!(
        b.build().unwrap_err().to_string(),
        "object type `ReviewSome` is two Rust types, \
        `derive_generic::types_of_one_name_are_said_when_the_schema_is_built::Some<derive_generic::Review, 1>` and \
        `derive_generic::types_of_one_name_are_said_when_the_schema_is_built::Some<derive_generic::Review, 2>`: one of them has to have another name"
    );

    // Two others of the name are two errors.
    let mut b = Schema::builder();
    b.register::<Some<Review, 1>>();
    b.register::<Some<Review, 2>>();
    b.register::<Some<Review, 3>>();
    b.register::<Query>();
    let (second, third) = (two_rust_types::<Some<Review, 1>, Some<Review, 2>>("ReviewSome"), two_rust_types::<Some<Review, 2>, Some<Review, 3>>("ReviewSome"));
    assert_eq!(b.build().unwrap_err().to_string(), format!("{second}\n{third}"));
}

// ---- Types in one another ---------------------------------------------------------------

// An edge of a connection, and the connection: a type with a parameter in another that has
// the same one.

#[derive(Object)]
struct Edge<T: ObjectType> {
    node: Arc<T>,
}

#[resolvers]
impl<T: ObjectType> Edge<T> {
    fn cursor(&self, #[graphql(default = "c")] prefix: &str) -> String {
        format!("{prefix}{}", T::NAME)
    }
}

#[derive(Object)]
struct Connection<T: ObjectType> {
    edges: Vec<Edge<T>>,
}

#[resolvers]
impl<T: ObjectType> Connection<T> {
    fn nodes(&self) -> Vec<&Arc<T>> {
        self.edges.iter().map(|edge| &edge.node).collect()
    }

    fn page(&self, first: i32) -> Page<Edge<T>> {
        page(self.edges.iter().take(first as usize).map(|edge| Edge { node: edge.node.clone() }).collect())
    }
}

#[test]
fn a_parameter_passed_on() {
    #[derive(Object)]
    struct Query {
        reviews: Connection<Review>,
    }
    let schema = schema::<Query>();
    assert_eq!(printed(&schema, "ReviewConnection"), "type ReviewConnection {\n  edges: [ReviewEdge!]!\n  nodes: [Review!]!\n  page(first: Int!): ReviewEdgePage!\n}");
    assert_eq!(printed(&schema, "ReviewEdge"), "type ReviewEdge {\n  node: Review!\n  cursor(prefix: String! = \"c\"): String!\n}");
    check(
        Query { reviews: Connection { edges: vec![Edge { node: Arc::new(review(1)) }, Edge { node: Arc::new(review(2)) }] } },
        r#"{ reviews { edges { cursor node { stars } } nodes { stars } page(first: 1) { items { cursor(prefix: "p") } count } } }"#,
        r#"{"reviews":{"edges":[{"cursor":"cReview","node":{"stars":1}},{"cursor":"cReview","node":{"stars":2}}],"nodes":[{"stars":1},{"stars":2}],"page":{"items":[{"cursor":"pReview"}],"count":1}}}"#,
    );
}

/// A page of pages is a type of its own.
#[test]
fn a_page_of_pages() {
    #[derive(Object)]
    struct Query {
        pages: Page<Page<Review>>,
    }
    let schema = schema::<Query>();
    assert!(printed(&schema, "ReviewPagePage").contains("\n  items: [ReviewPage!]!\n"));
    assert!(printed(&schema, "ReviewPagePage").ends_with("\n  last: ReviewPage\n}"));
    assert!(printed(&schema, "ReviewPage").ends_with("\n  last: Review\n}"));
    check(
        Query { pages: page(vec![page(vec![review(1), review(2)]), page(vec![])]) },
        "{ pages { __typename count items { __typename count items { stars } } last { count } } }",
        r#"{"pages":{"__typename":"ReviewPagePage","count":2,"items":[{"__typename":"ReviewPage","count":2,"items":[{"stars":1},{"stars":2}]},{"__typename":"ReviewPage","count":0,"items":[]}],"last":{"count":0}}}"#,
    );
}

/// A type whose field is a page of itself.
#[test]
fn a_page_of_what_has_a_page_of_itself() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Comment {
        text: &'static str,
        replies: Page<Comment>,
    }

    #[resolvers]
    impl Comment {
        fn maybe_replies(&self) -> Option<&Page<Self>> {
            (self.replies.count() > 0).then_some(&self.replies)
        }
    }

    assert_eq!(printed(&schema::<Comment>(), "Query"), "type Query {\n  text: String!\n  replies: QueryPage!\n  maybeReplies: QueryPage\n}");
    let comment = |text, replies| Comment { text, replies: page(replies) };
    check(
        comment("a", vec![comment("b", vec![comment("c", vec![])]), comment("d", vec![])]),
        "{ text replies { items { text maybeReplies { count last { text } } } } }",
        r#"{"text":"a","replies":{"items":[{"text":"b","maybeReplies":{"count":1,"last":{"text":"c"}}},{"text":"d","maybeReplies":null}]}}"#,
    );
}

// ---- Methods ----------------------------------------------------------------------------

/// A loader that has the parameter too. A key finds as many as it says.
struct Many<T>(fn(i32) -> T);

impl<T: ObjectType> Loader for Many<T> {
    type Key = i32;
    type Value = Vec<T>;

    async fn load(&self, keys: &[i32]) -> Vec<Loaded<Vec<T>>> {
        keys.iter().map(|key| if *key < 0 { Loaded::Missing } else { Loaded::Found((0..*key).map(self.0).collect()) }).collect()
    }
}

#[derive(Arguments)]
struct Window {
    #[graphql(default = 1)]
    first: i32,
}

#[derive(Object)]
struct Forms<T: ObjectType> {
    items: Vec<T>,
}

#[resolvers]
impl<T: ObjectType> Forms<T> {
    // Pure, with nothing, with arguments by name and with all of them as one.
    fn pure(&self) -> i32 {
        self.items.len() as i32
    }

    /// An item by its number.
    #[graphql(name = "item", deprecated = "use `items`")]
    fn pure_by_name(
        &self,
        at: i32,
        /// Said by nobody.
        #[graphql(name = "label", default = "none")]
        text: &str,
        maybe: Option<&str>,
        numbers: &[i32],
    ) -> Result<&T, String> {
        self.items.get(at as usize).ok_or_else(|| format!("no item {at}: {text} {maybe:?} {numbers:?}"))
    }

    fn pure_whole(&self, Args(window): Args<Window>) -> &[T] {
        &self.items[..window.first as usize]
    }

    // `async`.
    async fn later(&self) -> Option<&T> {
        self.items.first()
    }

    #[graphql(cost = 2)]
    async fn later_by_name(&self, at: i32) -> Result<Option<&T>, String> {
        if at < 0 { Err("below zero".to_owned()) } else { Ok(self.items.get(at as usize)) }
    }

    async fn later_whole(&self, args: Args<'_, Window>) -> i32 {
        args.0.first
    }

    // Loads.
    fn load(&self, many: Lookup<Many<T>>) -> Load<Many<T>> {
        many.load(self.items.len() as i32)
    }

    fn load_by_name(&self, many: Lookup<Many<T>>, key: i32) -> Load<Many<T>> {
        many.load(key)
    }

    // Batches.
    async fn batch(all: Vec<&Self>) -> Vec<i32> {
        all.iter().map(|one| one.items.len() as i32 * 10 + all.len() as i32).collect()
    }

    async fn batch_by_name(all: Vec<&Forms<T>>, by: i32, shelf: &Shelf<T>) -> Result<Vec<i32>, String> {
        Ok(all.iter().map(|one| one.items.len() as i32 * by + shelf.0.len() as i32).collect())
    }

    async fn batch_whole<'p>(all: Vec<&'p Self>, args: Args<'_, Window>) -> Vec<&'p [T]> {
        all.into_iter().map(|one| &one.items[..args.0.first as usize]).collect()
    }

    // What the engine hands over, and results borrowed from it.
    fn shelf<'a>(&self, shelf: &'a Shelf<T>) -> Vec<&'a T> {
        shelf.0.iter().collect()
    }

    async fn shelf_by_name<'a, 'b: 'a>(&'b self, own: bool, shelf: &'a Shelf<T>, _cx: FieldCx<'_>) -> Option<&'a T> {
        if own { self.items.first() } else { shelf.0.first() }
    }

    async fn found<'a>(&self, key: i32, many: Lookup<'a, Many<T>>) -> Result<Option<&'a T>, Failure> {
        Ok(many.get(key).await?.and_then(|found| found.last()))
    }

    // No fields, and a field under a condition.
    #[graphql(skip)]
    #[allow(dead_code)]
    fn skipped(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }

    #[cfg(any())]
    fn not_there(&self) -> NoSuchType<T> {}

    #[cfg(test)]
    async fn there(&self, n: i32) -> i32 {
        n
    }

    fn new(items: Vec<T>) -> Self {
        Forms { items }
    }

    #[allow(dead_code)]
    const NONE: Option<T> = None;
}

#[derive(Object)]
#[graphql(name = "Query")]
struct AllForms {
    reviews: Vec<Forms<Review>>,
    users: Forms<User>,
}

/// The reply to `document` on [`AllForms`], with what the methods take from the context.
#[track_caller]
fn ask_forms(document: &str) -> String {
    let root = AllForms { reviews: vec![Forms::new(vec![review(1)]), Forms::new(vec![review(2), review(3)])], users: Forms::new(vec![user("ann"), user("bob")]) };
    let context = Context::new().with(Shelf(vec![review(7), review(8)])).with(Shelf(vec![user("cyd")])).with(Many(|n| review(n + 100))).with(Many(|n| user(&format!("user {n}"))));
    ask_with(root, &context, document)
}

#[track_caller]
fn check_forms(document: &str, data: &str) {
    assert_eq!(ask_forms(document), format!(r#"{{"data":{data}}}"#));
}

#[test]
fn methods_of_every_form() {
    let of = |name: &str| {
        format!(
            r#"type {name}Forms {{
  items: [{name}!]!
  pure: Int!
  """An item by its number."""
  item(
    at: Int!
    """Said by nobody."""
    label: String! = "none"
    maybe: String
    numbers: [Int!]!
  ): {name}! @deprecated(reason: "use `items`")
  pureWhole(first: Int! = 1): [{name}!]!
  later: {name}
  laterByName(at: Int!): {name}
  laterWhole(first: Int! = 1): Int!
  load: [{name}!]!
  loadByName(key: Int!): [{name}!]!
  batch: Int!
  batchByName(by: Int!): Int!
  batchWhole(first: Int! = 1): [{name}!]!
  shelf: [{name}!]!
  shelfByName(own: Boolean!): {name}
  found(key: Int!): {name}
  there(n: Int!): Int!
}}"#
        )
    };
    let schema = schema::<AllForms>();
    assert_eq!(printed(&schema, "ReviewForms"), of("Review"));
    assert_eq!(printed(&schema, "UserForms"), of("User"));

    check_forms(
        "{ reviews { pure item(at: 0, numbers: []) { stars } pureWhole { stars } } users { pure item(at: 1, numbers: 1) { name } pureWhole(first: 2) { name } } }",
        concat!(
            r#"{"reviews":[{"pure":1,"item":{"stars":1},"pureWhole":[{"stars":1}]},{"pure":2,"item":{"stars":2},"pureWhole":[{"stars":2}]}],"#,
            r#""users":{"pure":2,"item":{"name":"bob"},"pureWhole":[{"name":"ann"},{"name":"bob"}]}}"#
        ),
    );
    check_forms(
        "{ reviews { later { stars } laterByName(at: 1) { stars } laterWhole there(n: 3) } users { later { name } laterByName(at: 1) { name } laterWhole(first: 4) } }",
        concat!(
            r#"{"reviews":[{"later":{"stars":1},"laterByName":null,"laterWhole":1,"there":3},{"later":{"stars":2},"laterByName":{"stars":3},"laterWhole":1,"there":3}],"#,
            r#""users":{"later":{"name":"ann"},"laterByName":{"name":"bob"},"laterWhole":4}}"#
        ),
    );
    check_forms(
        "{ reviews { load { stars } loadByName(key: 1) { stars } } users { load { name } loadByName(key: -1) { name } } }",
        concat!(
            r#"{"reviews":[{"load":[{"stars":100}],"loadByName":[{"stars":100}]},{"load":[{"stars":100},{"stars":101}],"loadByName":[{"stars":100}]}],"#,
            r#""users":{"load":[{"name":"user 0"},{"name":"user 1"}],"loadByName":[]}}"#
        ),
    );
    check_forms(
        "{ reviews { batch batchByName(by: 3) batchWhole { stars } } users { batch batchByName(by: 3) batchWhole(first: 2) { name } } }",
        concat!(
            r#"{"reviews":[{"batch":12,"batchByName":5,"batchWhole":[{"stars":1}]},{"batch":22,"batchByName":8,"batchWhole":[{"stars":2}]}],"#,
            r#""users":{"batch":21,"batchByName":7,"batchWhole":[{"name":"ann"},{"name":"bob"}]}}"#
        ),
    );
    check_forms(
        "{ users { shelf { name } own: shelfByName(own: true) { name } other: shelfByName(own: false) { name } found(key: 2) { name } none: found(key: -1) { name } } }",
        r#"{"users":{"shelf":[{"name":"cyd"}],"own":{"name":"ann"},"other":{"name":"cyd"},"found":{"name":"user 1"},"none":null}}"#,
    );
    assert_eq!(
        ask_forms(r#"{ users { item(at: 9, label: "l", maybe: "m", numbers: [1, 2]) { name } } }"#),
        r#"{"errors":[{"message":"no item 9: l Some(\"m\") [1, 2]","locations":[{"line":1,"column":11}],"path":["users","item"]}],"data":null}"#
    );
    assert_eq!(
        ask_forms("{ users { laterByName(at: -1) { name } } }"),
        r#"{"errors":[{"message":"below zero","locations":[{"line":1,"column":11}],"path":["users","laterByName"]}],"data":{"users":{"laterByName":null}}}"#
    );
}

/// A subscription type with a parameter: the fields are opened, and the events are of it.
#[test]
fn subscriptions_to_events_of_the_parameter() {
    #[derive(Object)]
    #[graphql(name = "Subscription")]
    struct Feed<T: ObjectType + Clone> {
        #[graphql(skip)]
        items: Vec<T>,
    }

    #[resolvers]
    impl<T: ObjectType + Clone> Feed<T> {
        fn each(&self) -> EventStream<T> {
            EventStream::of(self.items.clone())
        }

        async fn pages(&self, size: i32) -> Result<EventStream<Page<T>>, String> {
            if size < 1 {
                return Err(format!("no pages of {size}"));
            }
            Ok(EventStream::of(self.items.chunks(size as usize).map(|items| page(items.to_vec())).collect::<Vec<_>>()))
        }
    }

    #[derive(Object)]
    struct Query {
        x: i32,
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<Feed<Review>>();
    let schema = b.build().unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(printed(&schema, "Subscription"), "type Subscription {\n  each: Review!\n  pages(size: Int!): ReviewPage!\n}");
    let feed = Feed { items: (1..=3).map(review).collect() };
    let service = schema.serve().query(Query { x: 1 }).subscription(feed).build().unwrap_or_else(|errors| panic!("{errors}"));
    let hear = |document: &str| -> Vec<String> {
        let mut events = match block_on(service.subscribe(document, None, None, Request::default())) {
            Ok(events) => events,
            Err(refusal) => return refusal.errors.iter().map(|error| error.message().to_owned()).collect(),
        };
        std::iter::from_fn(|| block_on(events.next())).take(9).map(|reply| String::from_utf8(reply.to_json()).unwrap()).collect()
    };
    assert_eq!(hear("subscription { each { stars } }"), [1, 2, 3].map(|stars| format!(r#"{{"data":{{"each":{{"stars":{stars}}}}}}}"#)));
    assert_eq!(
        hear("subscription { pages(size: 2) { count last { stars } } }"),
        [r#"{"data":{"pages":{"count":2,"last":{"stars":2}}}}"#, r#"{"data":{"pages":{"count":1,"last":{"stars":3}}}}"#]
    );
    assert_eq!(hear("subscription { pages(size: 0) { count } }"), ["no pages of 0"]);
}

// ---- In other derived types -------------------------------------------------------------

/// A loader of pages.
struct PageById;

impl Loader for PageById {
    type Key = i32;
    type Value = Page<User>;

    async fn load(&self, ids: &[i32]) -> Vec<Loaded<Page<User>>> {
        ids.iter().map(|id| if *id == 0 { Loaded::Missing } else { Loaded::Found(page(vec![user(&format!("user {id}"))])) }).collect()
    }
}

#[test]
fn in_a_union_an_interface_and_a_load() {
    #[derive(Union)]
    enum Any<'a> {
        Reviews(&'a Page<Review>),
        Users(Page<User>),
        Shared(Arc<Edge<User>>),
    }

    #[derive(Interface)]
    #[graphql(fields = ["count"])]
    enum Counted<'a> {
        Reviews(&'a Page<Review>),
        Users(Box<Page<User>>),
    }

    #[derive(Object)]
    struct Query {
        reviews: Page<Review>,
    }

    #[resolvers]
    impl Query {
        fn any(&self) -> Vec<Any<'_>> {
            vec![Any::Reviews(&self.reviews), Any::Users(page(vec![user("ann")])), Any::Shared(Arc::new(Edge { node: Arc::new(user("bob")) }))]
        }

        fn counted(&self) -> Vec<Counted<'_>> {
            vec![Counted::Reviews(&self.reviews), Counted::Users(Box::new(page(vec![])))]
        }

        fn loaded(&self, id: i32, pages: Lookup<PageById>) -> Load<PageById> {
            pages.load(id)
        }
    }

    let schema = schema::<Query>();
    let text = schema.definition().to_string();
    assert!(text.contains("union Any = ReviewPage | UserPage | UserEdge"), "{text}");
    assert!(text.contains("interface Counted {\n  count: Int!\n}"), "{text}");
    assert!(printed(&schema, "UserPage").starts_with("type UserPage implements Counted {"));
    assert!(printed(&schema, "Query").ends_with("\n  loaded(id: Int!): UserPage\n}"));
    let service = schema.serve().query(Query { reviews: page(vec![review(4)]) }).build().unwrap_or_else(|errors| panic!("{errors}"));
    let context = Context::new().with(PageById);
    let ask = |document: &str| String::from_utf8(block_on(service.execute(document, None, None, Request::new(&context))).to_json()).unwrap();
    assert_eq!(
        ask("{ any { __typename ... on ReviewPage { items { stars } } ... on UserPage { items { name } } ... on UserEdge { node { name } } } }"),
        r#"{"data":{"any":[{"__typename":"ReviewPage","items":[{"stars":4}]},{"__typename":"UserPage","items":[{"name":"ann"}]},{"__typename":"UserEdge","node":{"name":"bob"}}]}}"#
    );
    assert_eq!(
        ask("{ counted { __typename count } loaded(id: 3) { items { name } } none: loaded(id: 0) { count } }"),
        r#"{"data":{"counted":[{"__typename":"ReviewPage","count":1},{"__typename":"UserPage","count":0}],"loaded":{"items":[{"name":"user 3"}]},"none":null}}"#
    );
}

/// An object type with a parameter that is written by hand puts the fields of its block
/// where it wants them, and is a parameter like any other.
#[test]
fn a_type_with_a_parameter_by_hand() {
    struct Hand<T>(T);

    impl<T: ObjectType> ObjectType for Hand<T> {
        const NAME: &'static str = "Hand";

        fn fields(schema: &mut SchemaBuilder, this: Type<manifold::Object<Self>>) {
            schema.field(this, "first", INT, |_: &Hand<T>| 1);
            Self::resolvers(schema, this);
        }
    }

    impl<T: ObjectType> OutputType for Hand<T> {
        type Kind = manifold::Object<Self>;

        fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind> {
            object_type::<Self>(schema)
        }
    }

    #[resolvers]
    impl<T: ObjectType> Hand<T> {
        fn second(&self, n: i32) -> Vec<&T> {
            (0..n).map(|_| &self.0).collect()
        }
    }

    #[derive(Object)]
    struct Query {
        page: Page<Hand<Review>>,
    }
    let schema = schema::<Query>();
    assert_eq!(printed(&schema, "Hand"), "type Hand {\n  first: Int\n  second(n: Int!): [Review!]!\n}");
    assert!(printed(&schema, "HandPage").ends_with("\n  last: Hand\n}"));
    check(Query { page: page(vec![Hand(review(4))]) }, "{ page { last { first second(n: 2) { stars } } } }", r#"{"page":{"last":{"first":1,"second":[{"stars":4},{"stars":4}]}}}"#);
}

// ---- The block is always found ----------------------------------------------------------

/// A block that is written in another way than its struct is, elsewhere or under another
/// name, is the block of the struct. Each case is the struct, its block and the type that
/// is asked for its fields.
#[test]
fn a_block_is_found_however_it_is_written() {
    #[derive(Object)]
    #[allow(dead_code)]
    struct Query {
        x: i32,
    }
    macro_rules! found {
        ($($case:ident: $ty:ty { $($items:item)* })*) => {
            $(mod $case {
                #[allow(unused_imports)]
                use super::*;
                $($items)*
                pub type Of = $ty;
            })*
            $({
                let mut b = Schema::builder();
                b.register::<$case::Of>();
                b.register::<Query>();
                let schema = b.build().unwrap_or_else(|error| panic!("{}: {error}", stringify!($case)));
                let printed = printed(&schema, <$case::Of as ObjectType>::NAME);
                assert!(printed.ends_with("\n  found: Int!\n}"), "{}: {printed}", stringify!($case));
            })*
        };
    }
    found! {
        before_its_struct: Page<Review> {
            #[resolvers]
            impl<T: ObjectType> Page<T> { fn found(&self) -> i32 { 1 } }
            #[derive(Object)]
            pub struct Page<T: ObjectType> { items: Vec<T> }
        }
        in_another_module: inner::Page<Review> {
            pub mod inner {
                #[derive(manifold::Object)]
                pub struct Page<Item: manifold::ObjectType> { items: Vec<Item> }
            }
            #[resolvers]
            impl<T: ObjectType> inner::Page<T> {
                async fn found(all: Vec<&inner::Page<T>>) -> Vec<i32> { vec![1; all.len()] }
            }
        }
        by_a_path: Page<Review> {
            #[derive(Object)]
            pub struct Page<T: ObjectType> { items: Vec<T> }
            #[resolvers]
            impl<T: manifold::ObjectType> self::Page<T> {
                async fn found(all: Vec<&Page<T>>) -> Vec<i32> { vec![1; all.len()] }
            }
        }
        in_a_block_of_its_own: Page<Review> {
            #[derive(Object)]
            pub struct Page<T: ObjectType> { items: Vec<T> }
            const _: () = {
                #[resolvers]
                impl<T: ObjectType> Page<T> { fn found(&self) -> i32 { 1 } }
            };
        }
        by_another_name: Page<Review> {
            #[derive(Object)]
            pub struct Page<T: ObjectType> { items: Vec<T> }
            type Alias<A> = Page<A>;
            #[resolvers]
            impl<T: ObjectType> Alias<T> { fn found(&self) -> i32 { 1 } }
        }
        with_parameters_in_another_order: Page<Review, User> {
            #[derive(Object)]
            pub struct Page<A: ObjectType, B: ObjectType> { a: Vec<A>, b: Vec<B> }
            #[resolvers]
            impl<B: ObjectType, A: ObjectType> Page<A, B> { fn found(&self) -> i32 { 1 } }
        }
        with_a_bound_that_is_not_needed: Page<Review> {
            #[derive(Object)]
            pub struct Page<T: ObjectType> { items: Vec<T> }
            #[resolvers]
            impl<T> Page<T> where T: ObjectType + 'static, Vec<T>: OutputType, Self: Sized + Send { fn found(&self) -> i32 { 1 } }
        }
        of_a_struct_with_nothing_in_it: Page<2> {
            #[derive(Object)]
            pub struct Page<const N: usize>;
            #[resolvers]
            impl<const N: usize> Page<N> { fn found(&self) -> i32 { N as i32 } }
        }
        of_a_struct_that_ends_with_a_where: Page<2> {
            #[derive(Object)]
            pub struct Page<const N: usize> where [(); N]: Sized;
            #[resolvers]
            impl<const N: usize> Page<N> where [(); N]: Sized { fn found(&self) -> i32 { N as i32 } }
        }
        with_empty_brackets: Page<> {
            #[derive(Object)]
            pub struct Page<> { x: i32 }
            #[resolvers]
            impl<> Page<> { async fn found(all: Vec<&Self>) -> Vec<i32> { vec![1; all.len()] } }
        }
        with_a_comma_at_the_end: Page<Review> {
            #[derive(Object)]
            pub struct Page<T: ObjectType,> { items: Vec<T> }
            #[resolvers]
            impl<T: ObjectType,> Page<T,> { fn found(&self) -> i32 { 1 } }
        }
        with_a_batch_and_a_comma_at_the_end: Page<Review> {
            #[derive(Object)]
            pub struct Page<T: ObjectType> { items: Vec<T> }
            #[resolvers]
            impl<T: ObjectType> Page<T> { async fn found(all: Vec<&Page<T,>>) -> Vec<i32> { vec![1; all.len()] } }
        }
        with_a_batch_and_no_comma_at_the_end: Page<Review> {
            #[derive(Object)]
            pub struct Page<T: ObjectType> { items: Vec<T> }
            #[resolvers]
            impl<T: ObjectType> Page<T,> { async fn found(all: Vec<&Page<T>>) -> Vec<i32> { vec![1; all.len()] } }
        }
        of_a_function: Page<fn(i32) -> Vec<i32>> {
            #[derive(Object)]
            #[graphql(name = "Called")]
            pub struct Page<F: Fn(i32) -> Vec<i32> + Send + Sync + 'static = fn(i32) -> Vec<i32>> { #[graphql(skip)] f: F, x: i32 }
            #[resolvers]
            impl<F> Page<F> where F: Fn(i32) -> Vec<i32> + Send + Sync + 'static { fn found(&self) -> i32 { (self.f)(1)[0] } }
        }
        of_a_list_that_is_bounded_and_not_what_is_in_it: Page<i32> {
            pub trait Kept: Send + Sync + 'static {}
            impl Kept for Vec<i32> {}
            #[derive(Object)]
            #[graphql(name = "Kept")]
            pub struct Page<T> where Vec<T>: Kept { #[graphql(skip)] items: Vec<T>, x: i32 }
            #[resolvers]
            impl<T: 'static> Page<T> where Vec<T>: Kept { async fn found(all: Vec<&Self>) -> Vec<i32> { all.iter().map(|page| page.items.len() as i32).collect() } }
        }
    }
}

// ---- From a `macro_rules!` --------------------------------------------------------------

/// A struct and its block that a `macro_rules!` writes, with the parameters, their bounds
/// and the type passed in as what each of them can be.
#[test]
fn from_a_macro() {
    macro_rules! list {
        ($(#[$meta:meta])* $name:ident<$t:ident: $bound:path, $n:ident: $of:ty = $size:literal>, $field:ident: $ty:ty, $row:ty, $life:lifetime, $default:expr) => {
            #[derive(Object)]
            $(#[$meta])*
            struct $name<$t: $bound, const $n: $of = $size> {
                $field: $ty,
                one: $t,
                again: Option<Box<$row>>,
                itself: Vec<Self>,
            }

            #[resolvers]
            impl<$t: $bound, const $n: $of> $row {
                fn first<$life>(&$life self, at: $of) -> Option<&$life $t> {
                    self.$field.get(at as usize)
                }

                fn lent<$life>(&self, #[graphql(default = $default)] n: i32, shelf: &$life Shelf<$t>) -> Vec<&$life $t> {
                    shelf.0.iter().take(n as usize).collect()
                }

                async fn batch(all: Vec<&$row>, n: i32) -> Vec<i32> {
                    vec![n + all.len() as i32; all.len()]
                }

                async fn size(&self, by: i32) -> i32 {
                    $n as i32 * by
                }
            }
        };
    }
    list!(#[graphql(name = "{T}List")] List<T: ObjectType, N: u32 = 3>, items: Vec<T>, List<T, N>, 'a, 1 + 1);

    // The same once more through another macro, token by token.
    macro_rules! tokens {
        ([$($declared:tt)*] [$($given:tt)*] $of:ident: $bound:tt, $ty:ty) => {
            #[derive(Object)]
            struct Tokens<$($declared)*> where $of: $bound, $ty: Clone {
                items: Vec<$ty>,
            }

            #[resolvers]
            impl<$($declared)*> Tokens<$($given)*> where $of: $bound, $ty: Clone {
                fn last(&self) -> Option<&$ty> {
                    self.items.last()
                }

                async fn count(all: Vec<&Tokens<$($given)*>>) -> Vec<i32> {
                    all.iter().map(|one| one.items.len() as i32).collect()
                }
            }
        };
    }
    macro_rules! again {
        ($ty:ty, $($rest:tt)*) => { tokens! { $($rest)* $ty } };
    }
    again!(Arc<T>, [T, const N: usize] [T, N] T: ObjectType,);

    #[derive(Object)]
    struct Query {
        list: List<Review>,
        tokens: Tokens<User, 1>,
    }

    let schema = schema::<Query>();
    assert_eq!(
        printed(&schema, "ReviewList"),
        "type ReviewList {
  items: [Review!]!
  one: Review!
  again: ReviewList
  itself: [ReviewList!]!
  first(at: Int!): Review
  lent(n: Int! = 2): [Review!]!
  batch(n: Int!): Int!
  size(by: Int!): Int!
}"
    );
    assert_eq!(
        printed(&schema, "UserTokens"),
        "type UserTokens {
  items: [User!]!
  last: User
  count: Int!
}"
    );
    let root = Query { list: List { items: vec![review(1), review(2)], one: review(3), again: None, itself: vec![] }, tokens: Tokens { items: vec![Arc::new(user("ann"))] } };
    let context = Context::new().with(Shelf((5..9).map(review).collect()));
    let document = "{ list { one { stars } first(at: 1) { stars } lent { stars } batch(n: 1) size(by: 2) } tokens { last { name } count } }";
    assert_eq!(
        ask_with(root, &context, document),
        concat!(r#"{"data":{"list":{"one":{"stars":3},"first":{"stars":2},"lent":[{"stars":5},{"stars":6}],"batch":2,"size":6},"#, r#""tokens":{"last":{"name":"ann"},"count":1}}}"#)
    );
}
