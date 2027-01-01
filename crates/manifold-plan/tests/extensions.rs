//! The `extensions` of an error: what a host gives for it, written as JSON after what the
//! error says of itself.

mod common;
#[allow(unused_imports)]
mod reference;
mod service_kit;

use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;

use manifold_engine::json::{MAX_DEPTH, is_json};
use manifold_engine::{Budget as Points, Error, ErrorKind, Failure, FieldCx, Flow, PureKernel, Request, Row, RowType, Yield};
use manifold_plan::*;
use manifold_schema::Schema;
use service_kit::{block_on, depth, written, written_with};

// ---- A service whose errors keep something ----------------------------------------------

/// What an application fails with.
#[derive(Debug, PartialEq)]
struct Denied {
    code: i32,
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "denied with {}", self.code)
    }
}

struct Root;

/// The fields of the schema, by what they do.
enum Does {
    /// Fails, and keeps a [`Denied`] with the code that the field is given.
    Deny,
    /// The same for each of two items, which share one failure.
    DenyBoth,
    /// Fails with a message alone.
    Fail,
    /// Gives a null.
    Nothing,
}

impl PureKernel for Does {
    fn row_type(&self) -> RowType {
        RowType::of::<Root>()
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        let denied = || Failure::of(Denied { code: cx.args::<ArgumentSet>().get("code").and_then(Value::as_i32).unwrap_or(0) });
        match self {
            Does::Deny => out.fail(denied()),
            Does::DenyBoth => out.list(|items| {
                let failure = denied();
                items.item().fail(failure.clone())?;
                items.item().fail(failure)
            }),
            Does::Fail => out.fail("no"),
            Does::Nothing => out.null(),
        }
    }
}

fn service() -> Service {
    let schema: Arc<Schema> = Arc::new("type Query { deny(code: Int): Int both(code: Int): [Int] fail: Int nothing: Int must: Int! }".parse().unwrap());
    let mut map = KernelMap::builder(schema.clone());
    let query = schema.query_type();
    map.rows::<Root>(query.id());
    for (name, does) in [("deny", Does::Deny), ("both", Does::DenyBoth), ("fail", Does::Fail), ("nothing", Does::Nothing), ("must", Does::Nothing)] {
        map.pure(query.field(name).unwrap().id(), does);
    }
    Service::builder(map.build().unwrap()).query(Root).build().unwrap()
}

#[track_caller]
fn reply_within(document: &str, budget: Points) -> Reply {
    block_on(service().execute(document, None, None, Request::default().budget(budget)))
}

fn reply(document: &str) -> Reply {
    reply_within(document, Points::UNLIMITED)
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(fields.map(|(name, value)| (name.into(), value)).into())
}

/// What a host makes of an error that keeps a [`Denied`].
fn code(error: &Error) -> Option<Value> {
    Some(object([("code", error.source::<Denied>()?.code.into())]))
}

/// How `value` is written as the extensions of an error, if it is.
#[track_caller]
fn extensions(value: &Value) -> Option<String> {
    let text = written_with(&reply("{ fail }"), &|_| Some(value.clone()));
    let (start, end) = (r#"{"errors":[{"message":"no","locations":[{"line":1,"column":3}],"path":["fail"]"#, r#"}],"data":{"fail":null}}"#);
    let between = text.strip_prefix(start).and_then(|text| text.strip_suffix(end)).unwrap_or_else(|| panic!("something else has changed: {text}"));
    if between.is_empty() {
        return None;
    }
    let extensions = between.strip_prefix(r#","extensions":"#).unwrap_or_else(|| panic!("something else is written: {text}"));
    assert!(is_json(extensions), "this is not JSON: {extensions}");
    Some(extensions.to_owned())
}

/// `value` is written as `expected` where it is a field of the extensions.
#[track_caller]
fn check(value: Value, expected: &str) {
    assert_eq!(extensions(&object([("x", value)])), Some(format!(r#"{{"x":{expected}}}"#)));
}

// ---- Which values are written -----------------------------------------------------------

#[test]
fn every_kind_of_value() {
    check(Value::Null, "null");
    check(true.into(), "true");
    check(false.into(), "false");
    check((-12).into(), "-12");
    check(Value::Int("123456789012345678901234567890".into()), "123456789012345678901234567890");
    check(1.5.into(), "1.5");
    check(Value::Float("-1.50e+3".into()), "-1.50e+3");
    check("text".into(), r#""text""#);
    check(Value::enumeration("RED"), r#""RED""#);
    check(Value::List(vec![]), "[]");
    check(vec![1, 2, 3].into(), "[1,2,3]");
    check(object([]), "{}");
    check(object([("a", 1.into()), ("b", Value::Null)]), r#"{"a":1,"b":null}"#);
}

#[test]
fn lists_and_objects_in_each_other() {
    let value = Value::List(vec![object([("a", vec![vec![1], vec![]].into()), ("b", object([("c", object([]))]))]), Value::Null, Value::List(vec!["x".into(), Value::List(vec![])])]);
    check(value, r#"[{"a":[[1],[]],"b":{"c":{}}},null,["x",[]]]"#);
}

/// The fields are written as they are given: in their order, and each as often.
#[test]
fn an_object_is_written_as_it_is() {
    assert_eq!(extensions(&object([])), Some("{}".to_owned()));
    assert_eq!(extensions(&object([("b", 1.into()), ("a", 2.into()), ("b", 3.into())])), Some(r#"{"b":1,"a":2,"b":3}"#.to_owned()));
}

/// The specification has a map there.
#[test]
fn what_is_not_an_object_is_not_written() {
    for value in [Value::Null, true.into(), 1.into(), 1.5.into(), "x".into(), Value::enumeration("X"), Value::List(vec![]), Value::List(vec![object([("a", 1.into())])])] {
        assert_eq!(extensions(&value), None, "{value}");
    }
}

#[test]
fn names_and_texts_are_escaped() {
    let every_control: String = (0..0x20).map(char::from).collect();
    for text in ["", "\"", "\\", "a \"b\" \\ c", "\r\n\t", &every_control, "\u{7f}\u{2028}", "é字😀", "</script>", "{\"a\":1}"] {
        let mut quoted = Vec::new();
        manifold_engine::json::write_json_str(&mut quoted, text);
        let quoted = String::from_utf8(quoted).unwrap();
        let value = object([(text, object([(text, text.into())])), ("e", Value::enumeration(text))]);
        let written = extensions(&value).unwrap();
        assert_eq!(written, format!(r#"{{{quoted}:{{{quoted}:{quoted}}},"e":{quoted}}}"#));
        // And it reads back as what it was.
        let reference::Json::Object(members) = reference::Json::read(&written) else { panic!("{written}") };
        assert_eq!(members[0].0, text);
    }
    check("\"\\\n\u{1}".into(), r#""\"\\\n\u0001""#);
}

/// A value made in code can hold any text for a number. One that JSON has no such number for is
/// a string, so that what is written is JSON whatever a host gives.
#[test]
fn a_number_that_is_none_is_a_string() {
    let numbers = ["0", "-0", "7", "-7", "0.5", "1e5", "1E-5", "1.0e+10", "1e999"];
    let not = [
        "", "abc", "1e", "01", "-01", "-", "--1", "+1", "1.", ".5", "1.e1", "1e+", "0x10", "1_000", "1,2", "NaN", "inf", "-inf", "Infinity", " 1", "true", "null", "[1]", "{}", "\"1\"",
        "1 2", "1}", "1]", "1\"", "١",
    ];
    for kind in [Value::Int, Value::Float] {
        for text in numbers {
            check(kind(text.into()), text);
        }
        for text in not {
            check(kind(text.into()), &format!("\"{}\"", text.replace('"', "\\\"")));
        }
    }
    check(f64::NAN.into(), r#""NaN""#);
    check(f64::NEG_INFINITY.into(), r#""-inf""#);
    check(1e300.into(), "1e300");
    // White space after a number is JSON, and is written with it.
    check(Value::Int("1 \n".into()), "1 \n");
}

/// `inner` in so many lists.
fn listed(inner: Value, lists: usize) -> Value {
    (0..lists).fold(inner, |value, _| Value::List(vec![value]))
}

/// The object of the extensions is the first level of [`Value::MAX_DEPTH`].
#[test]
fn what_lies_too_deep_is_null() {
    let most = Value::MAX_DEPTH - 1;
    let lists = |lists: usize, inner: &str| format!("{}{inner}{}", "[".repeat(lists), "]".repeat(lists));
    // The most lists there may be in it, with a value that is no level of its own in the last.
    check(listed(1.into(), most), &lists(most, "1"));
    check(listed(Value::List(vec![]), most - 1), &lists(most, ""));
    // A list or an object below is one level too many, and is null with what is in it.
    check(listed(Value::List(vec![]), most), &lists(most, "null"));
    check(listed(object([("a", 1.into())]), most), &lists(most, "null"));
    check(listed(1.into(), 5 * most), &lists(most, "null"));
    // The same through objects, and only where it is too deep.
    let objects = (0..most + 5).fold(Value::from(1), |value, _| object([("a", value)]));
    let expected = format!("{}null{}", r#"{"a":"#.repeat(most + 1), "}".repeat(most + 1));
    assert_eq!(extensions(&objects), Some(expected));
    check(Value::List(vec![listed(1.into(), most), 2.into()]), &format!("[{},2]", lists(most - 1, "null")));
}

/// Extensions as deep as they may be lie three levels down in the response: together that is
/// JSON, and deeper than the engine's own check follows.
#[test]
fn a_response_is_deeper_than_the_extensions_in_it() {
    let reply = reply("{ fail }");
    let text = written_with(&reply, &|_| Some(object([("x", listed(1.into(), Value::MAX_DEPTH - 1))])));
    assert_eq!(depth(&reference::Json::read(&text)), Value::MAX_DEPTH + 3);
    assert!(!is_json(&text));
    let text = written_with(&reply, &|_| Some(object([("x", listed(1.into(), MAX_DEPTH - 4))])));
    assert!(is_json(&text));
}

// ---- Which errors have them -------------------------------------------------------------

#[test]
fn an_error_has_the_value_its_failure_kept() {
    let reply = reply("{ deny(code: 7) fail }");
    let entry = |message: &str, column: usize, path: &str, more: &str| format!(r#"{{"message":"{message}","locations":[{{"line":1,"column":{column}}}],"path":["{path}"]{more}}}"#);
    let data = r#""data":{"deny":null,"fail":null}"#;
    let text = |more: &str| format!(r#"{{"errors":[{},{}],{data}}}"#, entry("denied with 7", 3, "deny", more), entry("no", 17, "fail", ""));
    assert_eq!(written_with(&reply, &code), text(r#","extensions":{"code":7}"#));
    assert_eq!(written(&reply), text(""));
    assert_eq!(written_with(&reply, &|_| None), text(""));
}

/// The items that one failure was given to share the value it kept.
#[test]
fn errors_that_share_a_failure_share_its_value() {
    let reply = reply("{ both(code: 4) }");
    let entry = |at: usize| format!(r#"{{"message":"denied with 4","locations":[{{"line":1,"column":3}}],"path":["both",{at}],"extensions":{{"code":4}}}}"#);
    assert_eq!(written_with(&reply, &code), format!(r#"{{"errors":[{},{}],"data":{{"both":[null,null]}}}}"#, entry(0), entry(1)));
    let Reply::Answered(response) = &reply else { panic!("this is refused") };
    let [one, other] = [0, 1].map(|at| response.errors[at].source.as_ref().unwrap());
    assert!(Arc::ptr_eq(one, other));
}

/// The function is given the error whole, so that extensions can say more than what was kept.
#[test]
fn extensions_of_what_an_error_says_of_itself() {
    let kind = |error: &Error| {
        let name = match error.kind {
            ErrorKind::Failed => "FAILED",
            ErrorKind::Null => "NULL",
            _ => "OTHER",
        };
        Some(object([("kind", Value::enumeration(name)), ("line", error.place.map(|place| place.line).into())]))
    };
    let text = written_with(&reply("{ fail\n must }"), &kind);
    let null = "a non-null field resolved to null";
    let errors = [
        r#"{"message":"no","locations":[{"line":1,"column":3}],"path":["fail"],"extensions":{"kind":"FAILED","line":1}}"#.to_owned(),
        format!(r#"{{"message":"{null}","locations":[{{"line":2,"column":2}}],"path":["must"],"extensions":{{"kind":"NULL","line":2}}}}"#),
    ];
    assert_eq!(text, format!(r#"{{"errors":[{}],"data":null}}"#, errors.join(",")));
}

/// An error of the response as a whole has no place and no path, and can have extensions.
#[test]
fn an_error_of_the_whole_response_has_extensions() {
    let reply = reply_within("{ nothing }", Points { bytes: 10, ..Points::UNLIMITED });
    let text = written_with(&reply, &|error| (error.kind == ErrorKind::Cut).then(|| object([("code", "TOO_LARGE".into())])));
    assert_eq!(text, r#"{"errors":[{"message":"the response is larger than its budget of 10 bytes","extensions":{"code":"TOO_LARGE"}}],"data":null}"#);
}

/// The paths of the errors that the function is asked about, in turn.
fn asked(reply: &Reply) -> Vec<String> {
    let asked = RefCell::new(Vec::new());
    let errors = |error: &Error| {
        asked.borrow_mut().push(error.path_json());
        Some(object([]))
    };
    reply.to_json_with(&errors, None);
    asked.into_inner()
}

#[test]
fn the_function_is_called_once_for_each_listed_error() {
    let document = "{ a: fail nothing both b: deny }";
    let paths = [r#"["a"]"#, r#"["both",0]"#, r#"["both",1]"#, r#"["b"]"#];
    assert_eq!(asked(&reply(document)), paths);
    for errors in 0..4 {
        let reply = reply_within(document, Points { errors, ..Points::UNLIMITED });
        assert_eq!(asked(&reply), paths[..errors]);
        // The line that counts the others has none.
        let text = written_with(&reply, &|_| Some(object([])));
        assert_eq!(text.matches(r#""extensions":{}"#).count(), errors);
        assert!(text.contains(r#"not listed"}],"data""#), "{text}");
    }
    assert_eq!(asked(&reply("{ nothing }")), [""; 0]);
}

#[test]
fn a_refused_request_has_no_extensions() {
    for document in ["{", "{ unknown }", "query A { fail } query B { fail }", "query ($code: Int!) { deny(code: $code) }"] {
        let reply = reply(document);
        assert!(reply.is_refused(), "{document}");
        assert_eq!(asked(&reply), [""; 0], "{document}");
        assert_eq!(written_with(&reply, &|_| Some(object([("code", 1.into())]))), written(&reply), "{document}");
    }
}

#[test]
fn a_reply_is_written_after_what_is_there() {
    for document in ["{ deny(code: 1) fail }", "{ nothing }", "{"] {
        let reply = reply(document);
        let once = reply.to_json_with(&code, None);
        let mut out = b"before".to_vec();
        reply.write_json_with(&mut out, &code, None);
        reply.write_json_with(&mut out, &code, None);
        assert_eq!(out, [b"before", &once[..], &once[..]].concat(), "{document}");
    }
}
