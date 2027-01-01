//! Constant values: a default, and an argument of an applied directive, has to be a value of
//! its type by the specification's rules for coercing input. Also what may be deprecated,
//! which depends on whether a value has to be given.

use manifold_schema::{DirectiveLocation, Error, Schema, SchemaBuilder, TypeId, TypeKind, TypeRef, Value};
use manifold_syntax::Location;

const INT: TypeRef = TypeRef::new(TypeId::INT);

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// `source` without its marks, and where the marks stood.
fn unmarked(marked: &str) -> (String, Vec<usize>) {
    let (mut source, mut marks) = (String::new(), Vec::new());
    for (number, part) in marked.split('‹').enumerate() {
        if number > 0 {
            marks.push(source.len());
        }
        source.push_str(part);
    }
    if !source.contains("type Query") {
        source.push_str("\ntype Query { q: Int }");
    }
    (source, marks)
}

/// Whether `message` has every part of `expected`, which `…` stands between, in order.
fn says(message: &str, expected: &str) -> bool {
    let mut rest = message;
    expected.split('…').all(|part| match rest.split_once(part) {
        Some((_, after)) => {
            rest = after;
            true
        }
        None => false,
    })
}

/// The text is a schema.
#[track_caller]
fn holds(source: &str) -> Schema {
    let (source, _) = unmarked(source);
    source.parse().unwrap_or_else(|errors| panic!("{source}\nis refused:\n{errors}"))
}

/// The text is refused with as many errors as are expected and no more. Each is expected in
/// the order of the text: a `‹` stands where the error starts, and its message has the parts
/// that are given.
#[track_caller]
fn refused(marked: &str, expected: &[&str]) {
    let (source, marks) = unmarked(marked);
    assert_eq!(marks.len(), expected.len(), "one mark for each error: {marked}");
    let Err(errors) = source.parse::<Schema>() else { panic!("{source}\nis a schema") };
    let mut left: Vec<&Error> = errors.iter().collect();
    for (&mark, expected) in marks.iter().zip(expected) {
        let found = left.iter().position(|error| error.span().is_some_and(|span| span.start as usize == mark) && says(error.message(), expected));
        let Some(found) = found else { panic!("{source}\nhas no error at byte {mark} that says {expected:?}:\n{errors}") };
        let error = left.remove(found);
        let before = &source[..mark];
        let line = before.matches('\n').count() as u32 + 1;
        let column = before.rsplit('\n').next().unwrap_or_default().chars().count() as u32 + 1;
        assert_eq!(error.location(), Some(Location { line, column }), "{source}\n{error}");
        assert_eq!(error.document(), Some(0), "{source}\n{error}");
    }
    assert!(left.is_empty(), "{source}\nhas more errors than expected: {left:#?}");
}

/// A builder with a query type in it.
fn builder() -> SchemaBuilder {
    let mut builder = Schema::builder();
    builder.define(TypeKind::Object, "Query").field("q", INT);
    builder
}

/// What was said in code is refused, with these errors and no more, in any order. None of
/// them has a location.
#[track_caller]
fn refused_in_code(builder: SchemaBuilder, expected: &[&str]) {
    let Err(errors) = builder.build() else { panic!("the schema is built, without {expected:?}") };
    let mut left: Vec<&Error> = errors.iter().collect();
    for expected in expected {
        let found = left.iter().position(|error| says(error.message(), expected));
        let Some(found) = found else { panic!("no error says {expected:?}:\n{errors}") };
        let error = left.remove(found);
        assert_eq!((error.location(), error.span(), error.document()), (None, None, None), "{error}");
    }
    assert!(left.is_empty(), "more errors than expected: {left:#?}");
}

/// The types that the tables below use.
const TYPES: &str = "
    scalar Any
    enum Color { RED GREEN }
    input Example { a: String b: Int! }
    input Point { x: Int! y: Int! = 0 color: Color }
    input Line { from: Point! to: Point through: [Point!] }
    input Pick @oneOf { a: String b: Int point: Point }";

/// A schema that has `value` everywhere a constant of type `ty` can stand: as the default of
/// a field's argument, of a directive's argument and of an input field, and as an argument
/// of an applied directive.
fn everywhere(ty: &str, value: &str) -> String {
    format!(
        "directive @given(x: {ty}) on OBJECT
        directive @default(‹x: {ty} = {value}) on OBJECT
        input Default {{ ‹x: {ty} = {value} }}
        type Query ‹@given(x: {value}) {{ a(‹x: {ty} = {value}): Int }}
        {TYPES}"
    )
}

/// Each value is one of type `ty`.
#[track_caller]
fn fits(ty: &str, values: &[&str]) {
    for value in values {
        holds(&everywhere(ty, value));
    }
}

/// Each value is not one of type `ty`, and the error names the place, the type, and the
/// problem that stands beside the value.
#[track_caller]
fn does_not_fit(ty: &str, values: &[(&str, &str)]) {
    for (value, problem) in values {
        let places = ["`@default(x:)`", "`Default.x`", "`x` of `@given`…type `Query`", "`Query.a(x:)`"];
        let expected = places.map(|place| format!("{place}…`{ty}`…{problem}"));
        refused(&everywhere(ty, value), &expected.each_ref().map(|expected| &**expected));
    }
}

// ---------------------------------------------------------------------------------------
// Scalars
// ---------------------------------------------------------------------------------------

/// An `Int` is an integer of 32 bits.
#[test]
fn int() {
    fits("Int", &["0", "-0", "1", "-1", "2147483647", "-2147483648", "null"]);
    does_not_fit(
        "Int",
        &[
            ("2147483648", "2147483648"),
            ("-2147483649", "-2147483649"),
            ("99999999999999999999999999", "99999999999999999999999999"),
            ("1.0", "a number"),
            ("1e3", "a number"),
            ("\"1\"", "a string"),
            ("true", "a boolean"),
            ("ONE", "an enum value"),
            ("{}", "an object"),
            ("[1]", "a list"),
        ],
    );
}

/// A `Float` is a number, with a fraction or without, that is finite once it is read.
#[test]
fn float() {
    fits("Float", &["0", "-1", "1.5", "-0.0", "1e3", "1.7976931348623157e308", "2147483648", "123456789012345678901234567890", "1e-999", "null"]);
    does_not_fit(
        "Float",
        &[
            ("1e999", "1e999"),
            ("-1e999", "-1e999"),
            ("1.8e308", "1.8e308"),
            ("\"1.5\"", "a string"),
            ("false", "a boolean"),
            ("NaN", "an enum value"),
            ("{}", "an object"),
            ("[1.5]", "a list"),
        ],
    );
    // An integer can be too large as well.
    let large = format!("1{}", "0".repeat(400));
    does_not_fit("Float", &[(&large, "not a finite number")]);
}

/// A `String` is a string in either way of writing one, and nothing is read as a string.
#[test]
fn string() {
    fits("String", &["\"\"", "\"a\"", "\"\"\"a\"\"\"", "\"1\"", "null"]);
    does_not_fit("String", &[("1", "an integer"), ("1.5", "a number"), ("true", "a boolean"), ("a", "an enum value"), ("{}", "an object"), ("[\"a\"]", "a list")]);
}

/// A `Boolean` is `true` or `false`.
#[test]
fn boolean() {
    fits("Boolean", &["true", "false", "null"]);
    does_not_fit("Boolean", &[("0", "an integer"), ("1.0", "a number"), ("\"true\"", "a string"), ("TRUE", "an enum value"), ("{}", "an object"), ("[true]", "a list")]);
}

/// An `ID` is a string or an integer of any size, and not a number with a fraction.
#[test]
fn id() {
    fits("ID", &["\"4\"", "\"\"", "4", "-4", "99999999999999999999999999", "null"]);
    does_not_fit("ID", &[("4.0", "a number"), ("true", "a boolean"), ("a", "an enum value"), ("{}", "an object"), ("[4]", "a list")]);
}

/// A custom scalar takes any value, and only a non-null one refuses null.
#[test]
fn custom_scalar() {
    let values = ["1", "99999999999999999999999999", "1e999", "\"a\"", "true", "A", "[1, \"a\", [null]]", "{ a: { b: [A] }, c: null }"];
    fits("Any", &values);
    fits("Any!", &values);
    fits("Any", &["null"]);
    does_not_fit("Any!", &[("null", "null")]);
}

// ---------------------------------------------------------------------------------------
// Enums and input objects
// ---------------------------------------------------------------------------------------

/// A value of an enum is the name of one of its values, and not a string.
#[test]
fn enums() {
    fits("Color", &["RED", "GREEN", "null"]);
    does_not_fit(
        "Color",
        &[
            ("BLUE", "`Color`…`BLUE`"),
            ("red", "`Color`…`red`"),
            ("\"RED\"", "a string…`Color`"),
            ("0", "an integer…`Color`"),
            ("1.5", "a number…`Color`"),
            ("true", "a boolean…`Color`"),
            ("{}", "an object…`Color`"),
            ("[RED]", "a list…`Color`"),
        ],
    );
}

/// The specification's examples for an input object, of those without a variable.
#[test]
fn input_object_examples() {
    fits("Example", &["{ a: \"abc\", b: 123 }", "{ a: null, b: 123 }", "{ b: 123 }"]);
    does_not_fit(
        "Example",
        &[
            ("\"abc123\"", "a string…`Example`"),
            ("{ a: \"abc\", b: \"123\" }", "`b`…a string"),
            ("{ a: \"abc\" }", "`b`…required"),
            ("{ a: \"abc\", b: null }", "`b`…null"),
            ("{ b: 123, c: \"xyz\" }", "no field `c`"),
        ],
    );
}

/// A required field has to be given, and one with a default need not be, but is not null if
/// it is given. A problem deep in a value names the fields that lead to it.
#[test]
fn input_objects() {
    fits("Point", &["{ x: 1 }", "{ y: 2, x: 1 }", "{ x: 1, color: RED }", "{ x: 1, color: null }", "null"]);
    fits("Line", &["{ from: { x: 1 } }", "{ from: { x: 1 }, to: null, through: [{ x: 1 }, { x: 2, y: 3 }] }", "{ from: { x: 1 }, through: { x: 1 } }"]);
    does_not_fit("Point", &[("{}", "`x`…required"), ("{ x: 1, y: null }", "`y`…null"), ("[{ x: 1 }]", "a list"), ("1", "an integer"), ("RED", "an enum value")]);
    does_not_fit(
        "Line",
        &[
            ("{ to: { x: 1 } }", "`from`…required"),
            ("{ from: {} }", "`from`…`x`…required"),
            ("{ from: { x: \"1\" } }", "`from`…`x`…a string"),
            ("{ from: { x: 1, z: 1 } }", "`from`…no field `z`"),
            ("{ from: { x: 1 }, to: { x: 1, color: BLUE } }", "`to`…`color`…`BLUE`"),
            ("{ from: { x: 1 }, through: [{ x: 1 }, null] }", "`through`…null"),
            ("{ from: { x: 1 }, through: [{ x: 1 }, { y: 1 }] }", "`through`…`x`…required"),
        ],
    );
}

/// Of a `@oneOf` input object exactly one field is given, and it is not null. The rules for
/// every input object hold for it too.
#[test]
fn one_of_input_objects() {
    fits("Pick", &["{ a: \"abc\" }", "{ b: 123 }", "{ point: { x: 1 } }", "null"]);
    does_not_fit(
        "Pick",
        &[
            ("{ a: null }", "`Pick`…exactly one"),
            ("{ a: \"abc\", b: 123 }", "`Pick`…exactly one"),
            ("{ a: \"abc\", b: null }", "`Pick`…exactly one"),
            ("{ a: null, b: null }", "`Pick`…exactly one"),
            ("{}", "`Pick`…exactly one"),
            ("{ a: 456, b: \"xyz\" }", ""),
            ("{ a: 1 }", "`a`…an integer"),
            ("{ c: 1 }", "no field `c`"),
            ("{ point: {} }", "`point`…`x`…required"),
            ("\"abc\"", "a string"),
        ],
    );
}

/// A field that is given twice through the builder is refused, as one in a text is. This
/// holds where nothing else is wrong, and for a `@oneOf` input object.
#[test]
fn a_field_given_twice() {
    let twice = || Value::Object(vec![("a".into(), 1.into()), ("a".into(), 1.into())]);
    for one_of in [false, true] {
        let mut b = builder();
        let n = b.define(TypeKind::InputObject, "N").id();
        b.ty(n).input_field("a", INT);
        if one_of {
            b.ty(n).one_of();
        }
        b.define(TypeKind::Object, "T").field("a", INT).argument("x", TypeRef::new(n)).default_value(twice());
        refused_in_code(b, &["`T.a(x:)`…`a`…twice"]);
    }
    let source = everywhere("Example", "{ b: 1, b: 1 }").replace('‹', "");
    assert!(source.parse::<Schema>().is_err());
}

// ---------------------------------------------------------------------------------------
// Lists and non-null
// ---------------------------------------------------------------------------------------

/// The specification's examples for lists.
#[test]
fn list_examples() {
    fits("[Int]", &["[1, 2, 3]", "1", "null"]);
    does_not_fit("[Int]", &[("[1, \"b\", true]", "a string")]);
    fits("[[Int]]", &["[[1], [2, 3]]", "[1, 2, 3]", "[1, null, 3]", "1", "null"]);
    does_not_fit("[[Int]]", &[("[[1], [\"b\"]]", "a string")]);
}

/// Every item is a value of the item type, and one value that is not a list is read as a
/// list of it at every level that is left. A list that is too deep is not read as less.
#[test]
fn lists() {
    fits("[Int]", &["[]", "[null]", "[1, null]"]);
    fits("[Color!]!", &["[]", "RED", "[RED, GREEN, RED]"]);
    fits("[[[Int!]!]!]!", &["1", "[1]", "[[1]]", "[[[1]]]", "[[], [[], 1], 2]"]);
    fits("[Point]", &["{ x: 1 }", "[{ x: 1 }]"]);
    fits("[Any]", &["[[1]]", "{ a: 1 }"]);
    does_not_fit("[Int]", &[("\"b\"", "a string"), ("[[1]]", "a list"), ("[1, 2147483648]", "2147483648"), ("{}", "an object")]);
    does_not_fit("[[Int]]", &[("[[[1]]]", "a list"), ("[1, \"b\"]", "a string"), ("1.5", "a number")]);
    does_not_fit("[Point]", &[("[{ x: 1 }, {}]", "`x`…required"), ("{}", "`x`…required")]);
}

/// Null is a value where a type is nullable, at each level by itself.
#[test]
fn non_null() {
    does_not_fit("Int!", &[("null", "`Int!`…null")]);
    does_not_fit("Color!", &[("null", "`Color!`…null")]);
    does_not_fit("Point!", &[("null", "`Point!`…null")]);
    does_not_fit("Pick!", &[("null", "`Pick!`…null")]);
    fits("Int!", &["1"]);
    fits("Point!", &["{ x: 1 }"]);

    fits("[Int]!", &["[null]", "[]", "1"]);
    does_not_fit("[Int]!", &[("null", "`[Int]!`…null")]);
    fits("[Int!]", &["null", "[]", "[1]"]);
    does_not_fit("[Int!]", &[("[null]", "`Int!`…null"), ("[1, null]", "`Int!`…null")]);
    does_not_fit("[Int!]!", &[("null", "`[Int!]!`…null"), ("[null]", "`Int!`…null"), ("\"b\"", "a string")]);
    fits("[[Int]!]", &["null", "[[null]]", "[1]"]);
    does_not_fit("[[Int]!]", &[("[null]", "`[Int]!`…null")]);
    does_not_fit("[[Int!]]", &[("[[null]]", "`Int!`…null")]);
}

// ---------------------------------------------------------------------------------------
// Values given in code
// ---------------------------------------------------------------------------------------

/// A schema built in code with `value` as a default of type `ty`.
fn default_in_code(ty: TypeRef, value: Value) -> SchemaBuilder {
    let mut b = builder();
    b.define(TypeKind::Object, "T").field("a", INT).argument("x", ty).default_value(value);
    b
}

/// What Rust values become is checked like what a text says.
#[test]
fn values_from_rust() {
    let string = TypeRef::new(TypeId::STRING);
    default_in_code(INT, i32::MIN.into()).build().unwrap();
    default_in_code(INT.list(), vec![1, 2].into()).build().unwrap();
    default_in_code(string, "a".into()).build().unwrap();
    default_in_code(INT, None::<i32>.into()).build().unwrap();
    refused_in_code(default_in_code(INT, (i64::from(i32::MAX) + 1).into()), &["`T.a(x:)`…2147483648"]);
    refused_in_code(default_in_code(INT, "1".into()), &["`T.a(x:)`…a string"]);
    refused_in_code(default_in_code(string, true.into()), &["`T.a(x:)`…a boolean"]);
    refused_in_code(default_in_code(INT.non_null(), None::<i32>.into()), &["`T.a(x:)`…null"]);
}

/// The text of a number that is given in code has to be one that the language could write,
/// also for a custom scalar, which takes any number.
#[test]
fn numbers_given_in_code() {
    let any = |value: Value| {
        let mut b = builder();
        let any = TypeRef::new(b.define(TypeKind::Scalar, "Any").id());
        b.define(TypeKind::Object, "T").field("a", INT).argument("x", any).default_value(value);
        b
    };
    let ints = ["0", "-0", "7", "-7", "10", "1234567890123456789012345678901234567890"];
    let floats = ["0.0", "-0.0", "1.5", "10.05", "1e3", "1E3", "1e+3", "1e-3", "0e0", "1e007", "-1.50E+10", "0.00"];
    let neither = [
        "", "-", "+1", "01", "-01", "00", "--1", " 1", "1 ", "1a", "a", "a b", "0x1", "1_000", ".5", "-.5", "1.", "1.e3", "1e", "1e+", "1e-", "1e+-3", "e3", "1.5.5", "1e3.5", "1e3e3",
        "01.5", "00.5", "1.5a", "1e3a", "inf", "NaN", "Infinity", "\u{661}",
    ];
    for text in ints {
        any(Value::Int(text.into())).build().unwrap();
        refused_in_code(any(Value::Float(text.into())), &["`T.a(x:)`"]);
    }
    for text in floats {
        any(Value::Float(text.into())).build().unwrap();
        refused_in_code(any(Value::Int(text.into())), &["`T.a(x:)`"]);
    }
    for text in neither {
        refused_in_code(any(Value::Int(text.into())), &["`T.a(x:)`"]);
        refused_in_code(any(Value::Float(text.into())), &["`T.a(x:)`"]);
    }
    // The built-in types ask the same.
    refused_in_code(default_in_code(INT, Value::Int("+1".into())), &["`T.a(x:)`"]);
    refused_in_code(default_in_code(TypeRef::new(TypeId::ID), Value::Int("a b".into())), &["`T.a(x:)`"]);
    refused_in_code(default_in_code(TypeRef::new(TypeId::FLOAT), Value::Float(".5".into())), &["`T.a(x:)`"]);
}

/// `value` in `depth` lists, one in another.
fn in_lists(value: Value, depth: usize) -> Value {
    (0..depth).fold(value, |inner, _| Value::List(vec![inner]))
}

/// A value nests as deep as `Value::MAX_DEPTH` and no deeper, in lists and in objects,
/// whether it is a default or an argument.
#[test]
fn deep_values() {
    for (depth, holds) in [(Value::MAX_DEPTH, true), (Value::MAX_DEPTH + 1, false), (Value::MAX_DEPTH + 100, false)] {
        let object = (0..depth).fold(Value::from(1), |inner, _| Value::Object(vec![("a".into(), inner)]));
        for value in [in_lists(1.into(), depth), object] {
            let mut b = builder();
            let any = TypeRef::new(b.define(TypeKind::Scalar, "Any").id());
            let mut directive = b.directive("d").location(DirectiveLocation::Object);
            directive.argument("y", any);
            let directive = directive.id();
            let mut ty = b.define(TypeKind::Object, "T");
            ty.field("a", INT).argument("x", any).default_value(value.clone());
            ty.apply(directive).argument("y", value);
            match holds {
                true => drop(b.build().unwrap()),
                false => refused_in_code(b, &["`T.a(x:)`…deeper", "`y`…`@d`…deeper"]),
            }
        }
    }
}

/// The names in a value given in code are names of the language, also where a custom scalar
/// takes any value and however deep they are.
#[test]
fn names_in_values() {
    let object = |name: &str| Value::Object(vec![(name.into(), 1.into())]);
    let any = |value: Value| {
        let mut b = builder();
        let any = TypeRef::new(b.define(TypeKind::Scalar, "Any").id());
        b.define(TypeKind::Object, "T").field("a", INT).argument("x", any).default_value(value);
        b
    };
    for value in [Value::enumeration("a b"), Value::enumeration(""), Value::enumeration("true"), Value::enumeration("false"), Value::enumeration("null"), object("1a"), object("")] {
        refused_in_code(any(value.clone()), &["`T.a(x:)`"]);
        refused_in_code(any(Value::List(vec![1.into(), Value::Object(vec![("a".into(), value)])])), &["`T.a(x:)`"]);
    }
    any(Value::List(vec![Value::enumeration("A"), object("true"), Value::Int("-12".into()), Value::Float("1.5E+3".into())])).build().unwrap();
}

/// A floating-point number of Rust is written as the language writes one, and one that is
/// not finite is refused whatever takes it, a custom scalar too.
#[test]
fn floats_from_rust() {
    let float = TypeRef::new(TypeId::FLOAT);
    for value in [0.0, -0.0, 1.0, 0.1, 1e300, -1e-300, f64::MAX, f64::MIN_POSITIVE] {
        let schema = default_in_code(float, value.into()).build().unwrap();
        let read: Schema = schema.to_string().parse().unwrap();
        let default = read.type_named("T").unwrap().field("a").unwrap().argument("x").unwrap().default_value().cloned();
        assert_eq!(default, Some(Value::from(value)));
        refused_in_code(default_in_code(INT, value.into()), &["`T.a(x:)`…a number"]);
    }
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        refused_in_code(default_in_code(float, value.into()), &["`T.a(x:)`"]);
        let mut b = builder();
        let any = TypeRef::new(b.define(TypeKind::Scalar, "Any").id());
        b.define(TypeKind::Object, "T").field("a", INT).argument("x", any).default_value(value);
        refused_in_code(b, &["`T.a(x:)`"]);
    }
}

/// A list in a list is two deep, also if the inner one is empty.
#[test]
fn deep_values_that_end_in_an_empty_list() {
    for (empty, name) in [(Value::List(Vec::new()), "a list"), (Value::Object(Vec::new()), "an object")] {
        for (lists, holds) in [(Value::MAX_DEPTH - 1, true), (Value::MAX_DEPTH, false)] {
            let mut b = builder();
            let any = TypeRef::new(b.define(TypeKind::Scalar, "Any").id());
            b.define(TypeKind::Object, "T").field("a", INT).argument("x", any).default_value(in_lists(empty.clone(), lists));
            assert_eq!(b.build().is_ok(), holds, "{name} that is empty, in {lists} lists");
        }
    }
}

// ---------------------------------------------------------------------------------------
// Required and deprecated
// ---------------------------------------------------------------------------------------

/// What has to be given cannot be deprecated: an argument of a field or of a directive, or
/// an input field, that is non-null and has no default.
#[test]
fn deprecating_what_is_required() {
    refused("type T { a(‹x: Int! @deprecated): Int }", &["`T.a(x:)`…required…deprecated"]);
    refused("interface I { a(‹x: [Int]! @deprecated(reason: \"a\")): Int }", &["`I.a(x:)`…required…deprecated"]);
    refused("directive @d(‹x: Int! @deprecated) on FIELD", &["`@d(x:)`…required…deprecated"]);
    refused("input N { a: Int ‹b: Int! @deprecated }", &["`N.b`…required…deprecated"]);

    let mut b = builder();
    b.define(TypeKind::InputObject, "N").input_field("a", INT.non_null()).deprecated("a");
    refused_in_code(b, &["`N.a`…required…deprecated"]);
}

/// What is nullable or has a default may be deprecated.
#[test]
fn deprecating_what_is_optional() {
    holds("type T { a(x: Int @deprecated, y: Int! = 1 @deprecated, z: [Int!] @deprecated): Int! @deprecated }");
    holds("directive @d(x: Int @deprecated, y: Int! = 1 @deprecated) on FIELD");
    let schema = holds("input N { a: Int @deprecated b: Int! = 1 @deprecated(reason: \"old\") c: Int! }");
    let n = schema.type_named("N").unwrap();
    assert_eq!(n.input_field("b").unwrap().deprecation(), Some("old"));
    assert!(!n.input_field("c").unwrap().is_deprecated());
}

/// A value of the language made of one of Rust's: an integer with all its digits, whatever the type
/// `Int` has room for, and an object of its fields, in their order.
#[test]
fn values_of_rust_values() {
    for (value, written) in [
        (Value::from(0_u64), "0"),
        (Value::from(u64::MAX), "18446744073709551615"),
        (Value::from(u64::from(u32::MAX) + 1), "4294967296"),
        (Value::from([("code", "GONE"), ("because", "a \"b\"")]), r#"{code: "GONE", because: "a \"b\""}"#),
        (Value::from([("b".to_owned(), 1_u64), ("a".to_owned(), 2)]), "{b: 1, a: 2}"),
        (Value::from([("list", Value::from(vec![1, 2])), ("none", Value::from(None::<i32>)), ("in", Value::from([("x", true)]))]), "{list: [1, 2], none: null, in: {x: true}}"),
        (Value::from([("x", 1); 0]), "{}"),
    ] {
        assert_eq!(value.to_string(), written);
    }
    let value = Value::from([("a", 1), ("b", 2)]);
    assert_eq!(value, Value::Object(vec![("a".into(), 1.into()), ("b".into(), 2.into())]));
    assert_eq!((value.get("b"), value.get("c")), (Some(&2.into()), None));
}
