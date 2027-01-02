//! `json::parse`: a text of JSON read as a value, for whoever has one that gives no variables, and
//! `json::write`: a value as such a text. What the reader takes and what it says of the rest. What becomes of a value that is given for a
//! variable is in `request_variables`, which reads with the same reader.

mod common;

use common::{Random, cases};
use manifold_plan::{Budget, OperationSet, VariableSet, json};
use manifold_schema::{Schema, Value};

// ---- Helpers ----------------------------------------------------------------------------

#[track_caller]
fn parsed(text: &str) -> Value {
    json::parse(text).unwrap_or_else(|wrong| panic!("{text}\nis refused: {wrong}"))
}

/// What is wrong with a text that is not JSON, after the words that each such message starts with.
#[track_caller]
fn malformed(text: &str) -> String {
    let wrong = json::parse(text).expect_err(text);
    wrong.strip_prefix("the text is not JSON: ").unwrap_or_else(|| panic!("{text}: {wrong}")).to_owned()
}

fn int(text: &str) -> Value {
    Value::Int(text.into())
}

fn float(text: &str) -> Value {
    Value::Float(text.into())
}

fn string(text: &str) -> Value {
    Value::String(text.into())
}

fn object(members: Vec<(&str, Value)>) -> Value {
    Value::Object(members.into_iter().map(|(name, value)| (name.into(), value)).collect())
}

// ---- Values -----------------------------------------------------------------------------

#[test]
fn every_kind_of_value() {
    for (text, value) in [
        ("null", Value::Null),
        ("true", Value::Boolean(true)),
        ("false", Value::Boolean(false)),
        ("12", int("12")),
        ("-1.25", float("-1.25")),
        (r#""text""#, string("text")),
        (r#""""#, string("")),
        ("[]", Value::List(vec![])),
        ("{}", object(vec![])),
        (r#"[1, "a", [null], {"b": false}]"#, Value::List(vec![int("1"), string("a"), Value::List(vec![Value::Null]), object(vec![("b", Value::Boolean(false))])])),
    ] {
        assert_eq!(parsed(text), value, "{text}");
    }
}

/// What the function is for: a member by its name, and what it is.
#[test]
fn a_value_is_looked_into() {
    let payload = parsed(r#"{"authorization": "Bearer ada", "retries": 3.0, "deep": {"on": true}, "none": null}"#);
    assert_eq!(payload.get("authorization").and_then(Value::as_str), Some("Bearer ada"));
    assert_eq!(payload.get("retries").and_then(Value::as_i32), Some(3));
    assert_eq!(payload.get("deep").and_then(|deep| deep.get("on")), Some(&Value::Boolean(true)));
    assert_eq!(payload.get("none"), Some(&Value::Null));
    assert_eq!(payload.get("Authorization"), None);
}

/// A number without a fraction is an integer, however it is written, and is written out.
#[test]
fn integers() {
    let digits = "1234567890".repeat(50);
    for (text, value) in [
        ("0", "0"),
        ("-0", "-0"),
        ("1.0", "1"),
        ("-1.000", "-1"),
        ("1e2", "100"),
        ("1E+2", "100"),
        ("1.5e3", "1500"),
        ("1200e-2", "12"),
        ("0.0", "0"),
        ("0e5", "0"),
        ("123456789012345678901234567890", "123456789012345678901234567890"),
        (&digits, &digits),
    ] {
        assert_eq!(parsed(text), int(value), "{text}");
    }
    assert_eq!(parsed("1e399"), int(&format!("1{}", "0".repeat(399))));
}

/// Any other number is kept as it is written: none of its digits is rounded off, and neither is a
/// zero at its end.
#[test]
fn numbers_with_a_fraction() {
    for text in ["1.5", "1.50", "-0.1", "1e-1", "12.5E+0", "3.141592653589793238462643383279", "1.00000000000000000001", "1e-400", "1e400", "-1e99999999999999999999999"] {
        assert_eq!(parsed(text), float(text));
    }
}

#[test]
fn strings() {
    for (text, value) in [
        (r#""\"\\\/\b\f\n\r\t""#, "\"\\/\u{8}\u{c}\n\r\t"),
        (r#""\u0041\u00e9\u00E9\u20ac\u0000""#, "A\u{e9}\u{e9}\u{20ac}\0"),
        (r#""a\ud83d\ude00!""#, "a\u{1f600}!"),
        (r#""\uD800\uDC00\uDBFF\uDFFF""#, "\u{10000}\u{10ffff}"),
        ("\"\u{7f}\u{2028}\u{e9}\u{1f600}\"", "\u{7f}\u{2028}\u{e9}\u{1f600}"),
    ] {
        assert_eq!(parsed(text), string(value), "{text}");
        assert_eq!(parsed(&format!("{{{text}: 1}}")), object(vec![(value, int("1"))]), "the name of a member is a string like any other: {text}");
    }
}

/// An object keeps every member in the order it was given, also those of one name, however that
/// was written.
#[test]
fn members_in_their_order() {
    let value = parsed(r#"{"b": 1, "a": 2, "b": 3, "\u0062": 4, "": 5, "B": 6}"#);
    assert_eq!(value, object(vec![("b", int("1")), ("a", int("2")), ("b", int("3")), ("b", int("4")), ("", int("5")), ("B", int("6"))]));
}

#[test]
fn whitespace_between_tokens() {
    let tokens = ["{", "\"v\"", ":", "[", "1", ",", "{", "\"a\"", ":", "null", "}", "]", "}"];
    let value = object(vec![("v", Value::List(vec![int("1"), object(vec![("a", Value::Null)])]))]);
    for space in ["", " ", "\t", "\n", "\r", " \r\n\t "] {
        assert_eq!(parsed(&format!("{space}{}{space}", tokens.join(space))), value, "{space:?}");
    }
    for other in ["\u{a0}", "\u{b}", "\u{c}", "\u{feff}", "\u{2028}", "/**/", "//\n"] {
        for text in [format!("{other}[]"), format!("[{other}]"), format!("[]{other}")] {
            malformed(&text);
        }
    }
}

// ---- Depth ------------------------------------------------------------------------------

/// As deep as a value may nest, and not one level more: of lists, of objects and of both, and
/// whatever is in the innermost.
#[test]
fn how_deep_a_value_nests() {
    let most = Value::MAX_DEPTH;
    for (open, close) in [("[", "]"), (r#"{"a":"#, "}")] {
        let nested = |depth: usize, inner: &str| open.repeat(depth) + inner + &close.repeat(depth);
        for inner in ["1", "\"[[[\"", "null"] {
            let mut value = parsed(&nested(most, inner));
            for _ in 0..most {
                value = match value {
                    Value::List(mut items) => items.remove(0),
                    Value::Object(mut members) => members.remove(0).1,
                    other => panic!("{other} is not as deep as it is written"),
                };
            }
            assert_eq!(value, parsed(inner));
        }
        parsed(&nested(most - 1, "[]"));
        // The place is behind the bracket that is one too many; the text need not end.
        let column = open.len() * most + 1;
        for text in [nested(most + 1, "1"), nested(most, "{}"), open.repeat(100_000)] {
            let place = json::parse(&text).unwrap_err();
            let (said, at) = place.rsplit_once(' ').unwrap();
            assert_eq!(said, "the text nests deeper than 128 levels, at line 1, column");
            assert!((column..=column + 1).contains(&at.parse().unwrap()), "{at}, and not {column}");
        }
    }
    // What is beside is not above.
    parsed(&format!("[{}1]", format!("{}{},", "[".repeat(most - 1), "]".repeat(most - 1)).repeat(3)));
    assert!(json::parse(&format!("[1,\n{}", "[".repeat(most))).unwrap_err().starts_with("the text nests deeper than 128 levels, at line 2, column "));
}

// ---- What is not JSON -------------------------------------------------------------------

/// What was expected, and the line and the column that the reader had come to. A column counts
/// characters.
#[test]
fn a_text_that_is_not_json() {
    for (text, said) in [
        ("", "a value is expected, at line 1, column 1"),
        ("  \n ", "a value is expected, at line 2, column 2"),
        ("nul", "a value is expected, at line 1, column 2"),
        ("True", "a value is expected, at line 1, column 1"),
        ("NaN", "a value is expected, at line 1, column 1"),
        ("+1", "a value is expected, at line 1, column 1"),
        (".5", "a value is expected, at line 1, column 1"),
        ("'a'", "a value is expected, at line 1, column 1"),
        ("]", "a value is expected, at line 1, column 1"),
        ("[,1]", "a value is expected, at line 1, column 2"),
        ("[1,]", "a value is expected, at line 1, column 4"),
        ("{\"v\": }", "a value is expected, at line 1, column 7"),
        ("{\"v\":", "a value is expected, at line 1, column 6"),
        ("{} {}", "something follows the value, at line 1, column 4"),
        ("{}\r\n\r\n  ,", "something follows the value, at line 3, column 3"),
        ("null null", "something follows the value, at line 1, column 6"),
        ("01", "something follows the value, at line 1, column 2"),
        ("1]", "something follows the value, at line 1, column 2"),
        ("[", "the text ends inside an array, at line 1, column 2"),
        ("{\n", "the text ends inside an object, at line 2, column 1"),
        ("[1", "a comma is expected, or the end of the array, at line 1, column 3"),
        ("[1 2]", "a comma is expected, or the end of the array, at line 1, column 4"),
        ("{\"v\": 1", "a comma is expected, or the end of the object, at line 1, column 8"),
        ("{\"v\": 1]", "a comma is expected, or the end of the object, at line 1, column 8"),
        ("[1,", "a value is expected after the comma, at line 1, column 4"),
        ("{\"v\": 1,", "the name of a member is expected after the comma, at line 1, column 9"),
        ("{\n  \"v\": 1,\n  v: 2\n}", "the name of a member is expected, which is a string, at line 3, column 3"),
        ("{1: 1}", "the name of a member is expected, which is a string, at line 1, column 2"),
        ("{\"v\" 1}", "a colon is expected after the name of a member, at line 1, column 6"),
        ("-", "a number lacks a digit, at line 1, column 2"),
        ("1.", "a number lacks a digit, at line 1, column 3"),
        ("[1e+]", "a number lacks a digit, at line 1, column 5"),
        ("\"abc", "a string does not end, at line 1, column 5"),
        ("[\"abc\\\"", "a string does not end, at line 1, column 8"),
        ("[\"\u{e9}\u{1f600}\" 1]", "a comma is expected, or the end of the array, at line 1, column 7"),
    ] {
        assert_eq!(malformed(text), said, "{text:?}");
    }
    let half = "a `\\u` escape is half of a surrogate pair, and the other half is not there";
    for (text, problem) in [
        (r#""\x41""#, "a string has an escape that JSON does not have"),
        (r#""\u12g4""#, "a `\\u` escape lacks a hexadecimal digit of its four"),
        (r#""\ud83d""#, half),
        (r#""\ud83d!""#, half),
        (r#""\ud83d\u0041""#, half),
        (r#""\ude00\ud83d""#, half),
        ("\"a\tb\"", "a string has a control character in it, which has to be written as an escape"),
        ("\"a\0b\"", "a string has a control character in it, which has to be written as an escape"),
    ] {
        let said = malformed(text);
        assert!(said.starts_with(&format!("{problem}, at line 1, column ")), "{text}: {said}");
    }
}

// ---- A value as JSON ----------------------------------------------------------------------

/// A value is one text, without whitespace, and the text is read as the value.
#[test]
fn values_that_are_written() {
    for text in
        ["null", "true", "false", "0", "-12", "1.5", r#""""#, r#""a b""#, "[]", "{}", "[[]]", "[{}]", r#"[null,true,1,1.5,"a"]"#, r#"{"a":1}"#, r#"{"b":[1,{"a":null}],"a":{"":{}},"b":2}"#]
    {
        assert_eq!(json::write(&parsed(text)), text);
    }
    assert_eq!(json::write(&parsed(" { \"a\" : [ 1 , 2 ] } ")), r#"{"a":[1,2]}"#);
}

/// A number is the digits that it has, more than any type of a machine, and the zeros at its end.
#[test]
fn numbers_keep_their_digits() {
    for number in ["12345678901234567890123456789012345678901234567890", "-0.1234567890123456789012345678901234567890", "1.50", "0.0010", "1.55e1", "-1.5E-4000", "1e-7"] {
        assert_eq!(json::write(&parsed(number)), number);
        assert_eq!(json::write(&Value::List(vec![float(number), int(number)])), format!("[{number},{number}]"));
    }
    // Without a fraction it is an integer, and written out when it is read.
    assert_eq!(json::write(&parsed("[1.0,1.5e3,0.00]")), "[1,1500,0]");
    // A document has both kinds, and the value that it gives is as it is written there.
    assert_eq!(json::write(&float("1.00")), "1.00");
}

/// Code can make a number of any text. One that is none in JSON would break what it stands in, and is a
/// string.
#[test]
fn numbers_that_are_none() {
    for (number, written) in [
        ("", r#""""#),
        ("NaN", r#""NaN""#),
        ("-Infinity", r#""-Infinity""#),
        ("+1", r#""+1""#),
        ("01", r#""01""#),
        (".5", r#"".5""#),
        ("5.", r#""5.""#),
        ("-", r#""-""#),
        ("1e", r#""1e""#),
        ("0x10", r#""0x10""#),
        ("1,2", r#""1,2""#),
        ("1]", r#""1]""#),
        ("null", r#""null""#),
        ("true", r#""true""#),
        ("[1]", r#""[1]""#),
        ("\"1\"", r#""\"1\"""#),
        (" 1", r#"" 1""#),
    ] {
        assert_eq!([json::write(&int(number)), json::write(&float(number))], [written; 2], "{number:?}");
    }
}

/// The name of an enum's value is a string, and is read back as one.
#[test]
fn names_of_enum_values() {
    assert_eq!(json::write(&Value::enumeration("RED")), r#""RED""#);
    let value = object(vec![("color", Value::List(vec![Value::enumeration("RED"), Value::Null, string("RED")]))]);
    assert_eq!(json::write(&value), r#"{"color":["RED",null,"RED"]}"#);
    assert_eq!(parsed(&json::write(&value)).get("color").unwrap().as_list().unwrap()[0], string("RED"));
}

/// Every character that JSON cannot have in a string is escaped, in a name as well, and the others are
/// left as they are.
#[test]
fn strings_to_be_escaped() {
    assert_eq!(json::write(&string("\"\\/\n\r\t\u{8}\u{c}\0\u{1f}\u{7f}é\u{2028}😀")).as_str(), "\"\\\"\\\\/\\n\\r\\t\\u0008\\u000c\\u0000\\u001f\u{7f}é\u{2028}😀\"");
    assert_eq!(json::write(&object(vec![("a\"b\n", string("}")), ("", string("\\"))])), r#"{"a\"b\n":"}","":"\\"}"#);
    for code in 0..0x250_u32 {
        let text = format!("a{}b", char::from_u32(code).unwrap());
        let value = object(vec![(&text, string(&text))]);
        let written = json::write(&value);
        assert!(manifold_engine::json::is_json(&written) && !written.contains(char::is_control) || (0x7f..0xa0).contains(&code), "{written:?}");
        assert_eq!(parsed(&written), value);
    }
}

/// A value with a variable in it is as deep as the document and the variable may be together, and is
/// written whole. What is deeper, which only code makes, is null, however much deeper it is.
#[test]
fn how_deep_a_value_is_written() {
    const MOST: usize = 2 * Value::MAX_DEPTH;
    let lists = |depth: usize, inside: Value| (0..depth).fold(inside, |value, _| Value::List(vec![value]));
    let objects = |depth: usize, inside: Value| (0..depth).fold(inside, |value, _| object(vec![("a", value)]));
    let written = |depth: usize, inside: &str| [format!("{}{inside}{}", "[".repeat(depth), "]".repeat(depth)), format!("{}{inside}{}", r#"{"a":"#.repeat(depth), "}".repeat(depth))];
    for depth in [1, Value::MAX_DEPTH, Value::MAX_DEPTH + 1, MOST - 1, MOST] {
        assert_eq!([json::write(&lists(depth, int("1"))), json::write(&objects(depth, int("1")))], written(depth, "1"), "{depth}");
    }
    for depth in [MOST + 1, MOST + 2, 100_000] {
        let (lists, objects) = (lists(depth, int("1")), objects(depth, int("1")));
        assert_eq!([json::write(&lists), json::write(&objects)], written(MOST, "null"), "{depth}");
        // To drop a value goes as deep as it is.
        std::mem::forget((lists, objects));
    }
    // Beside one that is too deep the others are there.
    let beside = Value::List(vec![lists(MOST, int("1")), string("a")]);
    assert_eq!(json::write(&beside), format!(r#"[{},"a"]"#, written(MOST - 1, "null")[0]));
}

// ---- At random --------------------------------------------------------------------------

/// A value, and a text that says it with whatever there is to choose: whitespace, and escapes for
/// characters that need none.
fn written(random: &mut Random, depth: usize) -> (Value, String) {
    let space = |random: &mut Random| random.pick(&["", "", " ", "\n\t", "\r\n"]);
    let text = |random: &mut Random| {
        let (mut value, mut json) = (String::new(), "\"".to_owned());
        for _ in 0..random.below(5) {
            let (character, plain) = random.pick(&[('a', "a"), ('"', "\\\""), ('\\', "\\\\"), ('\n', "\\n"), ('\u{e9}', "\u{e9}"), ('\u{1f600}', "\u{1f600}"), ('/', "/")]);
            value.push(character);
            match random.maybe() {
                true => json.push_str(plain),
                false => character.encode_utf16(&mut [0; 2]).iter().for_each(|unit| json.push_str(&format!("\\u{unit:04x}"))),
            }
        }
        (value, json + "\"")
    };
    let before = space(random);
    let (value, json) = match random.below(if depth == 0 { 6 } else { 9 }) {
        0 => (Value::Null, "null".to_owned()),
        1 => (Value::Boolean(true), "true".to_owned()),
        2 | 3 => {
            let (json, is_integer, digits) = random.pick(&[("7", true, "7"), ("-12.0", true, "-12"), ("3e1", true, "30"), ("0.50", false, "0.50"), ("1E-3", false, "1E-3")]);
            (if is_integer { int(digits) } else { float(digits) }, json.to_owned())
        }
        4 | 5 => {
            let (value, json) = text(random);
            (string(&value), json)
        }
        6 | 7 => {
            let items: Vec<_> = (0..random.below(4)).map(|_| written(random, depth - 1)).collect();
            let texts: Vec<String> = items.iter().map(|(_, text)| text.clone()).collect();
            (Value::List(items.into_iter().map(|(value, _)| value).collect()), format!("[{}{}]", space(random), texts.join(",")))
        }
        _ => {
            let (mut members, mut texts) = (Vec::new(), Vec::new());
            for _ in 0..random.below(4) {
                let ((name, name_text), (value, value_text)) = (text(random), written(random, depth - 1));
                members.push((name.into(), value));
                texts.push(format!("{}{name_text}{}:{value_text}", space(random), space(random)));
            }
            (Value::Object(members), format!("{{{}{}}}", space(random), texts.join(",")))
        }
    };
    (value, format!("{before}{json}{}", space(random)))
}

/// A text is read as the value that it was written for. Damaged, it is taken if it is JSON still,
/// which the checker of the engine says, and the variables of a request are read alike.
#[test]
fn texts_at_random() {
    let schema: Schema = "type Query { take(any: Any): String } scalar Any".parse().unwrap();
    let bound = OperationSet::bind(&schema, &"query ($v: Any) { take(any: $v) }".parse().unwrap(), Budget::UNLIMITED).unwrap();
    let variables = bound.operation(None).unwrap().variables();
    let (mut taken, mut refused) = (0, 0);
    for seed in 0..cases(4_000, 40_000) {
        let mut random = Random::new(seed);
        let (value, text) = written(&mut random, 4);
        assert_eq!(parsed(&text), value, "{text}");
        let rewritten = json::write(&value);
        assert_eq!(parsed(&rewritten), value, "{rewritten}");
        assert_eq!(json::write(&parsed(&rewritten)), rewritten);

        let mut characters: Vec<char> = text.chars().collect();
        for _ in 0..=random.below(2) {
            let at = random.below(characters.len());
            match random.below(3) {
                0 if characters.len() > 1 => drop(characters.remove(at)),
                1 => characters.insert(at, random.pick(&['"', ',', ':', '[', ']', '{', '}', '1', '.', 'e', '-', '\\', 'u', ' ', '\n', '\u{e9}'])),
                _ => characters[at] = random.pick(&['"', ',', '0', '}', ']', '\\', 'n']),
            }
        }
        let damaged: String = characters.into_iter().collect();
        let read = json::parse(&damaged);
        assert_eq!(read.is_ok(), manifold_engine::json::is_json(&damaged), "{damaged:?}: {read:?}");
        let (start, end) = (r#"{"v":"#, "}");
        match (&read, VariableSet::read(&schema, variables, &format!("{start}{damaged}{end}"))) {
            (Ok(value), Ok(set)) => assert_eq!(set.get("v"), Some(value), "{damaged:?}"),
            // A variable is read for its type, which a name that comes twice is not of.
            (Ok(_), Err(errors)) => assert!(errors[0].message().ends_with("is given twice"), "{damaged:?}: {errors}"),
            // Where the text goes on, it may be another that is right.
            (Err(_), _) => {}
        }
        if read.is_ok() { taken += 1 } else { refused += 1 }
    }
    assert!(taken >= 200 && refused >= 200, "{taken} were taken and {refused} refused");
}
