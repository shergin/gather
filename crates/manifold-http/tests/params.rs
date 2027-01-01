//! What is read of a request: the members of a `POST`'s body, and the pairs of a `GET`'s
//! query. All of it is observed through responses.

mod http_kit;

use http_kit::{Kit, asking, block_on, encoded, get, post, quoted};
use manifold_engine::Request;

/// Two operations, of which a request has to name one. `B` takes a variable.
const TWO: &str = "query A { hello } query B($v: Any) { echo(value: $v) }";

/// A body with the members that `rest` says beside the document [`TWO`].
fn two(rest: &str) -> String {
    format!(r#"{{"query": {}, {rest}}}"#, quoted(TWO))
}

/// A body that has `variables` for a document that echoes the variable `$v`.
fn echoing(variables: &str) -> String {
    format!(r#"{{"query": "query ($v: Any) {{ echo(value: $v) }}", "variables": {variables}}}"#)
}

/// `depth` lists, one in another.
fn lists(depth: usize) -> String {
    format!("{}{}", "[".repeat(depth), "]".repeat(depth))
}

/// The values of every kind that JSON has but objects and `null`.
const NOT_OBJECTS: [&str; 5] = ["7", "[7]", r#""text""#, "true", "false"];

// ---------------------------------------------------------------------------------------
// The members of a body
// ---------------------------------------------------------------------------------------

#[test]
fn query_is_the_document_and_has_to_be_there() {
    let kit = Kit::new();
    assert_eq!(kit.data(post(r#"{"query": "{ hello }"}"#)), r#"{"hello":"hello, world"}"#);

    let missing = "the request has no `query`, which is the document it asks for";
    for body in ["{}", r#"{"variables": {}, "operationName": "A"}"#, r#"{"qeury": "{ hello }"}"#, r#"{"Query": "{ hello }"}"#] {
        assert_eq!(kit.refusal(post(body)), (422, missing.to_owned()), "{body}");
    }
    // Null is a way to leave it out, as it is for any parameter, and so is an empty text.
    for body in [
        r#"{"query": ""}"#,
        r#"{"query": "", "operationName": "A", "variables": {}}"#,
        r#"{"query": null}"#,
        r#"{"query": null, "operationName": null, "variables": null, "extensions": null, "documentId": null}"#,
    ] {
        assert_eq!(kit.refusal(post(body)), (422, missing.to_owned()), "{body}");
    }
    for value in ["{}", "7", "[]", r#"["{ hello }"]"#, "true", "false"] {
        let body = format!(r#"{{"query": {value}}}"#);
        assert_eq!(kit.refusal(post(&body)), (422, "`query` is not a string".to_owned()), "{body}");
    }
    // One that has blanks or a comment is there, and is a document that cannot be read.
    for document in [" ", "\n", "\u{feff}", ",", "#", "# { hello }"] {
        assert_eq!(kit.refused(post(&asking(document))).0, 400, "{document:?}");
    }
}

#[test]
fn operation_name_says_which_operation_runs() {
    let kit = Kit::new();
    assert_eq!(kit.data(post(&two(r#""operationName": "A""#))), r#"{"hello":"hello, world"}"#);
    assert_eq!(kit.data(post(&two(r#""operationName": "B""#))), r#"{"echo":"nothing"}"#);

    let several = (422, "the document has several operations: the request has to name one".to_owned());
    assert_eq!(kit.refusal(post(&asking(TWO))), several);
    assert_eq!(kit.refusal(post(&two(r#""operationName": null"#))), several);
    assert_eq!(kit.refusal(post(&two(r#""operationName": "C""#))), (422, "the document has no operation named `C`".to_owned()));
    // Only the query of a URL has no other way to say nothing than an empty text.
    assert_eq!(kit.refusal(post(&two(r#""operationName": """#))), (422, "the document has no operation named ``".to_owned()));

    for value in ["7", "[]", r#"["A"]"#, "{}", "true", "false"] {
        let body = two(&format!(r#""operationName": {value}"#));
        assert_eq!(kit.refusal(post(&body)), (422, "`operationName` is not a string".to_owned()), "{body}");
    }
}

#[test]
fn variables_are_an_object_or_left_out() {
    let kit = Kit::new();
    assert_eq!(kit.data(post(&echoing(r#"{"v": 7}"#))), r#"{"echo":"7"}"#);
    assert_eq!(kit.data(post(&echoing(r#"{"v": null}"#))), r#"{"echo":"null"}"#);
    for none in ["{}", "null"] {
        assert_eq!(kit.data(post(&echoing(none))), r#"{"echo":"nothing"}"#, "{none}");
    }
    assert_eq!(kit.data(post(&asking("query ($v: Any) { echo(value: $v) }"))), r#"{"echo":"nothing"}"#);
    for value in NOT_OBJECTS {
        let body = echoing(value);
        assert_eq!(kit.refusal(post(&body)), (422, "`variables` is not an object".to_owned()), "{body}");
    }
}

#[test]
fn extensions_are_an_object_or_left_out_and_change_nothing() {
    let kit = Kit::new();
    for value in ["null", "{}", r#"{"query": 7, "variables": [{"operationName": null}]}"#] {
        assert_eq!(kit.data(post(&two(&format!(r#""operationName": "A", "extensions": {value}"#)))), r#"{"hello":"hello, world"}"#, "{value}");
    }
    for value in NOT_OBJECTS {
        let body = two(&format!(r#""operationName": "A", "extensions": {value}"#));
        assert_eq!(kit.refusal(post(&body)), (422, "`extensions` is not an object".to_owned()), "{body}");
    }
}

#[test]
fn a_member_given_twice_is_refused() {
    let kit = Kit::new();
    for (name, values) in [
        ("query", [r#""{ hello }""#, r#""{ count }""#]),
        ("operationName", [r#""A""#, r#""B""#]),
        ("operationName", ["null", r#""A""#]),
        ("operationName", [r#""A""#, "null"]),
        ("variables", [r#"{"v": 1}"#, r#"{"v": 1}"#]),
        ("variables", ["null", "null"]),
        ("extensions", ["{}", "{}"]),
        ("extensions", ["null", "{}"]),
        ("documentId", [r#""a""#, r#""a""#]),
        ("documentId", ["null", r#""a""#]),
        ("query", ["null", r#""{ hello }""#]),
        ("query", [r#""""#, r#""{ hello }""#]),
        ("query", [r#""{ hello }""#, r#""""#]),
        ("query", [r#""""#, r#""""#]),
    ] {
        let [first, second] = values;
        let document = if name == "query" { "" } else { r#""query": "{ hello }", "# };
        let body = format!(r#"{{{document}"{name}": {first}, "other": 0, "{name}": {second}}}"#);
        assert_eq!(kit.refusal(post(&body)), (422, format!("`{name}` is given twice")), "{body}");
    }
    // A name is what it says, however it is written.
    let body = r#"{"query": "{ hello }", "qu\u0065ry": "{ count }"}"#;
    assert_eq!(kit.refusal(post(body)), (422, "`query` is given twice".to_owned()));
}

#[test]
fn members_of_other_names_are_passed_over() {
    let kit = Kit::new();
    let values = [
        "null",
        "true",
        "false",
        "0",
        "-1.5E+10",
        r#""""#,
        r#""}, \"query\": \"{\" \u00e9 \\""#,
        "[]",
        "{}",
        r#"[1, [2, {"query": 7}], "]", null]"#,
        r#"{"query": "{", "a": {"a": [{}]}, "a": 1}"#,
    ];
    for value in values {
        for name in ["other", "", "QUERY", "query ", "documentid", "document", "\\u00e9", "\\ud83d\\ude00"] {
            let body = format!(r#"{{"{name}": {value}, "query": "{{ hello }}", "{name}": {value}}}"#);
            assert_eq!(kit.data(post(&body)), r#"{"hello":"hello, world"}"#, "{body}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// Strings, and the text of variables
// ---------------------------------------------------------------------------------------

#[test]
fn escapes_in_the_document_are_what_they_stand_for() {
    let kit = Kit::new();
    // Each is written between the quotes of a string in the document, or around it.
    for (written, value) in [
        (r"plain", "plain"),
        (r"a\/b", "a/b"),
        (r#"a\\\"b"#, r#"a\"b"#),
        (r"a\\\\b", r"a\\b"),
        (r"a\u0041\u00e9\u00E9\u4e2d", "aAéé中"),
        (r"\ud83d\ude00\uD834\uDD1E", "😀𝄞"),
        ("\u{e9}\u{4e2d}\u{1f600}", "é中😀"),
        (r"\\u0041", "A"),
    ] {
        let body = format!(r#"{{"query": "{{ hello(name: \"{written}\") }}"}}"#);
        // What was meant is what GraphQL makes of the string, so the two are compared by
        // their documents.
        let document = format!("{{ hello(name: \"{}\") }}", value);
        assert_eq!(kit.data(post(&body)), kit.data(post(&asking(&document))), "{body}");
    }
    assert_eq!(kit.data(post(r#"{"query": "{ hello(name: \"\ud83d\ude00\") }"}"#)), r#"{"hello":"hello, 😀"}"#);
    // The escapes for whitespace and control characters.
    assert_eq!(kit.data(post(r##"{"query": "#\b\f\u0001 { count }\r\n\t{\n\thello\r}\u0020"}"##)), r#"{"hello":"hello, world"}"#);
    // A string that starts with an escape, and one that is nothing else.
    assert_eq!(kit.data(post(r#"{"query": "\u007b hello \u007d"}"#)), r#"{"hello":"hello, world"}"#);
}

#[test]
fn escapes_in_the_operation_name_are_what_they_stand_for() {
    let kit = Kit::new();
    assert_eq!(kit.data(post(&two(r#""operationName": "\u0041""#))), r#"{"hello":"hello, world"}"#);
    assert_eq!(kit.data(post(&two(r#""\u006fperationName": "\u0042""#))), r#"{"echo":"nothing"}"#);
    for (written, name) in [(r"\ud83d\ude00", "😀"), (r"\uD834\udd1eA", "𝄞A"), (r#"\"\\\/\b\f\n\r\t"#, "\"\\/\x08\x0c\n\r\t"), (r"\u0000A", "\0A"), (r"A\u0000", "A\0"), ("😀", "😀")]
    {
        let body = two(&format!(r#""operationName": "{written}""#));
        assert_eq!(kit.refusal(post(&body)), (422, format!("the document has no operation named `{name}`")), "{body}");
    }
}

#[test]
fn strings_that_are_not_json_are_refused() {
    let kit = Kit::new();
    for name in ["query", "operationName", "documentId", "variables", "extensions", "other"] {
        for string in [r#""\x""#, r#""\u12g4""#, r#""\u12""#, r#""\'""#, "\"a\tb\"", "\"a\nb\"", "\"\0\"", r#""open"#, r#""open\"#, r#""open\""#, "'a'"] {
            let value = if matches!(name, "variables" | "extensions") { format!(r#"{{"v": {string}}}"#) } else { string.to_owned() };
            let body = format!(r#"{{"{name}": {value}}}"#);
            let (status, message) = kit.refusal(post(&body));
            assert_eq!(status, 400, "{body}");
            let says = if string.starts_with('"') { ["a string ", "a `\\u` escape "] } else { ["a value "; 2] };
            assert!(says.iter().any(|says| message.starts_with(&format!("the body of the request is not JSON: {says}"))), "{body}\n{message}");
        }
    }
    // Half of a surrogate pair is no character, so there is no text to read.
    for half in [r"\ud83d", r"\ude00", r"\ud83d\u0041", r"\ud83d\ud83d", r"\ud83dA"] {
        for body in [format!(r#"{{"query": "{half}"}}"#), two(&format!(r#""operationName": "{half}""#))] {
            assert_eq!(kit.refused(post(&body)).0, 400, "{body}");
        }
    }
}

/// The variables that are run with are those of the body, to the byte: what is answered is
/// what the service answers when it is given their text itself.
#[test]
fn variables_are_handed_on_as_they_are() {
    let kit = Kit::new();
    let document = "query ($v: Any, $w: Any = \"none\") { v: echo(value: $v) w: echo(value: $w) }";
    for variables in [
        r#"{"v": {"a": {"b": [1, [2, {"c": null}], []]}, "d": {}}, "w": [[[]]]}"#,
        r#"{"v":[0,-0,1,-1,12345678901234567890123,1.5,-0.25,1e3,1E+3,1e-7,0.0,0e0,1.25E2]}"#,
        r#"{"v": ["}", "{", "]", "\"", "\\", "\\\"", "}\"}", ",", ":"], "w": "\\"}"#,
        r#"{"v": "\b\f\n\r\t\/\u0041\ud83d\ude00é中😀", "w": "\u0000"}"#,
        r#"{"v": {"a b": true, "": false, "\"}": null, "query": "x"}}"#,
        "{ \"v\"\t:\r\n[ 1 , 2 ]\n,\"w\" : { } }",
        r#"{"w":1}"#,
        "{}",
    ] {
        let itself = block_on(kit.endpoint.service().execute(document, None, Some(variables), Request::default()));
        let expected = String::from_utf8(itself.to_json()).unwrap();
        let query = quoted(document);
        for body in [
            format!(r#"{{"query":{query},"variables":{variables}}}"#),
            format!(r#"{{"variables":{variables},"query":{query}}}"#),
            format!("{{\"other\": 1, \"variables\" \n:\t {variables} \n, \"query\": {query}}}"),
        ] {
            assert_eq!(kit.ask(post(&body)).body, expected, "{body}");
        }
        assert_eq!(kit.ask(get(&format!("variables={}&query={}", encoded(variables), encoded(document)))).body, expected, "{variables}");
    }
    // And that is what they say.
    assert_eq!(kit.data(post(&echoing(r#"{"v": {"a": [1, "}\"", {"b": null}]}}"#))), r#"{"echo":"{a: [1, \"}\\\"\", {b: null}]}"}"#);
}

// ---------------------------------------------------------------------------------------
// The text of a body
// ---------------------------------------------------------------------------------------

#[test]
fn whitespace_may_stand_between_any_two_tokens() {
    let kit = Kit::new();
    let tokens = [
        "{",
        r#""query""#,
        ":",
        r#""query B($v: Any) { echo(value: $v) }""#,
        ",",
        r#""operationName""#,
        ":",
        r#""B""#,
        ",",
        r#""variables""#,
        ":",
        "{",
        r#""v""#,
        ":",
        "[",
        "1",
        ",",
        "2",
        "]",
        "}",
        ",",
        r#""extensions""#,
        ":",
        "null",
        ",",
        r#""other""#,
        ":",
        "[",
        "true",
        ",",
        "{",
        r#""a""#,
        ":",
        "-1e5",
        "}",
        "]",
        "}",
    ];
    for space in ["", " ", "\t", "\n", "\r", "\r\n \t"] {
        let body = format!("{space}{}{space}", tokens.join(space));
        assert_eq!(kit.data(post(&body)), r#"{"echo":"[1, 2]"}"#, "{body}");
    }
    // Nothing else is whitespace.
    for space in ["\u{a0}", "\u{feff}", "\u{b}", "\u{c}", "\0", "/**/"] {
        assert_eq!(kit.refused(post(&tokens.join(space))).0, 400, "{space:?}");
        assert_eq!(kit.refused(post(&format!("{space}{}", tokens.join("")))).0, 400, "{space:?}");
    }
}

#[test]
fn a_body_that_is_not_utf_8_is_refused() {
    let kit = Kit::new();
    let not_utf8 = (400, "the body of the request is not UTF-8".to_owned());
    let (before, after) = (br#"{"query": "{ hello }", "other": ""#, br#""}"#);
    for bytes in [&b"\xff"[..], b"\xc3", b"\xe9", b"\xed\xa0\xbd", b"\xc0\x80", b"\xf0\x9f\x98"] {
        let body = [&before[..], bytes, after].concat();
        assert_eq!(kit.refusal(post(&body)), not_utf8, "{bytes:?}");
        assert_eq!(kit.refusal(post(bytes)), not_utf8, "{bytes:?}");
    }
    // JSON in another encoding.
    let utf16: Vec<u8> = r#"{"query": "{ hello }"}"#.encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert_eq!(kit.refused(post(&utf16)).0, 400);
    let utf16: Vec<u8> = "\u{feff}{}".encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert_eq!(kit.refusal(post(&utf16)), not_utf8);
}

/// The message says what is wrong, and where the reading stopped: at that, or just past it.
#[test]
fn a_body_that_is_not_json_is_refused_with_the_reason_and_the_place() {
    let kit = Kit::new();
    let value = "a value is expected";
    let name = "the name of a member is expected, which is a string";
    let colon = "a colon is expected after the name of a member";
    let comma = "a comma is expected, or the end of the array or object";
    let digit = "a number lacks a digit";
    let hexadecimal = "a `\\u` escape lacks a hexadecimal digit of its four";
    let half = "a `\\u` escape is half of a surrogate pair, and the other half is not there";
    for (body, reason, line, column) in [
        ("", value, 1, 1),
        ("  ", value, 1, 3),
        ("\n\n", value, 3, 1),
        ("NONSENSE", value, 1, 1),
        ("query={hello}", value, 1, 2),
        (r#"{"query":"#, value, 1, 10),
        (r#"{"other": +1}"#, value, 1, 11),
        (r#"{"other": NaN}"#, value, 1, 11),
        (r#"{"other": [1,]}"#, value, 1, 14),
        ("{\n  \"query\": \"{ hello }\",\n  \"other\": é\n}", value, 3, 12),
        // A column is a character, not a byte.
        ("{\r\n\"é中😀\": ?}", value, 2, 8),
        ("{", "the text ends inside an array or an object", 1, 2),
        (r#"{"other": ["#, "the text ends inside an array or an object", 1, 12),
        (r#"{"query": "{ hello }""#, comma, 1, 22),
        (r#"{"query": "{ hello }" "variables": {}}"#, comma, 1, 23),
        (r#"{"other": 01}"#, comma, 1, 12),
        (r#"{"other": [1 2]}"#, comma, 1, 14),
        (r#"{"query": "{ hello }",}"#, name, 1, 23),
        (r#"{,"query": "{ hello }"}"#, name, 1, 2),
        ("{query: 1}", name, 1, 2),
        (r#"{"other": {1: 2}}"#, name, 1, 12),
        (r#"{"query""#, colon, 1, 9),
        (r#"{"query" "{ hello }"}"#, colon, 1, 10),
        (r#"{"other": {"a"}}"#, colon, 1, 15),
        (r#"{"other": 1.}"#, digit, 1, 13),
        (r#"{"other": -}"#, digit, 1, 12),
        (r#"{"other": 1e+}"#, digit, 1, 14),
        (r#"{"query": "{ hello }"} {}"#, "something follows the value", 1, 24),
        ("7 7", "something follows the value", 1, 3),
        (r#"{"query": "{ hello }"#, "a string does not end", 1, 21),
        (r#"{"query": "\"#, "a string does not end", 1, 13),
        (r#"{"other": "\"#, "a string does not end", 1, 13),
        ("{\"query\": \"a\tb\"}", "a string has a control character in it, which has to be written as an escape", 1, 14),
        (r#"{"query": "\x"}"#, "a string has an escape that JSON does not have", 1, 14),
        (r#"{"query": "\u12g4"}"#, hexadecimal, 1, 17),
        (r#"{"query": "\ud83d"}"#, half, 1, 18),
        (r#"{"query": "\ude00"}"#, half, 1, 18),
        (r#"{"query": "\ud83d\u0041"}"#, half, 1, 24),
    ] {
        let expected = format!("the body of the request is not JSON: {reason}, at line {line}, column {column}");
        assert_eq!(kit.refusal(post(body)), (400, expected), "{body:?}");
    }
    for value in ["tru", "nul", "nullx", "True", "-", "1.", ".5", "1e", "1e+", "0x1", "[1,]", "[,1]", "[", "]", r#"{"a"}"#, r#"{"a":}"#, "{1: 2}", "{'a': 1}", "undefined"] {
        for name in ["query", "operationName", "documentId", "variables", "extensions", "other"] {
            let body = format!(r#"{{"query": "{{ hello }}", "{name}": {value}}}"#);
            assert_eq!(kit.refused(post(&body)).0, 400, "{body}");
        }
        assert_eq!(kit.refused(post(value)).0, 400, "{value}");
    }
}

#[test]
fn something_after_the_object_is_not_json() {
    let kit = Kit::new();
    let body = r#"{"query": "mutation { add(by: 1) }"}"#;
    for after in ["{}", "x", ",", "}", "null", "\0", " \n;", body] {
        let body = format!("{body}{after}");
        assert_eq!(kit.refused(post(&body)).0, 400, "{body}");
    }
    assert_eq!(kit.count(), 0);
}

#[test]
fn json_that_is_not_an_object_is_no_request() {
    let kit = Kit::new();
    let list = format!("[{}]", asking("{ hello }"));
    for body in ["null", "true", "7", r#""{ hello }""#, "[]", r#"["query"]"#, &list, " [ ] "] {
        assert_eq!(kit.refusal(post(body)), (422, "the body is not a JSON object".to_owned()), "{body}");
    }
}

/// That a body is not JSON is said before anything about what it has, wherever in the body
/// each is found; and of several things wrong with what it has, the first is said.
#[test]
fn what_is_not_json_comes_before_what_is_not_a_request() {
    let kit = Kit::new();
    for body in [r#"{"query": 7, "other": }"#, r#"{"variables": [], "variables": "#, "[1, 2", r#"{"query": "", "query": "", "#] {
        assert_eq!(kit.refused(post(body)).0, 400, "{body}");
    }
    let body = r#"{"variables": [7], "query": 7, "operationName": 7}"#;
    assert_eq!(kit.refusal(post(body)), (422, "`variables` is not an object".to_owned()));
}

/// One value may nest 256 levels deep. Of variables the service reads 128.
#[test]
fn nesting_is_bounded() {
    let kit = Kit::new();
    let hello = r#"{"hello":"hello, world"}"#;
    let objects = |depth: usize| format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));
    let beside = |name: &str, value: &str| format!(r#"{{"query": "{{ hello }}", "{name}": {value}}}"#);
    for name in ["extensions", "other"] {
        assert_eq!(kit.data(post(&beside(name, &objects(256)))), hello, "{name}");
        assert_eq!(kit.refused(post(&beside(name, &objects(257)))).0, 400, "{name}");
    }
    assert_eq!(kit.data(post(&beside("other", &lists(256)))), hello);
    assert_eq!(kit.refused(post(&beside("other", &lists(257)))).0, 400);
    assert_eq!(kit.refused(post(&lists(256))).0, 422);
    assert_eq!(kit.refused(post(&lists(257))).0, 400);
    // Such a body may well be JSON, and what is said is what is wrong with it.
    let too_deep = |column: usize| (400, format!("the body of the request nests deeper than 256 levels, at line 1, column {column}"));
    assert_eq!(kit.refusal(post(&lists(257))), too_deep(257));
    assert_eq!(kit.refusal(post(&format!(r#"{{"other": {}}}"#, objects(257)))), too_deep(11 + 5 * 256));
    // Neither is a list too long for being long.
    assert_eq!(kit.data(post(&beside("other", &format!("[{}[]]", "[],".repeat(5_000))))), hello);
    // This would be the end of a reader that has no bound.
    assert_eq!(kit.refused(post(&"[".repeat(1_000_000))).0, 400);
    assert_eq!(kit.refused(post(&beside("variables", &r#"{"v":"#.repeat(200_000)))).0, 400);

    let variables = |depth: usize| echoing(&format!(r#"{{"v": {}}}"#, lists(depth)));
    assert_eq!(kit.data(post(&variables(100))), format!(r#"{{"echo":"{}"}}"#, lists(100)));
    assert_eq!(kit.refused(post(&variables(200))).0, 422);
    assert_eq!(kit.refused(post(&variables(256))).0, 400);
}

/// A body belongs to a `POST` and a query to a `GET`, and neither is looked at for the other.
#[test]
fn each_method_reads_its_own() {
    let kit = Kit::new();
    let both = manifold_http::HttpRequest { query: "query=%7B+count+%7D&operationName=A", ..post(r#"{"query": "{ hello }"}"#) };
    assert_eq!(kit.data(both), r#"{"hello":"hello, world"}"#);
    let both = manifold_http::HttpRequest { query: "query=%7B+count+%7D", method: "GET", ..post("NONSENSE") };
    assert_eq!(kit.data(both), r#"{"count":0}"#);
}

// ---------------------------------------------------------------------------------------
// The query of a URL
// ---------------------------------------------------------------------------------------

#[test]
fn a_query_is_decoded_as_a_form_is() {
    let kit = Kit::new();
    let hello = |name: &str| format!(r#"{{"hello":"hello, {name}"}}"#);
    for (value, name) in [
        ("%41", "A"),
        ("a+b", "a b"),
        ("a%20b", "a b"),
        ("a%2Bb", "a+b"),
        ("a%2bb", "a+b"),
        ("%2541", "%41"),
        ("a%26b%3Dc", "a&b=c"),
        // Only the first `=` parts the name from the value.
        ("a=b==", "a=b=="),
        ("%C3%A9%c3%a9", "éé"),
        ("%F0%9F%98%80", "😀"),
        // A server may hand over what was not encoded as it was.
        ("é😀", "é😀"),
        // What is not an escape stands as it is.
        ("%", "%"),
        ("%4", "%4"),
        ("%zz", "%zz"),
        ("%4z", "%4z"),
        ("%z4", "%z4"),
        ("%%41", "%A"),
        ("%4%41", "%4A"),
        ("%+1", "% 1"),
        ("%é", "%é"),
        // Bytes that are not UTF-8 are replaced, each run as the Encoding Standard has it.
        ("%FF", "\u{fffd}"),
        ("a%FF%FEb", "a\u{fffd}\u{fffd}b"),
        ("%C3", "\u{fffd}"),
        ("%F0%9F%98", "\u{fffd}"),
        ("%C3+", "\u{fffd} "),
        ("%ED%A0%80", "\u{fffd}\u{fffd}\u{fffd}"),
        ("%FF+é", "\u{fffd} é"),
    ] {
        let query = format!("query={{hello(name:\"{value}\")}}");
        assert_eq!(kit.data(get(&query)), hello(name), "{query}");
    }
    // An escape that the query ends in, whole or not.
    assert_eq!(kit.data(get("query=%7Bhello%7D")), hello("world"));
    for end in ["%", "%7", "%2"] {
        let query = format!("query=query+A%7Bhello%7D&operationName=A{end}");
        assert_eq!(kit.refusal(get(&query)), (422, format!("the document has no operation named `A{end}`")), "{query}");
    }
}

#[test]
fn a_name_in_a_query_is_decoded_too() {
    let kit = Kit::new();
    assert_eq!(kit.data(get("%71uery=%7Bhello%7D")), r#"{"hello":"hello, world"}"#);
    assert_eq!(kit.data(get("query=%7Bhello%7D&%6Fther=1&+query=2&query+=3")), r#"{"hello":"hello, world"}"#);
    assert_eq!(kit.refusal(get("query=%7Bhello%7D&quer%79=%7Bcount%7D")), (422, "`query` is given twice".to_owned()));
}

#[test]
fn an_empty_value_is_the_same_as_none() {
    let kit = Kit::new();
    let two = encoded(TWO);
    for empty in ["", "&operationName=", "&operationName", "&variables=&extensions=", "&operationName=&variables&extensions", "&documentId=", "&documentId"] {
        assert_eq!(kit.data(get(&format!("query=%7Bhello%7D{empty}"))), r#"{"hello":"hello, world"}"#, "{empty}");
        assert_eq!(kit.refused(get(&format!("query={two}{empty}"))).0, 422, "{empty}");
    }
    assert_eq!(kit.data(get(&format!("query={two}&operationName=B&variables="))), r#"{"echo":"nothing"}"#);

    // The document may not be left out, and an empty one is none either.
    let missing = (422, "the request has no `query`, which is the document it asks for".to_owned());
    for query in
        ["", "&", "&&", "=", "operationName=A&variables=%7B%7D", "=%7Bhello%7D", "Query=%7Bhello%7D", "?query=%7Bhello%7D", "query", "query=", "query&variables", "query=&operationName=A"]
    {
        assert_eq!(kit.refusal(get(query)), missing, "{query}");
    }
    // One that has a space is there, and cannot be read.
    for query in ["query=+", "query=%20", "query=%0A&variables="] {
        assert_eq!(kit.refused(get(query)).0, 400, "{query}");
    }
    // It is given all the same, as any parameter is, and may not be given twice.
    for query in ["query=&query=%7Bhello%7D", "query=%7Bhello%7D&query", "query&query="] {
        assert_eq!(kit.refusal(get(query)), (422, "`query` is given twice".to_owned()), "{query}");
    }
}

#[test]
fn a_parameter_given_twice_is_refused() {
    let kit = Kit::new();
    for (name, values) in [
        ("query", ["%7Bhello%7D", "%7Bcount%7D"]),
        ("query", ["", "%7Bcount%7D"]),
        ("operationName", ["A", "B"]),
        ("operationName", ["", "A"]),
        ("variables", ["%7B%7D", "%7B%7D"]),
        ("extensions", ["%7B%7D", ""]),
        ("documentId", ["a", "a"]),
        ("documentId", ["", "a"]),
    ] {
        let [first, second] = values;
        let document = if name == "query" { "" } else { "query=%7Bhello%7D&" };
        let query = format!("{document}{name}={first}&other=1&{name}={second}");
        assert_eq!(kit.refusal(get(&query)), (422, format!("`{name}` is given twice")), "{query}");
    }
}

#[test]
fn other_pairs_are_passed_over() {
    let kit = Kit::new();
    for query in ["other=1&query=%7Bhello%7D&other=2&other", "&&query=%7Bhello%7D&", "=&=1&query=%7Bhello%7D", "%=%&%ff=%ff&query=%7Bhello%7D", "QUERY=x&query=%7Bhello%7D&operationname=x"] {
        assert_eq!(kit.data(get(query)), r#"{"hello":"hello, world"}"#, "{query}");
    }
}

#[test]
fn null_is_a_name_in_a_query() {
    let kit = Kit::new();
    let document = encoded("query null { hello } query A { count }");
    assert_eq!(kit.data(get(&format!("query={document}&operationName=null"))), r#"{"hello":"hello, world"}"#);
    assert_eq!(kit.refusal(get("query=%7Bhello%7D&operationName=null")), (422, "the document has no operation named `null`".to_owned()));
    // In a body, null is no name.
    let body = r#"{"query": "query null { hello } query A { count }", "operationName": null}"#;
    assert_eq!(kit.refused(post(body)).0, 422);
}

#[test]
fn variables_in_a_query_are_json() {
    let kit = Kit::new();
    let ask = |variables: &str| get_echo(&kit, variables);
    assert_eq!(ask(r#"{"v": "a+b & c=d %41 é"}"#), (200, r#"{"data":{"echo":"\"a+b & c=d %41 é\""}}"#.to_owned()));
    assert_eq!(ask("null"), (200, r#"{"data":{"echo":"nothing"}}"#.to_owned()));
    for wrong in ["NONSENSE", "{", r#"{"v": 1"#, r#"{"v": 1} x"#, "[7]", "7", r#""{}""#, " "] {
        assert_eq!(ask(wrong).0, 422, "{wrong}");
    }
}

fn get_echo(kit: &Kit, variables: &str) -> (u16, String) {
    let query = format!("query={}&variables={}", encoded("query ($v: Any) { echo(value: $v) }"), encoded(variables));
    let answer = kit.ask(get(&query));
    (answer.status, answer.body)
}

/// Extensions in a query are to be the JSON of an object, as in a body, if they are there
/// and not empty.
#[test]
fn extensions_in_a_query_are_json() {
    let kit = Kit::new();
    for value in ["{}", "null", r#"{"a": [1, {"b": null}]}"#] {
        assert_eq!(kit.data(get(&format!("query=%7Bhello%7D&extensions={}", encoded(value)))), r#"{"hello":"hello, world"}"#, "{value}");
    }
    for wrong in ["NONSENSE", "{", "{} x", "[]", "[7]", "7", r#""{}""#, "true", "nul", " ", &lists(300)] {
        let query = format!("query=%7Bhello%7D&extensions={}", encoded(wrong));
        assert_eq!(kit.refusal(get(&query)), (422, "`extensions` is not the JSON of an object".to_owned()), "{wrong}");
    }
}

/// The example of the specification: the same request as a `GET` and as a `POST`.
#[test]
fn the_example_of_the_specification() {
    let kit = Kit::new();
    let url = "http://example.com/graphql?query=query(%24id%3A%20ID!)%7Buser(id%3A%24id)%7Bname%7D%7D&variables=%7B%22id%22%3A%22QVBJcy5ndXJ1%22%7D";
    let (_, query) = url.split_once('?').unwrap();
    assert_eq!(kit.data(get(query)), r#"{"user":{"name":"guru"}}"#);
    let body = r#"{
  "query": "query ($id: ID!) {\n  user(id: $id) {\n    name\n  }\n}",
  "variables": {
    "id": "QVBJcy5ndXJ1"
  }
}"#;
    let request = manifold_http::HttpRequest { accept: Some("application/graphql-response+json"), ..post(body) };
    assert_eq!(kit.data(request), r#"{"user":{"name":"guru"}}"#);
}
