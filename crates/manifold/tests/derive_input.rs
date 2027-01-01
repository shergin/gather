//! `derive(InputObject)`: what each option and each type of a field makes in the schema, and
//! how what a request gives is read as the struct.

mod derive_kit;

use derive_kit::*;
use manifold::{Enum, INT, Id, InputObject, InputObjectType, InputType, Object, ObjectType, OutputType, Schema, SchemaBuilder, Type, Value, object_type, resolvers};

#[derive(Enum, Clone, Copy, Debug, PartialEq)]
enum Order {
    Newest,
    MostRead,
}

const ORDER: &str = "enum Order {\n  NEWEST\n  MOST_READ\n}";

/// The schema of the input object `T`, without what else there is.
#[track_caller]
fn check_input<T: InputObjectType>(expected: &str) {
    let written = with::<T>().unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(written.trim_start_matches("type Query {\n  x: Int!\n}").trim(), expected.trim());
}

/// What is wrong with a schema that has the input object `T`.
#[track_caller]
fn mistake_of<T: InputObjectType>() -> String {
    with::<T>().expect_err("the schema is wrong")
}

fn with<T: InputObjectType>() -> Result<String, String> {
    #[derive(Object)]
    struct Query {
        x: i32,
    }
    let _ = Query { x: 0 }.x;
    let mut b = Schema::builder();
    b.register::<Query>();
    b.register_input_object::<T>();
    b.build().map(|schema| schema.definition().to_string()).map_err(|error| error.to_string())
}

fn object(fields: &[(&str, Value)]) -> Value {
    Value::Object(fields.iter().map(|(name, value)| ((*name).into(), value.clone())).collect())
}

#[test]
fn the_example_of_the_readme() {
    use manifold::{Args, Arguments, Enum, Flow, InputObject, Object, Scalar, ScalarType, Sink, Value, resolvers};

    /// What a list is sorted by.
    #[derive(Enum, Clone, Copy, PartialEq)]
    enum Order {
        Shortest,
        /// By the letters of the title.
        ByTitle,
        #[graphql(name = "ABC", deprecated = "use `BY_TITLE`")]
        Alphabet,
    }

    /// A whole number of cents.
    #[derive(Scalar, Clone, PartialEq, PartialOrd)]
    struct Cents(i32);

    impl ScalarType for Cents {
        const NAME: &'static str = "Cents";

        fn read(value: &Value) -> Result<Cents, String> {
            value.as_i32().map(Cents).ok_or("it is not a whole number of cents".to_owned())
        }

        fn write(&self, sink: &mut Sink) -> Flow {
            sink.int(self.0.into())
        }
    }

    /// Which books are wanted.
    #[derive(InputObject)]
    struct Filter {
        #[graphql(default = 0)]
        min_price: Cents,
        /// A word that the title has.
        word: Option<String>,
        not: Option<Box<Filter>>,
    }

    #[derive(Arguments)]
    struct Search {
        filter: Option<Filter>,
        #[graphql(default = Order::Shortest)]
        order: Order,
        /// How many of them at most.
        #[graphql(default = 10)]
        first: u32,
    }

    #[derive(Object)]
    struct Book {
        title: String,
        price: Cents,
    }

    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        books: Vec<Book>,
    }

    impl Filter {
        fn takes(&self, book: &Book) -> bool {
            book.price >= self.min_price && self.word.as_ref().is_none_or(|word| book.title.contains(word)) && self.not.as_ref().is_none_or(|not| !not.takes(book))
        }
    }

    #[resolvers]
    impl Query {
        fn books(&self, Args(search): Args<Search>) -> Vec<&Book> {
            let wanted = |book: &&Book| search.filter.as_ref().is_none_or(|filter| filter.takes(book));
            let mut books: Vec<&Book> = self.books.iter().filter(wanted).collect();
            match search.order {
                Order::Shortest => books.sort_by_key(|book| book.title.len()),
                Order::ByTitle | Order::Alphabet => books.sort_by_key(|book| &book.title),
            }
            books.truncate(search.first as usize);
            books
        }
    }

    check_schema::<Query>(
        r#"
type Query {
  books(
    filter: Filter
    order: Order! = SHORTEST
    """How many of them at most."""
    first: Int! = 10
  ): [Book!]!
}

type Book {
  title: String!
  price: Cents!
}

"""A whole number of cents."""
scalar Cents

"""Which books are wanted."""
input Filter {
  minPrice: Cents! = 0
  """A word that the title has."""
  word: String
  not: Filter
}

"""What a list is sorted by."""
enum Order {
  SHORTEST
  """By the letters of the title."""
  BY_TITLE
  ABC @deprecated(reason: "use `BY_TITLE`")
}"#,
    );
    let book = |title: &str, price| Book { title: title.to_owned(), price: Cents(price) };
    let query = || Query { books: vec![book("Notes on it", 5), book("Zoo", 3), book("Notes", 9)] };
    check(query(), "{ books { title price } }", r#"{"books":[{"title":"Zoo","price":3},{"title":"Notes","price":9},{"title":"Notes on it","price":5}]}"#);
    check(
        query(),
        r#"{ books(filter: {minPrice: 4, not: {word: "it"}}) { title } abc: books(order: ABC, first: 1) { title } }"#,
        r#"{"books":[{"title":"Notes"}],"abc":[{"title":"Notes"}]}"#,
    );
}

// ---- Options ----------------------------------------------------------------------------

#[test]
fn names() {
    #[derive(InputObject, Debug, PartialEq)]
    #[graphql(name = "Where")]
    #[allow(non_snake_case)]
    struct Filter {
        plain: i32,
        min_length: i32,
        a_b_c: i32,
        line_2: i32,
        trailing_: i32,
        _hidden: i32,
        camelAlready: i32,
        r#type: i32,
        #[graphql(name = "URL")]
        address: i32,
        #[graphql(name = r"kept_as_it_is")]
        other: i32,
    }
    check_input::<Filter>(
        "
input Where {
  plain: Int!
  minLength: Int!
  aBC: Int!
  line2: Int!
  trailing: Int!
  _hidden: Int!
  camelAlready: Int!
  type: Int!
  URL: Int!
  kept_as_it_is: Int!
}",
    );
    let names = ["plain", "minLength", "aBC", "line2", "trailing", "_hidden", "camelAlready", "type", "URL", "kept_as_it_is"];
    let given: Vec<_> = names.iter().zip(1..).map(|(name, number)| (*name, Value::from(number))).collect();
    let read = <Filter as InputType>::read(Some(&object(&given)));
    assert_eq!(read, Ok(Filter { plain: 1, min_length: 2, a_b_c: 3, line_2: 4, trailing_: 5, _hidden: 6, camelAlready: 7, r#type: 8, address: 9, other: 10 }));

    #[derive(InputObject)]
    #[allow(non_camel_case_types, dead_code)]
    struct r#in {
        x: i32,
    }
    assert_eq!(<r#in as InputObjectType>::NAME, "in");
}

#[test]
fn descriptions_and_deprecations() {
    /// Which posts are wanted.
    ///
    /// All of what is said has to hold.
    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Filter {
        /// A word that the title has.
        word: Option<String>,
        #[doc = "In an attribute."]
        #[graphql(deprecated = "say \"word\"", name = "text")]
        old: Option<String>,
        /** In a block. */
        #[graphql(deprecated, default = 3)]
        older: i32,
        // No documentation.
        plain: Option<i32>,
    }
    check_input::<Filter>(
        r#"
"""
Which posts are wanted.

All of what is said has to hold.
"""
input Filter {
  """A word that the title has."""
  word: String
  """In an attribute."""
  text: String @deprecated(reason: "say \"word\"")
  """In a block."""
  older: Int! = 3 @deprecated(reason: "No longer supported")
  plain: Int
}"#,
    );
}

/// A `description` stands in place of the documentation, of the struct and of a field.
#[test]
fn descriptions_that_are_not_the_documentation() {
    /// For who reads the code.
    #[derive(InputObject)]
    #[graphql(description = "For who reads the schema.")]
    #[allow(dead_code)]
    struct Filter {
        /// For who reads the code.
        #[graphql(description = "Said.", default = 3)]
        said: i32,
        #[graphql(name = "other", description = "Alone.", deprecated)]
        alone: Option<i32>,
        /// For who reads the code.
        #[graphql(description = "")]
        silent: Option<i32>,
        /// For both.
        documented: Option<i32>,
    }
    check_input::<Filter>(
        r#"
"""For who reads the schema."""
input Filter {
  """Said."""
  said: Int! = 3
  """Alone."""
  other: Int @deprecated(reason: "No longer supported")
  silent: Int
  """For both."""
  documented: Int
}"#,
    );

    /// For who reads the code.
    #[derive(InputObject)]
    #[graphql(description = "")]
    #[allow(dead_code)]
    struct Quiet {
        x: Option<i32>,
    }
    check_input::<Quiet>("input Quiet {\n  x: Int\n}");
}

#[test]
fn defaults() {
    #[derive(InputObject, Debug, PartialEq)]
    struct Range {
        #[graphql(default = -1)]
        from: i32,
        to: Option<i32>,
    }

    #[derive(InputObject, Debug, PartialEq)]
    struct Filter {
        #[graphql(default = 1 << 4, name = "size")]
        length: i32,
        #[graphql(default = 0.5)]
        ratio: f64,
        #[graphql(default = "a, \"b\"")]
        word: String,
        #[graphql(default = "me")]
        author: Id,
        #[graphql(default = true)]
        open: bool,
        #[graphql(default = Order::MostRead)]
        order: Order,
        #[graphql(default = vec![Order::Newest, Order::MostRead])]
        orders: Vec<Order>,
        #[graphql(default = object(&[("to", 5.into())]))]
        range: Range,
        #[graphql(default = vec![object(&[]), object(&[("from", 2.into())])])]
        ranges: Vec<Range>,
        #[graphql(default = None::<i32>)]
        nothing: Option<i32>,
        #[graphql(default = Self::LIMIT)]
        limit: u32,
    }
    impl Filter {
        const LIMIT: i32 = 7;
    }

    #[derive(Object)]
    struct Query {
        x: i32,
    }
    #[resolvers]
    impl Query {
        fn filter(&self, #[graphql(default = object(&[]))] filter: Filter) -> String {
            format!("{} {filter:?}", self.x)
        }
    }
    impl Clone for Filter {
        fn clone(&self) -> Filter {
            let range = |range: &Range| Range { ..*range };
            Filter { word: self.word.clone(), author: self.author.clone(), orders: self.orders.clone(), range: range(&self.range), ranges: self.ranges.iter().map(range).collect(), ..*self }
        }
    }

    check_input::<Filter>(&format!(
        r#"
input Filter {{
  size: Int! = 16
  ratio: Float! = 0.5
  word: String! = "a, \"b\""
  author: ID! = "me"
  open: Boolean! = true
  order: Order! = MOST_READ
  orders: [Order!]! = [NEWEST, MOST_READ]
  range: Range! = {{to: 5}}
  ranges: [Range!]! = [{{}}, {{from: 2}}]
  nothing: Int = null
  limit: Int! = 7
}}

{ORDER}

input Range {{
  from: Int! = -1
  to: Int
}}"#
    ));
    // The defaults that a default leaves to its own type are filled in as well.
    check(
        Query { x: 0 },
        "{ filter }",
        r#"{"filter":"0 Filter { length: 16, ratio: 0.5, word: \"a, \\\"b\\\"\", author: Id(\"me\"), open: true, order: MostRead, orders: [Newest, MostRead], range: Range { from: -1, to: Some(5) }, ranges: [Range { from: -1, to: None }, Range { from: 2, to: None }], nothing: None, limit: 7 }"}"#,
    );
}

#[test]
fn a_default_of_another_type() {
    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Filter {
        #[graphql(default = "one")]
        number: i32,
        #[graphql(default = 1)]
        order: Order,
        #[graphql(default = None::<i32>)]
        needed: i32,
    }
    assert_eq!(
        mistake_of::<Filter>(),
        "the default of input field `Filter.number` is `\"one\"`, which is not a value of `Int!`: a string is not a value of `Int`
the default of input field `Filter.order` is `1`, which is not a value of `Order!`: an integer is not a value of `Order`, an enum
the default of input field `Filter.needed` is `null`, which is not a value of `Int!`: `Int!` cannot be null"
    );
}

/// A field that is skipped is not in the schema, and may be of any type that has a default.
#[test]
fn a_skipped_field() {
    #[derive(Debug, Default, PartialEq)]
    struct Opaque(u8);

    #[derive(InputObject, Debug, PartialEq)]
    struct Filter {
        #[graphql(skip)]
        first: Opaque,
        word: String,
        /// Not in the schema either.
        #[graphql(skip)]
        last: Option<&'static str>,
    }
    check_input::<Filter>("input Filter {\n  word: String!\n}");
    assert_eq!(<Filter as InputType>::read(Some(&object(&[("word", "a".into())]))), Ok(Filter { first: Opaque(0), word: "a".to_owned(), last: None }));
}

// ---- What the schema refuses ------------------------------------------------------------

#[test]
fn an_input_object_without_fields() {
    #[derive(InputObject)]
    struct Empty {}

    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Skipped {
        #[graphql(skip)]
        x: i32,
    }
    assert_eq!(mistake_of::<Empty>(), "type `Empty` has no fields");
    assert_eq!(mistake_of::<Skipped>(), "type `Skipped` has no fields");
}

#[test]
fn two_fields_of_one_name() {
    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Filter {
        min_length: i32,
        #[graphql(name = "minLength")]
        length: i32,
    }
    assert_eq!(mistake_of::<Filter>(), "input field `Filter.minLength` is defined twice");
}

/// Two input objects of one name are said to be two Rust types, and nothing of the fields that
/// they have in common. So are an input object and a type of another kind.
#[test]
fn two_types_of_one_name() {
    #[derive(InputObject, Clone)]
    #[allow(dead_code)]
    struct Filter {
        size: i32,
        word: Option<String>,
    }
    #[derive(InputObject, Clone)]
    #[graphql(name = "Filter")]
    #[allow(dead_code)]
    struct Sieve {
        size: i32,
        word: Option<String>,
    }
    #[derive(Object)]
    #[graphql(name = "Filter")]
    #[allow(dead_code)]
    struct Tool {
        size: i32,
    }

    #[derive(Object)]
    struct Query;

    #[resolvers]
    impl Query {
        fn a(&self, filter: Filter, again: Option<Filter>) -> i32 {
            filter.size + again.map_or(0, |filter| filter.size)
        }

        fn b(&self, sieve: Sieve, sieves: Vec<Sieve>) -> i32 {
            sieve.size + sieves.len() as i32
        }
    }
    assert_eq!(mistake::<Query>(), two_rust_types::<Filter, Sieve>("Filter"));

    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<Tool>();
    let (sieve, tool) = (two_rust_types::<Filter, Sieve>("Filter"), two_rust_types::<Filter, Tool>("Filter"));
    assert_eq!(b.build().unwrap_err().to_string(), format!("{sieve}\n{tool}"));
}

/// One Rust type may be an object type and an input object, each under a name of its own. Under
/// one name the two are a type that is defined twice: there is no second Rust type to name.
#[test]
fn a_type_that_is_an_object_type_too() {
    #[derive(Object, InputObject)]
    #[allow(dead_code)]
    struct Size {
        width: i32,
        height: i32,
    }
    #[derive(Object)]
    #[allow(dead_code)]
    struct Query {
        size: Size,
    }
    let mut b = Schema::builder();
    b.register::<Query>();
    b.register_input_object::<Size>();
    assert_eq!(b.build().unwrap_err().to_string(), "type `Size` is defined twice\ntype `Size` is an object type, and cannot have input fields");
}

/// A field that has to be given cannot be deprecated: no request could do without it.
#[test]
fn a_required_field_that_is_deprecated() {
    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Filter {
        #[graphql(deprecated)]
        length: i32,
    }
    assert_eq!(mistake_of::<Filter>(), "input field `Filter.length` is required, and cannot be deprecated: make it nullable or give it a default first");
}

/// No request could give a value that has to have another of its type in it.
#[test]
fn a_type_that_needs_itself() {
    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Endless {
        next: Box<Endless>,
    }
    assert_eq!(mistake_of::<Endless>(), "input object `Endless` has no value that ends: giving it one needs another of it, without end");
}

/// An unsigned number and an identifier, which are given as they are.
#[test]
fn defaults_of_the_types_of_their_own() {
    #[derive(InputObject, Clone, Debug)]
    #[allow(dead_code)]
    struct Filter {
        #[graphql(default = 7u32)]
        limit: u32,
        #[graphql(default = Id::from("a \"b\""))]
        author: Id,
        #[graphql(default = vec![Id::from("1"), Id::from("2")])]
        others: Vec<Id>,
    }
    #[derive(Object)]
    struct Query {
        x: i32,
    }
    #[resolvers]
    impl Query {
        fn filter(&self, filter: Filter, #[graphql(default = u32::MIN)] skip: u32, #[graphql(default = Some(Id::from("c")))] after: Option<Id>) -> String {
            format!("{} {filter:?} {skip} {after:?}", self.x)
        }
    }
    check_schema::<Query>(
        r#"
type Query {
  x: Int!
  filter(filter: Filter!, skip: Int! = 0, after: ID = "c"): String!
}

input Filter {
  limit: Int! = 7
  author: ID! = "a \"b\""
  others: [ID!]! = ["1", "2"]
}"#,
    );
    check(Query { x: 0 }, "{ filter(filter: {}) }", r#"{"filter":"0 Filter { limit: 7, author: Id(\"a \\\"b\\\"\"), others: [Id(\"1\"), Id(\"2\")] } 0 Some(Id(\"c\"))"}"#);
    assert_eq!((Value::from(u32::MAX), Value::from(Id::from("1"))), (Value::Int("4294967295".into()), Value::String("1".into())));

    // `Int` has no more than 31 bits for a number that is not negative.
    #[derive(InputObject)]
    #[graphql(name = "Filter")]
    #[allow(dead_code)]
    struct TooLarge {
        #[graphql(default = u32::MAX)]
        limit: u32,
    }
    assert_eq!(mistake_of::<TooLarge>(), "the default of input field `Filter.limit` is `4294967295`, which is not a value of `Int!`: `4294967295` is not an integer of 32 bits");
}

/// The rows of an object type may be read from a request as well, as an input object of
/// another name.
#[test]
fn a_struct_that_is_an_object_type_too() {
    #[derive(InputObject)]
    #[graphql(name = "PointInput")]
    struct Point {
        x: i32,
    }
    impl ObjectType for Point {
        const NAME: &'static str = "Point";

        fn fields(schema: &mut SchemaBuilder, this: Type<manifold::Object<Point>>) {
            schema.field(this, "x", INT.non_null(), |point: &Point| point.x);
        }
    }
    impl OutputType for Point {
        type Kind = manifold::Object<Point>;

        fn ty(schema: &mut SchemaBuilder) -> Type<manifold::Object<Point>> {
            object_type::<Point>(schema)
        }
    }
    #[derive(Object)]
    struct Query {
        at: Point,
    }
    #[resolvers]
    impl Query {
        fn sum(&self, points: &[Point]) -> i32 {
            points.iter().map(|point| point.x).sum()
        }
    }
    check_schema::<Query>(
        "
type Query {
  at: Point!
  sum(points: [PointInput!]!): Int!
}

type Point {
  x: Int!
}

input PointInput {
  x: Int!
}",
    );
    check(Query { at: Point { x: 1 } }, "{ at { x } sum(points: [{x: 1}, {x: 2}]) }", r#"{"at":{"x":1},"sum":3}"#);
}

// ---- Reading ----------------------------------------------------------------------------

#[derive(InputObject, Clone, Debug)]
#[allow(dead_code)]
struct Filter {
    word: Option<String>,
    not: Option<Box<Filter>>,
    any: Option<Vec<Self>>,
    sort: Vec<Sort>,
}

#[derive(InputObject, Clone, Debug)]
#[allow(dead_code)]
struct Sort {
    by: Order,
    #[graphql(default = false)]
    down: bool,
    skip: Option<u32>,
}

#[derive(Object)]
struct Query {
    x: i32,
}

#[resolvers]
impl Query {
    fn one(&self, filter: Filter) -> String {
        format!("{filter:?}")
    }

    fn maybe(&self, filter: Option<Box<Filter>>) -> String {
        format!("{filter:?}")
    }

    fn list(&self, sort: &[Sort]) -> String {
        format!("{sort:?}")
    }

    async fn first(&self, sort: Vec<Option<Sort>>) -> Option<bool> {
        sort.into_iter().next()?.map(|sort| sort.down)
    }
}

const QUERY: Query = Query { x: 0 };

#[test]
fn input_objects_in_each_other() {
    check_schema::<Query>(&format!(
        "type Query {{
  x: Int!
  one(filter: Filter!): String!
  maybe(filter: Filter): String!
  list(sort: [Sort!]!): String!
  first(sort: [Sort]!): Boolean
}}

input Filter {{
  word: String
  not: Filter
  any: [Filter!]
  sort: [Sort!]!
}}

input Sort {{
  by: Order!
  down: Boolean! = false
  skip: Int
}}

{ORDER}"
    ));
    let one = r#"{sort: [], not: {word: "a", sort: {by: NEWEST}}, any: [{sort: [{by: MOST_READ, down: true, skip: 2}]}]}"#;
    let read = "Filter { word: None, not: Some(Filter { word: Some(\\\"a\\\"), not: None, any: None, sort: [Sort { by: Newest, down: false, skip: None }] }), any: Some([Filter { word: None, not: None, any: None, sort: [Sort { by: MostRead, down: true, skip: Some(2) }] }]), sort: [] }";
    check(QUERY, &format!("{{ x one(filter: {one}) }}"), &format!(r#"{{"x":0,"one":"{read}"}}"#));
    let json = r#"{"filter":{"sort":[],"not":{"word":"a","sort":{"by":"NEWEST"}},"any":[{"sort":[{"by":"MOST_READ","down":true,"skip":2}]}]}}"#;
    assert_eq!(ask_with(QUERY, "query ($filter: Filter!) { one(filter: $filter) }", Some(json)), format!(r#"{{"data":{{"one":"{read}"}}}}"#));
    // A variable at each level.
    let document = "query ($word: String, $sort: [Sort!]!, $down: Boolean!) { one(filter: {word: $word, sort: $sort}) first(sort: [{by: NEWEST, down: $down}]) }";
    assert_eq!(
        ask_with(QUERY, document, Some(r#"{"sort":[{"by":"NEWEST"}],"down":true}"#)),
        r#"{"data":{"one":"Filter { word: None, not: None, any: None, sort: [Sort { by: Newest, down: false, skip: None }] }","first":true}}"#
    );
    check(
        QUERY,
        "{ maybe null: maybe(filter: null) some: maybe(filter: {sort: []}) list(sort: []) one: list(sort: {by: NEWEST}) first(sort: [null]) }",
        r#"{"maybe":"None","null":"None","some":"Some(Filter { word: None, not: None, any: None, sort: [] })","list":"[]","one":"[Sort { by: Newest, down: false, skip: None }]","first":null}"#,
    );
}

/// What is wrong with a value in the document is said before anything runs, at the value or
/// at the object that lacks something.
#[test]
fn a_literal_that_is_wrong() {
    let of = |document| refused(QUERY, document, None);
    assert_eq!(of("{ one }"), "Validation: 1:3: field `Query.one` needs its argument `filter`");
    assert_eq!(of("{ one(filter: {}) }"), "Validation: 1:15: `{}` is not a value of `Filter!`: field `sort` of `Filter` is required");
    assert_eq!(of("{ one(filter: 1) }"), "Validation: 1:15: `1` is not a value of `Filter!`: an integer is not a value of `Filter`, an input object");
    assert_eq!(of("{ one(filter: {sort: null}) }"), "Validation: 1:22: `{sort: null}` is not a value of `Filter!`: in field `sort`, `[Sort!]!` cannot be null");
    assert_eq!(of("{ one(filter: {sort: [], length: 1}) }"), "Validation: 1:34: `{sort: [], length: 1}` is not a value of `Filter!`: `Filter` has no field `length`");
    assert_eq!(
        of(r#"{ one(filter: {sort: [{by: NEWEST}, {by: "NEWEST"}]}) }"#),
        r#"Validation: 1:42: `{sort: [{by: NEWEST}, {by: "NEWEST"}]}` is not a value of `Filter!`: in field `sort`, in item 2, in field `by`, a string is not a value of `Order`, an enum"#
    );
    assert_eq!(of("{ list(sort: {by: OLDEST}) }"), "Validation: 1:19: `{by: OLDEST}` is not a value of `[Sort!]!`: in field `by`, `Order` has no value `OLDEST`");
}

/// The same is said of a variable, at its definition.
#[test]
fn a_variable_that_is_wrong() {
    let of = |variables| refused(QUERY, "query ($f: Filter!) { one(filter: $f) }", Some(variables));
    assert_eq!(of("{}"), "Variables: 1:8: variable `$f` of type `Filter!` is given no value");
    assert_eq!(of(r#"{"f":{}}"#), "Variables: 1:8: variable `$f`: `{}` is not a value of `Filter!`: field `sort` of `Filter` is required");
    assert_eq!(of(r#"{"f":[]}"#), "Variables: 1:8: variable `$f`: `[]` is not a value of `Filter!`: a list is not a value of `Filter`, an input object");
    assert_eq!(of(r#"{"f":{"sort":null}}"#), "Variables: 1:8: variable `$f`: `{sort: null}` is not a value of `Filter!`: in field `sort`, `[Sort!]!` cannot be null");
    assert_eq!(
        of(r#"{"f":{"sort":[{"by":"OLDEST"}]}}"#),
        r#"Variables: 1:8: variable `$f`: `{sort: [{by: "OLDEST"}]}` is not a value of `Filter!`: in field `sort`, in item 1, in field `by`, `Order` has no value `OLDEST`"#
    );
}

/// What the schema takes and the Rust type does not is an error of the field, with the way
/// to it.
#[test]
fn a_value_that_the_rust_type_refuses() {
    assert_eq!(
        ask(QUERY, "{ x first(sort: [{by: NEWEST, skip: 0}, {by: NEWEST, skip: -1}]) }"),
        r#"{"errors":[{"message":"argument `sort`: in item 2, in field `skip`, it is not an integer of 32 bits that is not negative","locations":[{"line":1,"column":5}],"path":["first"]}],"data":{"x":0,"first":null}}"#
    );
}

/// What reads a value by hand, outside of a request, says what is wrong too.
#[test]
fn a_value_read_by_hand() {
    let read = |value: Option<&Value>| <Sort as InputType>::read(value).map(|sort| (sort.by, sort.down, sort.skip));
    assert_eq!(read(None), Err("it is not a value of `Sort`".to_owned()));
    assert_eq!(read(Some(&vec![1].into())), Err("it is not a value of `Sort`".to_owned()));
    // The defaults are the schema's to fill in.
    assert_eq!(read(Some(&object(&[("by", Order::Newest.into())]))), Err("in field `down`, it is not true or false".to_owned()));
    assert_eq!(read(Some(&object(&[("by", Order::Newest.into()), ("down", true.into())]))), Ok((Order::Newest, true, None)));
}

/// The input object is added once, whatever refers to it.
#[test]
fn an_input_object_is_registered_once() {
    let mut b = Schema::builder();
    let first = b.register_input_object::<Filter>();
    let second = <Filter as InputType>::ty(&mut b);
    let third = <Option<Vec<Box<Filter>>> as InputType>::ty(&mut b);
    assert_eq!((first.id(), first.id()), (second.id(), third.id()));
    assert_eq!((second.written(), third.written()), (first.written().non_null(), first.written().non_null().list()));
}

// ---- What Rust lets one write -----------------------------------------------------------

/// Visibilities, attributes, conditions, and fields named as what the macro writes is.
#[test]
fn how_an_input_object_may_be_written() {
    #[derive(Clone, Debug, Default, manifold::InputObject, PartialEq)]
    #[repr(C)]
    #[must_use]
    pub(crate) struct Written
    where
        i32: Copy,
    {
        pub open: i32,
        pub(crate) krate: i32,
        #[cfg(not(test))]
        gone: NoSuchType,
        #[cfg(test)]
        #[cfg_attr(test, graphql(name = "conditional"))]
        here: i32,
        #[allow(clippy::struct_field_names)]
        #[rustfmt::skip]
        schema: Option<Vec<Option<i32>>,>,
        this: i32,
        object: i32,
        ty: i32,
        value: i32,
        wrong: i32,
        // No comma after the last.
        read: i32,
    }
    let numbers = ["open", "krate", "conditional", "this", "object", "ty", "value", "wrong", "read"];
    let given: Vec<_> = numbers.iter().zip(1..).map(|(name, number)| (*name, Value::from(number))).collect();
    let read = <Written as InputType>::read(Some(&object(&given)));
    assert_eq!(read, Ok(Written { open: 1, krate: 2, here: 3, schema: None, this: 4, object: 5, ty: 6, value: 7, wrong: 8, read: 9 }));
    check_input::<Written>(
        "
input Written {
  open: Int!
  krate: Int!
  conditional: Int!
  schema: [Int]
  this: Int!
  object: Int!
  ty: Int!
  value: Int!
  wrong: Int!
  read: Int!
}",
    );
}
