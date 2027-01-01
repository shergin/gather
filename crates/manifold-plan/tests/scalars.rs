//! Leaves with values of their own: scalars whose values a schema checks, from a request
//! through the service to the field, and enums, whose values a plan holds kernels to.

mod common;
mod plan_kit;

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use common::point_into;
use manifold_engine::{ErrorKind, Plan, Request, Response};
use manifold_plan::*;
use manifold_schema::{Schema, Value};
use manifold_syntax::Location;
use plan_kit::*;

// ---- Helpers ----------------------------------------------------------------------------

/// `Even` takes even integers, and `Span` an object whose `from` is not past its `to`.
const SCHEMA: &str = "
    scalar Even
    scalar Span
    input Filter { even: Even span: Span text: String }
    type Query { half(of: Even): String sum(of: [Even!]): String find(filter: Filter): String must(in: Span): String! usual(of: Even = 8): String self: Query a: Int }";

fn even(value: &Value) -> Result<(), String> {
    match value.as_i32() {
        Some(number) if number % 2 == 0 => Ok(()),
        _ => Err("it is not an even integer".to_owned()),
    }
}

fn span(value: &Value) -> Result<(), String> {
    match ["from", "to"].map(|name| value.get(name).and_then(Value::as_i32)) {
        [Some(from), Some(to)] if from <= to => Ok(()),
        _ => Err(format!("`{value}` is not a span")),
    }
}

/// The schema with its checks, and a count of the calls of both.
fn checked() -> (Schema, Arc<AtomicUsize>) {
    let (mut b, checks) = (Schema::builder(), Arc::new(AtomicUsize::new(0)));
    b.document(&SCHEMA.parse().unwrap());
    for (name, check) in [("Even", even as fn(&Value) -> Result<(), String>), ("Span", span)] {
        let (id, checks) = (b.named(name), checks.clone());
        let _ = b.ty(id).check(move |value| {
            checks.fetch_add(1, SeqCst);
            check(value)
        });
    }
    (b.build().unwrap_or_else(|errors| panic!("{errors}")), checks)
}

/// Kernels that answer with their arguments and count their calls, and a service over them.
struct Served {
    service: Service,
    calls: Arc<AtomicUsize>,
    checks: Arc<AtomicUsize>,
}

fn served() -> Served {
    let (schema, checks) = checked();
    let calls = Arc::new(AtomicUsize::new(0));
    let fields = ["Query.half", "Query.sum", "Query.find", "Query.must", "Query.usual"].map(|field| {
        let calls = calls.clone();
        let answer: Answer = Arc::new(move |_| {
            calls.fetch_add(1, SeqCst);
            Give::Arguments
        });
        (field, answer)
    });
    let service = Service::builder(Kit::of(schema, fields).pure).query(own_root()).build().unwrap_or_else(|errors| panic!("{errors}"));
    checks.store(0, SeqCst);
    Served { service, calls, checks }
}

impl Served {
    fn execute(&self, text: &str, variables: &str) -> Reply {
        block_on(self.service.execute(text, None, Some(variables), Request::default()))
    }

    /// The step a request is refused at, and its errors. No kernel is called for it.
    #[track_caller]
    fn refusal(&self, text: &str, variables: &str) -> Refusal {
        self.calls.store(0, SeqCst);
        let Reply::Refused(refusal) = self.execute(text, variables) else { panic!("this is answered:\n{text}\nwith {variables}") };
        assert_eq!(self.calls.load(SeqCst), 0, "something ran");
        refusal
    }

    #[track_caller]
    fn response(&self, text: &str, variables: &str) -> Response {
        match self.execute(text, variables) {
            Reply::Answered(response) => response,
            Reply::Refused(refusal) => panic!("this is refused: {refusal:?}\n{text}\nwith {variables}"),
        }
    }

    /// The data of a request for which nothing fails.
    #[track_caller]
    fn data(&self, text: &str, variables: &str) -> String {
        let response = self.response(text, variables);
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        String::from_utf8(response.data).unwrap()
    }
}

/// The request is refused for its variables with these errors, each the place in the document
/// that starts with `at` and a message. Reading the variables by themselves says the same.
#[track_caller]
fn refuses_variables(text: &str, variables: &str, expected: &[(&str, &str)]) {
    let served = served();
    let Refusal { step, errors } = served.refusal(text, variables);
    assert_eq!(step, Step::Variables);
    let expected: Vec<(Option<Location>, &str)> =
        expected.iter().map(|(at, message)| (Some(Location::of(text, text.find(at).expect("the place is in the document") as u32)), *message)).collect();
    assert_eq!(errors.iter().map(|error| (error.location(), error.message())).collect::<Vec<_>>(), expected);
    let plan = served.service.prepare(text, None).unwrap();
    assert_eq!(VariableSet::read(served.service.schema(), plan.variables(), variables), Err(errors));
}

/// The document is refused with one error, of which `at` is the part of the document and
/// `message` the message.
#[track_caller]
fn refuses_document(text: &str, at: &str, message: &str) {
    let Refusal { step, errors } = served().refusal(text, "null");
    let [error] = &errors[..] else { panic!("{errors}") };
    assert_eq!((step, error.message()), (Step::Validation, message));
    let span = error.span().expect("the error has a place");
    assert_eq!(&text[span.start as usize..span.end as usize], at);
    point_into(&errors, text);
}

// ---- Checked scalars in variables -------------------------------------------------------

#[test]
fn a_variable_that_the_check_takes() {
    let served = served();
    assert_eq!(served.data("query ($n: Even) { half(of: $n) }", r#"{"n": 4}"#), r#"{"half":"of=4"}"#);
    // An integer is one however JSON writes it.
    assert_eq!(served.data("query ($n: Even) { half(of: $n) }", r#"{"n": 4.0}"#), r#"{"half":"of=4"}"#);
    assert_eq!(served.data("query ($n: Even) { half(of: $n) }", r#"{"n": null}"#), r#"{"half":"of=null"}"#);
    assert_eq!(served.data("query ($n: [Even!]) { sum(of: $n) }", r#"{"n": 4}"#), r#"{"sum":"of=[4]"}"#);
    let text = "query ($filter: Filter) { find(filter: $filter) }";
    let given = r#"{"filter": {"span": {"to": 2, "from": 1}, "even": 0}}"#;
    assert_eq!(served.data(text, given), r#"{"find":"filter={even: 0, span: {to: 2, from: 1}}"}"#);
}

/// The request is refused before anything runs, for each variable by itself, at its
/// definition.
#[test]
fn a_variable_that_the_check_refuses() {
    let odd = "it is not an even integer";
    refuses_variables("query ($n: Even) { half(of: $n) }", r#"{"n": 3}"#, &[("$n: Even", &format!("variable `$n`: `3` is not a value of `Even`: {odd}"))]);
    refuses_variables("query ($n: Even!) {\n  half(of: $n) }", r#"{"n": "4"}"#, &[("$n: Even!", &format!("variable `$n`: `\"4\"` is not a value of `Even!`: {odd}"))]);
    refuses_variables("query ($n: [Even!]) { sum(of: $n) }", r#"{"n": [2, 3]}"#, &[("$n", &format!("variable `$n`: `[2, 3]` is not a value of `[Even!]`: in item 2, {odd}"))]);
    let text = "query (\n  $filter: Filter\n  $n: Even\n  $ok: Even\n  $span: Span) { find(filter: $filter) a: half(of: $n) b: half(of: $ok) must(in: $span) }";
    refuses_variables(
        text,
        r#"{"filter": {"even": 1}, "n": 5, "ok": 6, "span": {"from": 2, "to": 1}}"#,
        &[
            ("$filter: Filter", &format!("variable `$filter`: `{{even: 1}}` is not a value of `Filter`: in field `even`, {odd}")),
            ("$n: Even", &format!("variable `$n`: `5` is not a value of `Even`: {odd}")),
            ("$span: Span", "variable `$span`: `{from: 2, to: 1}` is not a value of `Span`: `{from: 2, to: 1}` is not a span"),
        ],
    );
}

/// A check is handed what a request gives for a variable as it is made: a number as its text
/// and an object with its fields in their order.
#[test]
fn the_check_is_handed_what_a_request_gives() {
    let (mut b, handed) = (Schema::builder(), Arc::new(Mutex::new(Vec::new())));
    b.document(&"scalar Any type Query { f(a: Any): String }".parse().unwrap());
    let (id, log) = (b.named("Any"), handed.clone());
    let _ = b.ty(id).check(move |value| {
        log.lock().unwrap().push(value.clone());
        Ok(())
    });
    let kit = Kit::of(b.build().unwrap(), [("Query.f", always(Give::Arguments))]);
    let plan = kit.plan("query ($a: Any) { f(a: $a) }");
    for (json, expected) in [
        ("1.50", Value::Float("1.50".into())),
        ("99999999999999999999", Value::Int("99999999999999999999".into())),
        (r#""RED""#, Value::from("RED")),
        (r#"{"b": [1, null], "a": true}"#, Value::Object(vec![("b".into(), Value::List(vec![Value::from(1), Value::Null])), ("a".into(), Value::from(true))])),
    ] {
        kit.variables(&plan, &format!(r#"{{"a": {json}}}"#));
        assert_eq!(std::mem::take(&mut *handed.lock().unwrap()), [expected]);
    }
}

// ---- Checked scalars in documents -------------------------------------------------------

/// What a document writes is checked with the document, and the error is at the value that is
/// wrong, also inside another and as the default of a variable.
#[test]
fn a_literal_that_the_check_refuses() {
    let odd = "it is not an even integer";
    refuses_document("{ a\n  half(of: 3) }", "3", &format!("`3` is not a value of `Even`: {odd}"));
    refuses_document("{ half(of: \"4\") }", "\"4\"", &format!("`\"4\"` is not a value of `Even`: {odd}"));
    refuses_document("{ sum(of: [2, 5]) }", "5", &format!("`[2, 5]` is not a value of `[Even!]`: in item 2, {odd}"));
    refuses_document("{ find(filter: {text: \"x\", even: 7}) }", "7", &format!("`{{text: \"x\", even: 7}}` is not a value of `Filter`: in field `even`, {odd}"));
    refuses_document("{ must(in: {from: 2, to: 1}) }", "{from: 2, to: 1}", "`{from: 2, to: 1}` is not a value of `Span`: `{from: 2, to: 1}` is not a span");
    refuses_document("query ($n: Even = 9) { half(of: $n) }", "9", &format!("`9` is not a value of `Even`: {odd}"));
    // What stands beside a variable does not wait for it.
    refuses_document("query ($n: Even) { sum(of: [2, 3]) half(of: $n) }", "3", &format!("`[2, 3]` is not a value of `[Even!]`: in item 2, {odd}"));
}

/// A value with a variable inside it is whole when the operation runs, and is then an error
/// of the field, like any other argument that cannot be made. The kernel is not called.
#[test]
fn a_value_that_a_variable_makes_wrong_fails_its_field() {
    let served = served();
    let text = "query ($to: Int) { a find(filter: {span: {from: 3, to: $to}}) }";
    assert_eq!(served.data(text, r#"{"to": 4}"#), r#"{"a":1,"find":"filter={span: {from: 3, to: 4}}"}"#);
    for (variables, made) in [(r#"{"to": 1}"#, "{from: 3, to: 1}"), (r#"{"to": null}"#, "{from: 3, to: null}"), ("{}", "{from: 3}")] {
        served.calls.store(0, SeqCst);
        let response = served.response(text, variables);
        assert_eq!(std::str::from_utf8(&response.data), Ok(r#"{"a":1,"find":null}"#));
        let [error] = &response.errors[..] else { panic!("{:?}", response.errors) };
        assert_eq!((error.kind, &*error.path_json()), (ErrorKind::Failed, r#"["find"]"#));
        assert_eq!(error.message, format!("argument `filter`: in field `span`, `{made}` is not a span"));
        assert_eq!(served.calls.load(SeqCst), 0);
    }
    // Where the field has no null, the error goes up.
    let response = served.response("query ($to: Int) { self { must(in: {from: 3, to: $to}) } a }", r#"{"to": 1}"#);
    assert_eq!(std::str::from_utf8(&response.data), Ok(r#"{"self":null,"a":1}"#));
    let [error] = &response.errors[..] else { panic!("{:?}", response.errors) };
    assert_eq!((error.kind, &*error.message, &*error.path_json()), (ErrorKind::Failed, "argument `in`: `{from: 3, to: 1}` is not a span", r#"["self","must"]"#));
}

/// What cannot change is checked for a plan and not for a request, and the value of a variable
/// once for a request, wherever it is given.
#[test]
fn the_check_is_not_called_for_what_was_checked() {
    let served = served();
    let checks = |text: &str, variables: &str| {
        served.data(text, variables);
        served.checks.swap(0, SeqCst)
    };
    for text in ["{ half(of: 2) sum(of: [2, 4]) }", "{ usual }", "{ usual(of: 2) }"] {
        let _ = checks(text, "null");
        assert_eq!(checks(text, "null"), 0, "{text}");
    }
    let text = "query ($n: Even! = 2) { half(of: $n) usual(of: $n) sum(of: [$n, $n]) find(filter: {even: $n}) }";
    let _ = checks(text, "null");
    assert_eq!(checks(text, r#"{"n": 6}"#), 1);
    assert_eq!(checks(text, "null"), 1);
    let text = "query ($to: Int) { must(in: {from: 1, to: $to}) }";
    let _ = checks(text, r#"{"to": 6}"#);
    assert_eq!(checks(text, r#"{"to": 6}"#), 1);
}

// ---- Enums in plans ---------------------------------------------------------------------

const COLORS: &str = "
    enum Color { RED GREEN }
    enum Day { MON TUE }
    interface Painted { color: Color! }
    type Wall implements Painted { color: Color! next: Wall }
    type Door implements Painted { color: Color! day: Day }
    type Query { color: Color colors: [Color!]! grid: [[Color]!] day: Day wall: Wall painted: [Painted!] self: Query a: Int }";

fn names(names: &[&str]) -> Give {
    Give::List(names.iter().map(|name| Give::Text((*name).to_owned())).collect())
}

/// An enum is one type of a plan at every position a field of it is planned at, through
/// fragments too, and under any wrappers.
#[test]
fn a_plan_says_the_enum_of_a_field() {
    let kit = Kit::new(COLORS);
    let text = "{ color colors grid day other: color wall { ...F } painted { ...F } } fragment F on Painted { color ... on Wall { next { color } } ... on Door { day } }";
    let expected = "
P0 Query
  color: Color  Query.color
  colors: [Color!]!  Query.colors
  grid: [[Color]!]  Query.grid
  day: Day  Query.day
  other: Color  Query.color
  wall: Object  Query.wall -> P1
  painted: [Object!]  Query.painted -> P3, P4
P1 Wall
  color: Color!  Wall.color
  next: Object  Wall.next -> P2
P2 Wall
  color: Color!  Wall.color
P3 Wall
  color: Color!  Wall.color
  next: Object  Wall.next -> P2
P4 Door
  color: Color!  Door.color
  day: Day  Door.day
";
    assert_eq!(kit.printed(text), expected.trim_start());
    let data = r#"{"color":"RED","colors":["RED"],"grid":[["RED"]],"day":"MON","other":"RED","wall":{"color":"RED","next":{"color":"RED"}},"painted":[{"color":"RED","next":{"color":"RED"}},{"color":"RED","day":"MON"}]}"#;
    assert_eq!(kit.data(text, "{}"), data);
}

/// Every value of an enum is one, at any place in a list.
#[test]
fn names_that_the_enum_has() {
    let special = [
        ("Query.color", always(Give::Text("GREEN".into()))),
        ("Query.colors", always(names(&["GREEN", "RED"]))),
        ("Query.grid", always(Give::List(vec![names(&["RED"]), Give::List(vec![Give::Null])]))),
    ];
    let kit = Kit::of(COLORS.parse().unwrap(), special);
    assert_eq!(kit.data("{ color colors grid }", "{}"), r#"{"color":"GREEN","colors":["GREEN","RED"],"grid":[["RED"],[null]]}"#);
}

/// A name that the enum has not fails the field it is written for, or its item, and a null
/// goes up from there as from any failure.
#[test]
fn a_name_that_the_enum_has_not() {
    let special = [
        ("Query.color", always(Give::Text("red".into()))),
        ("Query.colors", always(names(&["RED", "BLUE"]))),
        ("Query.grid", always(Give::List(vec![names(&["RED", "", "GREEN"]), names(&["GREEN"])]))),
        // A value of another enum of the same plan.
        ("Query.day", always(Give::Text("GREEN".into()))),
        ("Wall.color", always(Give::Text("MON".into()))),
    ];
    let kit = Kit::of(COLORS.parse().unwrap(), special);
    let answered = kit.answer("{ self { color day grid } wall { color } }", "{}");
    assert_eq!(answered.data, r#"{"self":{"color":null,"day":null,"grid":[["RED",null,"GREEN"],["GREEN"]]},"wall":null}"#);
    let expected = [
        r#"the resolver returned `red`, and `Color` has no such value at ["self","color"]"#,
        r#"the resolver returned `GREEN`, and `Day` has no such value at ["self","day"]"#,
        r#"the resolver returned ``, and `Color` has no such value at ["self","grid",0,1]"#,
        r#"the resolver returned `MON`, and `Color` has no such value at ["wall","color"]"#,
    ];
    assert_eq!(answered.errors, expected);
    let answered = kit.answer("{ colors }", "{}");
    assert_eq!((&*answered.data, &answered.errors[..]), ("null", &[r#"the resolver returned `BLUE`, and `Color` has no such value at ["colors",1]"#.to_owned()][..]));
}

/// It is a mistake of the resolver, and so is a value that is no name.
#[test]
fn what_is_not_a_name() {
    for (give, message) in [
        (Give::Int(1), "the resolver returned an integer where the field is declared as `Color`"),
        (Give::Boolean(true), "the resolver returned a boolean where the field is declared as `Color`"),
        (Give::Text("BLUE".into()), "the resolver returned `BLUE`, and `Color` has no such value"),
    ] {
        let kit = Kit::of(COLORS.parse().unwrap(), [("Query.color", always(give))]);
        let service = Service::builder(kit.pure).query(own_root()).build().unwrap();
        let Reply::Answered(response) = block_on(service.execute("{ color a }", None, None, Request::default())) else { panic!("the request is right") };
        assert_eq!(std::str::from_utf8(&response.data), Ok(r#"{"color":null,"a":1}"#));
        let [error] = &response.errors[..] else { panic!("{:?}", response.errors) };
        assert_eq!((error.kind, &*error.message, &*error.path_json()), (ErrorKind::Mistake, message, r#"["color"]"#));
    }
}

/// One map plans many operations, and what an enum is in one plan is not mixed up with what
/// it is in another.
#[test]
fn plans_of_one_map_number_their_enums_apart() {
    let kit = Kit::new(COLORS);
    let texts = [("{ color day }", r#"{"color":"RED","day":"MON"}"#), ("{ day color }", r#"{"day":"MON","color":"RED"}"#), ("{ day }", r#"{"day":"MON"}"#), ("{ a }", r#"{"a":1}"#)];
    let plans = texts.map(|(text, _)| kit.plan(text));
    for _ in 0..2 {
        for (plan, (text, data)) in plans.iter().zip(texts) {
            let answered = kit.execute(&kit.pure, plan, "{}");
            assert_eq!((&*answered.data, answered.errors.len()), (data, 0), "{text}");
        }
    }
}

// ---- The enums of introspection ---------------------------------------------------------

/// The fields of introspection that are enums are planned as enums, and answer with every
/// value the specification has for them: a schema here has every kind of type, and a
/// directive for every location.
#[test]
fn the_enums_of_introspection() {
    let schema: Schema = "type Query { a: Int }".parse().unwrap();
    let locations: Vec<String> = schema.type_named("__DirectiveLocation").unwrap().values().iter().map(|value| value.name().to_owned()).collect();
    assert!(locations.len() >= 19, "{locations:?}");
    let kit = Kit::new(&format!(
        "type Query implements I {{ a: Int all(in: In): [Any!]! e: E s: S }} interface I {{ a: Int }} union Any = Query enum E {{ A }} scalar S input In {{ a: Int }} directive @all on {}",
        locations.join(" | ")
    ));
    let text = "{ __schema { types { kind name } directives { name locations } } all: __type(name: \"Query\") { fields { name type { kind ofType { kind ofType { kind } } } } } }";
    let printed = kit.plan(text).to_string();
    assert_eq!(printed.matches(": __TypeKind!  ").count(), 4, "{printed}");
    assert_eq!(printed.matches("locations: [__DirectiveLocation!]!  ").count(), 1, "{printed}");
    let data = kit.data(text, "{}");
    for (name, kind) in [("Query", "OBJECT"), ("I", "INTERFACE"), ("Any", "UNION"), ("E", "ENUM"), ("S", "SCALAR"), ("In", "INPUT_OBJECT")] {
        assert!(data.contains(&format!(r#"{{"kind":"{kind}","name":"{name}"}}"#)), "{name} is not {kind} in {data}");
    }
    assert!(data.contains(r#"{"name":"all","type":{"kind":"NON_NULL","ofType":{"kind":"LIST","ofType":{"kind":"NON_NULL"}}}}"#), "{data}");
    let all = format!(r#"{{"name":"all","locations":["{}"]}}"#, locations.join(r#"",""#));
    assert!(data.contains(&all), "{all} is not in {data}");
}

// ---- How many enums a plan takes --------------------------------------------------------

/// A schema whose query type has a field of each of `count` enums.
fn many_enums(count: usize) -> Kit {
    let fields: String = (0..count).map(|number| format!("f{number}: E{number} ")).collect();
    let enums: String = (0..count).map(|number| format!("enum E{number} {{ V{number} }} ")).collect();
    Kit::new(&format!("type Query {{ self: Query {fields} }} {enums}"))
}

/// An operation selects fields of as many enums as a plan has room for, however often, and
/// one more is an error at its field and not a panic.
#[test]
fn as_many_enums_as_a_plan_has_room_for() {
    let kit = many_enums(Plan::MAX_ENUMERATIONS + 1);
    let last = Plan::MAX_ENUMERATIONS;
    let most: String = (0..last).map(|number| format!("f{number} ")).collect();
    // Those that the plan has are taken when there is no room for another.
    let answered = kit.answer(&format!("{{ {most} self {{ again: f0 f{} }} }}", last - 1), "{}");
    assert_eq!(answered.errors, [""; 0]);
    let end = format!(r#""f{0}":"V{0}","self":{{"again":"V0","f{0}":"V{0}"}}}}"#, last - 1);
    assert!(answered.data.ends_with(&end), "{}", &answered.data[answered.data.len() - 100..]);

    let text = format!("{{ {most}\n  f{last} }}");
    let error = kit.try_plan(&text).expect_err("there is no room for another enum");
    assert_eq!(error.message(), format!("field `f{last}` is of enum `E{last}`, and a plan takes fields of at most 8192 enums"));
    assert_eq!(error.location(), Some(Location { line: 2, column: 3 }));
    let service = Service::builder(kit.pure).query(own_root()).build().unwrap();
    let Reply::Refused(refusal) = block_on(service.execute(&text, None, None, Request::default())) else { panic!("it runs") };
    assert_eq!((refusal.step, refusal.errors.len(), &refusal.errors[0]), (Step::Planning, 1, &error));
}

/// Fields of one enum are of one type of the plan, so there may be more of them than a plan
/// has room for enums.
#[test]
fn an_enum_is_declared_once_however_often_it_is_selected() {
    let kit = Kit::new(COLORS);
    let fields: String = (0..=Plan::MAX_ENUMERATIONS).map(|number| format!("f{number}: color ")).collect();
    let data = kit.data(&format!("{{ {fields} }}"), "{}");
    assert_eq!(data.matches(r#":"RED""#).count(), Plan::MAX_ENUMERATIONS + 1);
}
