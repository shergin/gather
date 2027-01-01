//! The variables of a request: the JSON they are given in, and how they are made into
//! values of the types an operation defines them with (`CoerceVariableValues` in the
//! specification).

mod request_kit;

use std::sync::OnceLock;

use manifold_plan::{Budget, ErrorList, OperationSet, VariableSet};
use manifold_schema::{Schema, Value};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

fn schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        "
        type Query { take(any: Any): String }
        scalar Any
        enum Color { RED GREEN }
        input Filter { text: String = \"all\" limit: Int! = 10 color: Color colors: [Color!] any: Any inner: Filter }
        input Point { x: Int! y: Int! }
        input Pick @oneOf { a: String b: Int }
        "
        .parse()
        .unwrap()
    })
}

/// A document with one operation that defines `variables` and uses each of them, where
/// nothing is expected of its type.
fn document(variables: &str) -> String {
    let names = variables.split('$').skip(1).map(|rest| {
        let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap();
        format!("${}", &rest[..end])
    });
    format!("query ({variables}) {{ take(any: [{}]) }}", names.collect::<Vec<_>>().join(", "))
}

#[track_caller]
fn bound(document: &str) -> OperationSet {
    let parsed = document.parse().unwrap_or_else(|error| panic!("{error}\nin {document}"));
    OperationSet::bind(schema(), &parsed, Budget::UNLIMITED).unwrap_or_else(|errors| panic!("{errors}\nin {document}"))
}

/// What a request that gives `json` makes of an operation's `variables`.
#[track_caller]
fn read(variables: &str, json: &str) -> Result<VariableSet, ErrorList> {
    VariableSet::read(schema(), bound(&document(variables)).operation(None).unwrap().variables(), json)
}

/// The set as text, each variable that has a value on a line of its own.
#[track_caller]
fn made(variables: &str, json: &str) -> String {
    let set = read(variables, json).unwrap_or_else(|errors| panic!("{json}\nis refused for ({variables}):\n{errors}"));
    set.iter().map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join("\n")
}

/// The messages for a request that is refused.
#[track_caller]
fn refused(variables: &str, json: &str) -> Vec<String> {
    match read(variables, json) {
        Ok(set) => panic!("{json}\nis taken for ({variables}): {set:?}"),
        Err(errors) => errors.iter().map(|error| error.message().to_owned()).collect(),
    }
}

/// What the JSON value `json` is made into for a variable of type `ty`.
#[track_caller]
fn one(ty: &str, json: &str) -> Value {
    let json = format!(r#"{{"v": {json}}}"#);
    let set = read(&format!("$v: {ty}"), &json).unwrap_or_else(|errors| panic!("{json}\nis refused for `{ty}`:\n{errors}"));
    set.get("v").expect("a variable that is given has a value").clone()
}

/// What is wrong with the JSON value `json` for a variable of type `ty`, without the start
/// of the message that says which variable it is.
#[track_caller]
fn wrong(ty: &str, json: &str) -> String {
    let messages = refused(&format!("$v: {ty}"), &format!(r#"{{"v": {json}}}"#));
    let [message] = &messages[..] else { panic!("one error is expected: {messages:?}") };
    let start = "variable `$v`: `";
    assert!(message.starts_with(start), "{message}");
    message.split_once(&format!("is not a value of `{ty}`: ")).unwrap_or_else(|| panic!("{message}")).1.to_owned()
}

/// What is wrong with a text that is not JSON, as it is said after the words that every
/// such message starts with.
#[track_caller]
fn malformed(json: &str) -> String {
    let message = unread(json);
    message.strip_prefix("the variables of the request are not JSON: ").unwrap_or_else(|| panic!("{:?}: {message}", start(json))).to_owned()
}

/// The text nests too deep, and column `column` of its one line is where it does.
#[track_caller]
fn too_deep(json: &str, column: usize) {
    assert_eq!(unread(json), format!("a variable of the request nests deeper than 128 levels, at line 1, column {column}"), "{:?}", start(json));
}

/// The one error of a text that is not read to its end.
#[track_caller]
fn unread(json: &str) -> String {
    let errors = read("$v: Any", json).err().unwrap_or_else(|| panic!("{:?} is taken", start(json)));
    assert_eq!(errors.len(), 1, "{:?}: {errors}", start(json));
    assert_eq!(errors[0].location(), None, "the place is one of the variables and not of the document: {errors}");
    errors[0].message().to_owned()
}

/// The start of a text that may be long, for a message.
fn start(json: &str) -> String {
    json.chars().take(200).collect()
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

/// `depth` lists, one in another.
fn lists(depth: usize) -> String {
    format!("{}{}", "[".repeat(depth), "]".repeat(depth))
}

// ---------------------------------------------------------------------------------------
// JSON: values
// ---------------------------------------------------------------------------------------

#[test]
fn every_kind_of_value_is_read() {
    assert_eq!(one("Any", "null"), Value::Null);
    assert_eq!(one("Any", "true"), Value::Boolean(true));
    assert_eq!(one("Any", "false"), Value::Boolean(false));
    assert_eq!(one("Any", "12"), int("12"));
    assert_eq!(one("Any", "-1.25"), float("-1.25"));
    assert_eq!(one("Any", r#""text""#), string("text"));
    assert_eq!(one("Any", "[]"), Value::List(vec![]));
    assert_eq!(one("Any", "{}"), Value::Object(vec![]));
    assert_eq!(one("Any", r#"[1, "a", [null], {"b": false}]"#).to_string(), r#"[1, "a", [null], {b: false}]"#);
}

/// What is given for a custom scalar is as it was given, so this is how a number is read.
#[test]
fn a_number_without_a_fraction_is_an_integer_however_it_is_written() {
    for (json, read) in [
        ("0", "0"),
        ("1", "1"),
        ("-7", "-7"),
        ("-0", "-0"),
        ("1.0", "1"),
        ("-3.000", "-3"),
        ("0.0", "0"),
        ("1e2", "100"),
        ("1E2", "100"),
        ("1e+2", "100"),
        ("1.5e1", "15"),
        ("100e-2", "1"),
        ("0e999999", "0"),
        ("9007199254740991.0", "9007199254740991"),
        ("-9007199254740991.0", "-9007199254740991"),
        // One written as an integer is one, whatever its size.
        ("123456789012345678901234567890", "123456789012345678901234567890"),
    ] {
        assert_eq!(one("Any", json), int(read), "{json}");
    }
}

#[test]
fn a_number_with_a_fraction_is_kept_as_it_is_written() {
    for json in ["1.5", "1.50", "-0.1", "1e-1", "12.5E+0", "0.1e-3", "3.141592653589793238462643383279"] {
        assert_eq!(one("Any", json), float(json));
    }
}

#[test]
fn a_number_past_the_range_of_a_float_is_kept_as_it_is_written() {
    for json in ["1e400", "-1e400", "1.5e99999999999999999999999"] {
        assert_eq!(one("Any", json), float(json));
        assert_eq!(one("Any", json).as_f64(), None);
        assert_eq!(wrong("Float", json), format!("`{json}` is not a finite number"));
        assert_eq!(wrong("Int", json), "a number with a fraction or an exponent is not a value of `Int`");
    }
}

/// Reading a number does not change which number it is, also where a 64-bit float has no
/// room for it.
#[test]
fn an_integer_written_with_a_fraction_keeps_its_digits() {
    for (json, digits) in [
        ("9007199254740993.0", "9007199254740993"),
        ("-9007199254740993.0", "-9007199254740993"),
        ("9007199254740993e0", "9007199254740993"),
        ("1234567890.12345678901e11", "123456789012345678901"),
        ("1e16", "10000000000000000"),
        ("123456789012345678901234567890e-1", "12345678901234567890123456789"),
    ] {
        assert_eq!(one("Any", json), int(digits), "{json}");
        assert_eq!(one("ID", json), string(digits), "{json}");
    }
}

/// The same for a fraction that a 64-bit float has no room for: the number still has one.
#[test]
fn a_fraction_too_small_for_a_float_is_still_a_fraction() {
    for json in ["1.00000000000000000001", "1e-400", "4503599627370496.5"] {
        assert_eq!(one("Any", json), float(json));
        assert_eq!(wrong("ID", json), "a number with a fraction or an exponent is not a value of `ID`");
    }
}

/// The exponent moves the point through the digits, and what is then after it decides.
#[test]
fn an_exponent_moves_the_point_through_the_digits() {
    for (json, read) in [
        ("0.5e1", "5"),
        ("0.050e2", "5"),
        ("0.050e3", "50"),
        ("-0.050e2", "-5"),
        ("0.0001e4", "1"),
        ("1.5e3", "1500"),
        ("1.50e1", "15"),
        ("12.340e2", "1234"),
        ("10e-1", "1"),
        ("-1200e-2", "-12"),
        ("100.00e-2", "1"),
        ("1e0", "1"),
        ("1e-0", "1"),
        ("1e+0000000000000000000000000002", "100"),
        ("100e-0000000000000000000000000002", "1"),
    ] {
        assert_eq!(one("Any", json), int(read), "{json}");
    }
    for json in ["0.5e0", "0.05e1", "0.050e1", "15e-1", "10e-2", "1200e-3", "5e-1", "5e-2", "1.05e1", "1000000.0000001", "-10.01e1"] {
        assert_eq!(one("Any", json), float(json));
        assert_eq!(wrong("Int", json), "a number with a fraction or an exponent is not a value of `Int`", "{json}");
    }
}

/// Zero is zero however it is written, and keeps its sign where the type has one for it.
#[test]
fn a_zero_is_zero_whatever_its_exponent() {
    let long = "9".repeat(30);
    let written = ["0", "0.0", "0e5", "0e-5", "0.000", "0E+0", "0.00e1", "0e400", &format!("0e{long}"), &format!("0e-{long}"), &format!("0.0e{long}")].map(str::to_owned);
    for unsigned in written {
        assert_eq!(one("Any", &unsigned), int("0"), "{unsigned}");
        assert_eq!(one("Int", &unsigned), int("0"), "{unsigned}");
        assert_eq!(one("Float", &unsigned), float("0.0"), "{unsigned}");
        assert_eq!(one("ID", &unsigned), string("0"), "{unsigned}");
        let signed = format!("-{unsigned}");
        assert_eq!(one("Any", &signed), int("-0"), "{signed}");
        assert_eq!(one("Int", &signed), int("0"), "{signed}");
        assert_eq!(one("Float", &signed), float("-0.0"), "{signed}");
        assert_eq!(one("ID", &signed), string("-0"), "{signed}");
    }
}

/// An exponent is written out into an integer of at most 400 digits.
#[test]
fn an_exponent_is_written_out_up_to_a_length() {
    let digits = "123456789".repeat(12);
    for (json, read) in [
        ("1e399".to_owned(), format!("1{}", "0".repeat(399))),
        ("-1e399".to_owned(), format!("-1{}", "0".repeat(399))),
        ("1.5e399".to_owned(), format!("15{}", "0".repeat(398))),
        ("12e398".to_owned(), format!("12{}", "0".repeat(398))),
        (format!("{digits}e292"), format!("{digits}{}", "0".repeat(292))),
        (format!("1.{digits}e399"), format!("1{digits}{}", "0".repeat(291))),
    ] {
        assert_eq!(read.trim_start_matches('-').len(), 400, "{json}");
        assert_eq!(one("Any", &json), int(&read), "{json}");
        assert_eq!(one("ID", &json), string(&read), "{json}");
    }
    for json in ["1e400".to_owned(), "-1e400".to_owned(), "1.5e400".to_owned(), "12e399".to_owned(), format!("{digits}e293"), format!("1.{digits}e400")] {
        assert_eq!(one("Any", &json), float(&json));
        for ty in ["Int", "ID"] {
            assert_eq!(wrong(ty, &json), format!("a number with a fraction or an exponent is not a value of `{ty}`"), "{json}");
        }
    }
    // The largest numbers of 64 bits are integers that are written out.
    assert_eq!(one("Float", "1.7976931348623157e308").as_f64(), Some(f64::MAX));
    assert_eq!(one("Any", "1e308"), int(&format!("1{}", "0".repeat(308))));
}

/// The length is that of the integer: a zero in front of the other digits is none of it.
#[test]
fn zeros_in_front_do_not_count_toward_the_length() {
    let read = int(&format!("1{}", "0".repeat(399)));
    for json in ["1e399", "0.1e400", "0.001e402"] {
        assert_eq!(one("Any", json), read, "{json}");
    }
    assert_eq!(one("Any", "0.1e401"), float("0.1e401"));
}

/// The bound is on what an exponent adds. Digits that are written are kept, however many.
#[test]
fn a_long_integer_keeps_its_digits() {
    let digits = "1234567890".repeat(50);
    for json in [digits.clone(), format!("{digits}.0"), format!("{digits}.000"), format!("{digits}e0"), format!("{digits}.0e0"), format!("{digits}00e-2")] {
        assert_eq!(one("Any", &json), int(&digits));
        assert_eq!(one("Any", &format!("-{json}")), int(&format!("-{digits}")));
        assert_eq!(one("ID", &json), string(&digits));
    }
    let fraction = format!("{digits}.5");
    assert_eq!(one("Any", &fraction), float(&fraction));
}

/// An exponent can be longer than any integer that is counted with.
#[test]
fn an_exponent_too_long_to_count_leaves_the_number_as_it_is_written() {
    let long = "9".repeat(30);
    // And the ones around the last that 64 bits count to.
    for exponent in [&long, "9223372036854775807", "9223372036854775808", "18446744073709551616"] {
        for mantissa in ["1", "-1", "1.5", "0.001", "1000"] {
            for sign in ["", "+", "-"] {
                let json = format!("{mantissa}e{sign}{exponent}");
                assert_eq!(one("Any", &json), float(&json));
                assert_eq!(wrong("ID", &json), "a number with a fraction or an exponent is not a value of `ID`", "{json}");
            }
        }
        // One that is too small to tell from zero is a value of `Float`, and too large is none.
        assert_eq!(one("Float", &format!("1e-{exponent}")).as_f64(), Some(0.0));
        assert!(wrong("Float", &format!("1e{exponent}")).ends_with("is not a finite number"));
    }
}

#[test]
fn numbers_are_values_of_the_numeric_types() {
    for (json, number) in [("1", 1), ("-0", 0), ("1.0", 1), ("1e2", 100), ("2147483647", i32::MAX), ("-2147483648", i32::MIN), ("-2147483648.0", i32::MIN)] {
        let value = one("Int", json);
        assert_eq!(value.as_i32(), Some(number), "{json}");
        assert_eq!(value, int(&number.to_string()), "{json}");
    }
    for (json, number) in [("1", 1.0), ("1.0", 1.0), ("1.5", 1.5), ("1e2", 100.0), ("1e300", 1e300), ("0.1", 0.1), ("123456789012345678901234567890", 1.2345678901234568e29)] {
        let value = one("Float", json);
        assert_eq!(value.as_f64(), Some(number), "{json}");
        assert!(matches!(value, Value::Float(_)), "{json}: {value:?}");
        assert_eq!(value.as_i32(), None, "{json}");
    }
    assert_eq!(one("Float", "1").to_string(), "1.0");
    assert_eq!(wrong("Int", "2147483648"), "`2147483648` is not an integer of 32 bits");
    assert_eq!(wrong("Int", "2147483648.0"), "`2147483648` is not an integer of 32 bits");
    assert_eq!(wrong("Int", "1.5"), "a number with a fraction or an exponent is not a value of `Int`");
    assert_eq!(one("ID", "7"), string("7"));
    assert_eq!(one("ID", "123456789012345678901234567890"), string("123456789012345678901234567890"));
    assert_eq!(wrong("ID", "1.5"), "a number with a fraction or an exponent is not a value of `ID`");
}

#[test]
fn every_escape_of_a_string_is_read() {
    for (json, text) in [
        (r#""""#, ""),
        (r#""\"\\\/\b\f\n\r\t""#, "\"\\/\u{8}\u{c}\n\r\t"),
        (r#""\u0041\u00e9\u00E9\u20ac""#, "A\u{e9}\u{e9}\u{20ac}"),
        (r#""\u0000""#, "\0"),
        (r#""a\u0062c\nd""#, "abc\nd"),
        (r#""\ud83d\ude00!""#, "\u{1f600}!"),
        (r#""\uD800\uDC00\uDBFF\uDFFF""#, "\u{10000}\u{10ffff}"),
        // Not control characters of JSON.
        ("\"\u{7f}\u{2028}\u{e9}\u{1f600}\"", "\u{7f}\u{2028}\u{e9}\u{1f600}"),
    ] {
        assert_eq!(one("String", json), string(text), "{json}");
    }
    assert_eq!(made("$ab: Int", r#"{"\u0061b": 1}"#), "ab: 1", "the name of a member is a string like any other");
}

#[test]
fn a_string_that_is_not_one_of_json_is_refused() {
    let escape = "a string has an escape that JSON does not have";
    let digit = "a `\\u` escape lacks a hexadecimal digit of its four";
    let half = "a `\\u` escape is half of a surrogate pair, and the other half is not there";
    for (json, problem) in [
        (r#""\x41""#, escape),
        (r#""\U0041""#, escape),
        (r#""\'""#, escape),
        ("\"\\\u{e9}\"", escape),
        ("\"\\\n\"", escape),
        (r#""\u12g4""#, digit),
        (r#""\u12""#, digit),
        ("\"\\u12\u{e9}\"", digit),
        (r#""\ud83d\u12""#, digit),
        (r#""\ud83d""#, half),
        (r#""\ud83d!""#, half),
        (r#""\ud83d\n""#, half),
        (r#""\ud83d\u0041""#, half),
        (r#""\ud83d\ud83d""#, half),
        (r#""\ude00""#, half),
        (r#""\ude00\ud83d""#, half),
    ] {
        let said = malformed(&format!(r#"{{"v": {json}}}"#));
        assert!(said.starts_with(&format!("{problem}, at line ")), "{json}: {said}");
    }
    for control in 0..0x20u8 {
        let said = malformed(&format!("{{\"v\": \"a{}\"}}", char::from(control)));
        assert!(said.starts_with("a string has a control character in it, which has to be written as an escape, at line "), "{control:#x}: {said}");
    }
    for unfinished in [r#"{"v": "abc"#, r#"{"v": "abc\"#, r#"{"v": "abc\u00"#, r#"{"v": "abc\""#, r#"{"v"#] {
        assert_eq!(malformed(unfinished), format!("a string does not end, at line 1, column {}", unfinished.len() + 1), "{unfinished}");
    }
}

// ---------------------------------------------------------------------------------------
// JSON: the text
// ---------------------------------------------------------------------------------------

#[test]
fn whitespace_may_stand_between_tokens() {
    let tokens = ["{", "\"v\"", ":", "[", "1", ",", "{", "\"a\"", ":", "null", "}", "]", "}"];
    for space in ["", " ", "\t", "\n", "\r", " \r\n\t "] {
        let json = format!("{space}{}{space}", tokens.join(space));
        assert_eq!(made("$v: Any", &json), "v: [1, {a: null}]", "{json:?}");
    }
    for other in ["\u{a0}", "\u{b}", "\u{c}", "\u{feff}", "\u{2028}", "/**/", "//\n"] {
        malformed(&format!("{other}{{}}"));
        malformed(&format!("{{{other}}}"));
        malformed(&format!("{{}}{other}"));
    }
}

#[test]
fn a_text_that_is_not_json_is_refused() {
    let values = [
        "",
        "nul",
        "nulll",
        "nil",
        "True",
        "truefalse",
        "tru",
        "NaN",
        "Infinity",
        "-",
        "-a",
        "+1",
        ".5",
        "1.",
        "1.e2",
        "1e",
        "1e+",
        "01",
        "-01",
        "00",
        "0x10",
        "1 2",
        "1_000",
        "--1",
        "1.2.3",
        "'a'",
        "a",
        "[1,]",
        "[,1]",
        "[1 2]",
        "[",
        "[1",
        "[1,",
        "]",
        "[}",
        "{",
        "{a: 1}",
        "{1: 1}",
        r#"{"a"}"#,
        r#"{"a" 1}"#,
        r#"{"a":}"#,
        r#"{"a": 1,}"#,
        r#"{"a": 1 "b": 2}"#,
        r#"{"a"::1}"#,
        r#"{,}"#,
        r#"{"a": 1]"#,
        r#"{null: 1}"#,
        "$x",
        "RED",
    ];
    for value in values {
        malformed(value);
        malformed(&format!(r#"{{"v": {value}}}"#));
    }
}

/// The place is the one the reader had come to: what it did not expect, or the end of what
/// it could not take.
#[test]
fn a_message_says_what_is_wrong_with_the_text_and_where() {
    for (json, said) in [
        ("", "a value is expected, at line 1, column 1"),
        ("  \n ", "a value is expected, at line 2, column 2"),
        ("{\"v\": }", "a value is expected, at line 1, column 7"),
        ("{\"v\": [1,]}", "a value is expected, at line 1, column 10"),
        ("{\"v\": nul}", "a value is expected, at line 1, column 8"),
        ("{} {}", "something follows the value, at line 1, column 4"),
        ("{}\r\n\r\n  ,", "something follows the value, at line 3, column 3"),
        ("null null", "something follows the value, at line 1, column 6"),
        ("[1", "a comma is expected, or the end of the array, at line 1, column 3"),
        ("[1 2]", "a comma is expected, or the end of the array, at line 1, column 4"),
        ("{\"v\": [1}", "a comma is expected, or the end of the array, at line 1, column 9"),
        ("{\"v\": 1", "a comma is expected, or the end of the object, at line 1, column 8"),
        ("{\"v\": 1 \"w\": 2}", "a comma is expected, or the end of the object, at line 1, column 9"),
        ("{\"v\": 01}", "a comma is expected, or the end of the object, at line 1, column 8"),
        ("{\"v\": [1]", "a comma is expected, or the end of the object, at line 1, column 10"),
        ("{", "the text ends inside an object, at line 1, column 2"),
        ("{\"v\": {\n", "the text ends inside an object, at line 2, column 1"),
        ("[", "the text ends inside an array, at line 1, column 2"),
        ("{\"v\": [", "the text ends inside an array, at line 1, column 8"),
        // Where the text ends after a comma, and where something else stands there.
        ("[1,", "a value is expected after the comma, at line 1, column 4"),
        ("{\"v\": [1, ", "a value is expected after the comma, at line 1, column 11"),
        ("{\"v\": 1,", "the name of a member is expected after the comma, at line 1, column 9"),
        ("[{\"v\": 1,\n", "the name of a member is expected after the comma, at line 2, column 1"),
        ("{\n  \"v\": 1,\n  v: 2\n}", "the name of a member is expected, which is a string, at line 3, column 3"),
        ("{\"v\": 1,}", "the name of a member is expected, which is a string, at line 1, column 9"),
        ("{1: 1}", "the name of a member is expected, which is a string, at line 1, column 2"),
        // Between a name and its value the words are not those for a comma.
        ("{\"v\":", "a value is expected, at line 1, column 6"),
        ("{\"v\" 1}", "a colon is expected after the name of a member, at line 1, column 6"),
        ("{\"v\"", "a colon is expected after the name of a member, at line 1, column 5"),
        ("{\"v\": 1.}", "a number lacks a digit, at line 1, column 9"),
        ("{\"v\": -}", "a number lacks a digit, at line 1, column 8"),
        ("{\"v\": 1e+}", "a number lacks a digit, at line 1, column 10"),
        ("{\"v\": \"abc", "a string does not end, at line 1, column 11"),
        ("{\"v\": \"a\tb\"}", "a string has a control character in it, which has to be written as an escape, at line 1, column 10"),
        ("{\"v\": \"\\x41\"}", "a string has an escape that JSON does not have, at line 1, column 10"),
        ("{\"v\": \"\\u12g4\"}", "a `\\u` escape lacks a hexadecimal digit of its four, at line 1, column 13"),
        ("{\"v\": \"\\ud83d!\"}", "a `\\u` escape is half of a surrogate pair, and the other half is not there, at line 1, column 14"),
        ("{\"v\": \"\\ude00!\"}", "a `\\u` escape is half of a surrogate pair, and the other half is not there, at line 1, column 14"),
        // A column counts characters.
        ("{\"v\": \"\u{e9}\u{1f600}\" 1}", "a comma is expected, or the end of the object, at line 1, column 12"),
    ] {
        assert_eq!(malformed(json), said, "{json:?}");
    }
}

#[test]
fn the_variables_are_an_object_or_null() {
    assert_eq!(made("$v: Int = 3, $w: Int", "null"), "v: 3");
    assert_eq!(made("$v: Int = 3, $w: Int", " {} "), "v: 3");
    assert_eq!(refused("$v: Int!", "null"), ["variable `$v` of type `Int!` is given no value"]);
    for json in ["[]", "[{}]", "1", "1.5", "true", r#""{}""#] {
        let errors = read("$v: Int", json).unwrap_err();
        assert_eq!(errors.to_string(), "the variables of a request are a JSON object", "{json}");
    }
}

#[test]
fn a_member_given_twice_is_refused() {
    assert_eq!(refused("$v: Int", r#"{"v": 1, "v": 1}"#), ["variable `$v` is given twice"]);
    assert_eq!(refused("$v: Int", r#"{"v": null, "w": 2, "\u0076": 1}"#), ["variable `$v` is given twice"]);
    assert_eq!(wrong("Filter", r#"{"text": "a", "text": "a"}"#), "field `text` is given twice");
    assert_eq!(wrong("Filter", r#"{"inner": {"limit": 1, "limit": 2}}"#), "in field `inner`, field `limit` is given twice");
    assert_eq!(wrong("Any", r#"{"a": 1, "a": 2}"#), "field `a` is given twice");
    assert_eq!(wrong("Any", r#"[{"b": [{"a": 1, "\u0061": 2}]}]"#), "field `a` is given twice");
    assert!(wrong("Filter", r#"{"any": {"a": 1, "a": 2}}"#).ends_with("field `a` is given twice"));
    // The same name in two objects is not the same member.
    assert_eq!(one("Any", r#"{"a": {"a": 1}, "b": {"a": 1}}"#).to_string(), "{a: {a: 1}, b: {a: 1}}");
}

#[test]
fn a_value_may_nest_as_deep_as_the_bound_and_no_deeper() {
    const DEPTH: usize = VariableSet::MAX_DEPTH;
    assert_eq!(DEPTH, 128);
    let objects = |depth: usize| format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));
    assert_eq!(one("Any", &lists(DEPTH)).to_string(), lists(DEPTH));
    assert!(matches!(one("Any", &objects(DEPTH)), Value::Object(_)));
    for deep in [lists(DEPTH + 1), objects(DEPTH + 1)] {
        // The place is where the first level too many opens.
        let column = 5 + deep.match_indices(['[', '{']).nth(DEPTH).unwrap().0 + 1;
        too_deep(&format!(r#"{{"v":{deep}}}"#), column);
    }
    // The bound is on the text, also for a member that no variable is made of.
    assert_eq!(made("$v: Int", &format!(r#"{{"other": {}}}"#, lists(DEPTH))), "");
    too_deep(&format!(r#"{{"other":{}}}"#, lists(DEPTH + 1)), 9 + DEPTH + 1);
    // Values side by side are not deeper for being many.
    let wide = format!("[{}]", vec![lists(DEPTH - 1); 50].join(","));
    assert_eq!(one("Any", &wide).as_list().unwrap().len(), 50);
}

/// The list that one value is taken as is a level like one that is written.
#[test]
fn a_list_that_is_not_written_is_a_level() {
    let objects = |depth: usize| format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));
    assert!(matches!(one("[Any]", &objects(VariableSet::MAX_DEPTH - 1)), Value::List(_)));
    assert_eq!(wrong("[Any]", &objects(VariableSet::MAX_DEPTH)), "the value nests deeper than 128 levels");
}

#[test]
fn a_text_of_nothing_but_openings_is_refused_and_does_not_exhaust_the_stack() {
    const LENGTH: usize = 1 << 20;
    // The object of the variables is a level over those of a value.
    const DEPTH: usize = VariableSet::MAX_DEPTH + 1;
    too_deep(&"[".repeat(LENGTH), DEPTH + 1);
    too_deep(&format!(r#"{{"v":{}"#, "[".repeat(LENGTH)), 5 + DEPTH);
    too_deep(&r#"{"v":"#.repeat(LENGTH / 5), 5 * DEPTH + 1);
    malformed(&"{".repeat(LENGTH));
}

// ---------------------------------------------------------------------------------------
// CoerceVariableValues
// ---------------------------------------------------------------------------------------

#[test]
fn a_default_stands_in_for_a_variable_that_is_not_given() {
    assert_eq!(made("$v: Int = 3", "{}"), "v: 3");
    assert_eq!(made("$v: Int = 3", r#"{"v": 4}"#), "v: 4");
    assert_eq!(made("$v: Int! = 3", "{}"), "v: 3");
    assert_eq!(made("$v: Int = null", "{}"), "v: null");
}

#[test]
fn a_default_is_made_into_a_value_of_the_type() {
    let variables = "$a: Float = 1, $b: ID = 7, $c: [Int] = 5, $d: Filter = {limit: 2, color: RED}, $e: Color = GREEN";
    assert_eq!(made(variables, "{}"), "a: 1.0\nb: \"7\"\nc: [5]\nd: {text: \"all\", limit: 2, color: RED}\ne: GREEN");
}

#[test]
fn a_null_that_is_given_is_null_and_not_the_default() {
    assert_eq!(made("$v: Int = 3, $w: Int", r#"{"v": null, "w": null}"#), "v: null\nw: null");
    let set = read("$v: Int = 3", r#"{"v": null}"#).unwrap();
    assert_eq!(set.get("v"), Some(&Value::Null));
}

#[test]
fn a_variable_that_is_not_given_and_has_no_default_has_no_value() {
    let set = read("$v: Int, $w: Int", r#"{"w": null}"#).unwrap();
    assert_eq!(set.get("v"), None);
    assert_eq!(set.get("w"), Some(&Value::Null));
    assert_eq!(set.iter().len(), 1);
}

#[test]
fn a_variable_whose_type_has_no_null_needs_a_value() {
    assert_eq!(refused("$v: Int!", "{}"), ["variable `$v` of type `Int!` is given no value"]);
    assert_eq!(refused("$v: Int!", r#"{"v": null}"#), ["variable `$v`: `null` is not a value of `Int!`: `Int!` cannot be null"]);
    assert_eq!(refused("$v: Int! = 3", r#"{"v": null}"#), ["variable `$v`: `null` is not a value of `Int!`: `Int!` cannot be null"]);
    assert_eq!(wrong("[Int!]", "[1, null]"), "in item 2, `Int!` cannot be null");
    assert_eq!(wrong("[Int]!", "null"), "`[Int]!` cannot be null");
}

#[test]
fn a_value_is_made_by_the_type_of_its_variable() {
    for (ty, json, value) in [
        ("String", r#""7""#, r#""7""#),
        ("Boolean", "true", "true"),
        ("ID", r#""7""#, r#""7""#),
        ("ID", "7", r#""7""#),
        ("Float", "7", "7.0"),
        ("Color", r#""RED""#, "RED"),
        ("[Color!]", r#"["RED", "GREEN"]"#, "[RED, GREEN]"),
        // One value where a list is expected.
        ("[Int]", "1", "[1]"),
        ("[Int]", "null", "null"),
        ("[Int]", "[1, null]", "[1, null]"),
        ("[Int]", "[]", "[]"),
        ("[[Int]]", "1", "[[1]]"),
        ("[[Int]]", "[1, 2]", "[[1], [2]]"),
        ("[[Int]]", "[[1], null, 2]", "[[1], null, [2]]"),
        ("[Color!]!", r#""RED""#, "[RED]"),
        // An input object, in the order of its type and with its defaults.
        ("Filter", "{}", r#"{text: "all", limit: 10}"#),
        ("Filter", r#"{"colors": "RED", "limit": 2.0, "text": null}"#, r#"{text: null, limit: 2, colors: [RED]}"#),
        ("Filter", r#"{"inner": {"color": "GREEN"}}"#, r#"{text: "all", limit: 10, inner: {text: "all", limit: 10, color: GREEN}}"#),
        ("[Point!]", r#"{"y": 2, "x": 1}"#, "[{x: 1, y: 2}]"),
        ("Pick", r#"{"b": 1}"#, "{b: 1}"),
        // A custom scalar has no enum values and no order of its own.
        ("Any", r#"{"b": "RED", "a": 1}"#, r#"{b: "RED", a: 1}"#),
    ] {
        assert_eq!(one(ty, json).to_string(), value, "{json} for `{ty}`");
    }
    assert_eq!(one("Color", r#""RED""#).as_enum(), Some("RED"));
    assert_eq!(one("ID", "7").as_str(), Some("7"));
}

#[test]
fn a_value_that_is_not_one_of_the_type_is_refused() {
    for (ty, json, problem) in [
        ("Int", r#""1""#, "a string is not a value of `Int`"),
        ("Int", "true", "a boolean is not a value of `Int`"),
        ("Int", "[1]", "a list is not a value of `Int`"),
        ("Float", r#""1.5""#, "a string is not a value of `Float`"),
        ("String", "1", "an integer is not a value of `String`"),
        ("Boolean", "0", "an integer is not a value of `Boolean`"),
        ("Color", r#""BLUE""#, "`Color` has no value `BLUE`"),
        ("Color", r#""red""#, "`Color` has no value `red`"),
        ("[Int]", r#"[1, "a"]"#, "in item 2, a string is not a value of `Int`"),
        ("[[Int]]", r#"[[1], ["a"]]"#, "in item 2, in item 1, a string is not a value of `Int`"),
        ("Point", r#"{"x": 1}"#, "field `y` of `Point` is required"),
        ("Point", r#"{"x": 1, "y": null}"#, "in field `y`, `Int!` cannot be null"),
        ("Point", r#"{"x": 1, "y": 2, "z": 3}"#, "`Point` has no field `z`"),
        ("Filter", r#"{"limit": null}"#, "in field `limit`, `Int!` cannot be null"),
        ("Filter", r#"{"inner": {"colors": ["RED", "NOPE"]}}"#, "in field `inner`, in field `colors`, in item 2, `Color` has no value `NOPE`"),
        ("Pick", r#"{"a": "x", "b": 1}"#, "`Pick` takes exactly one field, which is not null"),
        ("Pick", "{}", "`Pick` takes exactly one field, which is not null"),
    ] {
        assert_eq!(wrong(ty, json), problem, "{json} for `{ty}`");
    }
    for (ty, json) in [("Color", "1"), ("Color", "null!"), ("Filter", "1"), ("Filter", "[]"), ("Pick", r#"{"a": null}"#)] {
        assert!(read(&format!("$v: {ty}"), &format!(r#"{{"v": {json}}}"#)).is_err(), "{json} for `{ty}`");
    }
}

#[test]
fn a_member_that_is_no_variable_is_passed_over() {
    assert_eq!(made("$v: Int", r#"{"w": 1, "v": 2, "$v": 3, "V": 4, "": 5, "w": {"a": [1.5]}}"#), "v: 2");
}

/// One error for each variable that something is wrong with, each at the variable's
/// definition.
#[test]
fn every_wrong_variable_is_said_at_its_definition() {
    let source = "query (\n  $a: Int!,\n  $fine: Int = 1, $b: Color\n  $c: [Int!]! $d: ID, $e: Int!\n) { take(any: [$a, $fine, $b, $c, $d, $e]) }";
    let set = bound(source);
    let definitions = set.operation(None).unwrap().variables();
    let json = r#"{"e": 1, "d": 1, "d": 2, "c": [1, null, "x"], "b": "BLUE", "e": 1, "unknown": 1}"#;
    let errors = VariableSet::read(schema(), definitions, json).unwrap_err();
    let expected = [
        ("$a", "variable `$a` of type `Int!` is given no value"),
        ("$b", "variable `$b`: `\"BLUE\"` is not a value of `Color`: `Color` has no value `BLUE`"),
        ("$c", "variable `$c`: `[1, null, \"x\"]` is not a value of `[Int!]!`: in item 2, `Int!` cannot be null"),
        ("$d", "variable `$d` is given twice"),
        ("$e", "variable `$e` is given twice"),
    ];
    assert_eq!(errors.len(), expected.len(), "{errors}");
    for (error, (variable, message)) in errors.iter().zip(expected) {
        let at = source.find(variable).unwrap();
        let line = source[..at].matches('\n').count() as u32 + 1;
        let column = (at - source[..at].rfind('\n').unwrap()) as u32;
        assert_eq!(error.message(), message);
        assert_eq!(error.span().unwrap().start as usize, at, "{error}");
        let location = error.location().unwrap();
        assert_eq!((location.line, location.column), (line, column), "{error}");
        assert_eq!(error.to_string(), format!("{message}, at line {line}, column {column}"));
    }
}

/// A message quotes the start of a long value and not all of it.
#[test]
fn a_long_value_is_cut_in_a_message() {
    let messages = refused("$v: Int", &format!(r#"{{"v": "{}"}}"#, "\u{e9}".repeat(100_000)));
    assert_eq!(messages, [format!("variable `$v`: `\"{}...` is not a value of `Int`: a string is not a value of `Int`", "\u{e9}".repeat(59))]);
}

// ---------------------------------------------------------------------------------------
// Values that are read already, and the set
// ---------------------------------------------------------------------------------------

#[test]
fn values_that_are_read_already_are_made_by_the_same_rules() {
    let set = bound(&document("$color: Color, $n: Int = 5, $any: Any, $list: [Int!]"));
    let definitions = set.operation(None).unwrap().variables();
    let given = |members: &[(&str, Value)]| members.iter().map(|(name, value)| ((*name).into(), value.clone())).collect::<Vec<(Box<str>, Value)>>();

    let made = VariableSet::coerce(schema(), definitions, &given(&[("list", int("1")), ("color", string("RED")), ("other", int("1"))])).unwrap();
    assert_eq!(made, VariableSet::read(schema(), definitions, r#"{"color": "RED", "list": [1]}"#).unwrap());
    assert_eq!(made.get("color"), Some(&Value::enumeration("RED")));
    assert_eq!(made.get("n"), Some(&int("5")));

    let errors = VariableSet::coerce(schema(), definitions, &given(&[("n", int("1")), ("n", int("1")), ("color", int("1"))])).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors}");

    // Nothing has bounded how deep such a value is.
    let nested = |depth: usize| (0..depth).fold(Value::Null, |inner, _| Value::List(vec![inner]));
    assert!(VariableSet::coerce(schema(), definitions, &given(&[("any", nested(VariableSet::MAX_DEPTH))])).is_ok());
    let errors = VariableSet::coerce(schema(), definitions, &given(&[("any", nested(VariableSet::MAX_DEPTH + 1))])).unwrap_err();
    assert!(errors[0].message().ends_with("the value nests deeper than 128 levels"), "{errors}");
}

#[test]
fn a_set_is_read_by_name_and_in_the_order_of_the_names() {
    let set = read("$b: Int, $a: Int = 2, $c: Int, $B: Int, $a1: Int", r#"{"c": 3, "a1": 5, "b": 1, "B": 4}"#).unwrap();
    let listed: Vec<(&str, i32)> = set.iter().map(|(name, value)| (name, value.as_i32().unwrap())).collect();
    assert_eq!(listed, [("B", 4), ("a", 2), ("a1", 5), ("b", 1), ("c", 3)]);
    assert_eq!(set.iter().len(), 5);
    for (name, value) in &listed {
        assert_eq!(set.get(name).and_then(Value::as_i32), Some(*value));
    }
    for name in ["", "$a", "A", "aa", "d"] {
        assert_eq!(set.get(name), None, "{name}");
    }
}

#[test]
fn sets_are_equal_if_the_same_variables_have_the_same_values() {
    let variables = "$a: Int = 1, $b: [Int]";
    let set = read(variables, r#"{"b": [2], "a": 1}"#).unwrap();
    assert_eq!(set, read(variables, r#"{"b": 2.0, "x": 0}"#).unwrap());
    assert_eq!(set, read("$b: [Int], $a: Int", r#"{"a": 1, "b": [2]}"#).unwrap());
    assert_eq!(set, set.clone());
    assert_ne!(set, read(variables, r#"{"b": [3]}"#).unwrap());
    assert_ne!(set, read(variables, "{}").unwrap());
    assert_ne!(read(variables, r#"{"b": null}"#).unwrap(), read(variables, "{}").unwrap(), "null is not the same as no value");
}
