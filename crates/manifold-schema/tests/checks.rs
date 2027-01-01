//! The checks that a schema gives its own scalars (`TypeDraft::check`): what they are handed
//! and when, in what is checked (`Schema::fits`), in what is made (`Schema::coerce`) and in
//! the constants of the schema itself; and what is refused as a check.

use std::fmt::Debug;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use manifold_schema::*;
use manifold_syntax::{Definition, Selection};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// `Even` takes even integers, `Span` an object whose `from` is not past its `to`, and `Any`
/// has no check.
const TYPES: &str = "
    type Query { a: Int }
    scalar Even
    scalar Span
    scalar Any
    input Tree { even: Even evens: [Even!] span: Span any: Any child: Tree }
    input Sure { even: Even! = 2 }";

const ODD: &str = "it is not an even integer";

fn even(value: &Value) -> Result<(), String> {
    match value.as_i32() {
        Some(number) if number % 2 == 0 => Ok(()),
        _ => Err(ODD.to_owned()),
    }
}

/// Says what it was given, so that a test sees what a variable came to.
fn span(value: &Value) -> Result<(), String> {
    match ["from", "to"].map(|name| value.get(name).and_then(Value::as_i32)) {
        [Some(from), Some(to)] if from <= to => Ok(()),
        _ => Err(format!("`{value}` is not a span")),
    }
}

/// What a scalar's check was handed, in order.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<Value>>>);

impl Log {
    /// A check that notes what it is handed, and then says what `check` says.
    fn around(&self, check: impl Fn(&Value) -> Result<(), String> + Send + Sync + 'static) -> impl Fn(&Value) -> Result<(), String> + Send + Sync + 'static {
        let log = self.clone();
        move |value| {
            log.0.lock().unwrap().push(value.clone());
            check(value)
        }
    }

    /// What was handed over since this was last asked.
    fn take(&self) -> Vec<Value> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }

    /// The same, as it is written.
    fn texts(&self) -> Vec<String> {
        self.take().iter().map(ToString::to_string).collect()
    }
}

/// A builder that has read `text`.
#[track_caller]
fn builder(text: &str) -> SchemaBuilder {
    let mut b = Schema::builder();
    b.document(&text.parse().unwrap_or_else(|error| panic!("{text}: {error}")));
    b
}

/// The schema of [`TYPES`] with its checks, and what they are handed.
fn checked() -> (Schema, Log) {
    let (mut b, log) = (builder(TYPES), Log::default());
    let ids = ["Even", "Span"].map(|name| b.named(name));
    let _ = b.ty(ids[0]).check(log.around(even));
    let _ = b.ty(ids[1]).check(log.around(span));
    let schema = b.build().unwrap_or_else(|errors| panic!("{errors}"));
    // The default of `Sure.even` was checked.
    assert!(!log.take().is_empty());
    (schema, log)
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
fn written(document: &Document) -> manifold_syntax::Value<'_> {
    let Some(Definition::Operation(operation)) = document.definitions().get(0) else { panic!("not an operation") };
    let Some(Selection::Field(field)) = operation.selection_set().get(0) else { panic!("not a field") };
    field.arguments().get(0).expect("an argument").value()
}

/// The constant written `text`.
#[track_caller]
fn constant(text: &str) -> Value {
    Value::of(written(&document(text))).expect("no variable")
}

/// What is wrong with a value: the part of it, as it is written, and the problem.
type Wrong = (String, String);

/// What `fits` and `coerce` say of a value that has no variable. They agree about it, and the
/// scalars' checks are handed the same by both.
#[track_caller]
fn both<'a, V: Input<'a> + Debug>(schema: &Schema, log: &Log, value: V, ty: TypeRef, show: impl Fn(V) -> String) -> (Result<Value, Wrong>, Vec<Value>) {
    let wrong = |mismatch: Mismatch<V>| (show(mismatch.at), mismatch.problem);
    log.take();
    let fits = schema.fits(value, ty, false, &mut |usage| panic!("asked about `${}`", usage.name)).map_err(wrong);
    let by_fits = log.take();
    let made = schema.coerce(value, ty, &|name| panic!("read `${name}`")).map_err(wrong);
    let by_coerce = log.take();
    assert_eq!(fits, made.clone().map(|_| ()), "`fits` and `coerce` differ about {value:?}");
    assert_eq!(by_fits, by_coerce, "`fits` and `coerce` hand over other values of {value:?}");
    (made.map(|made| made.expect("no variable is in it")), by_coerce)
}

/// What is said of the value written `text` for type `ty`, and what the checks are handed:
/// the same for a literal, a constant of a schema and JSON.
#[track_caller]
fn said(schema: &Schema, log: &Log, text: &str, ty: &str) -> (Result<Value, Wrong>, Vec<Value>) {
    let (ty, value, document) = (type_of(schema, ty), constant(text), document(text));
    let literal = both(schema, log, written(&document), ty, |at| at.to_string());
    let own = both(schema, log, &value, ty, |at| at.to_string());
    let json = both(schema, log, Json(&value), ty, |at| at.to_string());
    assert_eq!(literal, own, "{text}, as a literal and as a constant");
    assert_eq!(json, own, "{text}, as JSON and as a constant");
    own
}

/// `text` is made into `made`, in every form, after the checks were handed `handed`.
#[track_caller]
fn takes(ty: &str, text: &str, made: &str, handed: &[&str]) {
    let (schema, log) = checked();
    let expected = (Ok(constant(made)), handed.iter().map(|text| constant(text)).collect());
    assert_eq!(said(&schema, &log, text, ty), expected, "{text} for `{ty}`");
}

/// `text` is refused in every form, for `problem` with the part of it that is written `at`,
/// after the checks were handed `handed`.
#[track_caller]
fn refuses(ty: &str, text: &str, at: &str, problem: &str, handed: &[&str]) {
    let (schema, log) = checked();
    let expected = (Err((at.to_owned(), problem.to_owned())), handed.iter().map(|text| constant(text)).collect());
    assert_eq!(said(&schema, &log, text, ty), expected, "{text} for `{ty}`");
}

// ---------------------------------------------------------------------------------------
// One value
// ---------------------------------------------------------------------------------------

/// What the check takes is made as it was given, and what it says of any other value is the
/// whole problem, with nothing put before it.
#[test]
fn a_value_is_held_to_the_check_in_every_form() {
    takes("Even", "4", "4", &["4"]);
    takes("Even!", "-0", "-0", &["-0"]);
    takes("Span", "{from: 1, to: 2}", "{from: 1, to: 2}", &["{from: 1, to: 2}"]);
    for text in ["3", "4.0", "\"4\"", "true", "[4]", "{a: 4}"] {
        refuses("Even", text, text, ODD, &[text]);
        refuses("Even!", text, text, ODD, &[text]);
    }
    // The value that is wrong is all of what was given for the scalar.
    refuses("Span", "{from: 3, to: 2}", "{from: 3, to: 2}", "`{from: 3, to: 2}` is not a span", &["{from: 3, to: 2}"]);
}

/// Whatever the check says comes back letter for letter.
#[test]
fn a_problem_is_passed_on_as_it_is() {
    for problem in ["", "`x`: \"é\"\n  second line ", "it is wrong"] {
        let mut b = builder("type Query { a: Int } scalar S");
        let s = b.named("S");
        let _ = b.ty(s).check(move |_| Err(problem.to_owned()));
        let schema = b.build().unwrap();
        assert_eq!(said(&schema, &Log::default(), "1", "S").0, Err(("1".to_owned(), problem.to_owned())));
        assert_eq!(said(&schema, &Log::default(), "[1]", "[S]").0, Err(("1".to_owned(), format!("in item 1, {problem}"))));
    }
}

/// A scalar that takes anything, and notes it.
fn open() -> (Schema, Log) {
    let (mut b, log) = (builder("type Query { a: Int } scalar S"), Log::default());
    let s = b.named("S");
    let _ = b.ty(s).check(log.around(|_| Ok(())));
    (b.build().unwrap(), log)
}

/// The check is handed a value of the one form that values are made in: a number as its text,
/// however long, and a list or an object whole. It is what is made in the end.
#[test]
fn the_check_is_handed_the_value_as_it_is_made() {
    let (schema, log) = open();
    let texts = ["0", "-0", "99999999999999999999999", "1.50", "1e999", "\"\"", "\"RED\"", "true", "RED", "[]", "[1, [null, 2.0], \"a\"]", "{}", "{b: 1, a: {d: [1.0], c: null}}"];
    for text in texts {
        let value = constant(text);
        assert_eq!(said(&schema, &log, text, "S"), (Ok(value.clone()), vec![value]), "{text}");
    }
    let (_, handed) = said(&schema, &log, "[1, 1.50, \"1\", ONE]", "S");
    assert_eq!(handed, [Value::List(vec![Value::Int("1".into()), Value::Float("1.50".into()), Value::String("1".into()), Value::Enum("ONE".into())])]);
}

/// A string is handed over as what it says and not as it is written, in a literal too.
#[test]
fn a_string_is_handed_over_as_its_text() {
    let (schema, log) = open();
    let ty = type_of(&schema, "S");
    for (text, expected) in [("\"\\u0041\\n\"", "A\n"), ("\"\"\"\n  a\n    b\n\"\"\"", "a\n  b")] {
        let (made, handed) = both(&schema, &log, written(&document(text)), ty, |at| at.to_string());
        assert_eq!((made, handed), (Ok(Value::from(expected)), vec![Value::from(expected)]), "{text}");
    }
}

/// Null is for the type to take or to refuse, and the check does not hear of it. A null
/// inside a value for the scalar is a part of that value.
#[test]
fn null_is_not_handed_to_the_check() {
    takes("Even", "null", "null", &[]);
    refuses("Even!", "null", "null", "`Even!` cannot be null", &[]);
    takes("[Even]", "[null, 2]", "[null, 2]", &["2"]);
    refuses("[Even!]", "[2, null]", "null", "in item 2, `Even!` cannot be null", &["2"]);
    takes("Tree", "{even: null}", "{even: null}", &[]);
    refuses("Even", "[null]", "[null]", ODD, &["[null]"]);
}

/// An object that gives a field twice is no value at all, whatever the check would say.
#[test]
fn a_field_that_is_given_twice_is_refused_before_the_check() {
    refuses("Span", "{from: 1, to: 2, to: 3}", "3", "field `to` is given twice", &[]);
}

/// A scalar that has no check takes anything still, beside others that have one.
#[test]
fn a_scalar_without_a_check_takes_anything() {
    for text in ["3", "\"a\"", "[1, {a: RED}]", "{from: 3, to: 2}"] {
        takes("Any", text, text, &[]);
    }
}

// ---------------------------------------------------------------------------------------
// Inside lists and input objects
// ---------------------------------------------------------------------------------------

/// The walk says the way to the value and then the problem, and stops at the first.
#[test]
fn a_problem_inside_a_value_comes_with_the_way_to_it() {
    takes("[Even]", "[2, 4]", "[2, 4]", &["2", "4"]);
    refuses("[Even]", "[2, 3, 5]", "3", &format!("in item 2, {ODD}"), &["2", "3"]);
    refuses("[[Even!]!]", "[[2], [4, 7]]", "7", &format!("in item 2, in item 2, {ODD}"), &["2", "4", "7"]);
    takes("Tree", "{span: {from: 1, to: 1}, even: 6}", "{even: 6, span: {from: 1, to: 1}}", &["{from: 1, to: 1}", "6"]);
    refuses("Tree", "{even: 3}", "3", &format!("in field `even`, {ODD}"), &["3"]);
    refuses("Tree", "{child: {evens: [2, 9]}}", "9", &format!("in field `child`, in field `evens`, in item 2, {ODD}"), &["2", "9"]);
    refuses("[Tree]", "[{}, {span: 1}]", "1", "in item 2, in field `span`, `1` is not a span", &["1"]);
}

/// One value where a list is expected is a list of that one, and the check is handed the one.
/// A list for the scalar itself is one value.
#[test]
fn one_value_is_taken_as_a_list_of_one() {
    takes("[Even]", "4", "[4]", &["4"]);
    takes("[[Even]]", "4", "[[4]]", &["4"]);
    takes("[[Even]]", "[2, 4]", "[[2], [4]]", &["2", "4"]);
    refuses("[Even]", "3", "3", ODD, &["3"]);
    refuses("Tree", "{evens: 3}", "3", &format!("in field `evens`, {ODD}"), &["3"]);
}

// ---------------------------------------------------------------------------------------
// Variables
// ---------------------------------------------------------------------------------------

/// What `fits` says of a literal, with the variables it asks about and their types.
#[track_caller]
fn fits(schema: &Schema, text: &str, ty: &str) -> (Result<(), Wrong>, Vec<String>) {
    let (document, mut asked) = (document(text), Vec::new());
    let result = schema.fits(written(&document), type_of(schema, ty), false, &mut |usage| {
        asked.push(format!("${}: {}", usage.name, schema.written(usage.ty)));
        Ok(())
    });
    (result.map_err(|mismatch| (mismatch.at.to_string(), mismatch.problem)), asked)
}

/// What `coerce` makes of a literal whose variables have these values.
#[track_caller]
fn made(schema: &Schema, text: &str, ty: &str, variables: &[(&str, &str)]) -> Result<Option<Value>, Wrong> {
    let values: Vec<(&str, Value)> = variables.iter().map(|(name, value)| (*name, constant(value))).collect();
    let read = |name: &str| values.iter().find(|(known, _)| *known == name).map(|(_, value)| value);
    schema.coerce(written(&document(text)), type_of(schema, ty), &read).map_err(|mismatch| (mismatch.at.to_string(), mismatch.problem))
}

/// A variable that stands for a whole value is held to nothing: `fits` asks about it, and
/// `coerce` puts its value where it stands, as it is. That value was made for the variable's
/// own type, and checked then. What stands beside the variable is checked by both.
#[test]
fn a_variable_for_the_whole_value_is_not_checked_again() {
    let (schema, log) = checked();
    assert_eq!(fits(&schema, "$v", "Even!"), (Ok(()), vec!["$v: Even!".to_owned()]));
    assert_eq!(made(&schema, "$v", "Even!", &[("v", "3")]), Ok(Some(constant("3"))));
    assert_eq!(made(&schema, "$v", "Even", &[]), Ok(None));
    assert_eq!(log.texts(), [""; 0]);

    assert_eq!(fits(&schema, "[2, $v]", "[Even]"), (Ok(()), vec!["$v: Even".to_owned()]));
    assert_eq!(made(&schema, "[2, $v]", "[Even]", &[("v", "3")]), Ok(Some(constant("[2, 3]"))));
    assert_eq!(made(&schema, "{even: $v}", "Tree", &[("v", "3")]), Ok(Some(constant("{even: 3}"))));
    assert_eq!(log.texts(), ["2", "2"]);

    let wrong = || ("3".to_owned(), format!("in item 2, {ODD}"));
    assert_eq!(fits(&schema, "[$v, 3]", "[Even]"), (Err(wrong()), vec!["$v: Even".to_owned()]));
    assert_eq!(made(&schema, "[$v, 3]", "[Even]", &[("v", "2")]), Err(wrong()));
}

/// Inside a value for the scalar no type is expected of a variable, and `fits` knows nothing
/// of what the value will be: it does not ask, and does not check. `coerce` checks what the
/// value came to, and the value that is wrong is all of it.
#[test]
fn a_variable_inside_a_value_is_checked_once_it_has_its_value() {
    let (schema, log) = checked();
    for text in ["{from: 1, to: $v}", "$v", "[$v]", "{from: 1, to: 2, more: [{deep: [1, $v]}]}", "[[], {a: {b: $v}}, 1]"] {
        let asked = if text == "$v" { vec!["$v: Span".to_owned()] } else { Vec::new() };
        assert_eq!(fits(&schema, text, "Span"), (Ok(()), asked), "{text}");
    }
    assert_eq!(log.texts(), [""; 0], "`fits` checks what waits for a variable");

    let text = "{from: 1, to: $v}";
    assert_eq!(made(&schema, text, "Span", &[("v", "5")]), Ok(Some(constant("{from: 1, to: 5}"))));
    assert_eq!(made(&schema, text, "Span", &[("v", "0")]), Err((text.to_owned(), "`{from: 1, to: 0}` is not a span".to_owned())));
    assert_eq!(made(&schema, text, "Span", &[("v", "{a: [1]}")]), Err((text.to_owned(), "`{from: 1, to: {a: [1]}}` is not a span".to_owned())));
    assert_eq!(log.texts(), ["{from: 1, to: 5}", "{from: 1, to: 0}", "{from: 1, to: {a: [1]}}"]);

    let nested = "{child: {span: {from: $v, to: $v}, even: 2}}";
    assert_eq!(fits(&schema, nested, "Tree"), (Ok(()), Vec::new()));
    assert_eq!(log.texts(), ["2"], "what has no variable in it is checked");
    let problem = "in field `child`, in field `span`, `{from: \"a\", to: \"a\"}` is not a span";
    assert_eq!(made(&schema, nested, "Tree", &[("v", "\"a\"")]), Err(("{from: $v, to: $v}".to_owned(), problem.to_owned())));
}

/// A variable that has no value leaves its field out of what the check is handed, and is null
/// as an item of a list. One that is null is null.
#[test]
fn a_variable_inside_that_has_no_value() {
    let (schema, log) = checked();
    let text = "{from: 1, to: $v}";
    assert_eq!(made(&schema, text, "Span", &[]), Err((text.to_owned(), "`{from: 1}` is not a span".to_owned())));
    assert_eq!(made(&schema, text, "Span", &[("v", "null")]), Err((text.to_owned(), "`{from: 1, to: null}` is not a span".to_owned())));
    assert_eq!(made(&schema, "{from: 1, to: 2, more: $v}", "Span", &[]), Ok(Some(constant("{from: 1, to: 2}"))));
    assert_eq!(made(&schema, "[1, $v]", "Span", &[]), Err(("[1, $v]".to_owned(), "`[1, null]` is not a span".to_owned())));
    assert_eq!(log.texts(), ["{from: 1}", "{from: 1, to: null}", "{from: 1, to: 2}", "[1, null]"]);
}

// ---------------------------------------------------------------------------------------
// The constants of a schema
// ---------------------------------------------------------------------------------------

/// Builds `text`, where `Even` is checked.
fn build(text: &str) -> Result<Schema, ErrorList> {
    let mut b = builder(text);
    let id = b.named("Even");
    let _ = b.ty(id).check(even);
    b.build()
}

/// The errors of `text`, where `Even` is checked, each as its line, its column and its message.
#[track_caller]
fn wrong(text: &str) -> Vec<(u32, u32, String)> {
    let Err(errors) = build(text) else { panic!("{text}\nis a schema") };
    errors
        .iter()
        .map(|error| {
            let place = error.location().unwrap_or_else(|| panic!("no place: {error}"));
            (place.line, place.column, error.message().to_owned())
        })
        .collect()
}

/// A default that the check refuses is an error where the argument or the field is defined.
#[test]
fn a_default_that_the_check_refuses_is_an_error_of_the_schema() {
    let text = "scalar Even
type Query { f(ok: Even = 2,
  a: Even = 3): Int }
input In { x: [Even!] = [2, 5]
  y: Even = \"2\" }
directive @d(
  a: Even = 7) on FIELD";
    let because = |what: &str, value: &str, ty: &str, way: &str| format!("the default of {what} is `{value}`, which is not a value of `{ty}`: {way}{ODD}");
    let mut errors = wrong(text);
    errors.sort();
    assert_eq!(
        errors,
        [
            (3, 3, because("argument `Query.f(a:)`", "3", "Even", "")),
            (4, 12, because("input field `In.x`", "[2, 5]", "[Even!]", "in item 2, ")),
            (5, 3, because("input field `In.y`", "\"2\"", "Even", "")),
            (7, 3, because("argument `@d(a:)`", "7", "Even", "")),
        ]
    );
}

#[test]
fn defaults_that_the_check_takes() {
    let schema = build("scalar Even type Query { f(a: Even = 2, b: [Even] = 4, c: Even = null): Int } input In { x: Even! = -6 y: In2 = {} } input In2 { z: [Even] = [2, null] }").unwrap();
    let made = schema.coerce(&constant("{}"), type_of(&schema, "In"), &|_| None).unwrap();
    assert_eq!(made, Some(constant("{x: -6, y: {z: [2, null]}}")));
}

/// What is given to a directive applied in the schema is a constant like a default.
#[test]
fn an_argument_of_an_applied_directive_is_checked() {
    let text = |value: &str| format!("scalar Even directive @d(a: Even) on OBJECT\ntype Query @d(a: {value}) {{ a: Int }}");
    build(&text("2")).unwrap();
    let errors = wrong(&text("3"));
    let [(line, column, message)] = &errors[..] else { panic!("{errors:?}") };
    assert_eq!((*line, *column), (2, 12), "{message}");
    assert!(message.contains("`3`") && message.ends_with(&format!("is not a value of `Even`: {ODD}")), "{message}");
}

/// The default of a field that is left out is checked as it is filled in. A check should say
/// the same of a value every time; one that does not shows that it is asked.
#[test]
fn a_default_that_is_filled_in_is_checked() {
    let (mut b, open, log) = (builder(TYPES), Arc::new(AtomicBool::new(true)), Log::default());
    let id = b.named("Even");
    let _ = b.ty(id).check(log.around({
        let open = open.clone();
        move |_| if open.load(SeqCst) { Ok(()) } else { Err("not today".to_owned()) }
    }));
    let schema = b.build().unwrap();
    log.take();
    let make = || schema.coerce(&constant("{}"), type_of(&schema, "Sure"), &|_| None).map_err(|mismatch| (mismatch.at.to_string(), mismatch.problem));
    assert_eq!(make(), Ok(Some(constant("{even: 2}"))));
    assert_eq!(log.texts(), ["2"]);
    open.store(false, SeqCst);
    assert_eq!(make(), Err(("{}".to_owned(), "the default of field `even` of `Sure` cannot be filled in: not today".to_owned())));
}

// ---------------------------------------------------------------------------------------
// What takes no check
// ---------------------------------------------------------------------------------------

/// A check is for a scalar of the schema's own. On any other type it is one error, said where
/// the type is defined if a text defines it.
#[test]
fn a_check_on_another_kind_of_type() {
    let text = "type Query implements Node { a: Int }
interface Node { a: Int }
union Any = Query
enum Color { RED }
input In { a: Int }";
    let kinds = [("Query", (1, 6), "an object type"), ("Node", (2, 11), "an interface"), ("Any", (3, 7), "a union"), ("Color", (4, 6), "an enum"), ("In", (5, 7), "an input object")];
    let mut all = builder(text);
    for (name, place, kind) in kinds {
        let message = format!("type `{name}` is {kind}, and cannot have a check of its values");
        let mut b = builder(text);
        let id = b.named(name);
        let _ = b.ty(id).check(even);
        let errors = b.build().unwrap_err();
        let [error] = &errors[..] else { panic!("{errors}") };
        let location = error.location().unwrap();
        assert_eq!((error.message(), error.document(), (location.line, location.column)), (&*message, Some(0), place));
        let _ = all.ty(id).check(even);
    }
    assert_eq!(all.build().unwrap_err().len(), kinds.len());
}

/// The same for types that are defined in code, where there is no place to say.
#[test]
fn a_check_on_another_kind_of_type_in_code() {
    let mut b = Schema::builder();
    b.define(TypeKind::Object, "Query").field("a", TypeRef::new(TypeId::INT));
    b.define(TypeKind::Enum, "Color").check(even).value("RED");
    let errors = b.build().unwrap_err();
    assert_eq!(errors.len(), 1, "{errors}");
    assert_eq!((errors[0].message(), errors[0].location()), ("type `Color` is an enum, and cannot have a check of its values", None));
}

#[test]
fn a_check_on_a_type_that_is_built_in() {
    for name in ["Int", "Float", "String", "Boolean", "ID", "__Type", "__TypeKind"] {
        let mut b = builder("type Query { a: Int }");
        let id = b.named(name);
        let _ = b.ty(id).check(even);
        let errors = b.build().unwrap_err();
        assert_eq!(errors.len(), 1, "{errors}");
        assert_eq!((errors[0].message(), errors[0].location()), (&*format!("type `{name}` is built in, and cannot have a check of its values"), None));
    }
}

/// That it is not defined is all that is wrong with a type that nothing defines.
#[test]
fn a_check_on_a_type_that_is_never_defined() {
    let mut b = builder("type Query {\n  a(b: Nowhere = 3): Int }");
    let id = b.named("Nowhere");
    let _ = b.ty(id).check(even);
    let errors = b.build().unwrap_err();
    assert_eq!(errors.len(), 1, "{errors}");
    let location = errors[0].location().unwrap();
    assert_eq!((errors[0].message(), location.line, location.column), ("type `Nowhere` is not defined", 2, 8));
}

/// A check may be given before the scalar is defined, and after, in code and in text.
#[test]
fn a_check_is_given_before_or_after_the_definition() {
    let text = "type Query { a(b: Even): Int } scalar Even".parse().unwrap();
    let orders: [fn(&mut SchemaBuilder, &Document); 4] = [
        |b, text| {
            let id = b.named("Even");
            let _ = b.ty(id).check(even);
            b.document(text);
        },
        |b, text| {
            let id = b.document(text).named("Even");
            let _ = b.ty(id).check(even);
        },
        |b, _| {
            let id = b.define(TypeKind::Scalar, "Even").check(even).id();
            b.define(TypeKind::Object, "Query").field("a", TypeRef::new(TypeId::INT)).argument("b", TypeRef::new(id));
        },
        |b, text| {
            let id = b.document(text).document(&"extend scalar Even @specifiedBy(url: \"https://example.com\")".parse().unwrap()).named("Even");
            let _ = b.ty(id).check(even).description("Even numbers");
        },
    ];
    for (number, order) in orders.into_iter().enumerate() {
        let mut b = Schema::builder();
        order(&mut b, &text);
        let schema = b.build().unwrap_or_else(|errors| panic!("{errors}"));
        let result = schema.coerce(&constant("3"), type_of(&schema, "Even"), &|_| None).map_err(|mismatch| mismatch.problem);
        assert_eq!(result, Err(ODD.to_owned()), "order {number}");
    }
}

// ---------------------------------------------------------------------------------------
// How often, how deep, and who shares it
// ---------------------------------------------------------------------------------------

/// A check may be costly: a value is handed to it once each time it is checked or made. How
/// often a default is while the schema is built does not grow with what fills it in.
#[test]
fn the_check_is_called_once_for_a_value() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = |text: &str| {
        let (mut b, count) = (builder(text), calls.clone());
        let id = b.named("Even");
        let _ = b.ty(id).check(move |value| {
            count.fetch_add(1, SeqCst);
            even(value)
        });
        b.build().unwrap_or_else(|errors| panic!("{errors}"))
    };
    let schema = counted(TYPES);
    calls.store(0, SeqCst);
    for (ty, text, times) in [("Even", "2", 1), ("[Even]", "2", 1), ("Tree", "{even: 2, evens: [2, 4], child: {even: 2}}", 4), ("Sure", "{even: 4}", 1)] {
        let (value, ty) = (constant(text), type_of(&schema, ty));
        schema.coerce(&value, ty, &|_| None).unwrap();
        assert_eq!(calls.swap(0, SeqCst), times, "`coerce` of {text}");
        schema.fits(&value, ty, false, &mut |_| Ok(())).unwrap();
        assert_eq!(calls.swap(0, SeqCst), times, "`fits` of {text}");
    }

    let filled_in = |uses: usize| {
        let fields: String = (0..uses).map(|number| format!("f{number}: Sure = {{}} ")).collect();
        counted(&format!("type Query {{ a: Int }} scalar Even input Sure {{ even: Even! = 2 }} input Uses {{ {fields} }}"));
        calls.swap(0, SeqCst)
    };
    assert_eq!(filled_in(1), filled_in(50));
}

/// A schema is shared by the threads that answer requests, and its checks with it.
#[test]
fn threads_share_the_checks() {
    let (schema, log) = checked();
    let ty = type_of(&schema, "[Even]");
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let schema = &schema;
            scope.spawn(move || {
                for number in 0..100 {
                    let value = Value::from(vec![2 * thread, number]);
                    assert_eq!(schema.coerce(&value, ty, &|_| None).is_ok(), number % 2 == 0);
                }
            });
        }
    });
    assert_eq!(log.take().len(), 4 * 100 * 2);
}

#[test]
fn a_clone_of_a_schema_keeps_its_checks() {
    let (schema, log) = checked();
    let clone = schema.clone();
    drop(schema);
    assert_eq!(said(&clone, &log, "3", "Even").0, Err(("3".to_owned(), ODD.to_owned())));
    assert_eq!(said(&clone, &log, "4", "Even"), (Ok(constant("4")), vec![constant("4")]));
}

/// A check is code, and nothing in the language says it.
#[test]
fn a_schema_prints_without_its_checks() {
    assert_eq!(checked().0.to_string(), TYPES.parse::<Schema>().unwrap().to_string());
}

/// What is given for a scalar nests no deeper than any value, lists around it included, and
/// the check does not see what does. (A document can write none that deep: its own levels
/// count.)
#[test]
fn a_value_that_is_too_deep_is_refused_before_the_check() {
    let (schema, log) = open();
    let nested = |levels: usize, around: fn(Value) -> Value| (0..levels).fold(Value::from(1), |value, _| around(value));
    let list: fn(Value) -> Value = |value| Value::List(vec![value]);
    let object: fn(Value) -> Value = |value| Value::Object(vec![("a".into(), value)]);
    let given = |value: &Value, ty: &str| {
        let ty = type_of(&schema, ty);
        let problem = |(result, handed): (Result<Value, Wrong>, Vec<Value>)| (result.map_err(|(_, problem)| problem), handed);
        let own = problem(both(&schema, &log, value, ty, |_| String::new()));
        assert_eq!(problem(both(&schema, &log, Json(value), ty, |_| String::new())), own);
        own
    };
    let too_deep = || (Err("the value nests deeper than 128 levels".to_owned()), Vec::new());
    for around in [list, object] {
        let deepest = nested(Value::MAX_DEPTH, around);
        assert_eq!(given(&deepest, "S"), (Ok(deepest.clone()), vec![deepest]));
        assert_eq!(given(&nested(Value::MAX_DEPTH + 1, around), "S"), too_deep());
    }
    // The list that one value is taken as is a level too.
    let within = nested(Value::MAX_DEPTH - 1, object);
    assert_eq!(given(&within, "[S]"), (Ok(list(within.clone())), vec![within]));
    assert_eq!(given(&nested(Value::MAX_DEPTH, object), "[S]"), too_deep());
}
