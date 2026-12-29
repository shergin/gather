//! The checker's own parts: the bytes of a case, the parser, the reference executor, the
//! shrinker.

use std::sync::Arc;

use gather_check::choices::{Choices, bytes_for, from_hex, join, split, to_hex};
use gather_check::json::{Difference, Value, difference, parse};
use gather_check::model::{Condition, Entry, Field, Kind, Model, Node, Obj, Outcome, Position, Type};
use gather_check::reference::execute;
use gather_check::runner::{Case, check};
use gather_check::shrink::shrink;
use gather_engine::PathStep;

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
        "", " ", "nul", "nulll", "True", "NaN", "inf", "-", "+1", "01", "-01", "1.", ".5", "1e", "1e+", "0x1", "1 2", "{}{}", "\u{feff}1", "1\u{a0}", "/**/1",
        "[", "]", "[1", "[1,]", "[,1]", "[1 2]", "{", "{,}", r#"{"a"}"#, r#"{"a":}"#, r#"{"a":1,}"#, "{a:1}", r#"{"a" 1}"#, "{1:1}",
        "'a'", "\"", "\"a", r#""\""#, r#""\x""#, r#""\u12""#, r#""\u12g4""#, r#""\ud800""#, r#""\ud800a""#, r#""\ud800\u0041""#, r#""\udc00""#,
        "\"\n\"", "\"\u{0}\"", "\"\u{1f}\"",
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

// ---- The reference executor -------------------------------------------------------------

/// A type with the levels in `marks`, the outermost first: `!` is non-null, `?` is nullable.
fn ty(kind: Kind, marks: &str) -> Type {
    Type { kind, non_null: marks.chars().map(|mark| mark == '!').collect() }
}

/// A position with the fields `f0`, `f1` and so on, each emitted once.
fn position(fields: &[(Type, Option<usize>)]) -> Position {
    let field = |(index, (ty, child)): (usize, &(Type, Option<usize>))| Field { key: format!("f{index}"), ty: ty.clone(), child: *child, failing_items: false };
    Position {
        fields: fields.iter().enumerate().map(field).collect(),
        entries: (0..fields.len()).map(|field| Entry { field, when: Some(Condition::ALWAYS), adds: true }).collect(),
    }
}

/// An object of position `position` that yields `fields`, each with its objects.
fn object(position: usize, fields: Vec<(Outcome, Vec<Obj>)>) -> Obj {
    let (outcomes, children) = fields.into_iter().unzip();
    Obj { node: Arc::new(Node { id: 0, position, outcomes, children }), token: None }
}

/// A model whose root is position 0.
fn model(positions: Vec<Position>, conditions: u64, data: Obj) -> Model {
    Model { positions, root: 0, conditions, data, nodes: 1 }
}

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

fn error(message: &str) -> Outcome {
    Outcome::Error(message.into())
}

const NULL_FIELD: &str = "a non-null field resolved to null";
const NULL_ITEM: &str = "a non-null list item resolved to null";

#[test]
fn leaves_are_coerced() {
    let leaf = |kind, mark: &str, outcome: Outcome| model(vec![position(&[(ty(kind, mark), None)])], 0, object(0, vec![(outcome, vec![])]));
    check_reference(&leaf(Kind::Int, "?", Outcome::Int(-(1 << 31))), r#"{"f0":-2147483648}"#, &[]);
    check_reference(&leaf(Kind::Int, "?", Outcome::Int(1 << 31)), r#"{"f0":null}"#, &[("Int cannot represent the value 2147483648", &[key("f0")])]);
    check_reference(&leaf(Kind::Int, "!", Outcome::Int(1 << 31)), "null", &[("Int cannot represent the value 2147483648", &[key("f0")])]);
    check_reference(&leaf(Kind::Long, "?", Outcome::Int(1 << 31)), r#"{"f0":2147483648}"#, &[]);
    check_reference(&leaf(Kind::Float, "?", Outcome::Float(f64::NEG_INFINITY)), r#"{"f0":null}"#, &[("Float cannot represent the value -inf", &[key("f0")])]);
    check_reference(&leaf(Kind::Bool, "?", Outcome::Null), r#"{"f0":null}"#, &[]);
    check_reference(&leaf(Kind::Str, "!", Outcome::Null), "null", &[(NULL_FIELD, &[key("f0")])]);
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
