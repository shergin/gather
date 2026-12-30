//! The value that the rules for input make of what is given, through `Schema::coerce`: for a
//! constant, for a literal of a document with variables in it, and for a value read from
//! JSON. The tables are those of the specification, with more rows where it has none.

mod common;

use std::fmt::Debug;

use common::Random;
use gather_schema::*;
use gather_syntax::{Definition, Selection};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// The types that values are made for.
const TYPES: &str = "
    type Query { a: Int }
    scalar Any
    enum Color { RED GREEN }
    input Example { a: String b: Int! }
    input One @oneOf { a: String b: Int color: Color list: [Int!] tree: Tree any: Any }
    input Defaults {
      z: Int = 1
      free: Int
      float: Float = 1
      a: [Int] = 2
      grid: [[Float!]!]! = 3
      id: ID = 4
      color: Color! = RED
      nothing: Int = null
      inner: Inner = { y: 5 }
      inners: [Inner!] = {}
      any: Any = { b: 1, a: [1.50, RED] }
    }
    extend input Defaults { last: Int! = 9 }
    input Inner { x: Float! = 1 y: Int z: [Color!] = GREEN }
    input Tree { leaf: Int sure: Int! = 1 maybe: Int = 2 must: [Tree!] child: Tree colors: [Color!] grid: [[Int!]] name: String id: ID ratio: Float any: Any one: One }";

fn schema() -> Schema {
    common::read(TYPES)
}

/// The type written `text`.
#[track_caller]
fn type_of(schema: &Schema, text: &str) -> TypeRef {
    if let Some(inner) = text.strip_suffix('!') {
        return type_of(schema, inner).non_null();
    }
    match text.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        Some(item) => type_of(schema, item).list(),
        None => TypeRef::new(schema.type_named(text).unwrap_or_else(|| panic!("no type `{text}`")).id()),
    }
}

/// A document with `value` as its one argument.
#[track_caller]
fn document(value: &str) -> Document {
    format!("{{ f(a: {value}) }}").parse().unwrap_or_else(|error| panic!("{value}: {error}"))
}

/// The value in a document made by [`document`].
fn written(document: &Document) -> gather_syntax::Value<'_> {
    let Some(Definition::Operation(operation)) = document.definitions().get(0) else { panic!("not an operation") };
    let Some(Selection::Field(field)) = operation.selection_set().get(0) else { panic!("not a field") };
    field.arguments().get(0).expect("an argument").value()
}

/// The constant written `text`.
#[track_caller]
fn constant(text: &str) -> Value {
    Value::of(written(&document(text))).expect("no variable")
}

/// Makes a value that has no variable.
fn make<'a, V: Input<'a>>(schema: &Schema, value: V, ty: TypeRef) -> Result<Option<Value>, Mismatch<V>> {
    schema.coerce(value, ty, &|name| panic!("read `${name}`"))
}

/// Checks a value that has no variable.
fn check<'a, V: Input<'a>>(schema: &Schema, value: V, ty: TypeRef) -> Result<(), Mismatch<V>> {
    schema.fits(value, ty, false, &mut |usage| panic!("asked about `${}`", usage.name))
}

/// Of each pair, the first is made into the second, as a literal and as a constant.
#[track_caller]
fn makes(ty: &str, cases: &[(&str, &str)]) {
    let schema = schema();
    let expected = type_of(&schema, ty);
    for (text, made) in cases {
        let made = Some(constant(made));
        let literal = make(&schema, written(&document(text)), expected).map_err(|mismatch| mismatch.problem);
        assert_eq!(literal, Ok(made.clone()), "{text} for `{ty}`");
        let own = make(&schema, &constant(text), expected).map_err(|mismatch| mismatch.problem);
        assert_eq!(own, Ok(made), "{text} for `{ty}`, as a constant");
    }
}

/// Of each pair, the first is made into the second, as JSON.
#[track_caller]
fn makes_of_json(ty: &str, cases: &[(&str, &str)]) {
    let schema = schema();
    for (text, made) in cases {
        let result = make(&schema, Json(&constant(text)), type_of(&schema, ty)).map_err(|mismatch| mismatch.problem);
        assert_eq!(result, Ok(Some(constant(made))), "{text} for `{ty}`, as JSON");
    }
}

/// Whether `text` has `parts`, in order.
fn says(text: &str, parts: &[&str]) -> bool {
    let mut left = text;
    parts.iter().all(|part| match left.split_once(part) {
        Some((_, after)) => {
            left = after;
            true
        }
        None => false,
    })
}

/// Nothing is made of the values: each comes with the part of it that is wrong, and with
/// what the problem says. A literal and a constant say the same.
#[track_caller]
fn refuses(ty: &str, cases: &[(&str, &str, &[&str])]) {
    let schema = schema();
    let expected = type_of(&schema, ty);
    for (text, at, parts) in cases {
        let document = document(text);
        let literal = make(&schema, written(&document), expected).expect_err(text);
        assert_eq!(literal.at.to_string(), *at, "{text} for `{ty}`: {}", literal.problem);
        assert!(says(&literal.problem, parts), "{text} for `{ty}`: {}", literal.problem);
        let value = constant(text);
        let own = make(&schema, &value, expected).expect_err(text);
        assert_eq!((own.at.to_string(), own.problem), (literal.at.to_string(), literal.problem), "{text} for `{ty}`, as a constant");
    }
}

/// What is made of a literal with variables, or the part that is wrong and the problem. The
/// variables have the values given, as they are.
#[track_caller]
fn with(ty: &str, text: &str, variables: &[(&str, &str)]) -> Result<Option<Value>, (String, String)> {
    let schema = schema();
    let values: Vec<(&str, Value)> = variables.iter().map(|(name, value)| (*name, constant(value))).collect();
    let read = |name: &str| values.iter().find(|(known, _)| *known == name).map(|(_, value)| value);
    let document = document(text);
    schema.coerce(written(&document), type_of(&schema, ty), &read).map_err(|mismatch| (mismatch.at.to_string(), mismatch.problem))
}

/// The value made of a literal with variables is `made`.
#[track_caller]
fn makes_with(ty: &str, text: &str, variables: &[(&str, &str)], made: &str) {
    assert_eq!(with(ty, text, variables), Ok(Some(constant(made))), "{text} for `{ty}` with {variables:?}");
}

/// Nothing is made of a literal with variables: `at` is wrong, and the problem has `parts`.
#[track_caller]
fn refuses_with(ty: &str, text: &str, variables: &[(&str, &str)], at: &str, parts: &[&str]) {
    let (found, problem) = with(ty, text, variables).expect_err(text);
    assert_eq!(found, at, "{text} for `{ty}` with {variables:?}: {problem}");
    assert!(says(&problem, parts), "{text} for `{ty}` with {variables:?}: {problem}");
}

/// The variables of a request: the name, the type and the value of each.
type Given<'a> = &'a [(&'a str, &'a str, &'a str)];

/// What a request makes: the values of the variables come as JSON and are made for their own
/// types first, and the literal is made with them.
fn request(ty: &str, text: &str, variables: Given<'_>) -> Result<Option<Value>, String> {
    let schema = schema();
    let mut values = Vec::new();
    for (name, own, value) in variables {
        let made = make(&schema, Json(&constant(value)), type_of(&schema, own)).map_err(|mismatch| mismatch.problem)?;
        values.push((*name, made.expect("no variable is in it")));
    }
    let read = |name: &str| values.iter().find(|(known, _)| *known == name).map(|(_, value)| value);
    schema.coerce(written(&document(text)), type_of(&schema, ty), &read).map_err(|mismatch| mismatch.problem)
}

// ---------------------------------------------------------------------------------------
// Scalars and enums
// ---------------------------------------------------------------------------------------

/// Each built-in scalar makes its own kind of value, with a number written one way.
#[test]
fn scalars() {
    makes("Int", &[("0", "0"), ("-0", "0"), ("-12", "-12"), ("2147483647", "2147483647"), ("-2147483648", "-2147483648"), ("null", "null")]);
    makes(
        "Float",
        &[
            ("1", "1.0"),
            ("-0", "-0.0"),
            ("1.50", "1.5"),
            ("1.5e0", "1.5"),
            ("1E3", "1000.0"),
            ("100e-2", "1.0"),
            ("1e-999", "0.0"),
            ("12345678901234567890", "1.2345678901234567e19"),
            ("null", "null"),
        ],
    );
    makes("String", &[("\"\"", "\"\""), ("\"1\"", "\"1\""), ("\"\\u0041\\n\"", "\"A\\n\""), ("\"\"\"\n  a\n    b\n\"\"\"", "\"a\\n  b\""), ("null", "null")]);
    makes("Boolean", &[("true", "true"), ("false", "false"), ("null", "null")]);
    makes("ID", &[("\"a\"", "\"a\""), ("4", "\"4\""), ("-4", "\"-4\""), ("12345678901234567890123", "\"12345678901234567890123\""), ("null", "null")]);
}

/// What is not a value of a built-in scalar is made into nothing, in JSON too.
#[test]
fn what_is_not_a_scalar() {
    let cases: [(&str, &[&str]); 5] = [
        ("Int", &["2147483648", "-2147483649", "1.0", "1e3", "\"1\"", "true", "RED", "{}", "[1]"]),
        ("Float", &["1e999", "-1e999", "\"1.5\"", "true", "RED", "{}", "[1.5]"]),
        ("String", &["1", "1.5", "true", "RED", "{}", "[\"a\"]"]),
        ("Boolean", &["0", "1.5", "\"true\"", "TRUE", "{}", "[true]"]),
        ("ID", &["4.0", "true", "a", "{}", "[4]"]),
    ];
    let schema = schema();
    for (ty, texts) in cases {
        for text in texts {
            let value = constant(text);
            let shown = value.to_string();
            refuses(ty, &[(text, &shown, &[])]);
            assert!(make(&schema, Json(&value), type_of(&schema, ty)).is_err(), "{text} for `{ty}`, as JSON");
        }
    }
}

/// An enum value is named by a name where the form has names, and by a string where it has
/// none. A string of a literal names nothing.
#[test]
fn enums() {
    makes("Color", &[("RED", "RED"), ("GREEN", "GREEN"), ("null", "null")]);
    refuses("Color", &[("\"RED\"", "\"RED\"", &["a string", "`Color`"]), ("BLUE", "BLUE", &["`Color`", "`BLUE`"]), ("1", "1", &["`Color`"])]);
    refuses("[Color]", &[("[RED, \"RED\"]", "\"RED\"", &["in item 2", "a string"])]);

    makes_of_json("Color", &[("\"RED\"", "RED"), ("RED", "RED"), ("null", "null")]);
    makes_of_json("[Color!]", &[("\"RED\"", "[RED]"), ("[\"GREEN\", \"RED\"]", "[GREEN, RED]")]);
    makes_of_json("Tree", &[("{colors: \"RED\", name: \"RED\", id: \"RED\", any: \"RED\"}", "{sure: 1, maybe: 2, colors: [RED], name: \"RED\", id: \"RED\", any: \"RED\"}")]);
    let schema = schema();
    for text in ["\"BLUE\"", "\"red\"", "\"\"", "1", "true", "{}"] {
        let value = constant(text);
        let mismatch = make(&schema, Json(&value), type_of(&schema, "Color")).expect_err(text);
        assert!(mismatch.problem.contains("`Color`"), "{}", mismatch.problem);
        assert!(std::ptr::eq(mismatch.at.0, &value));
    }
}

/// What is given for a custom scalar is kept as it is given: its numbers as they are written,
/// its fields in their order, and a list as the one value that it is.
#[test]
fn custom_scalars() {
    let same = ["1", "-0", "1.50", "1e999", "\"RED\"", "true", "RED", "[]", "{}", "[1, [null], \"a\"]", "{b: 1, a: {d: [1.0], c: null}}", "null"];
    for text in same {
        makes("Any", &[(text, text)]);
        makes_of_json("Any", &[(text, text)]);
    }
    makes("[Any]", &[("{b: 1, a: 2}", "[{b: 1, a: 2}]"), ("[[1], 2]", "[[1], 2]"), ("1.50", "[1.50]")]);
    refuses("Any!", &[("null", "null", &["`Any!`"])]);
    refuses("Any", &[("[1, {a: 1, a: 2}]", "2", &["`a`", "twice"])]);
}

/// A message tells a number that has a fraction or an exponent from an integer.
#[test]
fn what_a_number_is_called() {
    for text in ["1.0", "1e3"] {
        refuses("Int", &[(text, text, &["a number with a fraction or an exponent is not a value of `Int`"])]);
        refuses("Color", &[(text, text, &["a number with a fraction or an exponent", "`Color`"])]);
    }
    refuses("Boolean", &[("1", "1", &["an integer is not a value of `Boolean`"])]);
}

/// Nothing is made for a type that no value can be given for, and the type is what is wrong.
/// Checking passes over it: that is said where the type is used.
#[test]
fn types_that_take_no_value() {
    let schema = common::read("type Query { a: Int } interface Node { a: Int } type One implements Node { a: Int } union Either = One | Query");
    for (name, kind) in [("Query", "an object type"), ("Node", "an interface"), ("Either", "a union")] {
        let own = TypeRef::new(schema.type_named(name).unwrap().id());
        for (ty, text, way) in [(own, "1", ""), (own.non_null(), "{a: 1}", ""), (own.list(), "1", ""), (own.non_null().list(), "[1]", "in item 1, ")] {
            let value = constant(text);
            let mismatch = make(&schema, &value, ty).expect_err(text);
            assert!(mismatch.problem.starts_with(&format!("{way}no value can be given for `{name}`, {kind}")), "{}", mismatch.problem);
            assert!(check(&schema, &value, ty).is_ok(), "{text} for `{}`", schema.written(ty));
        }
    }
}

// ---------------------------------------------------------------------------------------
// Lists and null
// ---------------------------------------------------------------------------------------

/// The specification's table for lists, row by row.
#[test]
fn list_table() {
    let numbers = [("[1, 2, 3]", "[1, 2, 3]"), ("1", "[1]"), ("null", "null")];
    let lists = [
        ("[[1], [2, 3]]", "[[1], [2, 3]]"),
        ("[1, 2, 3]", "[[1], [2], [3]]"),
        ("[1, null, 3]", "[[1], null, [3]]"),
        ("1", "[[1]]"),
        ("null", "null"),
    ];
    makes("[Int]", &numbers);
    makes_of_json("[Int]", &numbers);
    makes("[[Int]]", &lists);
    makes_of_json("[[Int]]", &lists);
    refuses("[Int]", &[("[1, \"b\", true]", "\"b\"", &["in item 2", "`Int`"])]);
    refuses("[[Int]]", &[("[[1], [\"b\"]]", "\"b\"", &["in item 2", "in item 1", "`Int`"])]);
}

/// Items are made for the item type, and one value is wrapped in as many lists as are left.
#[test]
fn lists() {
    makes("[Float!]!", &[("[1, 2.50]", "[1.0, 2.5]"), ("1", "[1.0]"), ("[]", "[]")]);
    makes("[[[ID]]]", &[("1", "[[[\"1\"]]]"), ("[1]", "[[[\"1\"]]]"), ("[[1], []]", "[[[\"1\"]], []]")]);
    makes("[Inner]", &[("{}", "[{x: 1.0, z: [GREEN]}]"), ("[{y: 1}, null]", "[{x: 1.0, y: 1, z: [GREEN]}, null]")]);
    makes("[One!]", &[("{b: 1}", "[{b: 1}]")]);
}

/// Null is made where the type has it, at each level by itself.
#[test]
fn null() {
    for ty in ["Int", "Any", "Color", "Tree", "One", "[Int!]", "[[Int!]!]"] {
        makes(ty, &[("null", "null")]);
        makes_of_json(ty, &[("null", "null")]);
        refuses(&format!("{ty}!"), &[("null", "null", &[&format!("`{ty}!`"), "null"])]);
    }
    makes("[Int]!", &[("[null]", "[null]")]);
    makes("[[Int]!]", &[("[[null], 1]", "[[null], [1]]")]);
    refuses("[Int!]", &[("[1, null]", "null", &["in item 2", "`Int!`"])]);
    refuses("[[Int]!]", &[("[null]", "null", &["in item 1", "`[Int]!`"])]);
    refuses("[[Int!]]", &[("[null, [null]]", "null", &["in item 2", "in item 1", "`Int!`"])]);
    refuses("Tree", &[("{sure: null}", "null", &["`sure`", "`Int!`"])]);
}

// ---------------------------------------------------------------------------------------
// Input objects
// ---------------------------------------------------------------------------------------

/// The specification's table for input objects, row by row.
#[test]
fn input_object_table() {
    let made: [(&str, Given<'_>, &str); 7] = [
        ("{ a: \"abc\", b: 123 }", &[], "{ a: \"abc\", b: 123 }"),
        ("{ a: null, b: 123 }", &[], "{ a: null, b: 123 }"),
        ("{ b: 123 }", &[], "{ b: 123 }"),
        ("{ a: $var, b: 123 }", &[("var", "String", "null")], "{ a: null, b: 123 }"),
        ("{ a: $var, b: 123 }", &[], "{ b: 123 }"),
        ("{ b: $var }", &[("var", "Int", "123")], "{ b: 123 }"),
        ("$var", &[("var", "Example", "{ b: 123 }")], "{ b: 123 }"),
    ];
    for (text, variables, expected) in made {
        assert_eq!(request("Example", text, variables), Ok(Some(constant(expected))), "{text} with {variables:?}");
    }
    let refused: [(&str, Given<'_>, &[&str]); 9] = [
        ("\"abc123\"", &[], &["a string", "`Example`"]),
        ("$var", &[("var", "Example", "\"abc123\"")], &["a string", "`Example`"]),
        ("{ a: \"abc\", b: \"123\" }", &[], &["in field `b`", "`Int`"]),
        ("{ a: \"abc\" }", &[], &["`b`", "required"]),
        ("{ b: $var }", &[], &["`b`"]),
        ("$var", &[("var", "Example", "{ a: \"abc\" }")], &["`b`", "required"]),
        ("{ a: \"abc\", b: null }", &[], &["in field `b`", "null"]),
        ("{ b: $var }", &[("var", "Int", "null")], &["in field `b`", "null"]),
        ("{ b: 123, c: \"xyz\" }", &[], &["no field `c`"]),
    ];
    for (text, variables, parts) in refused {
        let problem = request("Example", text, variables).expect_err(text);
        assert!(says(&problem, parts), "{text} with {variables:?}: {problem}");
    }
}

/// The fields of what is made stand in the order of the type, whatever order they are given
/// in, with the defaults among them. A default is made by the rules for its type too: an
/// integer for a `Float`, one value for a list, an object that leaves out fields.
#[test]
fn defaults() {
    let all = "{
      z: 1, float: 1.0, a: [2], grid: [[3.0]], id: \"4\", color: RED, nothing: null, inner: {x: 1.0, y: 5, z: [GREEN]}, inners: [{x: 1.0, z: [GREEN]}],
      any: {b: 1, a: [1.50, RED]}, last: 9
    }";
    makes("Defaults", &[("{}", all)]);
    makes_of_json("Defaults", &[("{}", all)]);
    // What is given takes the place of its default, null included, and a field that has no
    // default stands in its own place.
    makes(
        "Defaults",
        &[(
            "{last: 10, any: null, inners: [], inner: {z: null}, a: null, free: 7, color: GREEN, z: 0}",
            "{z: 0, free: 7, float: 1.0, a: null, grid: [[3.0]], id: \"4\", color: GREEN, nothing: null, inner: {x: 1.0, z: null}, inners: [], any: null, last: 10}",
        )],
    );
    makes("Tree", &[("{child: {maybe: null, leaf: 1}, leaf: 3}", "{leaf: 3, sure: 1, maybe: 2, child: {leaf: 1, sure: 1, maybe: null}}")]);
    refuses("Defaults", &[("{last: null}", "null", &["`last`", "`Int!`"]), ("{inner: {x: null}}", "null", &["`inner`", "`x`"])]);
}

/// What is wrong with an object is said as `fits` says it.
#[test]
fn what_is_not_an_input_object() {
    refuses(
        "Tree",
        &[
            ("[{}]", "[{}]", &["a list", "`Tree`"]),
            ("{leaf: 1, leaf: 2}", "2", &["`leaf`", "twice"]),
            ("{no: 1}", "1", &["no field `no`"]),
            ("{must: [{}, {child: {leaf: true}}]}", "true", &["in field `must`", "in item 2", "in field `child`", "in field `leaf`", "`Int`"]),
        ],
    );
}

/// The specification's table for `@oneOf` input objects, row by row.
#[test]
fn one_of_table() {
    let made: [(&str, Given<'_>, &str); 3] =
        [("{ a: \"abc\" }", &[], "{ a: \"abc\" }"), ("{ b: 123 }", &[], "{ b: 123 }"), ("$var", &[("var", "One", "{ a: \"abc\" }")], "{ a: \"abc\" }")];
    for (text, variables, expected) in made {
        assert_eq!(request("One", text, variables), Ok(Some(constant(expected))), "{text} with {variables:?}");
    }
    let refused: [(&str, Given<'_>); 11] = [
        ("{ a: null }", &[]),
        ("$var", &[("var", "One", "{ a: null }")]),
        ("{ a: $a }", &[]),
        ("{ a: \"abc\", b: 123 }", &[]),
        ("$var", &[("var", "One", "{ a: \"abc\", b: 123 }")]),
        ("{ a: \"abc\", b: null }", &[]),
        ("{ a: \"abc\", b: $b }", &[]),
        ("{ a: $a, b: $b }", &[("a", "String", "\"abc\"")]),
        ("{}", &[]),
        ("$var", &[("var", "One", "{}")]),
        ("{ a: $a, b: $b }", &[]),
    ];
    for (text, variables) in refused {
        let problem = request("One", text, variables).expect_err(text);
        assert!(says(&problem, &["`One`", "exactly one field"]), "{text} with {variables:?}: {problem}");
    }
    // Two things are wrong here, and either may be said.
    assert!(request("One", "{ a: 456, b: \"xyz\" }", &[]).is_err());
}

/// The one field of a `@oneOf` input object is made for its type, and what a variable turns
/// out to be counts as what is written does.
#[test]
fn one_of() {
    makes("One", &[("{list: 1}", "{list: [1]}"), ("{tree: {}}", "{tree: {sure: 1, maybe: 2}}"), ("{any: [null]}", "{any: [null]}"), ("null", "null")]);
    makes_of_json("One", &[("{color: \"RED\"}", "{color: RED}")]);
    makes_with("One", "{b: $v}", &[("v", "1")], "{b: 1}");
    makes_with("[One]", "{list: [$v]}", &[("v", "1")], "[{list: [1]}]");
    makes_with("One", "{tree: {leaf: $v}}", &[], "{tree: {sure: 1, maybe: 2}}");
    for variables in [&[][..], &[("v", "null")]] {
        refuses_with("[One]", "[{b: 1}, {b: $v}]", variables, "{b: $v}", &["in item 2", "`One`", "exactly one"]);
        refuses_with("One", "{a: \"\", b: $v}", variables, "{a: \"\", b: $v}", &["`One`", "exactly one"]);
    }
}

// ---------------------------------------------------------------------------------------
// Variables
// ---------------------------------------------------------------------------------------

/// A literal that is a variable is what the variable is, and nothing if it has no value: the
/// caller knows whether a default stands in.
#[test]
fn a_variable_by_itself() {
    makes_with("Int", "$v", &[("v", "1"), ("w", "2")], "1");
    makes_with("Int", "$v", &[("v", "null")], "null");
    makes_with("[Int!]!", "$v", &[("v", "[1]")], "[1]");
    makes_with("Any", "$v", &[("v", "{b: 1.50, a: 1}")], "{b: 1.50, a: 1}");
    refuses_with("Int!", "$v", &[("v", "null")], "$v", &["`$v`", "null", "`Int!`"]);
    refuses_with("[Int]!", "$v", &[("v", "null")], "$v", &["`$v`", "null", "`[Int]!`"]);
    for ty in ["Int", "Int!", "[Int]", "Tree!", "One", "Any"] {
        assert_eq!(with(ty, "$v", &[]), Ok(None), "`{ty}`");
    }
}

/// The value of a variable is put in as it is. It was made for the variable's own type, so
/// it is not made again: here that shows, since the values are ones that no type makes.
#[test]
fn a_variable_is_not_made_again() {
    makes_with("Float", "$v", &[("v", "1")], "1");
    makes_with("[Float]", "[$v, 1]", &[("v", "1")], "[1, 1.0]");
    makes_with("Tree", "{child: $v}", &[("v", "{}")], "{sure: 1, maybe: 2, child: {}}");
}

/// A variable as an item is the item, and one that has no value is null there.
#[test]
fn variables_in_lists() {
    makes_with("[Int]", "[$v, 1, $w]", &[("v", "7"), ("w", "null")], "[7, 1, null]");
    makes_with("[Int]", "[1, $v, 2]", &[], "[1, null, 2]");
    makes_with("[[Int]]", "[$v, [$w], 3]", &[], "[null, [null], [3]]");
    makes_with("[[Int]]", "[$v, [$w]]", &[("v", "[1]"), ("w", "2")], "[[1], [2]]");
    makes_with("[Int!]", "[$v]", &[("v", "1")], "[1]");
    refuses_with("[Int!]", "[1, $v]", &[], "$v", &["in item 2", "`$v`", "no value", "`Int!`"]);
    refuses_with("[Int!]", "[1, $v]", &[("v", "null")], "$v", &["in item 2", "`$v`", "null", "`Int!`"]);
    refuses_with("[[Int]!]", "[$v]", &[], "$v", &["in item 1", "`$v`", "`[Int]!`"]);
}

/// A variable that has no value leaves out its field, and the default of the field stands in
/// if it has one. Null is a value, and no default stands in for it.
#[test]
fn variables_in_fields() {
    makes_with("Tree", "{leaf: $v, sure: $v, maybe: $v}", &[("v", "7")], "{leaf: 7, sure: 7, maybe: 7}");
    makes_with("Tree", "{leaf: $v, sure: $v, maybe: $v}", &[], "{sure: 1, maybe: 2}");
    makes_with("Tree", "{leaf: $v, maybe: $v}", &[("v", "null")], "{leaf: null, sure: 1, maybe: null}");
    makes_with("Tree", "{child: {leaf: $v, maybe: $w}, colors: $c}", &[("w", "3"), ("c", "[RED]")], "{sure: 1, maybe: 2, child: {sure: 1, maybe: 3}, colors: [RED]}");
    makes_with("Defaults", "{inner: $v, float: $v}", &[], &make(&schema(), &constant("{}"), type_of(&schema(), "Defaults")).unwrap().unwrap().to_string());
    // One object where a list is expected is no other place for a variable.
    makes_with("[Tree]", "{leaf: $v}", &[("v", "1")], "[{leaf: 1, sure: 1, maybe: 2}]");
    refuses_with("Tree", "{sure: $v}", &[("v", "null")], "$v", &["in field `sure`", "`$v`", "`Int!`"]);
    refuses_with("Tree", "{one: {tree: {sure: $v}}}", &[("v", "null")], "$v", &["in field `one`", "in field `tree`", "in field `sure`", "`$v`"]);
    // Where the field has no default and no null, the variable is what is wrong.
    assert_eq!(with("Example", "{a: \"\", b: $v}", &[]), Err(("$v".to_owned(), "in field `b`, variable `$v` has no value, and `Int!` cannot be null".to_owned())));
}

/// Inside what is given for a custom scalar the same holds, with no type to say otherwise.
#[test]
fn variables_in_custom_scalars() {
    makes_with("Any", "{b: $v, a: [$v, {c: $v}]}", &[("v", "[1.50, RED]")], "{b: [1.50, RED], a: [[1.50, RED], {c: [1.50, RED]}]}");
    makes_with("Any", "{b: $v, a: [$v, {c: $v}]}", &[("v", "null")], "{b: null, a: [null, {c: null}]}");
    makes_with("Any!", "{b: $v, a: [1, $v, {c: $v}]}", &[], "{a: [1, null, {}]}");
    makes_with("Tree", "{any: {x: $v, y: $w}}", &[("w", "1")], "{sure: 1, maybe: 2, any: {y: 1}}");
}

// ---------------------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------------------

/// A random value that is mostly one of type `ty`.
fn random_value(schema: &Schema, ty: TypeRef, random: &mut Random, room: usize) -> Value {
    if random.once_in(40) {
        return any_value(random, 1);
    }
    if random.once_in(if ty.is_nullable() { 8 } else { 60 }) {
        return Value::Null;
    }
    if let Some(item) = ty.item() {
        if random.once_in(4) {
            return random_value(schema, item, random, room);
        }
        let len = if room == 0 { 0 } else { random.below(4) };
        return Value::List((0..len).map(|_| random_value(schema, item, random, room - 1)).collect());
    }
    let named = schema.type_definition(ty.named());
    match named.kind() {
        TypeKind::Enum => Value::enumeration(named.values().get(random.below(named.values().len())).unwrap().name()),
        TypeKind::InputObject => {
            let fields = named.input_fields();
            let mut given = Vec::new();
            let only = named.is_one_of().then(|| random.below(fields.len()));
            for (index, field) in fields.iter().enumerate() {
                let wanted = match only {
                    Some(only) => index == only || random.once_in(60),
                    None => field.is_required() && !random.once_in(40) || room > 0 && random.once_in(3),
                };
                if wanted {
                    given.push((field.name().into(), random_value(schema, field.ty(), random, room.saturating_sub(1))));
                }
            }
            random.shuffle(&mut given);
            if random.once_in(60) {
                given.push(("a".into(), 1.into()));
            }
            Value::Object(given)
        }
        _ => match named.name() {
            "Int" => Value::Int(random.pick(&["0", "-0", "7", "-2147483648"]).into()),
            "Float" if random.maybe() => Value::Int(random.pick(&["3", "-0", "12345678901234567890"]).into()),
            "Float" => Value::Float(random.pick(&["1.50", "1E3", "-0.0", "2.5e-9"]).into()),
            "Boolean" => random.maybe().into(),
            "ID" if random.maybe() => Value::Int(random.pick(&["4", "-0", "12345678901234567890"]).into()),
            "String" | "ID" => random.pick(&["", "RED", "a \"b\"\n"]).into(),
            _ => any_value(random, room),
        },
    }
}

/// A random value of any kind, in which some object may give a field twice.
fn any_value(random: &mut Random, room: usize) -> Value {
    match random.below(if room == 0 { 6 } else { 8 }) {
        0 => Value::Null,
        1 => Value::Int(random.pick(&["1", "-0", "99999999999"]).into()),
        2 => Value::Float(random.pick(&["1.50", "1e999"]).into()),
        3 => random.pick(&["RED", "x"]).into(),
        4 => random.maybe().into(),
        5 => Value::enumeration(random.pick(&["RED", "BLUE"])),
        6 => Value::List((0..random.below(3)).map(|_| any_value(random, room - 1)).collect()),
        _ => Value::Object((0..random.below(3)).map(|_| (random.pick(&["a", "b", "c", "d", "e"]).into(), any_value(random, room - 1))).collect()),
    }
}

/// Every type of input that the properties are looked at for.
const WANTED: [&str; 14] =
    ["Int", "Float!", "ID", "[Color!]", "[[Float]!]", "Any", "[Any!]", "Defaults", "Tree!", "[Tree!]", "[[Tree]]", "One", "[One!]!", "[[[Inner!]]]"];

/// What `fits` and `coerce` say of a value has to be the same. Returns what is made.
#[track_caller]
fn agree<'a, V: Input<'a>, P: PartialEq + Debug>(schema: &Schema, value: V, ty: TypeRef, place: impl Fn(V) -> P) -> Option<Value> {
    let checked = check(schema, value, ty).map_err(|mismatch| (place(mismatch.at), mismatch.problem));
    let made = make(schema, value, ty).map_err(|mismatch| (place(mismatch.at), mismatch.problem));
    assert_eq!(checked.as_ref().err(), made.as_ref().err(), "{value} for `{}`", schema.written(ty));
    made.ok().map(|made| made.expect("no variable is in it"))
}

/// How deep a value nests: 0 for one that is no list and no object.
fn levels(value: &Value) -> usize {
    match value {
        Value::List(items) => 1 + items.iter().map(levels).max().unwrap_or(0),
        Value::Object(fields) => 1 + fields.iter().map(|(_, value)| levels(value)).max().unwrap_or(0),
        _ => 0,
    }
}

/// What is made for a type is a value of it, no deeper than one may be, and is made into
/// itself.
#[track_caller]
fn settled(schema: &Schema, made: &Value, ty: TypeRef) {
    assert!(levels(made) <= Value::MAX_DEPTH, "{} levels were made for `{}`", levels(made), schema.written(ty));
    if let Err(mismatch) = check(schema, made, ty) {
        panic!("{made} was made for `{}`: {}", schema.written(ty), mismatch.problem);
    }
    let again = make(schema, made, ty).map_err(|mismatch| mismatch.problem);
    assert_eq!(again.as_ref(), Ok(&Some(made.clone())), "for `{}`", schema.written(ty));
}

/// Whether a string or an enum value is anywhere in `value`.
fn has_names(value: &Value) -> bool {
    match value {
        Value::String(_) | Value::Enum(_) => true,
        Value::List(items) => items.iter().any(has_names),
        Value::Object(fields) => fields.iter().any(|(_, value)| has_names(value)),
        _ => false,
    }
}

/// `value` with a string for each enum value, as JSON has it.
fn as_json(value: &Value) -> Value {
    match value {
        Value::Enum(name) => Value::String(name.clone()),
        Value::List(items) => Value::List(items.iter().map(as_json).collect()),
        Value::Object(fields) => Value::Object(fields.iter().map(|(name, value)| (name.clone(), as_json(value))).collect()),
        other => other.clone(),
    }
}

/// A value is made exactly if it fits, in each form, and all the forms make the same.
#[test]
fn what_fits_is_what_is_made() {
    let schema = schema();
    let (mut made, mut refused, mut nameless) = (0, 0, 0);
    for seed in 0..6_000 {
        let mut random = Random::new(seed);
        let ty = type_of(&schema, random.pick(&WANTED));
        let value = random_value(&schema, ty, &mut random, 4);
        let own = agree(&schema, &value, ty, |at: &Value| at as *const Value);
        let document = document(&value.to_string());
        let literal = agree(&schema, written(&document), ty, |at| at.span());
        assert_eq!(own, literal, "{value} for `{}`", schema.written(ty));
        let json = agree(&schema, Json(&value), ty, |at| at.0 as *const Value);
        if !has_names(&value) {
            nameless += 1;
            assert_eq!(own, json, "{value} for `{}`, as JSON", schema.written(ty));
        }
        let Some(own) = own else {
            refused += 1;
            continue;
        };
        made += 1;
        settled(&schema, &own, ty);
        // With strings for its enum values it is made as well, and the same but for what a
        // custom scalar was given.
        let strings = as_json(&value);
        let json = agree(&schema, Json(&strings), ty, |at| at.0 as *const Value).unwrap_or_else(|| panic!("{strings} for `{}`", schema.written(ty)));
        assert_eq!(as_json(&json), as_json(&own), "{value}");
    }
    assert!(made > 2000 && refused > 500 && nameless > 1000, "{made} made, {refused} refused, {nameless} without a name");
}

/// The same for the types and the defaults of random schemas.
#[test]
fn random_schemas() {
    let (mut defaults, mut made) = (0, 0);
    for seed in 0..200 {
        let schema = common::read(&common::generate(seed).text);
        let mut random = Random::new(!seed);
        for field in schema.types().iter().flat_map(|ty| ty.input_fields().iter()) {
            if let Some(default) = field.default_value() {
                let value = agree(&schema, default, field.ty(), |at: &Value| at as *const Value).expect("a default is a value of its type");
                settled(&schema, &value, field.ty());
                defaults += 1;
            }
            for _ in 0..4 {
                let value = random_value(&schema, field.ty(), &mut random, 3);
                if let Some(value) = agree(&schema, &value, field.ty(), |at: &Value| at as *const Value) {
                    settled(&schema, &value, field.ty());
                    made += 1;
                }
            }
        }
    }
    assert!(defaults > 50 && made > 500, "{defaults} defaults, {made} made");
}

/// Writes a value twice: with variables in it, and with what the variables stand for in
/// their places.
struct Substitution<'s> {
    schema: &'s Schema,
    random: Random,
    variables: Vec<(String, Option<Value>)>,
}

impl Substitution<'_> {
    /// `ty` is `None` inside what is given for a custom scalar. The second text is `None`
    /// where a variable that has no value stands.
    fn write(&mut self, value: &Value, ty: Option<TypeRef>, top: bool, may_miss: bool) -> (String, Option<String>) {
        if !top && self.random.once_in(5) {
            let name = format!("v{}", self.variables.len());
            let own = match (self.random.below(4), ty) {
                (0, _) if may_miss => Some(None),
                (1, _) => Some(Some(Value::Null)),
                (_, Some(ty)) => make(self.schema, value, ty).ok(),
                (_, None) => make(self.schema, value, type_of(self.schema, "Any")).ok(),
            };
            if let Some(own) = own {
                let plain = own.as_ref().map(Value::to_string);
                self.variables.push((name.clone(), own));
                return (format!("${name}"), plain);
            }
        }
        let named = ty.map(|ty| self.schema.type_definition(ty.named()));
        match value {
            Value::List(items) => {
                // Where there is no list left in the type, a custom scalar takes the list.
                let item = ty.and_then(TypeRef::item);
                let (texts, plain): (Vec<_>, Vec<_>) = items.iter().map(|value| self.write(value, item, false, true)).unzip();
                let plain: Vec<_> = plain.into_iter().map(|text| text.unwrap_or("null".to_owned())).collect();
                (format!("[{}]", texts.join(", ")), Some(format!("[{}]", plain.join(", "))))
            }
            Value::Object(fields) => {
                let object = named.filter(|named| named.kind() == TypeKind::InputObject);
                let repeats = fields.iter().enumerate().any(|(index, (name, _))| fields[..index].iter().any(|(other, _)| other == name));
                // A field of a `@oneOf` input object is there even if its variable has no
                // value, so leaving it out is the same only if it is the one field.
                let may_miss = !repeats && (fields.len() == 1 || !object.is_some_and(|object| object.is_one_of()));
                let (mut text, mut plain) = (Vec::new(), Vec::new());
                for (name, value) in fields {
                    let ty = object.and_then(|object| object.input_field(name)).map(|field| field.ty());
                    let (with, without) = match object.is_some() && ty.is_none() {
                        // No such field: whatever is there is wrong.
                        true => (value.to_string(), Some(value.to_string())),
                        false => self.write(value, ty, false, may_miss),
                    };
                    text.push(format!("{name}: {with}"));
                    plain.extend(without.map(|without| format!("{name}: {without}")));
                }
                (format!("{{{}}}", text.join(", ")), Some(format!("{{{}}}", plain.join(", "))))
            }
            other => (other.to_string(), Some(other.to_string())),
        }
    }
}

/// A literal with variables is made into what the literal without them is, with the value of
/// each written in its place: null in a list and nothing in an object for one that has none.
#[test]
fn a_variable_is_its_value() {
    let schema = schema();
    let (mut made, mut refused, mut missing) = (0, 0, 0);
    for seed in 0..12_000 {
        let mut random = Random::new(seed);
        let ty = type_of(&schema, random.pick(&WANTED));
        let value = random_value(&schema, ty, &mut random, 4);
        let mut substitution = Substitution { schema: &schema, random, variables: Vec::new() };
        let (text, plain) = substitution.write(&value, Some(ty), true, false);
        let variables = substitution.variables;
        if variables.is_empty() {
            continue;
        }
        missing += variables.iter().filter(|(_, value)| value.is_none()).count();
        let read = |name: &str| variables.iter().find(|(known, _)| known == name).expect("a variable of the text").1.as_ref();
        let with = schema.coerce(written(&document(&text)), ty, &read).map_err(|mismatch| mismatch.problem);
        let without = make(&schema, &constant(&plain.expect("no variable at the top")), ty).map_err(|mismatch| mismatch.problem);
        match (with, without) {
            (Ok(with), Ok(without)) => {
                assert_eq!(with, without, "{text} for `{}` with {variables:?}", schema.written(ty));
                made += 1;
            }
            (Err(_), Err(_)) => refused += 1,
            (with, without) => panic!("{text} for `{}` with {variables:?}: {with:?}, and without variables {without:?}", schema.written(ty)),
        }
    }
    assert!(made > 1000 && refused > 200 && missing > 200, "{made} made, {refused} refused, {missing} without a value");
}

// ---------------------------------------------------------------------------------------
// Depth
// ---------------------------------------------------------------------------------------

/// The types of the tests of depth: nothing in them has a default.
const DEEP: &str = "type Query { a: Int } scalar Any input T { o: T l: [T] any: Any }";

/// `levels` lists and objects, one in another, that are a value of `T` and of `Any`. The
/// innermost is empty.
fn deep(levels: usize, lists: bool) -> Value {
    let mut value = None;
    for level in (0..levels).rev() {
        value = Some(match lists && level % 2 == 1 {
            true => Value::List(value.into_iter().collect()),
            false => Value::Object(value.into_iter().map(|value| (if lists { "l" } else { "o" }.into(), value)).collect()),
        });
    }
    value.expect("a level")
}

/// A value of `Value::MAX_DEPTH` levels is made, and one of a level more is not, for a type
/// and for a custom scalar. However deep a value is, it is refused and nothing worse.
#[test]
fn the_deepest_value() {
    let schema = common::read(DEEP);
    for name in ["T", "Any"] {
        let ty = type_of(&schema, name);
        for lists in [false, true] {
            for levels in [1, 2, Value::MAX_DEPTH - 1, Value::MAX_DEPTH, Value::MAX_DEPTH + 1, Value::MAX_DEPTH + 2, 100_000] {
                let value = deep(levels, lists);
                let results = [make(&schema, &value, ty), make(&schema, Json(&value), ty).map_err(|mismatch| Mismatch { at: mismatch.at.0, problem: mismatch.problem })];
                for result in results {
                    match result {
                        Ok(made) => {
                            assert!(levels <= Value::MAX_DEPTH, "{levels} levels for `{name}`");
                            assert_eq!(made.as_ref(), Some(&value));
                            settled(&schema, &value, ty);
                        }
                        Err(mismatch) => {
                            assert!(levels > Value::MAX_DEPTH, "{levels} levels for `{name}`: {}", mismatch.problem);
                            assert!(mismatch.problem.contains("deeper than 128 levels"), "{}", mismatch.problem);
                            let past = (0..Value::MAX_DEPTH).fold(&value, |value, _| match value {
                                Value::Object(fields) => &fields[0].1,
                                Value::List(items) => &items[0],
                                _ => unreachable!("a level is a list or an object"),
                            });
                            assert!(std::ptr::eq(mismatch.at, past), "the mismatch is not where the limit is met");
                        }
                    }
                }
                // To drop it would go as deep as it is.
                std::mem::forget(value);
            }
        }
    }
}

/// What is given for a custom scalar counts as any value does: it has the levels that are
/// left where it stands, when a value is checked and when it is made.
#[test]
fn a_deep_custom_scalar_in_a_deep_value() {
    let schema = common::read(DEEP);
    let ty = type_of(&schema, "T");
    for objects in [1, 2, 64, Value::MAX_DEPTH - 1, Value::MAX_DEPTH] {
        for past in [0, 1] {
            let levels = Value::MAX_DEPTH - objects + past;
            let any = if levels == 0 { Value::from(1) } else { deep(levels, true) };
            let value = (1..objects).fold(Value::Object(vec![("any".into(), any)]), |inner, _| Value::Object(vec![("o".into(), inner)]));
            let made = agree(&schema, &value, ty, |at: &Value| at as *const Value);
            assert_eq!(made, (past == 0).then_some(value), "{levels} levels in {objects} objects");
        }
    }
    // The value of a variable is as it was given, however deep it stands and is.
    let document = document(&format!("{}{{any: [$v]}}{}", "{o: ".repeat(125), "}".repeat(125)));
    let value = deep(Value::MAX_DEPTH, true);
    let made = schema.coerce(written(&document), ty, &|_| Some(&value)).map_err(|mismatch| mismatch.problem);
    assert_eq!(levels(&made.unwrap().unwrap()), 126 + 1 + Value::MAX_DEPTH);
}

/// The deepest literal that a document can hold is made: its selection set is a level too.
#[test]
fn the_deepest_literal() {
    let schema = common::read(DEEP);
    for name in ["T", "Any"] {
        for lists in [false, true] {
            let value = deep(Document::MAX_DEPTH - 1, lists);
            let document = document(&value.to_string());
            let made = make(&schema, written(&document), type_of(&schema, name)).map_err(|mismatch| mismatch.problem);
            assert_eq!(made, Ok(Some(value)), "for `{name}`");
            assert!(format!("{{ f(a: {}) }}", deep(Document::MAX_DEPTH, lists)).parse::<Document>().is_err());
        }
    }
}

/// Each list that one value is taken as is a level: here one around each object, which
/// doubles the levels.
#[test]
fn wrapping_counts_as_depth() {
    let schema = common::read("type Query { a: Int } input T { l: [T] }");
    let ty = type_of(&schema, "T");
    for (objects, fits) in [(1, true), (64, true), (65, false), (100, false), (Value::MAX_DEPTH, false)] {
        let value = (1..objects).fold(Value::Object(Vec::new()), |inner, _| Value::Object(vec![("l".into(), inner)]));
        let made = agree(&schema, &value, ty, |at: &Value| at as *const Value);
        assert_eq!(made.as_ref().map(levels), fits.then_some(2 * objects - 1), "{objects} objects");
        if let Some(made) = made {
            settled(&schema, &made, ty);
        }
    }
}

/// The stack that a walk of a value has to do with. Without optimization a level takes many
/// times what it takes with it, and the stack is the one that a thread gets by default.
const SMALL_STACK: usize = if cfg!(debug_assertions) { 2 * 1024 * 1024 } else { 256 * 1024 };

/// Lists that are not written use no more of the stack than those that are: many of them
/// around each of many objects are a mismatch, and nothing worse.
#[test]
fn many_wrappers_around_many_objects() {
    for wrappers in [0, 1, 4, 16, 63] {
        let work = move || {
            let schema = common::read(&format!("type Query {{ a: Int }} input T {{ x: {}T{} }}", "[".repeat(wrappers), "]".repeat(wrappers)));
            let ty = type_of(&schema, "T");
            let value = (1..Value::MAX_DEPTH).fold(Value::Object(Vec::new()), |inner, _| Value::Object(vec![("x".into(), inner)]));
            for made in [agree(&schema, &value, ty, |at: &Value| at as *const Value), agree(&schema, Json(&value), ty, |at| at.0 as *const Value)] {
                assert_eq!(made.is_some(), wrappers == 0, "{wrappers} wrappers");
            }
            if wrappers > 0 {
                let problem = check(&schema, &value, ty).unwrap_err().problem;
                assert!(problem.ends_with("the value nests deeper than 128 levels"), "{problem}");
            }
        };
        std::thread::Builder::new().stack_size(SMALL_STACK).spawn(work).unwrap().join().unwrap();
    }
}

/// The levels of the defaults that are filled in count: a chain of types, each of which
/// fills in the next.
#[test]
fn defaults_count_as_depth() {
    let types = Value::MAX_DEPTH;
    let mut text = "type Query { a: Int }".to_owned();
    for number in 0..types {
        text.push_str(&format!(" input T{number} {{ x: T{} = {{}} }}", number + 1));
    }
    let schema = common::read(&format!("{text} input T{types} {{ x: Int = 1 }}"));
    let empty = Value::Object(Vec::new());
    // As deep as a value may be, and one level more.
    let ty = type_of(&schema, "T1");
    let made = agree(&schema, &empty, ty, |at: &Value| at as *const Value).expect("128 levels");
    assert_eq!(levels(&made), Value::MAX_DEPTH);
    settled(&schema, &made, ty);
    let first = type_of(&schema, "T0");
    assert_eq!(agree(&schema, &empty, first, |at: &Value| at as *const Value), None);
    let problem = check(&schema, &empty, first).unwrap_err().problem;
    assert_eq!(problem, "the value nests deeper than 128 levels with the default of field `x` of `T0`");
}

/// The text of `inside` in the field `o` of as many objects as are asked for.
fn in_objects(count: usize, inside: &str) -> String {
    format!("{}{inside}{}", "{o: ".repeat(count), "}".repeat(count))
}

/// A field that is left out needs as many levels as its default is deep, where the object
/// stands: at depth `d` a default of `k` levels fits as long as `d + k` is no more than a
/// value may have. A field that is given needs what it is given.
#[test]
fn a_default_needs_its_levels() {
    for k in [1, 2, 3, 60, Value::MAX_DEPTH - 1] {
        let default = format!("{}{}", "[".repeat(k), "]".repeat(k));
        let schema = common::read(&format!("type Query {{ a: Int }} scalar Any input T {{ o: T d: D }} input D {{ x: Any = {default} }}"));
        let ty = type_of(&schema, "T");
        for past in [0, 1] {
            // How deep the object that leaves the field out stands, with itself.
            let d = Value::MAX_DEPTH - k + past;
            let place = |inside: &str| match d {
                1 => (inside.to_owned(), type_of(&schema, "D")),
                _ => (in_objects(d - 2, &format!("{{d: {inside}}}")), ty),
            };
            let innermost = Value::Object(Vec::new());
            let (value, at) = match d {
                1 => (innermost, type_of(&schema, "D")),
                _ => ((2..d).fold(Value::Object(vec![("d".into(), innermost)]), |inner, _| Value::Object(vec![("o".into(), inner)])), ty),
            };
            let made = agree(&schema, &value, at, |at: &Value| at as *const Value);
            assert_eq!(made.as_ref().map(levels), (past == 0).then_some(Value::MAX_DEPTH), "{k} levels at depth {d}");
            if past == 1 {
                let mismatch = check(&schema, &value, at).unwrap_err();
                assert_eq!(mismatch.at, &Value::Object(Vec::new()));
                assert!(mismatch.problem.ends_with("deeper than 128 levels with the default of field `x` of `D`"), "{}", mismatch.problem);
            }
            // The rest is read from texts, which have a level less than a value may have.
            if d > Document::MAX_DEPTH - 1 {
                continue;
            }
            // What stands for the field takes the place of its default.
            for given in ["{x: null}", "{x: 1}"] {
                let (text, ty) = place(given);
                assert!(agree(&schema, &constant(&text), ty, |at: &Value| at as *const Value).is_some(), "{given} at depth {d}");
            }
            // A variable may turn out to have no value, so checking counts the default.
            // Making knows whether it has one.
            let (text, ty) = place("{x: $v}");
            let document = document(&text);
            let checked = schema.fits(written(&document), ty, false, &mut |_| Ok(())).map_err(|mismatch| (mismatch.at.to_string(), mismatch.problem));
            let one = Value::from(1);
            for value in [&one, &Value::Null] {
                assert!(schema.coerce(written(&document), ty, &|_| Some(value)).is_ok(), "{value} at depth {d}");
            }
            let made = schema.coerce(written(&document), ty, &|_| None).map(|_| ()).map_err(|mismatch| (mismatch.at.to_string(), mismatch.problem));
            assert_eq!(checked, made, "{k} levels at depth {d}");
            assert_eq!(checked.is_ok(), past == 0, "{k} levels at depth {d}");
            if let Err((at, problem)) = checked {
                assert_eq!(at, "{x: $v}");
                assert!(problem.ends_with("with the default of field `x` of `D`"), "{problem}");
            }
        }
    }
}

/// The same for a default whose levels are only the lists that one value is taken as.
#[test]
fn a_default_needs_the_levels_of_its_lists() {
    for lists in [1, 2, 63] {
        let wrapped = format!("{}Int{}", "[".repeat(lists), "]".repeat(lists));
        let schema = common::read(&format!("type Query {{ a: Int }} input T {{ o: T d: D }} input D {{ x: {wrapped} = 1 }}"));
        for past in [0, 1] {
            let d = Value::MAX_DEPTH - lists + past;
            let innermost = Value::Object(vec![("d".into(), Value::Object(Vec::new()))]);
            let value = (2..d).fold(innermost, |inner, _| Value::Object(vec![("o".into(), inner)]));
            let made = agree(&schema, &value, type_of(&schema, "T"), |at: &Value| at as *const Value);
            assert_eq!(made.as_ref().map(levels), (past == 0).then_some(Value::MAX_DEPTH), "{lists} lists at depth {d}");
        }
    }
}

/// A variable that is given for a field with no default needs no levels.
#[test]
fn a_variable_without_a_default_needs_no_levels() {
    let schema = common::read(DEEP);
    let document = document(&in_objects(Document::MAX_DEPTH - 2, "{o: $v}"));
    assert!(schema.fits(written(&document), type_of(&schema, "T"), false, &mut |_| Ok(())).is_ok());
}

/// The types of values near the limit, with wrappers, defaults that fill in others, and a
/// custom scalar.
fn towers() -> Schema {
    let mut text = format!(
        "type Query {{ a: Int }} scalar Any
        input T {{ o: T l: [T] w: [[[[T]]]] ww: {}T{} i: [[[[[Int]]]]] any: Any c: C0 cs: [[C0!]] n: Int = 1 }}",
        "[".repeat(63),
        "]".repeat(63)
    );
    for number in 0..CHAIN {
        text.push_str(&format!(" input C{number} {{ x: C{} = {{}} y: Int }}", number + 1));
    }
    text.push_str(&format!(" input C{CHAIN} {{ z: [[Int]] = 1 any: Any = {{ a: [[1]] }} }}"));
    common::read(&text)
}

/// How many types of [`towers`] fill in the next.
const CHAIN: usize = 20;

/// A random value of `T`, and how deep it is once it is made, as counted from the rules and
/// not from what is made. It goes down until about `target` levels.
fn tower(random: &mut Random, target: usize) -> (Value, usize) {
    // From the inside out: the depth of what is in the object that is made next.
    let (mut value, mut depth) = (None, 0);
    loop {
        let mut fields: Vec<(Box<str>, Value)> = Vec::new();
        let mut inside = 0;
        if let Some((name, inner)) = value.take() {
            fields.push((name, inner));
            inside = depth;
        }
        // What stands beside it: seldom, or most values would be too deep by one of these.
        if random.once_in(6) {
            let (name, beside, levels) = match random.below(6) {
                0 => ("i", Value::from(1), 5),
                1 => ("i", constant("[[1, [2]], null]"), 5),
                2 => {
                    let levels = 1 + random.below(20);
                    ("any", deep(levels, random.maybe()), levels)
                }
                3 => ("c", constant("{}"), CHAIN + 1 + 3),
                4 => ("c", constant("{x: null}"), 1),
                _ => ("cs", constant("{x: {}, y: 1}"), 2 + CHAIN + 1 + 3),
            };
            fields.push((name.into(), beside));
            inside = inside.max(levels);
            random.shuffle(&mut fields);
        }
        let object = Value::Object(fields);
        depth = inside + 1;
        if depth >= target {
            return (object, depth);
        }
        let (name, wrappers) = random.pick(&[("o", 0), ("o", 0), ("o", 0), ("l", 1), ("w", 4), ("o", 0), ("l", 1), ("w", 4), ("ww", 63)]);
        // What would go past the target is seldom taken, so that many values come to it.
        let (name, wrappers) = if depth + wrappers >= target && !random.once_in(20) { ("o", 0) } else { (name, wrappers) };
        // As many of the lists as are written, from the outermost. The others are not.
        let written = random.below(wrappers + 1);
        depth += wrappers;
        value = Some((name.into(), (0..written).fold(object, |inner, _| Value::List(vec![inner]))));
    }
}

/// Near the limit too, a value is made exactly if it fits, in each form and with the same
/// mismatch, and what is made is a value of its type that is no deeper than one may be. How
/// deep it comes out is what the rules say.
#[test]
fn values_near_the_limit() {
    let schema = towers();
    let ty = type_of(&schema, "T");
    let (mut made, mut refused, mut exactly, mut one_past) = (0, 0, 0, 0);
    for seed in 0..1_000 {
        let mut random = Random::new(seed);
        let target = Value::MAX_DEPTH + 2 - random.pick(&[0, 1, 1, 1, 2, 2, 2, 3, 10, 40]);
        let (value, depth) = tower(&mut random, target);
        let own = agree(&schema, &value, ty, |at: &Value| at as *const Value);
        assert_eq!(own.as_ref().map(levels), (depth <= Value::MAX_DEPTH).then_some(depth), "seed {seed}: {value}");
        assert_eq!(agree(&schema, Json(&value), ty, |at| at.0 as *const Value), own);
        // A document takes a level for itself.
        if let Ok(document) = format!("{{ f(a: {value}) }}").parse::<Document>() {
            assert_eq!(agree(&schema, written(&document), ty, |at| at.span()), own);
        }
        exactly += usize::from(depth == Value::MAX_DEPTH);
        one_past += usize::from(depth == Value::MAX_DEPTH + 1);
        match own {
            Some(own) => {
                settled(&schema, &own, ty);
                made += 1;
            }
            None => refused += 1,
        }
    }
    assert!(made > 200 && refused > 200 && exactly > 100 && one_past > 100, "{made} made, {refused} refused, {exactly} at the limit, {one_past} one past it");
}

// ---------------------------------------------------------------------------------------
// Forms and accessors
// ---------------------------------------------------------------------------------------

/// JSON differs from a constant in what a string is, at every level, and in nothing else.
#[test]
fn the_shape_of_json() {
    let value = constant("[\"RED\", {a: \"b\", c: RED}, 1, 1.50, true, null]");
    let json = Json(&value);
    assert_eq!(json.shape(), Shape::List(6));
    assert_eq!(json.item(0).unwrap().shape(), Shape::Text("RED"));
    assert_eq!((&value).item(0).unwrap().shape(), Shape::String);
    let (name, inner) = json.item(1).unwrap().field(0).unwrap();
    assert_eq!((name, inner.shape(), inner.string().as_deref()), ("a", Shape::Text("b"), Some("b")));
    assert_eq!(json.item(1).unwrap().field(1).unwrap().1.shape(), Shape::Enum("RED"));
    for index in 2..6 {
        let (one, same) = (json.item(index).unwrap(), (&value).item(index).unwrap());
        assert_eq!((one.shape(), one.string()), (same.shape(), None));
    }
    assert!(json.item(6).is_none() && json.field(0).is_none());
    assert_eq!(json.to_string(), value.to_string());
}

/// The text of a string is what it says, not how it is written, and nothing else has one.
#[test]
fn the_text_of_a_string() {
    for (text, says) in [("\"a\\nb\"", Some("a\nb")), ("\"\"\"\n  a\n\"\"\"", Some("a")), ("\"\"", Some("")), ("RED", None), ("1", None), ("[\"a\"]", None), ("null", None)] {
        let document = document(text);
        assert_eq!(written(&document).string().as_deref(), says, "{text}");
        assert_eq!((&constant(text)).string().as_deref(), says, "{text}, as a constant");
    }
    assert_eq!(written(&document("$v")).string(), None);
}

/// Each accessor reads the values of its kind, and no other.
#[test]
fn accessors() {
    /// The names of the accessors that read `value`.
    fn reads(value: &Value) -> Vec<&'static str> {
        let all = [
            ("null", value.is_null()),
            ("i32", value.as_i32().is_some()),
            ("f64", value.as_f64().is_some()),
            ("str", value.as_str().is_some()),
            ("bool", value.as_bool().is_some()),
            ("enum", value.as_enum().is_some()),
            ("list", value.as_list().is_some()),
            ("get", value.get("a").is_some()),
        ];
        all.into_iter().filter(|(_, reads)| *reads).map(|(name, _)| name).collect()
    }
    let cases: [(&str, &[&str]); 12] = [
        ("null", &["null"]),
        ("1", &["i32", "f64"]),
        ("2147483648", &["f64"]),
        ("1.0", &["f64"]),
        ("1e999", &[]),
        ("\"1\"", &["str"]),
        ("false", &["bool"]),
        ("RED", &["enum"]),
        ("[]", &["list"]),
        ("[{a: 1}]", &["list"]),
        ("{a: null}", &["get"]),
        ("{b: {a: 1}}", &[]),
    ];
    for (text, expected) in cases {
        assert_eq!(reads(&constant(text)), expected, "{text}");
    }
    assert_eq!(constant("-2147483648").as_i32(), Some(i32::MIN));
    assert_eq!((constant("-3").as_f64(), constant("2.50e1").as_f64()), (Some(-3.0), Some(25.0)));
    assert_eq!((constant("\"a\"").as_str(), constant("RED").as_enum()), (Some("a"), Some("RED")));
    assert_eq!((constant("true").as_bool(), constant("false").as_bool()), (Some(true), Some(false)));
    assert_eq!(constant("[1, RED]").as_list(), Some(&[Value::from(1), Value::enumeration("RED")][..]));
    let object = constant("{a: 1, b: 2, a: 3}");
    assert_eq!((object.get("a"), object.get("b"), object.get("c")), (Some(&Value::from(1)), Some(&Value::from(2)), None));
}
