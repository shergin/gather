//! The `extensions` of an error and those of a response: what a host gives for each, written as
//! JSON after what it says of itself. And the error of a resolver that a refusal keeps, which is
//! what the extensions of a subscription that could not be opened are made from.

mod common;
#[allow(unused_imports)]
mod reference;
mod service_kit;

use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::task::{Context as TaskContext, Poll, Waker};

use manifold_engine::json::{MAX_DEPTH, is_json};
use manifold_engine::{Budget as Points, EffectKernel, Error, ErrorKind, Failure, FieldCx, Flow, Frame, Kernel, PureKernel, Request, Row, RowType, Stop, Yield};
use manifold_plan::*;
use manifold_schema::Schema;
use service_kit::{block_on, depth, written, written_beside, written_with};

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
        let denied = || Failure::from(Denied { code: cx.args::<ArgumentSet>().get("code").and_then(Value::as_i32).unwrap_or(0) });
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

/// Opens a subscription by failing when its channel, a stop that stops nothing, is set.
struct Waits(Arc<Stop>);

impl EffectKernel for Waits {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        frame.each(
            |_| std::future::poll_fn(|cx| if self.0.listen(cx.waker()) { Poll::Ready(()) } else { Poll::Pending }),
            |frame, row, ()| {
                let _ = frame.at(row).fail("it waited for nothing");
            },
        );
    }
}

fn service() -> Service {
    service_that_waits(Arc::new(Stop::new()))
}

/// The same, where the subscription `waits` is refused when `until` is set.
fn service_that_waits(until: Arc<Stop>) -> Service {
    let schema = "type Query { deny(code: Int): Int both(code: Int): [Int] fail: Int nothing: Int must: Int! }
        type Subscription { deny(code: Int): Int fail: Int nothing: Int waits: Int }";
    let schema: Arc<Schema> = Arc::new(schema.parse().unwrap());
    let mut map = KernelMap::builder(schema.clone());
    let subscription = schema.type_named("Subscription").unwrap();
    map.rows::<Root>(subscription.id());
    for field in subscription.fields() {
        map.pure(field.id(), Does::Nothing);
    }
    let source = |name: &str| subscription.field(name).unwrap().id();
    for (name, does) in [("deny", Does::Deny), ("fail", Does::Fail), ("nothing", Does::Nothing)] {
        map.source(source(name), Kernel::Pure(Box::new(does)));
    }
    map.source(source("waits"), Kernel::Effect(Box::new(Waits(until))));
    let query = schema.query_type();
    map.rows::<Root>(query.id());
    for (name, does) in [("deny", Does::Deny), ("both", Does::DenyBoth), ("fail", Does::Fail), ("nothing", Does::Nothing), ("must", Does::Nothing)] {
        map.pure(query.field(name).unwrap().id(), does);
    }
    Service::builder(map.build().unwrap()).query(Root).subscription(Root).build().unwrap()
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
    check(u64::MAX.into(), "18446744073709551615");
    check(1.5.into(), "1.5");
    check(Value::Float("-1.50e+3".into()), "-1.50e+3");
    check("text".into(), r#""text""#);
    check(Value::enumeration("RED"), r#""RED""#);
    check(Value::List(vec![]), "[]");
    check(vec![1, 2, 3].into(), "[1,2,3]");
    check(object([]), "{}");
    check(object([("a", 1.into()), ("b", Value::Null)]), r#"{"a":1,"b":null}"#);
    check([("code", "GONE"), ("why", "é")].into(), r#"{"code":"GONE","why":"é"}"#);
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

// ---- Those of a response ----------------------------------------------------------------

/// A reply of every kind, and how it is written without extensions of its own.
fn replies() -> Vec<(Reply, String)> {
    let documents = ["{ nothing }", "{ deny(code: 1) fail }", "{ must }", "{", "{ unknown other }", "query A { fail } query B { fail }", "query ($code: Int!) { deny(code: $code) }"];
    let source = Reply::Refused(opening("subscription { deny(code: 1) }"));
    documents.map(reply).into_iter().chain([source]).map(|reply| (written_with(&reply, &code), reply)).map(|(text, reply)| (reply, text)).collect()
}

/// They come after everything else, and change nothing of it.
#[test]
fn a_response_has_its_own_at_the_end() {
    for (reply, text) in replies() {
        for (own, expected) in [(object([]), "{}"), (object([("b", 1.into()), ("a", object([("b", Value::Null)]))]), r#"{"b":1,"a":{"b":null}}"#)] {
            let found = written_beside(&reply, &code, Some(&own));
            assert_eq!(found, format!(r#"{},"extensions":{expected}}}"#, text.strip_suffix('}').unwrap()));
        }
    }
}

/// The specification has a map there too.
#[test]
fn what_a_response_has_is_an_object_or_nothing() {
    for (reply, text) in replies() {
        for own in [Value::Null, false.into(), 1.into(), 1.5.into(), "x".into(), Value::enumeration("X"), Value::List(vec![]), Value::List(vec![object([])])] {
            assert_eq!(written_beside(&reply, &code, Some(&own)), text, "{own}");
        }
        assert_eq!(written_beside(&reply, &code, None), text);
    }
}

/// They are written as those of an error are: as JSON whatever is in them, and no deeper.
#[test]
fn a_response_writes_its_own_as_an_error_does() {
    let most = Value::MAX_DEPTH - 1;
    let odd = [Value::Float("NaN".into()), Value::Int("01".into()), "\"\\\n".into(), listed(1.into(), most), listed(1.into(), most + 1), listed(object([]), most)];
    for value in odd {
        let own = object([("x", value), ("\"", 1.into())]);
        let text = written_beside(&reply("{ nothing }"), &|_| None, Some(&own));
        assert_eq!(text, format!(r#"{{"data":{{"nothing":null}},"extensions":{}}}"#, extensions(&own).unwrap()));
    }
}

/// The two are told apart: what is an error's is not the response's, and the other way round.
#[test]
fn a_reply_with_both_is_written_after_what_is_there() {
    let own = object([("spent", 0.into())]);
    for (reply, _) in replies() {
        let once = reply.to_json_with(&code, Some(&own));
        let mut out = b"before".to_vec();
        reply.write_json_with(&mut out, &code, Some(&own));
        reply.write_json_with(&mut out, &code, Some(&own));
        assert_eq!(out, [b"before", &once[..], &once[..]].concat());
    }
}

// ---- What a refusal keeps ---------------------------------------------------------------

/// The refusal of a subscription that cannot be opened.
#[track_caller]
fn opening_within(service: &Service, document: &str, request: Request<'_>) -> Refusal {
    block_on(service.subscribe(document, None, None, request)).err().unwrap_or_else(|| panic!("`{document}` is opened"))
}

#[track_caller]
fn opening(document: &str) -> Refusal {
    opening_within(&service(), document, Request::default())
}

/// The errors of `refusal` as JSON with what `errors` gives them, which is how a reply has them too.
#[track_caller]
fn errors_of(refusal: &Refusal, errors: &dyn Fn(&Error) -> Option<Value>) -> String {
    let text = String::from_utf8(refusal.errors_json_with(errors)).unwrap();
    assert_eq!(written_with(&Reply::Refused(refusal.clone()), errors), format!(r#"{{"errors":{text}}}"#));
    assert_eq!(refusal.errors_json(), refusal.errors_json_with(&|_| None));
    text
}

/// What the resolver that opens a subscription fails with is an error of the engine's like a
/// field's, with its path, its kind and what it kept.
#[test]
fn the_error_that_a_subscription_could_not_be_opened_for() {
    let refusal = opening("subscription { deny(code: 7) }");
    let plain = r#"{"message":"denied with 7","locations":[{"line":1,"column":16}]"#;
    assert_eq!(errors_of(&refusal, &code), format!(r#"[{plain},"extensions":{{"code":7}}}}]"#));
    assert_eq!(errors_of(&refusal, &|_| None), format!("[{plain}}}]"));
    assert_eq!(errors_of(&refusal, &|_| Some("no object".into())), format!("[{plain}}}]"));
    let failure = refusal.errors[0].failure().unwrap();
    assert_eq!((&*failure.message, failure.kind, failure.path_json()), ("denied with 7", ErrorKind::Failed, r#"["deny"]"#.to_owned()));
    assert_eq!(failure.source::<Denied>(), Some(&Denied { code: 7 }));

    // One that kept nothing is there as well.
    let refusal = opening("subscription { fail }");
    assert_eq!(errors_of(&refusal, &code), r#"[{"message":"no","locations":[{"line":1,"column":16}]}]"#);
    let failure = refusal.errors[0].failure().unwrap();
    assert_eq!((&*failure.message, failure.source.is_none()), ("no", true));
}

/// Whoever makes extensions of an error reads from it where its field is written, and the error of
/// an opening is at a field like any other.
#[test]
fn the_error_of_an_opening_has_a_place() {
    let place = |error: &Error| Some(object([("line", error.place.map(|place| place.line).into()), ("column", error.place.map(|place| place.column).into())]));
    for (document, line, column) in [
        ("subscription {\n  fail\n}", 2, 3),
        // Where the field is written, and not where the fragment is spread.
        ("subscription {\n  ...F\n}\nfragment F on Subscription { given: fail }", 4, 30),
        // The place counts characters, and the first of two selections stands.
        ("subscription { # é\n   fail fail }", 2, 4),
    ] {
        let expected = format!(r#"[{{"message":"no","locations":[{{"line":{line},"column":{column}}}],"extensions":{{"line":{line},"column":{column}}}}}]"#);
        assert_eq!(errors_of(&opening(document), &place), expected, "{document}");
    }
}

/// No resolver ran for any other refusal, and none of its errors is one.
#[test]
fn another_refusal_has_no_failure() {
    let two = "subscription A { fail } subscription B { fail }";
    for (document, step) in [
        ("subscription {", Step::Syntax),
        ("subscription { unknown other }", Step::Validation),
        (two, Step::Operation),
        ("subscription ($code: Int!) { deny(code: $code) }", Step::Variables),
    ] {
        let refusal = opening(document);
        assert_eq!(refusal.step, step, "{document}");
        assert!(refusal.errors.iter().all(|error| error.failure().is_none()), "{document}");
        errors_of(&refusal, &|error| panic!("nothing ran, and it is asked about {error:?}"));
    }
    // Nor for one that is executed, which is not how a subscription is asked for.
    let Reply::Refused(refusal) = reply("subscription { fail }") else { panic!("it has no one answer") };
    assert!(refusal.step == Step::Operation && refusal.errors[0].failure().is_none());
}

/// A stop is no failure, whether it comes before the opening or while that waits. A resolver that
/// fails by itself says why, and keeps it, if the stop comes when it has.
#[test]
fn a_subscription_that_was_stopped_has_no_failure() {
    let (stop, until) = (Stop::new(), Arc::new(Stop::new()));
    stop.now();
    let before = opening_within(&service(), "subscription { deny }", Request::default().stop(&stop));

    let service = service_that_waits(until.clone());
    let stop = Stop::new();
    let mut waiting = Box::pin(service.subscribe("subscription { waits }", None, None, Request::default().stop(&stop)));
    let mut poll = || waiting.as_mut().poll(&mut TaskContext::from_waker(Waker::noop()));
    assert!(poll().is_pending());
    stop.now();
    let Poll::Ready(Err(while_it_waits)) = poll() else { panic!("a stop ends the wait") };
    for refusal in [before, while_it_waits] {
        assert_eq!((refusal.step, refusal.errors[0].message()), (Step::Source, "the subscription was not opened: the request was stopped"));
        assert!(refusal.errors[0].failure().is_none());
        errors_of(&refusal, &|error| panic!("nothing failed, and it is asked about {error:?}"));
    }

    until.now();
    let refusal = opening_within(&service, "subscription { waits }", Request::default());
    assert_eq!(refusal.errors[0].failure().map(|failure| &*failure.message), Some("it waited for nothing"));
}

/// Two errors are equal if they say the same of the same place. What one has kept, which may be of
/// any type, is not looked at, and nor is whether it has kept anything.
#[test]
fn errors_are_equal_if_what_they_say_is() {
    /// What is said, and a number that is not.
    struct Numbered(&'static str, i32);
    impl fmt::Display for Numbered {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }
    /// Fails with these words, and keeps how many times it had by then.
    struct Keeps(&'static str, AtomicI32);
    impl PureKernel for Keeps {
        fn row_type(&self) -> RowType {
            RowType::of::<Root>()
        }

        fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
            match self.1.fetch_add(1, Relaxed) {
                // The first has nothing but its words.
                0 => out.fail(self.0),
                number => out.fail(Failure::from(Numbered(self.0, number))),
            }
        }
    }
    let schema: Arc<Schema> = Arc::new("type Query { a: Int } type Subscription { same: Int other: Int }".parse().unwrap());
    let mut map = KernelMap::builder(schema.clone());
    let [query, subscription] = ["Query", "Subscription"].map(|name| schema.type_named(name).unwrap());
    map.rows::<Root>(query.id()).rows::<Root>(subscription.id()).pure(query.field("a").unwrap().id(), Does::Nothing);
    for (name, says) in [("same", "the subscription was not opened: the request was stopped"), ("other", "another")] {
        let field = subscription.field(name).unwrap().id();
        map.pure(field, Does::Nothing).source(field, Kernel::Pure(Box::new(Keeps(says, AtomicI32::new(0)))));
    }
    let service = Service::builder(map.build().unwrap()).query(Root).subscription(Root).build().unwrap();
    let refused = |document: &str| opening_within(&service, document, Request::default());
    let [words, one, two] = [(); 3].map(|()| refused("subscription { same }"));
    let kept = [&words, &one, &two].map(|refusal| refusal.errors[0].failure().unwrap().source::<Numbered>().map(|kept| kept.1));
    assert_eq!(kept, [None, Some(1), Some(2)]);
    assert!(words == one && one == two && one.errors == two.errors && one.errors[0] == two.errors[0]);

    // One that the library says in the same words has no failure at all.
    let stop = Stop::new();
    stop.now();
    let stopped = opening_within(&service, "subscription { same }", Request::default().stop(&stop));
    assert!(stopped.errors[0].failure().is_none() && stopped == one && one == stopped);

    // Other words, and another place, are another error.
    assert_ne!(refused("subscription { other }"), one);
    let elsewhere = refused("subscription {  same }");
    assert_eq!((elsewhere.errors[0].message(), elsewhere.errors[0].failure().is_some()), (one.errors[0].message(), true));
    assert_ne!(elsewhere, one);
    // And a copy has what the first has.
    assert_eq!(one.clone().errors[0].failure().unwrap().source::<Numbered>().map(|kept| kept.1), Some(1));
}
