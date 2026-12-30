//! The rules for input: a value against a type, through `Schema::fits`, for the constants of
//! a schema and for the values written in a document. What fits and what does not, where a
//! mismatch points and what it says, and what is asked about a variable.
//!
//! In a value that does not fit, `‹` and `›` stand around the part that is wrong. A value
//! with no variable in it is checked in both forms, which have to say the same.

use std::borrow::Cow;
use std::fmt;

use gather_schema::*;
use gather_syntax::{Definition, Selection};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// The types that values are checked against.
fn schema() -> Schema {
    "
    type Query { a: Int }
    scalar Any
    enum Color { RED GREEN }
    input Example { a: String b: Int! }
    input One @oneOf { a: String b: Int tree: Tree list: [Int!] }
    input Tree {
      leaf: Int
      sure: Int! = 1
      maybe: Int = 1
      nothing: Int = null
      color: Color
      any: Any
      child: Tree
      children: [Tree!]
      grid: [[Int!]!] = []
      one: One
      example: Example
    }
    "
    .parse()
    .unwrap_or_else(|errors| panic!("{errors}"))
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

/// A document with `value` as its one argument, and where in it the value starts.
#[track_caller]
fn document(value: &str) -> (Document, usize) {
    let before = "{ f(a: ";
    let document = format!("{before}{value}) }}").parse().unwrap_or_else(|error| panic!("{value}: {error}"));
    (document, before.len())
}

/// The value in a document made by [`document`].
fn written(document: &Document) -> gather_syntax::Value<'_> {
    let Some(Definition::Operation(operation)) = document.definitions().get(0) else { panic!("not an operation") };
    let Some(Selection::Field(field)) = operation.selection_set().get(0) else { panic!("not a field") };
    field.arguments().get(0).expect("an argument").value()
}

/// Checks a value that has no variable.
fn check<'a, V: Input<'a>>(schema: &Schema, value: V, ty: TypeRef) -> Result<(), Mismatch<V>> {
    schema.fits(value, ty, false, &mut |usage| panic!("asked about `${}`", usage.name))
}

/// Each value fits the type, in both forms.
#[track_caller]
fn fit(ty: &str, values: &[&str]) {
    let schema = schema();
    let expected = type_of(&schema, ty);
    for text in values {
        let (document, _) = document(text);
        let value = written(&document);
        if let Err(mismatch) = check(&schema, value, expected) {
            panic!("{text} does not fit `{ty}`: {}", mismatch.problem);
        }
        let constant = Value::of(value).expect("no variable");
        assert!(check(&schema, &constant, expected).is_ok(), "{text} for `{ty}`, as a constant");
    }
}

/// Each value does not fit the type. The mismatch is at the marked part, and its problem has
/// the parts that are given, in order.
#[track_caller]
fn misfit(ty: &str, values: &[(&str, &[&str])]) {
    let schema = schema();
    let expected = type_of(&schema, ty);
    for (marked, parts) in values {
        let (before, rest) = marked.split_once('‹').expect("a mark where the part starts");
        let (part, after) = rest.split_once('›').expect("a mark where the part ends");
        let (document, start) = document(&format!("{before}{part}{after}"));
        let value = written(&document);
        let Err(mismatch) = check(&schema, value, expected) else { panic!("{marked} fits `{ty}`") };
        let from = start + before.len();
        assert_eq!(mismatch.at.span(), Span::new(from as u32, (from + part.len()) as u32), "{marked} for `{ty}`: {}", mismatch.problem);
        let mut left = &*mismatch.problem;
        for part in *parts {
            left = match left.split_once(part) {
                Some((_, after)) => after,
                None => panic!("{part:?} is not next in {:?}, for {marked}", mismatch.problem),
            };
        }

        let constant = Value::of(value).expect("no variable");
        let same = check(&schema, &constant, expected).expect_err(marked);
        assert_eq!(same.problem, mismatch.problem, "{marked}, as a constant");
        assert_eq!(Some(same.at), Value::of(mismatch.at).as_ref(), "{marked}, as a constant");
    }
}

/// What is asked about the variables of a value that otherwise fits: each as
/// `name:Type`, then ` default` and ` oneOf` where those are said.
#[track_caller]
fn asked(ty: &str, text: &str, has_default: bool) -> Vec<String> {
    let schema = schema();
    let (document, _) = document(text);
    let mut asked = Vec::new();
    let result = schema.fits(written(&document), type_of(&schema, ty), has_default, &mut |usage| {
        assert_eq!(usage.at.span().text(document.source()), format!("${}", usage.name), "a usage is at its variable");
        let default = if usage.has_default { " default" } else { "" };
        let one_of = if usage.one_of { " oneOf" } else { "" };
        asked.push(format!("{}:{}{default}{one_of}", usage.name, schema.written(usage.ty)));
        Ok(())
    });
    if let Err(mismatch) = result {
        panic!("{text} does not fit `{ty}`: {}", mismatch.problem);
    }
    asked
}

// ---------------------------------------------------------------------------------------
// Shapes
// ---------------------------------------------------------------------------------------

/// A value of each kind has its shape in both forms, and gives its items or fields in the
/// order written, and nothing past them.
#[test]
fn shapes() {
    /// The shape of a value and of all that is in it.
    fn outline<'a, V: Input<'a>>(value: V) -> String {
        let shape = value.shape();
        let (items, fields) = match shape {
            Shape::List(len) => (len, 0),
            Shape::Object(len) => (0, len),
            _ => (0, 0),
        };
        for past in [0, 1, usize::MAX - 9] {
            assert!(value.item(items + past).is_none() && value.field(fields + past).is_none(), "past the end of {value}");
        }
        let mut inside: Vec<String> = (0..items).map(|index| outline(value.item(index).unwrap())).collect();
        inside.extend((0..fields).map(|index| value.field(index).unwrap()).map(|(name, value)| format!("{name}={}", outline(value))));
        match inside.is_empty() {
            true => format!("{shape:?}"),
            false => format!("{shape:?}<{}>", inside.join(" ")),
        }
    }
    let expected = [
        ("null", "Null"),
        ("-12", "Int(\"-12\")"),
        ("1.50e3", "Float(\"1.50e3\")"),
        ("\"12\"", "String"),
        ("\"\"\"block\"\"\"", "String"),
        ("true", "Boolean(true)"),
        ("RED", "Enum(\"RED\")"),
        ("[]", "List(0)"),
        ("{}", "Object(0)"),
        ("[1, [null], RED]", "List(3)<Int(\"1\") List(1)<Null> Enum(\"RED\")>"),
        ("{b: 1, a: {c: []}, b: false}", "Object(3)<b=Int(\"1\") a=Object(1)<c=List(0)> b=Boolean(false)>"),
    ];
    for (text, shape) in expected {
        let (document, _) = document(text);
        let value = written(&document);
        assert_eq!(outline(value), shape, "{text}");
        assert_eq!(outline(&Value::of(value).unwrap()), shape, "{text}, as a constant");
    }
    let (document, _) = document("[$v, {a: $w}]");
    assert_eq!(outline(written(&document)), "List(2)<Variable(\"v\") Object(1)<a=Variable(\"w\")>>");
}

// ---------------------------------------------------------------------------------------
// What fits
// ---------------------------------------------------------------------------------------

/// Each built-in scalar takes the literals the specification says, and no other.
#[test]
fn scalars() {
    let others = |name: &'static str, texts: &'static [&'static str]| {
        for text in texts {
            misfit(name, &[(&format!("‹{text}›"), &[&format!("`{name}`")])]);
        }
    };
    fit("Int", &["0", "-1", "2147483647", "-2147483648", "null"]);
    others("Int", &["1.0", "1e3", "\"1\"", "true", "RED", "{}", "[1]"]);
    misfit("Int", &[("‹2147483648›", &["`2147483648`"]), ("‹-2147483649›", &["`-2147483649`"])]);

    fit("Float", &["0", "1.5", "-1e-9", "12345678901234567890", "null"]);
    others("Float", &["\"1.5\"", "true", "RED", "{}", "[1.5]"]);
    misfit("Float", &[("‹1e999›", &["`1e999`"])]);

    fit("String", &["\"\"", "\"\"\"block\"\"\"", "null"]);
    others("String", &["1", "1.5", "true", "RED", "{}", "[\"a\"]"]);

    fit("Boolean", &["true", "false", "null"]);
    others("Boolean", &["0", "1.5", "\"true\"", "TRUE", "{}", "[true]"]);

    fit("ID", &["\"a\"", "4", "12345678901234567890", "null"]);
    others("ID", &["1.5", "true", "a", "{}", "[4]"]);

    // What a custom scalar takes is for its own code to say.
    fit("Any", &["1", "1e999", "\"a\"", "true", "RED", "[1, \"a\", [null]]", "{a: 1, b: [{a: 2}, {a: 3}]}", "null"]);
    misfit("Any!", &[("‹null›", &["`Any!`"])]);
}

/// An object gives no field twice, not even in a value for a custom scalar, however deep it
/// stands. The same name in two objects is no repetition.
#[test]
fn repeated_fields_for_a_custom_scalar() {
    fit("Any", &["{a: {a: {a: 1}}}", "[{a: 1}, {a: 1}]", "{a: {c: 1}, b: {c: 1}}"]);
    let repeated: &[(&str, &[&str])] = &[
        ("{a: 1, a: ‹2›}", &["`a`", "twice"]),
        ("{a: 1, b: 2, a: ‹1›, b: 2}", &["`a`", "twice"]),
        ("{a: 1, a: ‹{b: 1}›}", &["`a`", "twice"]),
        ("[1, {a: 1, a: ‹2›}]", &["`a`", "twice"]),
        ("{x: {y: {b: 1, a: 1, b: ‹null›}}}", &["`b`", "twice"]),
        ("[[{x: {a: 1, a: ‹[2]›}}], 1]", &["`a`", "twice"]),
        ("{x: [{}, {a: RED, a: ‹\"\"›}]}", &["`a`", "twice"]),
    ];
    misfit("Any", repeated);
    misfit("Any!", repeated);
    misfit("Tree", &[("{child: {any: [{a: 1, a: ‹2›}]}}", &["in field `child`", "in field `any`", "`a`", "twice"])]);

    // A variable in such a value is not asked about, whether or not the value fits.
    let schema = schema();
    let (document, _) = document("[$v, {a: $v, a: $w}]");
    let mismatch = check(&schema, written(&document), type_of(&schema, "Any")).unwrap_err();
    assert_eq!(mismatch.at.span().text(document.source()), "$w");
}

/// Of several repeated fields in a value for a custom scalar, the first in the order written
/// is returned, as it is for any other type.
#[test]
fn the_first_repeated_field_for_a_custom_scalar() {
    misfit(
        "Any",
        &[
            ("[{a: 1, a: ‹2›}, {b: 1, b: 2}]", &["`a`", "twice"]),
            ("{x: {a: 1, a: ‹2›}, y: {b: 1, b: 2}}", &["`a`", "twice"]),
        ],
    );
}

/// A value for a custom scalar is as deep as any value may be and no deeper, and a repeated
/// field at the bottom of the deepest is still found.
#[test]
fn a_deep_value_for_a_custom_scalar() {
    let schema = schema();
    let any = type_of(&schema, "Any");
    let object = |fields: &[&str]| Value::Object(fields.iter().map(|&name| (name.into(), Value::Null)).collect());
    for levels in [Value::MAX_DEPTH, Value::MAX_DEPTH + 1, 100_000] {
        for (bottom, twice) in [(object(&["a", "b"]), false), (object(&["a", "a"]), true)] {
            // The object at the bottom is a level too.
            let deep = (1..levels).fold(bottom, |inner, level| match level % 2 {
                0 => Value::List(vec![inner]),
                _ => Value::Object(vec![("a".into(), inner)]),
            });
            // To drop it would go as deep as it is, also if an assertion fails.
            let deep = std::mem::ManuallyDrop::new(deep);
            let problem = check(&schema, &*deep, any).err().map(|mismatch| mismatch.problem);
            let expected = match (levels > Value::MAX_DEPTH, twice) {
                (true, _) => Some("the value nests deeper than 128 levels"),
                (false, true) => Some("field `a` is given twice"),
                (false, false) => None,
            };
            assert_eq!(problem.as_deref(), expected, "{levels} levels");
        }
    }
}

/// An enum takes its own names and nothing else, not even a string that says one.
#[test]
fn enums() {
    fit("Color", &["RED", "GREEN", "null"]);
    misfit("Color", &[("‹BLUE›", &["`Color`", "`BLUE`"]), ("‹red›", &["`red`"])]);
    for text in ["\"RED\"", "1", "1.5", "true", "[RED]", "{}"] {
        misfit("Color", &[(&format!("‹{text}›"), &["`Color`", "an enum"])]);
    }
}

/// Null stands for any type that is nullable where the null is, and for no other.
#[test]
fn null() {
    for ty in ["Int", "Any", "Color", "Tree", "[Int!]", "[[Int!]!]"] {
        fit(ty, &["null"]);
        misfit(&format!("{ty}!"), &[("‹null›", &[&format!("`{ty}!`"), "null"])]);
    }
    fit("[Int]!", &["[null, 1]"]);
}

/// A list takes items of its item type, and one value as a list of that one, however many
/// lists there are. The examples are those of the specification.
#[test]
fn lists() {
    fit("[Int]", &["[1, 2, 3]", "[]", "[1, null]", "1", "null"]);
    misfit("[Int]", &[("[1, ‹\"b\"›, true]", &["`Int`"]), ("‹\"1\"›", &["`Int`"]), ("[‹[1]›, 2]", &["`Int`"])]);
    misfit("[Int!]", &[("[1, ‹null›]", &["`Int!`"])]);
    fit("[[Int]]", &["[[1], [2, 3]]", "[1, 2, 3]", "[1, null]", "[1, [null], 2]", "[[1], 2]", "1", "null"]);
    misfit("[[Int]]", &[("[[1], [2, ‹[3]›]]", &["`Int`"]), ("[1, ‹\"a\"›]", &["`Int`"])]);
    misfit("[[Int!]!]!", &[("[[1], ‹null›]", &["`[Int!]!`"]), ("[[1], [2, ‹null›]]", &["`Int!`"]), ("‹null›", &["`[[Int!]!]!`"])]);
    fit("[Tree]", &["{leaf: 1}", "[{leaf: 1}, {}]"]);
    fit("[Any]", &["[1, [2]]", "{a: 1}"]);
}

/// An input object takes its own fields, each once, and has all those that are required.
/// The examples are those of the specification.
#[test]
fn input_objects() {
    fit("Example", &["{a: \"abc\", b: 123}", "{a: null, b: 123}", "{b: 123}", "null"]);
    misfit(
        "Example",
        &[
            ("‹\"abc123\"›", &["`Example`", "an input object"]),
            ("{a: \"abc\", b: ‹\"123\"›}", &["`b`", "`Int`"]),
            ("‹{a: \"abc\"}›", &["`b`", "`Example`"]),
            ("{a: \"abc\", b: ‹null›}", &["`b`", "`Int!`"]),
            ("{b: 123, c: ‹\"xyz\"›}", &["`Example`", "`c`"]),
            ("‹{}›", &["`b`"]),
            ("‹[{b: 1}]›", &["`Example`"]),
            ("{b: 1, a: \"x\", b: ‹2›}", &["`b`", "twice"]),
        ],
    );
    // A default stands in for a field that is not given, but not for null.
    fit("Tree", &["{}", "{sure: 2}", "{maybe: null}", "{leaf: null, children: null}"]);
    misfit("Tree", &[("{sure: ‹null›}", &["`sure`", "`Int!`"])]);
}

/// A `@oneOf` input object takes exactly one field, which is not null. The examples are those
/// of the specification.
#[test]
fn one_of_input_objects() {
    fit("One", &["{a: \"abc\"}", "{b: 123}", "null"]);
    misfit(
        "One",
        &[
            // The null is what is wrong, and with no field or several the object is.
            ("{a: ‹null›}", &["`One`", "exactly one"]),
            ("‹{a: \"abc\", b: 123}›", &["exactly one"]),
            ("{a: ‹456›, b: \"xyz\"}", &["`a`", "`String`"]),
            ("‹{a: \"abc\", b: null}›", &["exactly one"]),
            ("‹{a: null, b: 1}›", &["exactly one"]),
            ("‹{}›", &["exactly one"]),
            ("{c: ‹1›}", &["`c`"]),
        ],
    );
}

// ---------------------------------------------------------------------------------------
// Mismatches
// ---------------------------------------------------------------------------------------

/// A mismatch is at the innermost value that is wrong, and says the fields and the items,
/// counted from 1, that lead to it, outermost first. One value given for a list is no item.
#[test]
fn the_way_to_a_mismatch() {
    misfit(
        "Tree",
        &[
            ("‹1›", &["`Tree`"]),
            ("{leaf: ‹RED›}", &["in field `leaf`", "`Int`"]),
            ("{child: {leaf: 1, child: {color: ‹1›}}}", &["in field `child`", "in field `child`", "in field `color`", "`Color`"]),
            ("{children: [{}, {leaf: ‹true›}]}", &["in field `children`", "in item 2", "in field `leaf`", "`Int`"]),
            ("{children: {leaf: ‹true›}}", &["in field `children`", "in field `leaf`", "`Int`"]),
            ("{children: [{}, ‹null›]}", &["in field `children`", "in item 2", "`Tree!`"]),
            ("{grid: [[1], [2, 3, ‹null›]]}", &["in field `grid`", "in item 2", "in item 3", "`Int!`"]),
            ("{child: {one: ‹1›}}", &["in field `child`", "in field `one`", "`One`"]),
            ("{child: {one: ‹{}›}}", &["in field `child`", "in field `one`", "`One`"]),
            ("{one: {tree: {example: ‹{a: \"\"}›}}}", &["in field `one`", "in field `tree`", "in field `example`", "`b`"]),
            ("{child: {child: {no: ‹[1, 2]›}}}", &["in field `child`", "in field `child`", "`Tree`", "`no`"]),
        ],
    );
    misfit("[[Tree]]", &[("[[{}], [{}, {child: {leaf: ‹\"\"›}}]]", &["in item 2", "in item 2", "in field `child`", "in field `leaf`", "`Int`"])]);
}

/// The way says nothing that is not there: a value that is wrong itself has none, and one
/// value given for a list is not called an item of it.
#[test]
fn the_whole_way() {
    let schema = schema();
    for (ty, text, way) in [
        ("[Int]", "[\"a\"]", "in item 1, "),
        ("[Int]", "\"a\"", ""),
        ("Tree", "{children: {leaf: \"a\"}}", "in field `children`, in field `leaf`, "),
        ("Tree", "{children: [{}, {leaf: \"a\"}]}", "in field `children`, in item 2, in field `leaf`, "),
    ] {
        let own = check(&schema, &Value::from("a"), type_of(&schema, "Int")).unwrap_err().problem;
        let (document, _) = document(text);
        let mismatch = check(&schema, written(&document), type_of(&schema, ty)).unwrap_err();
        assert_eq!(mismatch.problem, format!("{way}{own}"), "{text} for `{ty}`");
    }
}

/// Of several things wrong, the first in the order written is returned, and what is missing
/// comes after what is written.
#[test]
fn the_first_mismatch() {
    misfit("[Int!]", &[("[1, ‹null›, \"a\", null]", &["`Int!`"])]);
    misfit(
        "Tree",
        &[
            ("{color: ‹1›, leaf: \"a\"}", &["`color`"]),
            ("{leaf: ‹\"a\"›, color: 1}", &["`leaf`"]),
            ("{no: ‹1›, leaf: \"a\"}", &["`no`"]),
            ("{leaf: 1, leaf: ‹\"a\"›, no: 1}", &["`leaf`", "twice"]),
        ],
    );
    misfit("Example", &[("{a: ‹1›}", &["`a`"])]);
}

/// The value that a mismatch gives back is the one inside the value that was checked, not a
/// copy of it.
#[test]
fn a_mismatch_borrows_the_value() {
    let schema = schema();
    let value = Value::List(vec![Value::from("same"), Value::from("same")]);
    let ty = type_of(&schema, "[Color]");
    let mismatch = check(&schema, &value, ty).unwrap_err();
    let Value::List(items) = &value else { unreachable!() };
    assert!(std::ptr::eq(mismatch.at, &items[0]));
    assert!(format!("{mismatch:?}").contains("same"));
}

// ---------------------------------------------------------------------------------------
// Depth
// ---------------------------------------------------------------------------------------

/// A value may be `Value::MAX_DEPTH` lists and objects deep, in any mix. The first one past
/// that is the mismatch, and nothing deeper is looked at, however deep the value is.
#[test]
fn the_deepest_value() {
    let wrapped = format!("{}T{}", "[".repeat(63), "]".repeat(63));
    let schema: Schema = format!("type Query {{ a: Int }} input T {{ object: T list: [T] lists: {wrapped} }}").parse().unwrap();
    let ty = type_of(&schema, "T");
    // The field that leads on, how many lists stand in it before the next object, and how many
    // levels each level that is written comes to: an object given for a list is in a list that
    // is not written. A type has 63 lists at most, so a value of nothing but lists is never
    // too deep.
    for (field, lists, each) in [("object", 0, 1), ("list", 1, 1), ("lists", 63, 1), ("list", 0, 2)] {
        for levels in [1, 2, Value::MAX_DEPTH - 1, Value::MAX_DEPTH, Value::MAX_DEPTH + 1, Value::MAX_DEPTH + 2, 100_000, Value::MAX_DEPTH / 2, Value::MAX_DEPTH / 2 + 1] {
            // From the inside out. The innermost is empty, and is a level as well.
            let mut inner: Option<Value> = None;
            for level in (0..levels).rev() {
                inner = Some(match level % (lists + 1) {
                    0 => Value::Object(inner.into_iter().map(|value| (field.into(), value)).collect()),
                    _ => Value::List(inner.into_iter().collect()),
                });
            }
            let value = inner.expect("a level");
            // The outermost is in no list.
            let deep = each * (levels - 1) + 1;
            match check(&schema, &value, ty) {
                Ok(()) => assert!(deep <= Value::MAX_DEPTH, "{levels} levels through `{field}` fit"),
                Err(mismatch) => {
                    assert!(deep > Value::MAX_DEPTH, "{levels} levels through `{field}`: {}", mismatch.problem);
                    assert!(mismatch.problem.contains("deeper than 128 levels"), "{}", mismatch.problem);
                    let past = (0..Value::MAX_DEPTH / each).fold(&value, |value, _| match value {
                        Value::Object(fields) => &fields[0].1,
                        Value::List(items) => &items[0],
                        _ => unreachable!("a level is a list or an object"),
                    });
                    assert!(std::ptr::eq(mismatch.at, past), "the mismatch is not where the limit is met");
                }
            }
            // To drop it would go as deep as it is.
            std::mem::forget(value);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Variables
// ---------------------------------------------------------------------------------------

/// A variable is asked about with the type expected where it stands, and whether a default
/// stands in for it there.
#[test]
fn what_is_asked_about_a_variable() {
    let expected: &[(&str, &str, bool, &[&str])] = &[
        // The value itself: the whole type, and `has_default` as it is given.
        ("Int", "$v", false, &["v:Int"]),
        ("Int!", "$v", true, &["v:Int! default"]),
        ("[Int!]!", "$v", false, &["v:[Int!]!"]),
        ("[Int!]!", "$v", true, &["v:[Int!]! default"]),
        ("Color", "$v", false, &["v:Color"]),
        ("One!", "$v", true, &["v:One! default"]),
        // An item of a list, for which nothing stands in.
        ("[Int!]!", "[$v, 1, $w]", true, &["v:Int!", "w:Int!"]),
        ("[[Int!]!]", "[$v, [$w]]", true, &["v:[Int!]!", "w:Int!"]),
        // A field, with the default that the field has, whatever the object is given for.
        ("Tree", "{leaf: $a, sure: $b, maybe: $c, nothing: $d}", false, &["a:Int", "b:Int! default", "c:Int default", "d:Int default"]),
        ("Tree", "{leaf: $a}", true, &["a:Int"]),
        ("Tree", "{children: $a, child: $b}", false, &["a:[Tree!]", "b:Tree"]),
        ("Tree", "{children: [$a, {sure: $b}]}", false, &["a:Tree!", "b:Int! default"]),
        ("Tree", "{children: {sure: $b}}", false, &["b:Int! default"]),
        ("Tree", "{grid: $a}", false, &["a:[[Int!]!] default"]),
        ("Tree", "{grid: [$a, [$b]]}", false, &["a:[Int!]!", "b:Int!"]),
        ("[Tree]", "{leaf: $a}", true, &["a:Int"]),
        // A field of a `@oneOf` input object. What is inside its value is not one.
        ("One", "{a: $v}", true, &["v:String oneOf"]),
        ("[One]", "[{a: $v}, $w]", false, &["v:String oneOf", "w:One"]),
        ("One", "{list: $v}", false, &["v:[Int!] oneOf"]),
        ("One", "{list: [$v]}", false, &["v:Int!"]),
        ("One", "{tree: {leaf: $v, one: {b: $w}}}", false, &["v:Int", "w:Int oneOf"]),
        // One variable in two places is asked about twice.
        ("Tree", "{leaf: $v, maybe: $v}", false, &["v:Int", "v:Int default"]),
        // A variable given for a required field gives it.
        ("Example", "{b: $v}", false, &["v:Int!"]),
        // No type is expected of what is inside a value of a custom scalar.
        ("Any", "$v", false, &["v:Any"]),
        ("Any", "[$v, {a: $w}]", false, &[]),
        ("Int", "1", true, &[]),
    ];
    for (ty, text, has_default, usages) in expected {
        assert_eq!(asked(ty, text, *has_default), *usages, "{text} for `{ty}`");
    }
}

/// What is answered about a variable decides whether it fits: an error is the mismatch, at
/// the variable, with the way to it, and nothing after it is asked about.
#[test]
fn what_is_answered_about_a_variable() {
    let schema = schema();
    let cases: [(&str, &str, &[&str]); 5] = [
        ("Int", "$bad", &["no good"]),
        ("[Int]", "[$fine, $bad, $never]", &["in item 2", "no good"]),
        ("Tree", "{leaf: $fine, child: {leaf: $bad}, maybe: $never}", &["in field `child`", "in field `leaf`", "no good"]),
        ("One", "{a: $bad}", &["in field `a`", "no good"]),
        // It comes before what is wrong later, and before what is missing.
        ("Example", "{a: $bad, c: 1}", &["in field `a`", "no good"]),
    ];
    for (ty, text, parts) in cases {
        let (document, _) = document(text);
        let ty = type_of(&schema, ty);
        let mismatch = schema.fits(written(&document), ty, false, &mut |usage| match usage.name {
            "bad" => Err("no good".to_owned()),
            "fine" => Ok(()),
            other => panic!("asked about `${other}` in {text}"),
        });
        let mismatch = mismatch.expect_err(text);
        assert_eq!(mismatch.at.span().text(document.source()), "$bad", "{text}");
        assert!(mismatch.problem.ends_with("no good"), "{}", mismatch.problem);
        let mut left = &*mismatch.problem;
        for part in parts {
            left = left.split_once(part).unwrap_or_else(|| panic!("{part:?} in {}", mismatch.problem)).1;
        }
    }
}

/// A variable is taken as it is answered, and not looked into: nothing else about it is
/// wrong, whatever type is expected.
#[test]
fn a_variable_is_not_looked_into() {
    for ty in ["Int", "Int!", "[Int!]!", "[[Color!]!]!", "Color!", "Example!", "One!", "Any!"] {
        assert_eq!(asked(ty, "$v", false), [format!("v:{ty}")]);
    }
    // One field, whose variable is answered for, is exactly one. Two are not.
    let schema = schema();
    let one = type_of(&schema, "One");
    let (two, _) = document("{a: $v, b: $w}");
    let mismatch = schema.fits(written(&two), one, false, &mut |_| Ok(())).unwrap_err();
    assert_eq!(mismatch.at.span(), written(&two).span());
}

// ---------------------------------------------------------------------------------------
// Other forms
// ---------------------------------------------------------------------------------------

/// A form of value that is not of this crate can be checked too: here, numbers in lists.
#[test]
fn a_form_of_ones_own() {
    enum Numbers {
        One(&'static str),
        Many(Vec<Numbers>),
    }
    impl fmt::Display for Numbers {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("numbers")
        }
    }
    impl<'a> Input<'a> for &'a Numbers {
        fn shape(self) -> Shape<'a> {
            match self {
                Numbers::One(text) => Shape::Int(text),
                Numbers::Many(items) => Shape::List(items.len()),
            }
        }
        fn string(self) -> Option<Cow<'a, str>> {
            None
        }
        fn item(self, index: usize) -> Option<Self> {
            match self {
                Numbers::One(_) => None,
                Numbers::Many(items) => items.get(index),
            }
        }
        fn field(self, _: usize) -> Option<(&'a str, Self)> {
            None
        }
    }
    let schema = schema();
    let value = Numbers::Many(vec![Numbers::One("1"), Numbers::One("99999999999")]);
    assert!(check(&schema, &value, type_of(&schema, "[Float!]")).is_ok());
    let mismatch = check(&schema, &value, type_of(&schema, "[Int!]")).map_err(|mismatch| mismatch.problem);
    assert!(mismatch.unwrap_err().contains("`99999999999`"));
}
