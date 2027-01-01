//! `derive(Enum)`: what each value and each option makes in the schema, how a value is
//! written, and how one that a request gives is read.

mod derive_kit;

use std::sync::Arc;

use derive_kit::*;
use manifold::{Args, Arguments, Enum, EnumType, InputObject, InputType, Object, Schema, Value, resolvers};

/// What a wall is painted.
#[derive(Enum, Clone, Copy, Debug, PartialEq)]
enum Color {
    Red,
    /// As the sea is.
    DarkBlue,
    #[graphql(name = "verde", deprecated = "it fades")]
    Green,
}

/// What `Color` adds to a schema.
const COLOR: &str = r#""""What a wall is painted."""
enum Color {
  RED
  """As the sea is."""
  DARK_BLUE
  verde @deprecated(reason: "it fades")
}"#;

/// The type that a schema has to have, for the tests of an enum alone.
#[derive(Object)]
struct Query {
    x: i32,
}

// ---- Names ------------------------------------------------------------------------------

/// The names of the values of `T` in the schema, in order.
fn names<T: EnumType>() -> Vec<String> {
    let mut b = Schema::builder();
    let ty = b.register_enum::<T>();
    b.register::<Query>();
    let schema = b.build().unwrap_or_else(|error| panic!("{error}"));
    schema.definition().type_definition(ty.id()).values().into_iter().map(|value| value.name().to_owned()).collect()
}

#[test]
fn names_of_values() {
    #[derive(Enum)]
    #[allow(dead_code, non_camel_case_types, clippy::upper_case_acronyms)]
    enum Names {
        Red,
        DarkerBlue,
        HTTPError,
        HttpFailure,
        Rgb8,
        V2Beta,
        A,
        ABC,
        Already_Snake,
        r#Type,
        r#fn,
        X11Forward,
        B2B,
        Utf8To16,
        IPv4,
        _Hidden,
        Trailing_,
        SCREAMING_CASE,
        small,
        #[graphql(name = "keptAsItIs")]
        Other,
        #[graphql(name = "\x65\u{73}caped")]
        Escaped,
    }
    let expected = [
        "RED",
        "DARKER_BLUE",
        "HTTP_ERROR",
        "HTTP_FAILURE",
        "RGB8",
        "V2_BETA",
        "A",
        "ABC",
        "ALREADY_SNAKE",
        "TYPE",
        "FN",
        "X11_FORWARD",
        "B2_B",
        "UTF8_TO16",
        "I_PV4",
        "_HIDDEN",
        "TRAILING_",
        "SCREAMING_CASE",
        "SMALL",
        "keptAsItIs",
        "escaped",
    ];
    assert_eq!(names::<Names>(), expected);
    assert_eq!((Names::HTTPError.name(), Names::r#Type.name(), Names::Other.name()), ("HTTP_ERROR", "TYPE", "keptAsItIs"));
    for name in expected {
        assert_eq!(Names::named(name).map(|value| value.name()), Some(name));
    }
    assert!(Names::named("Red").is_none());
    assert!(Names::named("OTHER").is_none(), "a value that is given a name has no other");
}

/// What is wrong with a schema that has the enum `T`.
fn mistake_of<T: EnumType>() -> String {
    let mut b = Schema::builder();
    b.register_enum::<T>();
    b.register::<Query>();
    b.build().expect_err("the schema is wrong").to_string()
}

/// Rust takes letters in a name that GraphQL does not. The schema says so.
#[test]
fn names_that_a_schema_cannot_have() {
    #[derive(Enum)]
    #[allow(dead_code)]
    enum Letters {
        Élan,
        GroßeZahl,
    }
    assert_eq!((Letters::Élan.name(), Letters::GroßeZahl.name()), ("ÉLAN", "GROSSE_ZAHL"));
    assert_eq!(mistake_of::<Letters>(), "enum value `Letters.ÉLAN` has a name that is not a name of the language");

    #[derive(Enum)]
    enum Reserved {
        #[graphql(name = "true")]
        Yes,
        #[graphql(name = "two words")]
        Words,
    }
    let _ = (Reserved::Yes, Reserved::Words);
    assert_eq!(
        mistake_of::<Reserved>(),
        "enum value `Reserved.true` has a name that the language reads as another kind of value\nenum value `Reserved.two words` has a name that is not a name of the language"
    );
}

#[test]
fn two_values_of_one_name() {
    #[derive(Enum)]
    enum Failure {
        HttpError,
        HTTPError,
        #[graphql(name = "HTTP_ERROR")]
        Third,
    }
    let _ = (Failure::HttpError, Failure::HTTPError, Failure::Third);
    // One for each value after the first.
    assert_eq!(mistake_of::<Failure>(), "enum value `Failure.HTTP_ERROR` is defined twice\nenum value `Failure.HTTP_ERROR` is defined twice");
}

#[test]
fn two_enums_of_one_name() {
    #[derive(Enum)]
    #[graphql(name = "Color")]
    enum Paint {
        Red,
    }
    let _ = Paint::Red;
    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct Root {
        color: Color,
        paint: Paint,
    }
    assert_eq!(mistake::<Root>(), "type `Color` is two Rust types, `derive_enum::Color` and `derive_enum::two_enums_of_one_name::Paint`: one of them has to have another name");
}

#[test]
fn names_of_enums() {
    #[derive(Enum)]
    #[graphql(name = "Shade")]
    enum Dark {
        Black,
    }
    #[derive(Enum)]
    #[allow(non_camel_case_types)]
    enum r#type {
        One,
    }
    let _ = (Dark::Black, r#type::One);
    assert_eq!((Color::NAME, Dark::NAME, <r#type as EnumType>::NAME), ("Color", "Shade", "type"));
}

// ---- What is said of an enum and its values ---------------------------------------------

#[test]
fn descriptions_and_deprecations() {
    /** Said of the enum,
    in two lines. */
    #[derive(Enum)]
    #[graphql(name = "Color")]
    enum Said {
        #[doc = "In an attribute."]
        A,
        /// In lines,
        ///
        /// one of them blank, with "quotes" and a \ in them.
        B,
        /** In a block. */
        #[graphql(deprecated)]
        C,
        #[doc(hidden)]
        #[graphql(deprecated = "it is \"old\"")]
        D,
        // No documentation.
        E,
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        all: Vec<Said>,
    }
    check_schema::<Root>(
        r#"
type Query {
  all: [Color!]!
}

"""
Said of the enum,
    in two lines.
"""
enum Color {
  """In an attribute."""
  A
  """
  In lines,

  one of them blank, with "quotes" and a \ in them.
  """
  B
  """In a block."""
  C @deprecated(reason: "No longer supported")
  D @deprecated(reason: "it is \"old\"")
  E
}"#,
    );
    check(Root { all: vec![Said::A, Said::B, Said::C, Said::D, Said::E] }, "{ all }", r#"{"all":["A","B","C","D","E"]}"#);
}

/// A `description` stands in place of the documentation, of the enum and of a value.
#[test]
fn descriptions_that_are_not_the_documentation() {
    /// For who reads the code.
    #[derive(Enum)]
    #[graphql(description = "For who reads the schema.")]
    enum Size {
        /// For who reads the code.
        #[graphql(description = "Said.")]
        Small,
        #[graphql(name = "BIG", description = "Alone.", deprecated)]
        Large,
        /// For who reads the code.
        #[graphql(description = "")]
        Silent,
        /// For both.
        Documented,
    }
    /// For who reads the code.
    #[derive(Enum)]
    #[graphql(description = "")]
    enum Quiet {
        Yes,
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        all: Vec<Size>,
        quiet: Quiet,
    }
    check_schema::<Root>(
        r#"
type Query {
  all: [Size!]!
  quiet: Quiet!
}

"""For who reads the schema."""
enum Size {
  """Said."""
  SMALL
  """Alone."""
  BIG @deprecated(reason: "No longer supported")
  SILENT
  """For both."""
  DOCUMENTED
}

enum Quiet {
  YES
}"#,
    );
    check(Root { all: vec![Size::Small, Size::Large, Size::Silent, Size::Documented], quiet: Quiet::Yes }, "{ all quiet }", r#"{"all":["SMALL","BIG","SILENT","DOCUMENTED"],"quiet":"YES"}"#);
}

// ---- Going out --------------------------------------------------------------------------

#[test]
fn as_a_field_of_a_struct() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        one: Color,
        maybe: Option<Color>,
        none: Option<Color>,
        list: Vec<Color>,
        holes: Vec<Option<Color>>,
        lists: Option<Vec<Vec<Color>>>,
        boxed: Box<Color>,
        shared: Arc<Color>,
        fixed: &'static Color,
    }
    check_schema::<Root>(&format!(
        "type Query {{
  one: Color!
  maybe: Color
  none: Color
  list: [Color!]!
  holes: [Color]!
  lists: [[Color!]!]
  boxed: Color!
  shared: Color!
  fixed: Color!
}}

{COLOR}"
    ));
    let root = Root {
        one: Color::Red,
        maybe: Some(Color::DarkBlue),
        none: None,
        list: vec![Color::Green, Color::Red],
        holes: vec![Some(Color::Red), None],
        lists: Some(vec![vec![], vec![Color::Red]]),
        boxed: Box::new(Color::Green),
        shared: Arc::new(Color::Red),
        fixed: &Color::DarkBlue,
    };
    check(
        root,
        "{ one maybe none list holes lists boxed shared fixed }",
        r#"{"one":"RED","maybe":"DARK_BLUE","none":null,"list":["verde","RED"],"holes":["RED",null],"lists":[[],["RED"]],"boxed":"verde","shared":"RED","fixed":"DARK_BLUE"}"#,
    );
}

#[test]
fn as_what_a_method_returns() {
    #[derive(Object)]
    struct Query {
        color: Color,
    }

    #[resolvers]
    impl Query {
        fn one(&self) -> Color {
            self.color
        }

        async fn later(&self) -> Color {
            self.color
        }

        fn lent(&self) -> &Color {
            &self.color
        }

        fn maybe(&self) -> Option<&Color> {
            Some(&self.color)
        }

        fn none(&self) -> Option<Color> {
            None
        }

        fn list(&self) -> Vec<Color> {
            vec![Color::Red, self.color]
        }

        async fn holes(&self) -> Vec<Option<Color>> {
            vec![None, Some(Color::Green)]
        }

        fn slice(&self) -> &[Color] {
            &[Color::Red, Color::Green]
        }

        fn right(&self) -> Result<Color, String> {
            Ok(Color::Green)
        }

        fn wrong(&self) -> Result<Option<Color>, String> {
            Err("no colour".to_owned())
        }
    }
    check_schema::<Query>(&format!(
        "type Query {{
  color: Color!
  one: Color!
  later: Color!
  lent: Color!
  maybe: Color
  none: Color
  list: [Color!]!
  holes: [Color]!
  slice: [Color!]!
  right: Color!
  wrong: Color
}}

{COLOR}"
    ));
    let query = || Query { color: Color::DarkBlue };
    check(
        query(),
        "{ color one later lent maybe none list holes slice right }",
        r#"{"color":"DARK_BLUE","one":"DARK_BLUE","later":"DARK_BLUE","lent":"DARK_BLUE","maybe":"DARK_BLUE","none":null,"list":["RED","DARK_BLUE"],"holes":[null,"verde"],"slice":["RED","verde"],"right":"verde"}"#,
    );
    assert_eq!(ask(query(), "{ wrong }"), r#"{"errors":[{"message":"no colour","locations":[{"line":1,"column":3}],"path":["wrong"]}],"data":{"wrong":null}}"#);
}

// ---- Coming in --------------------------------------------------------------------------

// An input object and arguments with enums in them.
#[derive(InputObject, Clone, Debug)]
#[allow(dead_code)]
struct Paint {
    color: Color,
    #[graphql(default = Color::DarkBlue)]
    under: Color,
    over: Option<Vec<Color>>,
}

#[derive(Arguments, Debug)]
#[allow(dead_code)]
struct Coat {
    #[graphql(default = vec![Color::Red, Color::Green])]
    colors: Vec<Color>,
    last: Option<Color>,
}

#[derive(Object)]
#[graphql(name = "Query")]
struct Wall {
    x: i32,
}

#[resolvers]
impl Wall {
    fn one(&self, color: Color) -> String {
        format!("{color:?}")
    }

    fn maybe(&self, color: Option<Color>) -> String {
        format!("{color:?}")
    }

    fn list(&self, colors: Vec<Option<Color>>) -> String {
        format!("{colors:?}")
    }

    fn slice(&self, colors: &[Color]) -> String {
        format!("{colors:?}")
    }

    fn default(&self, #[graphql(default = Color::Green)] color: Color, #[graphql(default = Some(Color::Red))] maybe: Option<Color>) -> String {
        format!("{color:?} {maybe:?}")
    }

    fn paint(&self, paint: Paint) -> String {
        format!("{paint:?}")
    }

    fn coat(&self, args: Args<Coat>) -> String {
        format!("{:?}", args.0)
    }
}

#[test]
fn as_an_argument() {
    check_schema::<Wall>(&format!(
        "type Query {{
  x: Int!
  one(color: Color!): String!
  maybe(color: Color): String!
  list(colors: [Color]!): String!
  slice(colors: [Color!]!): String!
  default(color: Color! = verde, maybe: Color = RED): String!
  paint(paint: Paint!): String!
  coat(colors: [Color!]! = [RED, verde], last: Color): String!
}}

{COLOR}

input Paint {{
  color: Color!
  under: Color! = DARK_BLUE
  over: [Color!]
}}"
    ));
    check(
        Wall { x: 0 },
        "{ one(color: verde) maybe some: maybe(color: RED) null: maybe(color: null) list(colors: [RED, null]) slice(colors: DARK_BLUE)
            default other: default(color: RED, maybe: null)
            paint(paint: { color: RED, over: [verde] }) coat last: coat(colors: [], last: DARK_BLUE) }",
        r#"{"one":"Green","maybe":"None","some":"Some(Red)","null":"None","list":"[Some(Red), None]","slice":"[DarkBlue]","default":"Green Some(Red)","other":"Red None","paint":"Paint { color: Red, under: DarkBlue, over: Some([Green]) }","coat":"Coat { colors: [Red, Green], last: None }","last":"Coat { colors: [], last: Some(DarkBlue) }"}"#,
    );
}

#[test]
fn as_a_variable() {
    let document = "query ($c: Color!, $l: [Color!]!, $p: Paint!, $d: Color = verde) { one(color: $c) slice(colors: $l) paint(paint: $p) maybe(color: $d) }";
    assert_eq!(
        ask_with(Wall { x: 0 }, document, Some(r#"{"c":"DARK_BLUE","l":["RED","verde"],"p":{"color":"RED"}}"#)),
        r#"{"data":{"one":"DarkBlue","slice":"[Red, Green]","paint":"Paint { color: Red, under: DarkBlue, over: None }","maybe":"Some(Green)"}}"#
    );
}

/// What is no value of the enum is refused with the request. The name that Rust has for a
/// value is none that the schema has.
#[test]
fn what_is_no_value() {
    let of = |document| refused(Wall { x: 0 }, document, None);
    assert_eq!(of("{ one(color: DarkBlue) }"), "Validation: 1:14: `DarkBlue` is not a value of `Color!`: `Color` has no value `DarkBlue`");
    assert_eq!(of("{ one(color: GREEN) }"), "Validation: 1:14: `GREEN` is not a value of `Color!`: `Color` has no value `GREEN`");
    assert_eq!(of(r#"{ one(color: "RED") }"#), r#"Validation: 1:14: `"RED"` is not a value of `Color!`: a string is not a value of `Color`, an enum"#);
    assert_eq!(of("{ one(color: null) }"), "Validation: 1:14: `null` is not a value of `Color!`: `Color!` cannot be null");
    assert_eq!(of("{ one }"), "Validation: 1:3: field `Query.one` needs its argument `color`");

    let given = |variables| refused(Wall { x: 0 }, "query ($c: Color!) { one(color: $c) }", Some(variables));
    assert_eq!(given(r#"{"c":"red"}"#), r#"Variables: 1:8: variable `$c`: `"red"` is not a value of `Color!`: `Color` has no value `red`"#);
    assert_eq!(given(r#"{"c":1}"#), "Variables: 1:8: variable `$c`: `1` is not a value of `Color!`: an integer is not a value of `Color`, an enum");
}

/// What reads a value by hand, outside of a request, says what is wrong too.
#[test]
fn a_value_read_by_hand() {
    let read = |value: Option<&Value>| <Color as InputType>::read(value);
    assert_eq!(read(Some(&Value::Enum("verde".into()))), Ok(Color::Green));
    assert_eq!(read(Some(&Value::Enum("GREEN".into()))), Err("`Color` has no value `GREEN`".to_owned()));
    assert_eq!(read(Some(&Value::from("RED"))), Err("it is not a value of `Color`".to_owned()));
    assert_eq!(read(None), Err("it is not a value of `Color`".to_owned()));
}

#[test]
fn a_value_of_the_schema() {
    assert!(matches!(Value::from(Color::DarkBlue), Value::Enum(name) if &*name == "DARK_BLUE"));
    assert_eq!(Value::from(vec![Some(Color::Red), None, Some(Color::Green)]).to_string(), "[RED, null, verde]");
}

// ---- What Rust lets one write -----------------------------------------------------------

/// What number a value has, whose attributes it has and under which condition it is there
/// is Rust's business.
#[test]
fn how_an_enum_may_be_written() {
    #[allow(clippy::extra_unused_type_parameters)]
    const fn number<A, B>() -> isize {
        40
    }

    #[derive(Clone, Copy, Debug, Default, manifold::Enum, PartialEq, Eq, Hash)]
    #[repr(i16)]
    #[non_exhaustive]
    pub(crate) enum Written
    where
        i32: Copy,
    {
        A = 1,
        #[default]
        B = -2,
        C = number::<i32, i32>() as i16,
        D = (1 << 8),
        #[cfg(not(test))]
        Gone(NoSuchType),
        #[cfg(test)]
        E = { 1 << 9 },
        #[cfg_attr(test, graphql(name = "conditional"))]
        #[allow(clippy::doc_markdown)]
        F = b'f' as i16,
    }
    assert_eq!(names::<Written>(), ["A", "B", "C", "D", "E", "conditional"]);
    assert_eq!(Written::named("B"), Some(Written::default()));
    assert_eq!([Written::A, Written::C, Written::D, Written::E, Written::F].map(|value| value as i16), [1, 40, 256, 512, 102]);
}

/// Values and functions named as what the macro writes is.
#[test]
fn names_that_the_macro_uses() {
    #[derive(Enum, Debug, PartialEq)]
    enum Option {
        None,
        Some,
        Ok,
        Leaf,
        Name,
        String,
    }
    #[allow(dead_code)]
    impl Option {
        fn name(&self) -> i32 {
            1
        }
        fn named() {}
        fn values() {}
        fn ty() {}
        fn read() {}
    }
    assert_eq!(names::<Option>(), ["NONE", "SOME", "OK", "LEAF", "NAME", "STRING"]);
    assert_eq!(<Option as EnumType>::named("NONE"), std::option::Option::Some(Option::None));
    assert_eq!([Option::Some, Option::Ok, Option::Leaf, Option::Name, Option::String].map(|value| EnumType::name(&value)), ["SOME", "OK", "LEAF", "NAME", "STRING"]);
}

/// The enum is added once, whatever refers to it, and with it what is said of it.
#[test]
fn an_enum_is_registered_once() {
    let mut b = Schema::builder();
    let first = b.register_enum::<Color>();
    let second = <Color as manifold::OutputType>::ty(&mut b);
    let third = <Option<Color> as InputType>::ty(&mut b);
    assert_eq!((first.id(), first.id()), (second.id(), third.id()));
    assert_eq!((second.written(), third.written()), (first.written().non_null(), first.written()));
}
