//! `derive(Scalar)`: a type that reads and writes itself, as the type of a field and of an
//! argument. What it does not read is refused with the request.

mod derive_kit;

use std::sync::Arc;

use derive_kit::*;
use manifold::{Args, Arguments, Flow, InputObject, InputType, Object, OutputType, Scalar, ScalarType, Schema, Sink, Value, resolvers};

/// A whole number of cents.
#[derive(Scalar, Clone, Debug, PartialEq)]
struct Cents(i64);

impl ScalarType for Cents {
    const NAME: &'static str = "Cents";

    fn read(value: &Value) -> Result<Cents, String> {
        value.as_i32().map(|cents| Cents(cents.into())).ok_or_else(|| format!("{value} is no whole number of cents"))
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.int(self.0)
    }
}

// A word, read from a string and written as one.
#[derive(Scalar, Clone, Debug)]
enum Word {
    Empty,
    Letters { text: String },
}

impl ScalarType for Word {
    const NAME: &'static str = "Word";

    fn read(value: &Value) -> Result<Word, String> {
        match value.as_str() {
            Some("") => Ok(Word::Empty),
            Some(text) if text.chars().all(char::is_alphabetic) => Ok(Word::Letters { text: text.to_owned() }),
            Some(_) => Err("a word is letters".to_owned()),
            None => Err("a word is a string".to_owned()),
        }
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        match self {
            Word::Empty => sink.str(""),
            Word::Letters { text } => sink.str(text),
        }
    }
}

/// A place, read from an object or from a list of two numbers, and written as JSON.
#[derive(Scalar, Clone, Debug)]
struct Point {
    x: i32,
    y: i32,
}

impl ScalarType for Point {
    const NAME: &'static str = "Point";

    fn read(value: &Value) -> Result<Point, String> {
        let number = |value: Option<&Value>, name| value.and_then(Value::as_i32).ok_or(format!("a point has a number `{name}`"));
        match value.as_list() {
            Some(list) => Ok(Point { x: number(list.first(), "x")?, y: number(list.get(1), "y")? }),
            None => Ok(Point { x: number(value.get("x"), "x")?, y: number(value.get("y"), "y")? }),
        }
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.json(&format!(r#"{{"x":{},"y":{}}}"#, self.x, self.y))
    }
}

const CENTS: &str = "\"\"\"A whole number of cents.\"\"\"\nscalar Cents";
const POINT: &str = "\"\"\"A place, read from an object or from a list of two numbers, and written as JSON.\"\"\"\nscalar Point";

fn word(text: &str) -> Word {
    Word::Letters { text: text.to_owned() }
}

// ---- Going out --------------------------------------------------------------------------

#[test]
fn as_a_field_and_as_what_a_method_returns() {
    #[derive(Object)]
    struct Query {
        price: Cents,
        words: Vec<Option<Word>>,
        place: Option<Box<Point>>,
        shared: Arc<Cents>,
    }

    #[resolvers]
    impl Query {
        fn lent(&self) -> &Cents {
            &self.price
        }

        async fn made(&self) -> Cents {
            Cents(self.price.0 + 1)
        }

        fn maybe(&self) -> Option<&Cents> {
            None
        }

        fn list(&self) -> Vec<Cents> {
            vec![Cents(1), Cents(2)]
        }

        fn right(&self) -> Result<Point, String> {
            Ok(Point { x: 3, y: 4 })
        }

        fn wrong(&self) -> Result<Option<Cents>, String> {
            Err("no price".to_owned())
        }
    }
    check_schema::<Query>(&format!(
        "type Query {{
  price: Cents!
  words: [Word]!
  place: Point
  shared: Cents!
  lent: Cents!
  made: Cents!
  maybe: Cents
  list: [Cents!]!
  right: Point!
  wrong: Cents
}}

{CENTS}

scalar Word

{POINT}"
    ));
    let query = || Query { price: Cents(250), words: vec![Some(word("a")), None, Some(Word::Empty)], place: Some(Box::new(Point { x: 1, y: -2 })), shared: Arc::new(Cents(7)) };
    check(
        query(),
        "{ price words place shared lent made maybe list right }",
        r#"{"price":250,"words":["a",null,""],"place":{"x":1,"y":-2},"shared":7,"lent":250,"made":251,"maybe":null,"list":[1,2],"right":{"x":3,"y":4}}"#,
    );
    assert_eq!(ask(query(), "{ wrong }"), r#"{"errors":[{"message":"no price","locations":[{"line":1,"column":3}],"path":["wrong"]}],"data":{"wrong":null}}"#);
}

/// A scalar is written as any leaf there is.
#[test]
fn written_as_each_leaf() {
    #[derive(Scalar, Clone, Copy)]
    enum Any {
        Str,
        Int,
        Float,
        Bool,
        Json,
        Null,
        Error,
    }

    impl ScalarType for Any {
        const NAME: &'static str = "Any";

        fn read(_: &Value) -> Result<Any, String> {
            Ok(Any::Null)
        }

        fn write(&self, sink: &mut Sink) -> Flow {
            match self {
                Any::Str => sink.str("s\""),
                Any::Int => sink.int(1 << 40),
                Any::Float => sink.float(0.5),
                Any::Bool => sink.bool(true),
                Any::Json => sink.json(r#"{"a":[1,null]}"#),
                Any::Null => sink.null(),
                Any::Error => sink.error("not today"),
            }
        }
    }

    #[derive(Object)]
    struct Query {
        all: Vec<Option<Any>>,
        one: Option<Any>,
    }
    let all = [Any::Str, Any::Int, Any::Float, Any::Bool, Any::Json, Any::Null].map(Some).to_vec();
    assert_eq!(
        ask(Query { all, one: Some(Any::Error) }, "{ all one }"),
        r#"{"errors":[{"message":"not today","locations":[{"line":1,"column":7}],"path":["one"]}],"data":{"all":["s\"",1099511627776,0.5,true,{"a":[1,null]},null],"one":null}}"#
    );
}

// ---- Coming in --------------------------------------------------------------------------

#[derive(InputObject, Clone, Debug)]
#[allow(dead_code)]
struct Offer {
    price: Cents,
    #[graphql(default = 5)]
    fee: Cents,
    words: Option<Vec<Word>>,
}

#[derive(Arguments, Debug)]
#[allow(dead_code)]
struct Between {
    #[graphql(default = vec![0, 0])]
    from: Point,
    to: Option<Point>,
}

#[derive(Object)]
struct Query {
    x: i32,
}

#[resolvers]
impl Query {
    fn price(&self, price: Cents) -> Cents {
        price
    }

    fn maybe(&self, price: Option<Cents>) -> String {
        format!("{price:?}")
    }

    fn list(&self, prices: &[Cents]) -> String {
        format!("{prices:?}")
    }

    fn fee(&self, #[graphql(default = 3)] fee: Cents) -> Cents {
        fee
    }

    fn word(&self, word: Word) -> Word {
        word
    }

    fn place(&self, at: Option<Point>) -> Option<Point> {
        at
    }

    fn offer(&self, offer: Offer) -> String {
        format!("{offer:?}")
    }

    fn between(&self, args: Args<Between>) -> String {
        format!("{:?}", args.0)
    }
}

const QUERY: Query = Query { x: 0 };

#[test]
fn as_an_argument() {
    check_schema::<Query>(&format!(
        "type Query {{
  x: Int!
  price(price: Cents!): Cents!
  maybe(price: Cents): String!
  list(prices: [Cents!]!): String!
  fee(fee: Cents! = 3): Cents!
  word(word: Word!): Word!
  place(at: Point): Point
  offer(offer: Offer!): String!
  between(from: Point! = [0, 0], to: Point): String!
}}

{CENTS}

scalar Word

{POINT}

input Offer {{
  price: Cents!
  fee: Cents! = 5
  words: [Word!]
}}"
    ));
    check(
        QUERY,
        r#"{ price(price: 4) maybe some: maybe(price: 1) null: maybe(price: null) list(prices: [1, 2]) fee
            word(word: "ab") none: word(word: "") place(at: {x: 1, y: 2}) pair: place(at: [3, 4])
            offer(offer: {price: 1, words: ["a"]}) between(to: [1, 2]) }"#,
        r#"{"price":4,"maybe":"None","some":"Some(Cents(1))","null":"None","list":"[Cents(1), Cents(2)]","fee":3,"word":"ab","none":"","place":{"x":1,"y":2},"pair":{"x":3,"y":4},"offer":"Offer { price: Cents(1), fee: Cents(5), words: Some([Letters { text: \"a\" }]) }","between":"Between { from: Point { x: 0, y: 0 }, to: Some(Point { x: 1, y: 2 }) }"}"#,
    );
}

/// A scalar whose only place is an argument is described as well.
#[test]
fn a_scalar_that_is_only_read() {
    #[derive(Object)]
    struct Query {
        x: i32,
    }

    #[resolvers]
    impl Query {
        fn is_free(&self, price: Cents) -> bool {
            price == Cents(0)
        }
    }
    check_schema::<Query>(&format!("type Query {{\n  x: Int!\n  isFree(price: Cents!): Boolean!\n}}\n\n{CENTS}"));
    check(Query { x: 1 }, "{ x isFree(price: 0) }", r#"{"x":1,"isFree":true}"#);
}

#[test]
fn as_a_variable() {
    let document = "query ($c: Cents!, $l: [Cents!]!, $w: Word!, $p: Point, $o: Offer!) { price(price: $c) list(prices: $l) word(word: $w) place(at: $p) offer(offer: $o) }";
    assert_eq!(
        ask_with(QUERY, document, Some(r#"{"c":1,"l":[2,3],"w":"b","p":{"y":5,"x":4},"o":{"price":6}}"#)),
        r#"{"data":{"price":1,"list":"[Cents(2), Cents(3)]","word":"b","place":{"x":4,"y":5},"offer":"Offer { price: Cents(6), fee: Cents(5), words: None }"}}"#
    );
    // A default of a variable is a value of the scalar too.
    check(QUERY, "query ($c: Cents! = 9) { price(price: $c) }", r#"{"price":9}"#);
}

/// A value in the document is held to `read` before anything runs, wherever it stands, and
/// what `read` says is the error, at the value.
#[test]
fn a_literal_that_is_not_read() {
    let of = |document| refused(QUERY, document, None);
    assert_eq!(of("{ price(price: 1.5) }"), "Validation: 1:16: `1.5` is not a value of `Cents!`: 1.5 is no whole number of cents");
    assert_eq!(of("{ list(prices: [1, RED]) }"), "Validation: 1:20: `[1, RED]` is not a value of `[Cents!]!`: in item 2, RED is no whole number of cents");
    assert_eq!(of("{ word(word: 1) }"), "Validation: 1:14: `1` is not a value of `Word!`: a word is a string");
    assert_eq!(of(r#"{ word(word: "a b") }"#), r#"Validation: 1:14: `"a b"` is not a value of `Word!`: a word is letters"#);
    assert_eq!(of("{ place(at: {x: 1}) }"), "Validation: 1:13: `{x: 1}` is not a value of `Point`: a point has a number `y`");
    assert_eq!(
        of(r#"{ offer(offer: {price: 1, words: ["a", "1"]}) }"#),
        r#"Validation: 1:40: `{price: 1, words: ["a", "1"]}` is not a value of `Offer!`: in field `words`, in item 2, a word is letters"#
    );
    assert_eq!(of("{ between(to: 3) }"), "Validation: 1:15: `3` is not a value of `Point`: a point has a number `x`");
    assert_eq!(of("{ price(price: null) }"), "Validation: 1:16: `null` is not a value of `Cents!`: `Cents!` cannot be null");
    // Of all the values in a document each is an error.
    assert_eq!(
        of("{ price(price: true) word(word: 2) }"),
        "Validation: 1:16: `true` is not a value of `Cents!`: true is no whole number of cents; 1:33: `2` is not a value of `Word!`: a word is a string"
    );
    assert_eq!(of("query ($c: Cents! = 0.5) { price(price: $c) }"), "Validation: 1:21: `0.5` is not a value of `Cents!`: 0.5 is no whole number of cents");
}

/// So is the value of a variable, at the variable's definition.
#[test]
fn a_variable_that_is_not_read() {
    let price = |variables| refused(QUERY, "query ($c: Cents!) { x price(price: $c) }", Some(variables));
    assert_eq!(price(r#"{"c":"4"}"#), r#"Variables: 1:8: variable `$c`: `"4"` is not a value of `Cents!`: "4" is no whole number of cents"#);
    assert_eq!(price(r#"{"c":null}"#), "Variables: 1:8: variable `$c`: `null` is not a value of `Cents!`: `Cents!` cannot be null");
    let offer = |variables| refused(QUERY, "query ($o: Offer!) { offer(offer: $o) }", Some(variables));
    assert_eq!(
        offer(r#"{"o":{"price":1,"words":["a","b c"]}}"#),
        r#"Variables: 1:8: variable `$o`: `{price: 1, words: ["a", "b c"]}` is not a value of `Offer!`: in field `words`, in item 2, a word is letters"#
    );
}

/// What a value is that has a variable in it is known once the operation runs. It is held
/// to `read` then, and fails the field.
#[test]
fn a_value_with_a_variable_inside() {
    let ask = |variables| ask_with(QUERY, "query ($y: Int) { x place(at: {x: 1, y: $y}) }", Some(variables));
    assert_eq!(ask(r#"{"y":2}"#), r#"{"data":{"x":0,"place":{"x":1,"y":2}}}"#);
    assert_eq!(
        ask(r#"{"y":null}"#),
        r#"{"errors":[{"message":"argument `at`: a point has a number `y`","locations":[{"line":1,"column":21}],"path":["place"]}],"data":{"x":0,"place":null}}"#
    );
}

/// So is a default of the schema, when the schema is built.
#[test]
fn a_default_that_is_not_read() {
    #[derive(Object)]
    struct Query {
        x: i32,
    }

    #[derive(InputObject, Clone)]
    #[allow(dead_code)]
    struct Priced {
        #[graphql(default = "free")]
        price: Cents,
    }

    #[resolvers]
    impl Query {
        fn price(&self, #[graphql(default = true)] price: Cents, #[graphql(name = "of")] _: Priced) -> Cents {
            price
        }
    }
    let _ = Query { x: 0 }.x;
    assert_eq!(
        mistake::<Query>(),
        "the default of argument `Query.price(price:)` is `true`, which is not a value of `Cents!`: true is no whole number of cents
the default of input field `Priced.price` is `\"free\"`, which is not a value of `Cents!`: \"free\" is no whole number of cents"
    );
}

/// What reads a value by hand, outside of a request, says what is wrong too.
#[test]
fn a_value_read_by_hand() {
    assert_eq!(<Cents as InputType>::read(Some(&Value::from(3))), Ok(Cents(3)));
    assert_eq!(<Cents as InputType>::read(Some(&Value::Null)), Err("null is no whole number of cents".to_owned()));
    assert_eq!(<Cents as InputType>::read(None), Err("it is not a value of `Cents`".to_owned()));
    assert_eq!(<Option<Cents> as InputType>::read(None), Ok(None));
}

// ---- What Rust lets one write -----------------------------------------------------------

#[test]
fn two_scalars_of_one_name() {
    #[derive(Scalar)]
    struct Coins(i32);

    impl ScalarType for Coins {
        const NAME: &'static str = "Cents";

        fn read(_: &Value) -> Result<Coins, String> {
            Ok(Coins(0))
        }

        fn write(&self, sink: &mut Sink) -> Flow {
            sink.int(self.0.into())
        }
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct Root {
        cents: Cents,
        coins: Coins,
    }
    assert_eq!(mistake::<Root>(), two_rust_types::<Cents, Coins>("Cents"));
}

/// The scalar is added once, whatever refers to it.
#[test]
fn a_scalar_is_registered_once() {
    let mut b = Schema::builder();
    let first = b.register_scalar::<Cents>();
    let second = <Vec<Cents> as OutputType>::ty(&mut b);
    let third = <Option<Cents> as InputType>::ty(&mut b);
    assert_eq!((first.id(), first.id()), (second.id(), third.id()));
    assert_eq!((second.written(), third.written()), (first.written().non_null().list().non_null(), first.written()));
}

/// A `description` stands in place of the documentation.
#[test]
fn descriptions_that_are_not_the_documentation() {
    macro_rules! scalar {
        ($name:ident $type:item) => {
            #[derive(Scalar)]
            $type

            impl ScalarType for $name {
                const NAME: &'static str = stringify!($name);

                fn read(value: &Value) -> Result<$name, String> {
                    Err(format!("{value}"))
                }

                fn write(&self, sink: &mut Sink) -> Flow {
                    sink.str(Self::NAME)
                }
            }
        };
    }
    scalar!(
        Said
        /// For who reads the code.
        #[graphql(description = "For who reads the schema.")]
        struct Said;
    );
    scalar!(
        Silent
        /// For who reads the code.
        #[graphql(description = "")]
        enum Silent {
            One,
        }
    );
    #[derive(Object)]
    struct Query {
        said: Said,
        silent: Silent,
    }
    check_schema::<Query>("type Query {\n  said: Said!\n  silent: Silent!\n}\n\n\"\"\"For who reads the schema.\"\"\"\nscalar Said\n\nscalar Silent");
    check(Query { said: Said, silent: Silent::One }, "{ said silent }", r#"{"said":"Said","silent":"Silent"}"#);
}

/// The type may be of any shape, and named as what the macro writes is.
#[test]
fn how_a_scalar_may_be_written() {
    macro_rules! scalar {
        ($(#[$meta:meta])* $name:ident $type:item) => {
            #[derive(Scalar)]
            $(#[$meta])*
            $type

            impl ScalarType for $name {
                const NAME: &'static str = stringify!($name);

                fn read(value: &manifold::Value) -> std::result::Result<$name, String> {
                    Err(format!("{value}"))
                }

                fn write(&self, sink: &mut Sink) -> Flow {
                    sink.str(Self::NAME)
                }
            }
        };
    }
    scalar!(Leaf pub(crate) struct Leaf;);
    scalar!(
        /// Said before.
        #[derive(Clone)]
        Result
        /// Said of the type.
        #[allow(dead_code)]
        pub(crate) struct Result(i32, #[doc = "Said of a part."] [u8; 2]) where i32: Copy;
    );
    scalar!(Value enum Value { #[allow(dead_code)] Of(i32), None });

    #[derive(Object)]
    struct Query {
        leaf: Leaf,
        result: Result,
        value: Value,
    }
    check_schema::<Query>(
        r#"
type Query {
  leaf: Leaf!
  result: Result!
  value: Value!
}

scalar Leaf

"""
Said before.
Said of the type.
"""
scalar Result

scalar Value"#,
    );
    check(Query { leaf: Leaf, result: Result(0, [0; 2]), value: Value::None }, "{ leaf result value }", r#"{"leaf":"Leaf","result":"Result","value":"Value"}"#);
}
