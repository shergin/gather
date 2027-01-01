//! Leaves with values of their own, end to end: enums, whose names resolvers return and
//! requests give, and scalars that the schema checks.

mod schema_kit;

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use manifold::data::TypeKind;
use manifold::*;
use schema_kit::*;

struct Query {
    /// What the resolvers of an enum return.
    name: &'static str,
}

/// A service whose resolvers return `name` for `enum Color { RED GREEN }`, in every form that
/// a leaf is returned in. `a` is always 1.
fn returning(name: &'static str) -> Service {
    async fn later(query: &Query) -> String {
        Pause(2).await;
        query.name.to_owned()
    }
    async fn batch(queries: Vec<&Query>) -> Vec<&'static str> {
        queries.iter().map(|query| query.name).collect()
    }
    let mut b = Schema::builder();
    let query = b.object::<Query>("Query");
    let color = b.enumeration("Color", ["RED", "GREEN"]);
    b.field(query, "lent", color, by_ref(|query: &Query| query.name));
    b.field(query, "owned", color, |query: &Query| query.name.to_owned());
    b.field(query, "maybe", color, |query: &Query| Some(query.name));
    b.field(query, "none", color, |_: &Query| None::<&'static str>);
    b.field(query, "list", color.non_null().list(), |query: &Query| vec!["RED".to_owned(), query.name.to_owned()]);
    b.field(query, "holes", color.list(), |query: &Query| vec![Some(query.name), None, Some("GREEN")]);
    b.field(query, "later", color, later);
    b.field(query, "batch", color, batch);
    b.field(query, "must", color.non_null(), |query: &Query| query.name);
    b.field(query, "a", INT, |_: &Query| 1);
    service(b, Query { name })
}

// ---- Enums ------------------------------------------------------------------------------

#[test]
fn resolvers_return_the_names_of_an_enum() {
    for name in ["RED", "GREEN"] {
        let expected = format!(
            r#"{{"lent":"{name}","owned":"{name}","maybe":"{name}","none":null,"list":["RED","{name}"],"holes":["{name}",null,"GREEN"],"later":"{name}","batch":"{name}","must":"{name}"}}"#
        );
        data(&returning(name), "{ lent owned maybe none list holes later batch must }", &expected);
    }
}

/// A name that the enum has not is an error where it stands, whatever it was returned as, and
/// a null goes up from there.
#[test]
fn a_name_that_the_enum_has_not_is_an_error_of_the_field() {
    let wrong = "the resolver returned `BLUE`, and `Color` has no such value";
    let service = returning("BLUE");
    for field in ["lent", "owned", "maybe", "later", "batch"] {
        fails(&service, &format!("{{ {field} a }}"), &[(wrong, 3, &format!(r#"["{field}"]"#))], &format!(r#"{{"{field}":null,"a":1}}"#));
    }
    fails(&service, "{ list a }", &[(wrong, 3, r#"["list",1]"#)], r#"{"list":null,"a":1}"#);
    fails(&service, "{ holes a }", &[(wrong, 3, r#"["holes",0]"#)], r#"{"holes":[null,null,"GREEN"],"a":1}"#);
    fails(&service, "{ a must }", &[(wrong, 5, r#"["must"]"#)], "null");

    // A name is one letter for letter.
    let wrong = "the resolver returned `red`, and `Color` has no such value";
    fails(&returning("red"), "{ owned }", &[(wrong, 3, r#"["owned"]"#)], r#"{"owned":null}"#);
}

/// The error is told from a failure of the resolver by its kind.
#[test]
fn a_wrong_name_is_a_mistake_of_the_resolver() {
    let service = returning("BLUE");
    let Reply::Answered(response) = block_on(service.execute("{ owned }", None, None, Request::default())) else { panic!("the request is right") };
    assert_eq!(response.errors.iter().map(|error| error.kind).collect::<Vec<_>>(), [ErrorKind::Mistake]);
}

/// An enum as an argument is a name in the document and a string in JSON, and the resolver
/// reads the name.
#[test]
fn an_enum_as_an_argument() {
    let mut b = Schema::builder();
    let query = b.object::<Query>("Query");
    let color = b.enumeration("Color", ["RED", "GREEN"]);
    let same = |_: &Query, Args(given): Args<ArgumentSet>| given.get("of").and_then(Value::as_enum).map(str::to_owned);
    b.field(query, "same", color, same).argument_or("of", color, Value::enumeration("GREEN"));
    let service = service(b, Query { name: "" });
    data(&service, "{ a: same b: same(of: RED) c: same(of: null) }", r#"{"a":"GREEN","b":"RED","c":null}"#);
    let document = "query ($of: Color) { same(of: $of) }";
    let given = |variables: &str| ask_with(&service, document, Some(variables), Request::default());
    assert_eq!(given(r#"{"of": "RED"}"#), r#"{"data":{"same":"RED"}}"#);
    assert_eq!(given("{}"), r#"{"data":{"same":"GREEN"}}"#);
    let refused = "variable `$of`: `\\\"BLUE\\\"` is not a value of `Color`: `Color` has no value `BLUE`";
    assert_eq!(given(r#"{"of": "BLUE"}"#), format!(r#"{{"errors":[{{"message":"{refused}","locations":[{{"line":1,"column":8}}]}}]}}"#));
    let refused = "`BLUE` is not a value of `Color`: `Color` has no value `BLUE`";
    assert_eq!(ask(&service, "{ same(of: BLUE) }"), format!(r#"{{"errors":[{{"message":"{refused}","locations":[{{"line":1,"column":12}}]}}]}}"#));
}

// ---- Checked scalars --------------------------------------------------------------------

/// How often the resolver of [`dated`] ran.
static RAN: AtomicUsize = AtomicUsize::new(0);

/// `Query { on(date: Date = "1970-01-01", dates: [Date!]): String }`, where a date is ten
/// characters long.
fn dated() -> SchemaBuilder {
    let mut b = Schema::builder();
    let query = b.object::<Query>("Query");
    let date = b.scalar("Date");
    let _ = b.data().ty(date.id()).check(|value| match value.as_str() {
        Some(text) if text.len() == 10 => Ok(()),
        _ => Err("a date is written `YYYY-MM-DD`".to_owned()),
    });
    let on = |_: &Query, Args(given): Args<ArgumentSet>| {
        RAN.fetch_add(1, SeqCst);
        given.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join(" ").replace('"', "")
    };
    b.field(query, "on", STRING, on).argument_or("date", date, "1970-01-01").argument("dates", date.non_null().list());
    b
}

#[test]
fn a_checked_scalar_as_an_argument() {
    let service = service(dated(), Query { name: "" });
    data(&service, r#"{ a: on b: on(date: "2026-12-30") c: on(date: null) }"#, r#"{"a":"date=1970-01-01","b":"date=2026-12-30","c":"date=null"}"#);
    let document = "query ($date: Date, $dates: [Date!]) { on(date: $date, dates: $dates) }";
    let given = |variables: &str| ask_with(&service, document, Some(variables), Request::default());
    assert_eq!(given(r#"{"date": "2026-12-30", "dates": "2026-12-31"}"#), r#"{"data":{"on":"date=2026-12-30 dates=[2026-12-31]"}}"#);

    let ran = RAN.load(SeqCst);
    let refused = |message: &str, column: usize| format!(r#"{{"errors":[{{"message":"{message}","locations":[{{"line":1,"column":{column}}}]}}]}}"#);
    let why = "a date is written `YYYY-MM-DD`";
    assert_eq!(ask(&service, r#"{ on(date: "today") }"#), refused(&format!(r#"`\"today\"` is not a value of `Date`: {why}"#), 12));
    assert_eq!(ask(&service, "{ on(date: 20261230) }"), refused(&format!("`20261230` is not a value of `Date`: {why}"), 12));
    assert_eq!(given(r#"{"date": "today"}"#), refused(&format!(r#"variable `$date`: `\"today\"` is not a value of `Date`: {why}"#), 8));
    let dates = format!(r#"variable `$dates`: `[\"2026-12-30\", 1]` is not a value of `[Date!]`: in item 2, {why}"#);
    assert_eq!(given(r#"{"dates": ["2026-12-30", 1]}"#), refused(&dates, 21));
    assert_eq!(RAN.load(SeqCst), ran, "a request that is refused runs nothing");
}

/// What code says of the schema is held to the check when it is built.
#[test]
fn a_default_that_the_check_refuses_is_not_built() {
    let mut b = dated();
    let date = b.data().named("Date");
    b.data().define(TypeKind::InputObject, "Period").input_field("since", data::TypeRef::new(date)).default_value("now");
    let expected = r#"the default of input field `Period.since` is `"now"`, which is not a value of `Date`: a date is written `YYYY-MM-DD`"#;
    assert_eq!(schema_errors(b), [expected]);
}
