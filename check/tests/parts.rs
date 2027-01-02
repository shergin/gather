//! The checker's own parts: the bytes of a case, the parser, the reference executor, the
//! shrinker.

mod common;

use std::collections::HashMap;

use common::*;
use manifold_check::choices::{Choices, bytes_for, from_hex, join, split, to_hex};
use manifold_check::json::{Difference, Value, difference, parse};
use manifold_check::model::{About, Argument, Condition, ENUMS, Entry, Enum, Failing, Kind, Links, Mistake, Model, Obj, Outcome, Position, Rule, Text, Via};
use manifold_check::reference::{self, Failed, execute, execute_with};
use manifold_check::runner::{Case, check};
use manifold_check::shrink::shrink;
use manifold_engine::{ErrorKind, PathStep};

// ---- Bytes ------------------------------------------------------------------------------

#[test]
fn choices_are_read_in_order_and_end_in_zeros() {
    let mut choices = Choices::new(&[1, 2, 3]);
    assert_eq!([choices.byte(), choices.byte(), choices.byte(), choices.byte()], [1, 2, 3, 0]);
    choices.go_to(1);
    assert_eq!((choices.byte(), choices.taken()), (2, 2));
}

#[test]
fn two_parts_are_joined_and_split() {
    let long = [7; 300];
    for (first, second) in [(&[][..], &[][..]), (&[1, 2], &[3]), (&[], &[1]), (&[1], &[]), (&long, &[1, 2])] {
        assert_eq!(split(&join(first, second)), (first, second));
    }
    // A length that is not there, and one that is too large.
    assert_eq!(split(&[1]), (&[][..], &[][..]));
    assert_eq!(split(&[9, 0, 1, 2]), (&[1, 2][..], &[][..]));
}

#[test]
fn odds_are_never_met_by_a_zero() {
    for (byte, rate, met) in [(0, 255, false), (1, 255, true), (255, 1, true), (254, 1, false), (255, 0, false)] {
        assert_eq!(Choices::new(&[byte]).odds(rate), met, "{byte} at {rate}");
    }
}

#[test]
fn bytes_are_printed_and_read_back() {
    let bytes = bytes_for(1, 2);
    assert_eq!(from_hex(&to_hex(&bytes)), Some(bytes));
    assert_eq!(from_hex("0"), None);
    assert_eq!(from_hex("0g"), None);
}

#[test]
fn a_case_without_bytes_is_the_simplest_one() {
    for bytes in [&[][..], &[0; 40]] {
        let case = Case::read(bytes);
        assert_eq!((case.model.positions.len(), case.model.nodes, case.renderings.len()), (1, 1, 1));
        assert!(case.model.positions[0].fields.is_empty());
        assert!(check(bytes).is_ok());
    }
}

#[test]
fn a_case_is_read_the_same_every_time() {
    for index in 0..50 {
        let bytes = bytes_for(9, index);
        let [one, two] = [(); 2].map(|()| {
            let case = Case::read(&bytes);
            let renderings: Vec<String> = case.renderings.iter().map(|rendering| rendering.to_string()).collect();
            format!("{}{renderings:?}{:?}", case.model, case.cancel_after)
        });
        assert_eq!(one, two);
    }
}

// ---- The parser -------------------------------------------------------------------------

#[test]
fn values_are_parsed() {
    let cases = [
        ("null", Value::Null),
        (" true ", Value::Bool(true)),
        ("\t\r\n false", Value::Bool(false)),
        ("0", Value::Int(0)),
        ("-12", Value::Int(-12)),
        ("9223372036854775807", Value::Int(i64::MAX)),
        ("9223372036854775808", Value::Float(9_223_372_036_854_775_808.0)),
        ("1.5", Value::Float(1.5)),
        ("1e2", Value::Float(100.0)),
        ("1E+2", Value::Float(100.0)),
        ("-1.25e-2", Value::Float(-0.0125)),
        ("5e-324", Value::Float(f64::from_bits(1))),
        (r#""""#, Value::Str(String::new())),
        (r#""a\"\\\/\b\f\n\r\t""#, Value::Str("a\"\\/\u{8}\u{c}\n\r\t".into())),
        (r#""\u0041\u00e9\ud83d\ude00\uffff""#, Value::Str("Aé😀\u{ffff}".into())),
        ("\"é😀\u{7f}\"", Value::Str("é😀\u{7f}".into())),
        ("[]", Value::List(vec![])),
        ("[ 1 , [ ] ]", Value::List(vec![Value::Int(1), Value::List(vec![])])),
        ("{}", Value::Object(vec![])),
        // The order of the keys, and a key that appears twice.
        (r#"{ "b" : 1, "a":2,"b":null}"#, Value::Object(vec![("b".into(), Value::Int(1)), ("a".into(), Value::Int(2)), ("b".into(), Value::Null)])),
    ];
    for (text, value) in cases {
        assert_eq!(parse(text.as_bytes()), Ok(value), "{text}");
    }
    let Ok(Value::Float(zero)) = parse(b"-0") else { panic!("`-0` is a number") };
    assert!(zero == 0.0 && zero.is_sign_negative());
}

#[test]
fn text_that_is_not_json_is_refused() {
    let texts = [
        "",
        " ",
        "nul",
        "nulll",
        "True",
        "NaN",
        "inf",
        "-",
        "+1",
        "01",
        "-01",
        "1.",
        ".5",
        "1e",
        "1e+",
        "0x1",
        "1 2",
        "{}{}",
        "\u{feff}1",
        "1\u{a0}",
        "/**/1",
        "[",
        "]",
        "[1",
        "[1,]",
        "[,1]",
        "[1 2]",
        "{",
        "{,}",
        r#"{"a"}"#,
        r#"{"a":}"#,
        r#"{"a":1,}"#,
        "{a:1}",
        r#"{"a" 1}"#,
        "{1:1}",
        "'a'",
        "\"",
        "\"a",
        r#""\""#,
        r#""\x""#,
        r#""\u12""#,
        r#""\u12g4""#,
        r#""\ud800""#,
        r#""\ud800a""#,
        r#""\ud800\u0041""#,
        r#""\udc00""#,
        "\"\n\"",
        "\"\u{0}\"",
        "\"\u{1f}\"",
    ];
    for text in texts {
        assert!(parse(text.as_bytes()).is_err(), "{text:?}");
    }
    assert!(parse(b"\"\xff\"").is_err());
    assert!(parse(&[b'['; 100_000]).is_err());
}

#[test]
fn trees_are_compared() {
    let tree = |text: &str| parse(text.as_bytes()).unwrap();
    let real = |expected: &Value, found: &str| match difference(expected, &tree(found)) {
        Some(Difference::Real(text)) => text,
        other => panic!("{other:?}"),
    };
    let expected = tree(r#"{"a":[1,{"b":"x"}],"c":2}"#);
    assert_eq!(difference(&expected, &expected), None);
    assert_eq!(real(&expected, r#"{"a":[1,{"b":"y"}],"c":2}"#), r#"at ["a",1,"b"]: expected "x", found "y""#);
    assert_eq!(real(&expected, r#"{"c":2,"a":[1,{"b":"x"}]}"#), r#"at []: expected the key "a", found "c""#);
    assert_eq!(real(&expected, r#"{"a":[1],"c":2}"#), r#"at ["a"]: expected 2 items, found 1"#);
    assert_eq!(real(&expected, r#"{"a":[1,{"b":"x"}],"c":2,"c":2}"#), "at []: expected 2 keys, found 3");
    // A float may be written without a fraction. An integer may not be written with one.
    assert_eq!(difference(&Value::Float(2.0), &tree("2")), None);
    assert_eq!(difference(&Value::Float(1e300), &tree(&format!("1{}", "0".repeat(300)))), None);
    assert_eq!(real(&Value::Int(2), "2.0"), "at []: expected 2, found 2.0");
    assert_eq!(real(&Value::Float(0.1), "0.10000000000000002"), "at []: expected 0.1, found 0.10000000000000002");
    assert_eq!(difference(&Value::Float(-0.0), &tree("-0")), None);
    assert!(matches!(difference(&Value::Float(-0.0), &tree("0")), Some(Difference::SignOfZero(_))));
}

/// Every style gives text that is read back as the same value.
#[test]
fn values_are_written_and_read_back() {
    let text = "a\"\\/\u{0}\u{8}\u{c}\n\r\t\u{1f}\u{7f}é\u{2028}😀";
    let numbers = [0.1, -0.0, 5e-324, f64::MAX, 1e21, 123_456_789_012_345_680.0].map(Value::Float);
    let list = numbers.into_iter().chain([Value::Int(i64::MIN), Value::Null, Value::List(vec![]), Value::Object(vec![])]).collect();
    let value = Value::Object(vec![(text.into(), Value::List(list)), (String::new(), Value::Bool(true)), (text.into(), Value::Str(text.into()))]);
    assert_eq!(value.depth(), 3);
    let written: Vec<String> = (0..8).map(|style| value.to_json(style)).collect();
    for (style, json) in written.iter().enumerate() {
        assert_eq!(difference(&value, &parse(json.as_bytes()).unwrap()), None, "style {style}: {json}");
        assert!(!written[..style].contains(json), "style {style} is one of the others");
    }
}

// ---- The reference executor -------------------------------------------------------------

/// Compares the data, as JSON, and the errors, each as a message and its path.
#[track_caller]
fn check_reference(model: &Model, data: &str, errors: &[(&str, &[PathStep])]) {
    let expected = execute(model);
    assert_eq!(expected.data, parse(data.as_bytes()).unwrap());
    let found: Vec<(&str, &[PathStep])> = expected.errors.iter().map(|error| (&*error.message, &*error.path)).collect();
    assert_eq!(found, errors);
}

fn key(name: &str) -> PathStep {
    PathStep::Key(name.into())
}

use PathStep::Index;

/// The failure with the number 0.
fn failing(message: &str) -> Failing {
    Failing { message: message.into(), ..Failing::numbered(0) }
}

fn error(message: &str) -> Outcome {
    Outcome::Error(failing(message))
}

const NULL_FIELD: &str = "a non-null field resolved to null";
const NULL_ITEM: &str = "a non-null list item resolved to null";

#[test]
fn leaves_are_coerced() {
    let leaf = |kind, mark: &str, outcome: Outcome| model(vec![position(&[(ty(kind, mark), None)])], 0, object(0, vec![(outcome, vec![])]));
    check_reference(&leaf(Kind::Int, "?", Outcome::Int(-(1 << 31))), r#"{"f0":-2147483648}"#, &[]);
    check_reference(&leaf(Kind::Int, "?", Outcome::Int(1 << 31)), r#"{"f0":null}"#, &[("Int cannot represent the value 2147483648", &[key("f0")])]);
    check_reference(&leaf(Kind::Int, "!", Outcome::Int(1 << 31)), "null", &[("Int cannot represent the value 2147483648", &[key("f0")])]);
    check_reference(&leaf(Kind::Custom, "?", Outcome::Int(1 << 31)), r#"{"f0":2147483648}"#, &[]);
    check_reference(&leaf(Kind::Float, "?", Outcome::Float(f64::NEG_INFINITY)), r#"{"f0":null}"#, &[("Float cannot represent the value -inf", &[key("f0")])]);
    check_reference(&leaf(Kind::Id, "?", Outcome::Int(i64::MAX)), r#"{"f0":"9223372036854775807"}"#, &[]);
    check_reference(&leaf(Kind::Bool, "?", Outcome::Null), r#"{"f0":null}"#, &[]);
    check_reference(&leaf(Kind::Str, "!", Outcome::Null), "null", &[(NULL_FIELD, &[key("f0")])]);
}

/// What each kind of leaf takes, and what is said of the rest.
#[test]
fn leaves_are_of_their_kind() {
    let values =
        [(Outcome::Str("7".into()), "a string", r#""7""#), (Outcome::Int(7), "an integer", "7"), (Outcome::Float(1.5), "a float", "1.5"), (Outcome::Bool(true), "a boolean", "true")];
    for (kind, name, taken) in [
        (Kind::Str, "String", [true, false, false, false]),
        (Kind::Id, "ID", [true, true, false, false]),
        (Kind::Int, "Int", [false, true, false, false]),
        (Kind::Float, "Float", [false, true, true, false]),
        (Kind::Bool, "Boolean", [false, false, false, true]),
        (Kind::Custom, "Scalar", [true, true, true, true]),
    ] {
        for ((value, what, json), taken) in values.iter().zip(taken) {
            let model = model(vec![position(&[(ty(kind, "?"), None)])], 0, object(0, vec![(value.clone(), vec![])]));
            let json = if kind == Kind::Id { r#""7""# } else { json };
            let error = format!("the resolver returned {what} where the field is declared as `{name}`");
            if taken {
                check_reference(&model, &format!(r#"{{"f0":{json}}}"#), &[]);
            } else {
                check_reference(&model, r#"{"f0":null}"#, &[(&error, &[key("f0")])]);
            }
        }
    }
}

/// The `Color` with `RED`, `GREEN` and `BLUE`.
const COLOR: Kind = Kind::Enum(Enum { place: 0, of: &ENUMS[0] });

fn string(text: &str) -> Outcome {
    Outcome::Str(text.into())
}

/// A name of the enum is a string. Anything else is an error that names the enum.
#[test]
fn a_leaf_of_an_enum_is_one_of_its_names() {
    let of = |marks, outcome| model(vec![position(&[(ty(COLOR, marks), None)])], 0, object(0, vec![(outcome, vec![])]));
    let lacks = |quoted: &str| format!("the resolver returned `{quoted}`, and `Color` has no such value");
    let instead = |what: &str, ty: &str| format!("the resolver returned {what} where the field is declared as `{ty}`");
    check_reference(&of("!", string("GREEN")), r#"{"f0":"GREEN"}"#, &[]);
    check_reference(&of("?", Outcome::Null), r#"{"f0":null}"#, &[]);
    check_reference(&of("!", Outcome::Null), "null", &[(NULL_FIELD, &[key("f0")])]);
    for (text, quoted) in [
        ("green", "green".to_owned()),
        ("", String::new()),
        (&"é".repeat(40), "é".repeat(40)),
        (&"é".repeat(41), "é".repeat(40) + "..."),
        // A name of another enum.
        ("PINK", "PINK".to_owned()),
    ] {
        check_reference(&of("?", string(text)), r#"{"f0":null}"#, &[(&lacks(&quoted), &[key("f0")])]);
        check_reference(&of("!", string(text)), "null", &[(&lacks(&quoted), &[key("f0")])]);
    }
    for (outcome, what) in [(Outcome::Int(1), "an integer"), (Outcome::Float(f64::NAN), "a float"), (Outcome::Bool(true), "a boolean")] {
        check_reference(&of("!", outcome), "null", &[(&instead(what, "Color!"), &[key("f0")])]);
    }
    check_reference(&of("?!", string("RED")), r#"{"f0":null}"#, &[(&instead("a string", "[Color!]"), &[key("f0")])]);
    let items = || Outcome::List(vec![string("RED"), string("red"), Outcome::Int(1), string("BLUE")]);
    let [first, second] = [[key("f0"), Index(1)], [key("f0"), Index(2)]];
    check_reference(&of("!?", items()), r#"{"f0":["RED",null,null,"BLUE"]}"#, &[(&lacks("red"), &first), (&instead("an integer", "Color"), &second)]);
    check_reference(&of("?!", items()), r#"{"f0":null}"#, &[(&lacks("red"), &first)]);
    let text = Outcome::Text(Text { json: r#""red""#.into(), via: Via::Json, errors: vec![] });
    check_reference(&of("!", text), r#"{"f0":"red"}"#, &[]);
    assert_eq!(execute(&of("?", string("red"))).errors[0].kind, ErrorKind::Mistake);
}

/// `{ f0 { f0 f1 } f1 }`, where the first inner field violates and the second one fails.
#[test]
fn a_violation_stops_the_object_it_passes_through_and_nothing_else() {
    for (mark, data, both) in [("?", r#"{"f0":null,"f1":null}"#, true), ("!", "null", false)] {
        let positions = vec![position(&[(ty(Kind::Object, mark), Some(1)), (ty(Kind::Int, "?"), None)]), position(&[(ty(Kind::Int, "!"), None), (ty(Kind::Int, "?"), None)])];
        let inner = object(1, vec![(error("a"), vec![]), (error("b"), vec![])]);
        let root = object(0, vec![(Outcome::Object(0), vec![inner]), (error("c"), vec![])]);
        let (first, last): (&[PathStep], &[PathStep]) = (&[key("f0"), key("f0")], &[key("f1")]);
        let errors = [("a", first), ("c", last)];
        check_reference(&model(positions, 0, root), data, if both { &errors } else { &errors[..1] });
    }
}

/// A list of two lists, with a null in the first and an error in the second.
#[test]
fn a_violation_in_a_list_reaches_the_nearest_nullable_level() {
    let (first, second): (&[PathStep], &[PathStep]) = (&[key("f0"), Index(0), Index(1)], &[key("f0"), Index(1), Index(0)]);
    for (marks, data, errors) in [
        ("???", r#"{"f0":[[1,null],[null]]}"#, &[("x", second)][..]),
        ("??!", r#"{"f0":[null,null]}"#, &[(NULL_ITEM, first), ("x", second)]),
        ("?!!", r#"{"f0":null}"#, &[(NULL_ITEM, first)]),
        ("!!!", "null", &[(NULL_ITEM, first)]),
    ] {
        let lists = Outcome::List(vec![Outcome::List(vec![Outcome::Int(1), Outcome::Null]), Outcome::List(vec![error("x")])]);
        check_reference(&model(vec![position(&[(ty(Kind::Int, marks), None)])], 0, object(0, vec![(lists, vec![])])), data, errors);
    }
}

/// A list of an object, a null, a failed item and another object.
#[test]
fn items_of_a_list_of_objects_are_judged_one_by_one() {
    for (marks, data, errors) in [("??", r#"{"f0":[{"f0":1},null,null,{"f0":2}]}"#, &[("x", 2)][..]), ("?!", r#"{"f0":null}"#, &[(NULL_ITEM, 1)])] {
        let positions = vec![position(&[(ty(Kind::Object, marks), Some(1))]), position(&[(ty(Kind::Int, "?"), None)])];
        let children = [1, 2].map(|value| object(1, vec![(Outcome::Int(value), vec![])]));
        let items = Outcome::List(vec![Outcome::Object(0), Outcome::Null, error("x"), Outcome::Object(1)]);
        let paths: Vec<(&str, Vec<PathStep>)> = errors.iter().map(|(message, index)| (*message, vec![key("f0"), Index(*index)])).collect();
        let errors: Vec<(&str, &[PathStep])> = paths.iter().map(|(message, path)| (*message, &**path)).collect();
        check_reference(&model(positions, 0, object(0, vec![(items, children.into())])), data, &errors);
    }
}

/// `[[1, null], null, "x" failed, [2, "y" failed]]`, of objects.
#[test]
fn lists_of_lists_of_objects_are_judged_level_by_level() {
    let (x, y): (&[PathStep], &[PathStep]) = (&[key("f0"), Index(2)], &[key("f0"), Index(3), Index(1)]);
    let (inner, outer): (&[PathStep], &[PathStep]) = (&[key("f0"), Index(0), Index(1)], &[key("f0"), Index(1)]);
    for (marks, data, errors) in [
        ("???", r#"{"f0":[[{"f0":1},null],null,null,[{"f0":2},null]]}"#, &[("x", x), ("y", y)][..]),
        ("??!", r#"{"f0":[null,null,null,null]}"#, &[(NULL_ITEM, inner), ("x", x), ("y", y)]),
        ("?!?", r#"{"f0":null}"#, &[(NULL_ITEM, outer)]),
        ("!!!", "null", &[(NULL_ITEM, inner)]),
    ] {
        let positions = vec![position(&[(ty(Kind::Object, marks), Some(1))]), position(&[(ty(Kind::Int, "?"), None)])];
        let children = [1, 2].map(|value| object(1, vec![(Outcome::Int(value), vec![])]));
        let lists = Outcome::List(vec![Outcome::List(vec![Outcome::Object(0), Outcome::Null]), Outcome::Null, error("x"), Outcome::List(vec![Outcome::Object(1), error("y")])]);
        check_reference(&model(positions, 0, object(0, vec![(lists, children.into())])), data, errors);
    }
}

/// `{ f0 @include(if: $0)  f1  f0  (f2 hidden) }`
#[test]
fn a_field_is_emitted_at_its_first_included_occurrence() {
    for (conditions, data) in [(0, r#"{"f1":2,"f0":1}"#), (1, r#"{"f0":1,"f1":2}"#), (2, r#"{"f1":2,"f0":1}"#)] {
        let mut root = position(&[(ty(Kind::Int, "?"), None), (ty(Kind::Int, "?"), None), (ty(Kind::Int, "!"), None)]);
        root.entries[0].when = Some(Condition { always: false, any_of: 1 });
        root.entries[2].when = None;
        root.entries.push(Entry { field: 0, when: Some(Condition::ALWAYS), adds: false });
        let data_of_root = object(0, vec![(Outcome::Int(1), vec![]), (Outcome::Int(2), vec![]), (error("hidden"), vec![])]);
        check_reference(&model(vec![root], conditions, data_of_root), data, &[]);
    }
}

/// `{ f0 f1 f2 f3 }`: `f1` needs `f0` and provides `f2`, and `f3` needs `f2`.
#[test]
fn a_failed_need_fails_every_field_of_its_effect() {
    let message = |own: &str, other: &str| format!("`{own}` could not be resolved because `{other}` failed");
    let messages = [message("f1", "f0"), message("f2", "f0"), message("f3", "f2")];
    let failed = |first: Option<&'static str>| -> Vec<(String, Vec<PathStep>)> {
        let own = first.map(|first| (first.to_owned(), vec![key("f0")]));
        own.into_iter().chain(["f1", "f2", "f3"].iter().zip(&messages).map(|(name, message)| (message.clone(), vec![key(name)]))).collect()
    };
    let nulls = r#"{"f0":null,"f1":null,"f2":null,"f3":null}"#;
    for (mark, outcome, data, errors) in [
        ("?", Outcome::Int(7), r#"{"f0":7,"f1":1,"f2":2,"f3":3}"#, vec![]),
        ("?", Outcome::Null, r#"{"f0":null,"f1":1,"f2":2,"f3":3}"#, vec![]),
        ("?", error("x"), nulls, failed(Some("x"))),
        // What nobody reports is a failure like any other to those that need it.
        ("?", Outcome::Mistake(Mistake::Unreported), nulls, failed(Some("field `f0` was not resolved"))),
        ("!", Outcome::Null, "null", failed(None)),
    ] {
        let mut root = position(&[(ty(Kind::Int, mark), None), (ty(Kind::Int, "?"), None), (ty(Kind::Int, "?"), None), (ty(Kind::Int, "?"), None)]);
        root.fields[1].links.needs = vec![0];
        root.fields[2].links.provided_by = Some(1);
        root.fields[3].links.needs = vec![2];
        if mark == "!" {
            // The field itself is not selected, and the ones that need it say that it failed.
            root.entries[0].when = None;
        }
        let outcomes = [outcome, Outcome::Int(1), Outcome::Int(2), Outcome::Int(3)];
        let model = model(vec![root], 0, object(0, outcomes.map(|outcome| (outcome, vec![])).into()));
        let data = if mark == "!" { r#"{"f1":null,"f2":null,"f3":null}"# } else { data };
        let errors: Vec<(&str, &[PathStep])> = errors.iter().map(|(message, path)| (&**message, &**path)).collect();
        check_reference(&model, data, &errors);
    }
}

/// Each kind of outcome under an argument, which is one of the request's variables or a constant.
#[test]
fn an_argument_changes_what_a_field_yields() {
    let leaf = ty(Kind::Custom, "?");
    let mut fields = position(&[(ty(Kind::Custom, "??"), None), (leaf, None), (ty(Kind::Object, "?"), Some(1)), (ty(Kind::Object, "?"), Some(1))]);
    for (field, argument) in fields.fields.iter_mut().zip([Argument::Variable(2), Argument::Constant(-5), Argument::Variable(2), Argument::Constant(4)]) {
        field.argument = Some(argument);
    }
    let items = vec![Outcome::Int(1), Outcome::Float(0.5), Outcome::Str("a".into()), Outcome::Bool(true), Outcome::Null];
    let below = || object(1, vec![]);
    let data = object(0, vec![(Outcome::List(items), vec![]), (error("x"), vec![]), (Outcome::Object(0), vec![below()]), (Outcome::Object(0), vec![below()])]);
    let mut model = model(vec![fields, position(&[])], 0, data);
    model.variables = [0, 0, 2, 0];
    check_reference(&model, r##"{"f0":[3,2.5,"a#2",true,null],"f1":null,"f2":{},"f3":{}}"##, &[("x#-5", &[key("f1")])]);
    let other = model.with_other_variables().expect("a field takes a variable");
    check_reference(&other, r##"{"f0":[4,3.5,"a#3",false,null],"f1":null,"f2":null,"f3":{}}"##, &[("x#-5", &[key("f1")]), ("no objects under 3", &[key("f2")])]);
}

/// A name of an enum becomes another one, around the end and the beginning. A string that is none stays
/// none.
#[test]
fn an_argument_moves_a_name_among_those_of_the_enum() {
    for (argument, data) in [(1, r#"["GREEN","RED",null]"#), (3, r#"["RED","BLUE",null]"#), (-1, r#"["BLUE","GREEN",null]"#), (-128, r#"["GREEN","RED",null]"#)] {
        let mut fields = position(&[(ty(COLOR, "??"), None)]);
        fields.fields[0].argument = Some(Argument::Constant(argument));
        let items = Outcome::List(vec![string("RED"), string("BLUE"), string("PINK")]);
        let error = format!("the resolver returned `PINK#{argument}`, and `Color` has no such value");
        check_reference(&model(vec![fields], 0, object(0, vec![(items, vec![])])), &format!(r#"{{"f0":{data}}}"#), &[(&error, &[key("f0"), Index(2)])]);
    }
}

/// An effect whose arguments cannot be made fails at its own field and at the one it provides, whatever
/// becomes of what it needs, and an effect that needs it fails for that. The next request gets its values.
#[test]
fn a_field_without_arguments_fails_for_every_object() {
    let int = || (ty(Kind::Int, "?"), None);
    let mut row = position(&[int(), int(), int(), int(), (ty(Kind::Int, "!"), None)]);
    row.fields[1].links = Links { needs: vec![0], provides: true, needed: true, ..Links::default() };
    row.fields[1].argument = Some(Argument::Variable(1));
    row.fields[1].refuses = Some(0);
    row.fields[2].links.provided_by = Some(1);
    row.fields[3].links.needs = vec![2];
    let fields = || vec![(Outcome::Int(1), vec![]), (Outcome::Int(2), vec![]), (Outcome::Int(3), vec![]), (Outcome::Int(4), vec![]), (Outcome::Int(5), vec![])];
    let mut broken = fields();
    broken[0].0 = error("x");
    let data = object(0, vec![(Outcome::List(vec![Outcome::Object(0), Outcome::Object(1)]), vec![object(1, fields()), object(1, broken)])]);
    let mut model = model(vec![position(&[(ty(Kind::Object, "??"), Some(1))]), row], 0, data);
    model.variables = [0, 6, 0, 0];
    let at = |index, field: &str| vec![key("f0"), PathStep::Index(index), key(field)];
    let (none, needs) = ("no arguments from 6", "`f3` could not be resolved because `f2` failed");
    let nulls = r#""f1":null,"f2":null,"f3":null,"f4":5}"#;
    check_reference(
        &model,
        &format!(r#"{{"f0":[{{"f0":1,{nulls},{{"f0":null,{nulls}]}}"#),
        &[(none, &at(0, "f1")), (none, &at(0, "f2")), (needs, &at(0, "f3")), ("x", &at(1, "f0")), (none, &at(1, "f1")), (none, &at(1, "f2")), (needs, &at(1, "f3"))],
    );
    let other = model.with_other_variables().expect("a field takes a variable");
    let failed = "`f1` could not be resolved because `f0` failed";
    check_reference(
        &other,
        &format!(r#"{{"f0":[{{"f0":1,"f1":9,"f2":3,"f3":4,"f4":5}},{{"f0":null,{nulls}]}}"#),
        &[("x", &at(1, "f0")), (failed, &at(1, "f1")), ("`f2` could not be resolved because `f0` failed", &at(1, "f2")), (needs, &at(1, "f3"))],
    );
}

/// The recipe of a provided field fails the whole effect if the request wants the field, and nothing if
/// it does not. That of the effect's own field comes first.
#[test]
fn a_provided_field_without_arguments_fails_its_effect() {
    let int = || (ty(Kind::Int, "?"), None);
    let mut root = position(&[int(), int(), int()]);
    root.fields[0].links.provides = true;
    for (field, variable) in [(0, 0), (1, 1), (2, 2)] {
        root.fields[field].links.provided_by = (field > 0).then_some(0);
        root.fields[field].argument = Some(Argument::Variable(variable));
        root.fields[field].refuses = Some(1);
    }
    root.entries[1].when = Some(Condition { always: false, any_of: 1 });
    let data = object(0, vec![(Outcome::Int(1), vec![]), (Outcome::Int(1), vec![]), (Outcome::Int(1), vec![])]);
    let mut model = model(vec![root], 0, data);
    let every = |message: &'static str, fields: &[&str]| fields.iter().map(|field| (message, vec![key(field)])).collect::<Vec<_>>();
    for (conditions, variables, data, errors) in [
        (0, [2, 3, 4, 0], r#"{"f0":3,"f2":5}"#, vec![]),
        (1, [2, 3, 5, 0], r#"{"f0":null,"f1":null,"f2":null}"#, every("no arguments from 3", &["f0", "f1", "f2"])),
        (0, [2, 3, 5, 0], r#"{"f0":null,"f2":null}"#, every("no arguments from 5", &["f0", "f2"])),
        (1, [7, 3, 5, 0], r#"{"f0":null,"f1":null,"f2":null}"#, every("no arguments from 7", &["f0", "f1", "f2"])),
    ] {
        (model.conditions, model.variables) = (conditions, variables);
        let errors: Vec<(&str, &[PathStep])> = errors.iter().map(|(message, path)| (*message, &**path)).collect();
        check_reference(&model, data, &errors);
    }
}

/// What runs follows from what is selected, what needs it and what it provides.
#[test]
fn the_work_of_a_position_follows_its_links() {
    let mut root = position(&[(ty(Kind::Int, "?"), None), (ty(Kind::Int, "?"), None), (ty(Kind::Int, "?"), None), (ty(Kind::Int, "?"), None)]);
    root.fields[1].links.needs = vec![0];
    root.fields[2].links.provided_by = Some(1);
    for (selected, runs, starts) in [
        ([true, false, false, false], [true, false, false, false], [true, false, false, false]),
        ([false, true, false, false], [true, true, false, false], [true, true, false, false]),
        ([false, false, true, false], [true, false, true, false], [true, true, false, false]),
        ([false, false, false, true], [false, false, false, true], [false, false, false, true]),
    ] {
        for (entry, selected) in root.entries.iter_mut().zip(selected) {
            entry.when = selected.then_some(Condition::ALWAYS);
        }
        let work = root.work(|when| when.holds(0));
        assert_eq!((work.runs, work.starts), (runs.to_vec(), starts.to_vec()), "{selected:?}");
    }
}

/// A list of an object of each of two types, one of a type that was not planned, and one that does
/// not say its type.
#[test]
fn objects_go_to_the_position_of_their_type() {
    let mut root = position(&[(ty(Kind::Object, "??"), Some(1))]);
    root.fields[0].children.push(2);
    let positions = vec![root, position(&[(ty(Kind::Int, "?"), None)]), position(&[(ty(Kind::Str, "?"), None)])];
    let children = vec![object(1, vec![(Outcome::Int(1), vec![])]), object(9, vec![]), object(2, vec![(Outcome::Str("s".into()), vec![])])];
    let items = Outcome::List(vec![Outcome::Object(2), Outcome::Object(1), Outcome::Object(0), Outcome::Object(2), Outcome::Mistake(Mistake::Unnamed)]);
    let errors: [(&str, &[PathStep]); 2] = [
        ("an object of type 9 is not a possible type of field `f0`", &[key("f0"), Index(1)]),
        ("the resolver did not say which type of object it returned for field `f0`", &[key("f0"), Index(4)]),
    ];
    check_reference(&model(positions, 0, object(0, vec![(items, children)])), r#"{"f0":[{"f0":"s"},null,{"f0":1},{"f0":"s"},null]}"#, &errors);
}

#[test]
fn text_is_the_value_it_stands_for() {
    let deep = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    let run = |mark: &str, via, json: &str, errors: &[(&str, &[PathStep])]| {
        let errors = errors.iter().map(|(message, path)| (failing(message), path.to_vec())).collect();
        execute(&model(vec![position(&[(ty(Kind::Any, mark), None)])], 0, object(0, vec![(Outcome::Text(Text { json: json.into(), via, errors }), vec![])])))
    };
    let value = |json: &str| parse(format!(r#"{{"f0":{json}}}"#).as_bytes()).unwrap();
    let not_json = "the resolver delivered text that is not JSON";
    let below: &[(&str, &[PathStep])] = &[("in", &[Index(3), key("k")])];
    for (mark, via, json, inside, data, messages) in [
        ("?", Via::Json, " [1, null]\n", &[][..], value("[1,null]"), &[][..]),
        ("!", Via::Json, "null", &[], Value::Null, &[NULL_FIELD]),
        ("!", Via::Json, "null", below, Value::Null, &["in"]),
        ("?", Via::Json, "null", below, value("null"), &["in"]),
        ("!", Via::Json, "[2]", below, value("[2]"), &["in"]),
        ("?", Via::Json, "[2", below, value("null"), &[not_json, "in"]),
        ("?", Via::Json, "", &[], value("null"), &[not_json]),
        ("?", Via::Json, r#""\ud83d""#, &[], value("null"), &[not_json]),
        ("?", Via::Json, r#""\ud83d\ude00""#, &[], value(r#""😀""#), &[]),
        ("?", Via::Trusted, " ", &[], value("null"), &["the resolver wrote no value"]),
        ("?", Via::Json, &deep(128), &[], value(&deep(128)), &[]),
        ("?", Via::Json, &deep(129), &[], value("null"), &[not_json]),
        ("?", Via::Trusted, &deep(129), &[], value(&deep(129)), &[]),
    ] {
        let found = run(mark, via, json, inside);
        assert_eq!(found.data, data, "{json}");
        assert_eq!(found.errors.iter().map(|error| &*error.message).collect::<Vec<_>>(), messages, "{json}");
    }
    assert_eq!(run("?", Via::Json, "0", below).errors[0].path, [key("f0"), Index(3), key("k")]);
}

/// The message names the declared type from the level of the mistake on. Nothing is looked at below
/// it.
#[test]
fn mistakes_are_errors_that_name_what_was_declared() {
    let instead = |what: &str, ty: &str| format!("the resolver returned {what} where the field is declared as `{ty}`");
    let nowhere = "an object was returned for field `f0`, which was planned for none: it has no position for one";
    for (marks, kind, outcome, message, at) in [
        ("!?!", Kind::Int, Outcome::Int(1), instead("an integer", "[[Int!]]!"), None),
        ("??!", Kind::Float, Outcome::Int(1), instead("an integer", "[Float!]"), Some(0)),
        ("?", Kind::Str, Outcome::Mistake(Mistake::List), instead("a list", "String"), None),
        ("?!", Kind::Object, Outcome::Object(0), instead("an object", "[Object!]"), None),
        ("?", Kind::Object, Outcome::List(vec![Outcome::Object(0)]), instead("a list", "Object"), None),
        ("??", Kind::Object, Outcome::List(vec![Outcome::Object(0)]), instead("a list", "Object"), Some(0)),
        ("???", Kind::Object, Outcome::Object(0), instead("an object", "[Object]"), Some(0)),
        ("??", Kind::Object, Outcome::Bool(true), instead("a boolean", "Object"), Some(0)),
        ("??", Kind::Int, Outcome::Mistake(Mistake::Object), instead("an object", "Int"), Some(0)),
        ("?!", Kind::Whole, Outcome::Mistake(Mistake::Object), instead("an object", "[Object!]"), None),
        ("?", Kind::Whole, Outcome::Mistake(Mistake::Object), nowhere.to_owned(), None),
        ("?!", Kind::Whole, Outcome::Mistake(Mistake::Object), nowhere.to_owned(), Some(0)),
        (
            "??",
            Kind::Object,
            Outcome::Mistake(Mistake::Elsewhere(1)),
            "a row was returned for field `f0` that was filed for another field: it is at a position that this field has not".to_owned(),
            Some(0),
        ),
        ("?", Kind::Int, Outcome::Mistake(Mistake::Two), "the resolver wrote more than one value".to_owned(), None),
        ("?", Kind::Int, Outcome::Mistake(Mistake::Nothing), "the resolver wrote no value".to_owned(), None),
        ("?", Kind::Int, Outcome::Mistake(Mistake::Unreported), "field `f0` was not resolved".to_owned(), None),
    ] {
        let outcome = if at.is_some() { Outcome::List(vec![outcome]) } else { outcome };
        let child = (kind == Kind::Object).then_some(1);
        let found = execute(&model(vec![position(&[(ty(kind, marks), child)]), position(&[])], 0, object(0, vec![(outcome, vec![])])));
        assert_eq!(found.errors, [Failed { message, path: [key("f0")].into_iter().chain(at.map(Index)).collect(), kind: ErrorKind::Mistake, kept: None }]);
    }
}

/// The kind of an error, and which value it keeps, follow from what failed and from what its
/// kernel says.
#[test]
fn errors_have_a_kind_and_keep_the_value_of_a_kernel() {
    use ErrorKind::{Failed, Mistake, Null, Unrepresentable};
    let failure = |number| Outcome::Error(Failing::numbered(number));
    let text = |json: &str, number| Outcome::Text(Text { json: json.into(), via: Via::Json, errors: vec![(Failing::numbered(number), vec![])] });
    for (mark, kind, outcome, kinds) in [
        ("?", Kind::Int, failure(0), &[(Failed, Some(0))][..]),
        ("?", Kind::Int, failure(1), &[(Null, None)]),
        ("?", Kind::Int, failure(2), &[(Unrepresentable, None)]),
        ("?", Kind::Int, failure(3), &[(Mistake, Some(3))]),
        ("?", Kind::Int, failure(35), &[(Mistake, Some(35))]),
        ("?", Kind::Int, Outcome::Error(Failing { message: "x".into(), number: None, kind: Null }), &[(Null, None)]),
        ("!", Kind::Int, Outcome::Null, &[(Null, None)]),
        ("?", Kind::Int, Outcome::Int(1 << 31), &[(Unrepresentable, None)]),
        ("?", Kind::Float, Outcome::Float(f64::NAN), &[(Unrepresentable, None)]),
        ("?", Kind::Int, Outcome::Bool(true), &[(Mistake, None)]),
        ("!", Kind::Any, text("null", 0), &[(Failed, Some(0))]),
        ("?", Kind::Any, text("}", 1), &[(Mistake, None), (Null, None)]),
    ] {
        let model = Model { kept: 0b1001, kinds: 0b11_10_01_00, ..model(vec![position(&[(ty(kind, mark), None)])], 0, object(0, vec![(outcome.clone(), vec![])])) };
        let found: Vec<_> = execute(&model).errors.iter().map(|error| (error.kind, error.kept)).collect();
        assert_eq!(found, kinds, "{outcome:?}");
        // A call with a wrong number of results fails the field, whatever it holds.
        let node = model.data.node.id;
        let expected = execute_with(&model, &HashMap::from([((node, 0), "miscounted".to_owned())]));
        assert_eq!(expected.errors, [reference::Failed { message: "miscounted".into(), path: vec![key("f0")], kind: Mistake, kept: None }], "{outcome:?}");
    }
}

// ---- Rules ------------------------------------------------------------------------------

/// Rule `number`, which says no to the objects or the viewers in `denies`.
fn rule(number: usize, about: About, denies: &[usize]) -> Rule {
    Rule { number, about, denies: denies.iter().fold(0, |bits, at| bits | 1 << at) }
}

/// The same object, with number `id`.
fn numbered(mut object: Obj, id: usize) -> Obj {
    std::sync::Arc::get_mut(&mut object.node).expect("the object was just made").id = id;
    object
}

/// A model with rules, for viewer 0.
fn ruled(positions: Vec<Position>, conditions: u64, data: Obj) -> Model {
    let mut model = model(positions, conditions, data);
    model.guard();
    model
}

/// `{ f0 { f0 } }`, a list of objects 1, 2 and 3, of which the first rule says no to one and the second to two.
/// The object is not there, and only the first no is told.
#[test]
fn an_object_that_a_rule_says_no_to_is_a_failure_in_its_place() {
    let message = |rule, id| format!("rule {rule} says no to #{id}");
    for (marks, data, errors) in [("??", r#"{"f0":[{"f0":1},null,null]}"#, &[(0, 2), (1, 3)][..]), ("?!", r#"{"f0":null}"#, &[(0, 2)])] {
        let mut below = position(&[(ty(Kind::Int, "?"), None)]);
        below.rules = vec![rule(0, About::Object, &[2]), rule(1, About::Object, &[2, 3])];
        let children = [1, 2, 3].map(|id| numbered(object(1, vec![(Outcome::Int(id as i64), vec![])]), id));
        let items = Outcome::List((0..3).map(Outcome::Object).collect());
        let model = ruled(vec![position(&[(ty(Kind::Object, marks), Some(1))]), below], 0, object(0, vec![(items, children.into())]));
        let errors: Vec<(String, Vec<PathStep>)> = errors.iter().map(|(rule, id)| (message(rule, id), vec![key("f0"), Index(id - 1)])).collect();
        let errors: Vec<(&str, &[PathStep])> = errors.iter().map(|(message, path)| (&**message, &**path)).collect();
        check_reference(&model, data, &errors);
        assert!(execute(&model).errors.iter().all(|error| error.kind == ErrorKind::Denied));
    }
}

/// There are no data, and the error has no path. Another viewer may be told yes.
#[test]
fn a_root_that_a_rule_says_no_to_leaves_nothing() {
    let mut root = position(&[(ty(Kind::Int, "?"), None)]);
    root.rules = vec![rule(0, About::Request, &[0]), rule(1, About::Object, &[0])];
    let mut model = ruled(vec![root], 0, object(0, vec![(Outcome::Int(1), vec![])]));
    // The value is kept, and the kind is the same whatever the rule says of it.
    (model.kept, model.kinds) = (u32::MAX, u32::MAX);
    let expected = execute(&model);
    assert_eq!((expected.data, expected.size, expected.errors.len()), (Value::Null, 4, 1));
    let error = &expected.errors[0];
    assert_eq!((&*error.message, &*error.path, error.kind, error.kept.is_some()), ("rule 0 says no to the viewer", &[][..], ErrorKind::Denied, true));
    let other = model.with_other_variables().expect("there are rules");
    check_reference(&other, r#"{"f0":1}"#, &[]);
}

/// `{ f0 f1 f2 f3 }`: `f1` needs `f0` and provides `f2`, and `f3` needs `f1`. What stands before `f1` is asked in
/// this order: about the request, then its recipe, then the rule of `f2`, then about the object, and then
/// comes what it needs.
#[test]
fn the_rules_of_a_field_fail_all_that_its_effect_reports() {
    for (viewer, variable, provided, keeps, message) in [
        // It asks about object 7 for viewer 0, and about object 8 of eight for viewer 1, which is 0.
        (0, 1, &[0][..], &[7][..], "rule 1 says no to the viewer"),
        (1, 1, &[1], &[0], "no arguments from 1"),
        (1, 2, &[1], &[0], "rule 2 says no to the viewer"),
        (1, 2, &[], &[0], "rule 0 says no to #7"),
        (1, 2, &[], &[], "`f1` could not be resolved because `f0` failed"),
    ] {
        let mut root = position(&[(ty(Kind::Int, "?"), None), (ty(Kind::Int, "?"), None), (ty(Kind::Int, "?"), None), (ty(Kind::Int, "?"), None)]);
        root.fields[1].links = Links { needs: vec![0], provides: true, needed: true, ..Links::default() };
        (root.fields[1].argument, root.fields[1].refuses) = (Some(Argument::Variable(0)), Some(1));
        root.fields[1].rules = vec![rule(0, About::Object, keeps), rule(1, About::Request, &[0])];
        root.fields[2].links.provided_by = Some(1);
        root.fields[2].rules = vec![rule(2, About::Request, provided)];
        root.fields[3].links.needs = vec![1];
        let data = numbered(object(0, vec![(error("x"), vec![]), (Outcome::Int(1), vec![]), (Outcome::Int(2), vec![]), (Outcome::Int(3), vec![])]), 7);
        let mut model = ruled(vec![root], 0, data);
        (model.viewer, model.variables) = (viewer, [variable, 0, 0, 0]);
        let provided = message.replace("`f1` could", "`f2` could");
        let errors: [(&str, &[PathStep]); 4] = [("x", &[key("f0")]), (message, &[key("f1")]), (&provided, &[key("f2")]), ("`f3` could not be resolved because `f1` failed", &[key("f3")])];
        check_reference(&model, r#"{"f0":null,"f1":null,"f2":null,"f3":null}"#, &errors);
    }
}

/// Of a list of objects that have a field with a rule, and so have to come as objects.
#[test]
fn text_is_refused_where_rules_are_to_be_asked() {
    let text = |json: &str, via| Outcome::Text(Text { json: json.into(), via, errors: vec![] });
    let items = || vec![text(r#"{"f0":1}"#, Via::Json), text(" null ", Via::Json), text("", Via::Trusted), text("}", Via::Json), Outcome::Mistake(Mistake::Two)];
    for guarded in [true, false] {
        let mut below = position(&[(ty(Kind::Int, "?"), None)]);
        if guarded {
            below.fields[0].rules = vec![rule(0, About::Request, &[])];
        }
        let model = ruled(vec![position(&[(ty(Kind::Object, "??"), Some(1))]), below], 0, object(0, vec![(Outcome::List(items()), vec![])]));
        let at = |message, index| (message, vec![key("f0"), Index(index)]);
        let (no_value, not_json, second) = ("the resolver wrote no value", "the resolver delivered text that is not JSON", "the resolver wrote more than one value");
        let errors = match guarded {
            true => vec![at(reference::UNASKED, 0), at(reference::UNASKED, 2), at(reference::UNASKED, 3), at(reference::UNASKED, 4), at(second, 4)],
            false => vec![at(no_value, 2), at(not_json, 3), at(second, 4)],
        };
        let errors: Vec<(&str, &[PathStep])> = errors.iter().map(|(message, path)| (*message, &**path)).collect();
        check_reference(&model, if guarded { r#"{"f0":[null,null,null,null,null]}"# } else { r#"{"f0":[{"f0":1},null,null,null,null]}"# }, &errors);
    }
}

// ---- The shrinker -----------------------------------------------------------------------

#[test]
fn shrinking_keeps_only_what_the_failure_needs() {
    let bytes = bytes_for(1, 7);
    assert!(bytes.len() > 40);
    // Fails while there is a byte over 99 somewhere before a byte over 9.
    let fails = |bytes: &[u8]| bytes.iter().position(|byte| *byte > 99).is_some_and(|at| bytes[at + 1..].iter().any(|byte| *byte > 9));
    assert_eq!(shrink(&bytes, 100_000, fails), [100, 10]);
}

/// Places count: what cannot be deleted is set to zero.
#[test]
fn shrinking_zeroes_what_it_cannot_delete() {
    let fails = |bytes: &[u8]| bytes.len() >= 5 && bytes[4] >= 7;
    assert_eq!(shrink(&[9; 64], 100_000, fails), [0, 0, 0, 0, 7]);
}

/// A count, the things it counts, and one more byte: the count and a thing go together.
#[test]
fn shrinking_lowers_a_byte_and_deletes_what_it_counts() {
    let fails = |bytes: &[u8]| bytes.split_first().is_some_and(|(count, rest)| *count > 0 && rest.len() == usize::from(*count) + 1 && rest.last() == Some(&9));
    assert_eq!(shrink(&[4, 1, 2, 3, 4, 9], 100_000, fails), [1, 0, 9]);
}

#[test]
fn shrinking_stops_when_its_budget_is_spent() {
    let mut asked = 0;
    let shrunk = shrink(&[1; 64], 10, |_| {
        asked += 1;
        false
    });
    assert_eq!((shrunk, asked), (vec![1; 64], 10));
}
