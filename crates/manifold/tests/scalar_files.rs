//! The scalars of this library behind a schema of files: what the files say of a scalar is what a client
//! sees, and the code says what its values are.

mod files_kit;
mod scalar_kit;

use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, TimeDelta, Utc};
use files_kit::from;
use jiff::Timestamp;
use manifold::*;
use rust_decimal::Decimal;
use scalar_kit::{ask, ask_with, built, data, schema_errors, service};
use url::Url;
use uuid::Uuid;

const NO_TIME: &str = "it is not a time with its offset, such as `2027-01-02T15:04:05Z`";

#[derive(Object)]
struct Query;

#[resolvers]
impl Query {
    fn same(&self, value: DateTime<Utc>) -> Option<DateTime<Utc>> {
        Some(value)
    }

    fn at(&self, value: Option<Timestamp>) -> Option<Timestamp> {
        value
    }
}

/// The schema of `Query` in a file, with its scalar called `name` and defined as `scalar`.
fn text(name: &str, scalar: &str) -> String {
    format!("type Query {{\n  same(value: {name}!): {name}\n  at(value: {name}): {name}\n}}\n{scalar}")
}

/// Its description and where it is specified, as the schema has them.
#[track_caller]
fn said(service: &Service, name: &str, expected: &str) {
    data(service, &format!("{{ __type(name: \"{name}\") {{ name description specifiedByURL }} }}"), &format!(r#"{{"__type":{{"name":"{name}",{expected}}}}}"#));
}

/// The files need not say of the scalar what the library does. Nothing is added to what they say.
#[test]
fn what_the_files_say_of_a_scalar() {
    for (scalar, expected) in [
        ("scalar Time", r#""description":null,"specifiedByURL":null"#),
        ("\"When.\"\nscalar Time", r#""description":"When.","specifiedByURL":null"#),
        (r#"scalar Time @specifiedBy(url: "https://example.com/time")"#, r#""description":null,"specifiedByURL":"https://example.com/time""#),
        (
            r#"scalar Time @specifiedBy(url: "https://scalars.graphql.org/chillicream/date-time")"#,
            r#""description":null,"specifiedByURL":"https://scalars.graphql.org/chillicream/date-time""#,
        ),
        ("scalar Time\nextend scalar Time @specifiedBy(url: \"https://example.com/time\")", r#""description":null,"specifiedByURL":"https://example.com/time""#),
    ] {
        let mut b = from(&text("Time", scalar));
        b.register::<Query>();
        let schema = built(b);
        assert!(!schema.definition().to_string().contains("RFC 3339"), "{}", schema.definition());
        let service = scalar_kit::serve(schema.serve().query(Query));
        said(&service, "Time", expected);
        // The values are what the code says all the same, and two Rust types may have them.
        data(&service, r#"{ same(value: "2027-01-02t16:04:05+01:00") at }"#, r#"{"same":"2027-01-02T15:04:05Z","at":null}"#);
        let refused = ask(&service, r#"{ same(value: "today") }"#);
        assert!(refused.contains(NO_TIME) && !refused.contains("\"data\""), "{refused}");
        let refused = ask_with(&service, "query($v: Time) { at(value: $v) }", Some(r#"{"v":1798902245}"#), Request::default());
        assert!(refused.contains(NO_TIME) && !refused.contains("\"data\""), "{refused}");
    }
}

/// A file that has another name for the scalar. The code is told of it, once for all its Rust types, or
/// does not fit, and then it is said how to tell it.
#[test]
fn files_with_another_name() {
    let file = text("DateTime", "\"When.\"\nscalar DateTime");
    let mut b = from(&file);
    b.register_scalar_as::<DateTime<Utc>>("DateTime");
    b.register::<Query>();
    let named = service(b, Query);
    said(&named, "DateTime", r#""description":"When.","specifiedByURL":null"#);
    let document = "query($v: DateTime!) { same(value: $v) at(value: $v) }";
    let reply = ask_with(&named, document, Some(r#"{"v":"2027-01-02T15:04:05Z"}"#), Request::default());
    assert_eq!(reply, r#"{"data":{"same":"2027-01-02T15:04:05Z","at":"2027-01-02T15:04:05Z"}}"#);

    let mut b = from(&file);
    b.register::<Query>();
    assert_eq!(
        schema_errors(b),
        [
            "argument `Query.at(value:)` is of type `DateTime` in the schema, and of type `Time` in the code, in schema.graphql at line 3, column 6",
            "argument `Query.same(value:)` is of type `DateTime!` in the schema, and of type `Time!` in the code, in schema.graphql at line 2, column 8",
            "field `Query.at` is of type `DateTime` in the schema, and of type `Time` in the code, in schema.graphql at line 3, column 3",
            "field `Query.same` is of type `DateTime` in the schema, and of type `Time` in the code, in schema.graphql at line 2, column 3",
            "scalar `Time` is in the code, and not in the schema: if it has another name there, `register_scalar_as` gives it that",
        ]
    );

    // A name that the files do not have, and the one that they do.
    let mut b = from(&text("Time", "scalar Time"));
    b.register_scalar_as::<Timestamp>("DateTime");
    b.register::<Query>();
    let errors = schema_errors(b);
    assert_eq!(errors.len(), 5, "{errors:?}");
    assert_eq!(errors[4], "scalar `DateTime` is in the code, and not in the schema: if it has another name there, `register_scalar_as` gives it that");
}

/// Files that have two scalars for what is one here.
#[test]
fn files_with_two_names() {
    let file = "type Query {\n  same(value: DateTime!): DateTime\n  at(value: Timestamp): Timestamp\n}\nscalar DateTime\nscalar Timestamp";
    let mut b = from(file);
    b.register_scalar_as::<Timestamp>("Timestamp");
    b.register_scalar_as::<DateTime<Utc>>("DateTime");
    b.register::<Query>();
    let service = service(b, Query);
    data(&service, r#"{ same(value: "9999-12-31T00:00:00Z") at(value: "2027-01-02T15:04:05Z") }"#, r#"{"same":"9999-12-31T00:00:00Z","at":"2027-01-02T15:04:05Z"}"#);
    // Each is held to its own Rust type.
    let refused = ask(&service, r#"{ at(value: "9999-12-31T00:00:00Z") }"#);
    assert!(refused.contains(&format!("is not a value of `Timestamp`: {NO_TIME}")), "{refused}");
}

/// Each of them under names that schemas have for it.
#[test]
fn every_scalar_by_the_name_of_the_files() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct All;

    #[resolvers]
    impl All {
        fn a(&self, v: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
            v
        }

        fn b(&self, v: NaiveDate) -> NaiveDate {
            v
        }

        fn c(&self, v: Duration) -> Duration {
            v
        }

        fn d(&self, v: Uuid) -> Uuid {
            v
        }

        fn e(&self, v: Url) -> Url {
            v
        }

        fn f(&self, v: Decimal) -> Decimal {
            v
        }
    }
    let names = ["Timestamp", "LocalDate", "TimeSpan", "Uuid", "Uri", "BigDecimal"];
    let fields: Vec<String> = names.iter().zip('a'..).map(|(name, field)| format!("{field}(v: {name}!): {name}!")).collect();
    let mut b = from(&format!("type Query {{ {} }} {}", fields.join(" "), names.map(|name| format!("scalar {name}")).join(" ")));
    b.register_scalar_as::<DateTime<FixedOffset>>(names[0]);
    b.register_scalar_as::<NaiveDate>(names[1]);
    b.register_scalar_as::<Duration>(names[2]);
    b.register_scalar_as::<Uuid>(names[3]);
    b.register_scalar_as::<Url>(names[4]);
    b.register_scalar_as::<Decimal>(names[5]);
    b.register::<All>();
    data(
        &service(b, All),
        r#"{ a(v: "2027-01-02T15:04:05+01:00") b(v: "2027-01-02") c(v: "PT90M") d(v: "550E8400-e29b-41d4-a716-446655440000") e(v: "https://example.com") f(v: 1.50) }"#,
        r#"{"a":"2027-01-02T15:04:05+01:00","b":"2027-01-02","c":"PT1H30M","d":"550e8400-e29b-41d4-a716-446655440000","e":"https://example.com/","f":"1.50"}"#,
    );
}

/// The name of the files is another kind of type there, or a scalar that no Rust type is behind.
#[test]
fn a_name_that_is_something_else_in_the_files() {
    let mut b = from("type Query { same(value: String!): String at(value: String): String time: Time } type Time { hour: Int }");
    b.register::<Query>();
    let errors = schema_errors(b);
    let kinds = "`Time` is an object type in the schema, and a scalar in the code, in schema.graphql at line 1, column 87";
    assert!(errors.iter().any(|error| error == kinds), "{errors:#?}");

    let mut b = from("type Query { x: Int! } scalar Time");
    b.register_scalar::<DateTime<Utc>>();
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Small {
        x: i32,
    }
    b.register::<Small>();
    data(&service(b, Small { x: 1 }), "{ x }", r#"{"x":1}"#);
}

/// A default of the files is held to what the Rust types of the scalar read, all of them, and is told of
/// at its place.
#[test]
fn defaults_of_the_files() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Wait;

    #[resolvers]
    impl Wait {
        fn wait(&self, value: Duration) -> Option<Duration> {
            Some(value)
        }
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Both;

    #[resolvers]
    impl Both {
        fn wait(&self, value: Duration) -> Option<Duration> {
            Some(value)
        }

        fn shift(&self, value: Option<TimeDelta>) -> Option<TimeDelta> {
            value
        }
    }
    let file = |default: &str, more: &str| format!("type Query {{\n  wait(value: Duration! = {default}): Duration{more}\n}}\nscalar Duration");
    let of = |default: &str| {
        let mut b = from(&file(default, ""));
        b.register::<Wait>();
        b
    };
    data(&service(of(r#""P1W""#), Wait), "{ wait }", r#"{"wait":"P7D"}"#);
    for (default, wrong) in [
        (r#""soon""#, "it is not a duration, such as `P1DT2H30M`"),
        ("90", "it is not a duration, such as `P1DT2H30M`"),
        (r#""P1M""#, "years and months have no fixed length, and days do: `P30D`"),
        (r#""-PT1S""#, "it is a duration that is out of range"),
    ] {
        let expected = format!("the default of argument `Query.wait(value:)` is `{default}`, which is not a value of `Duration!`: {wrong}, in schema.graphql at line 2, column 8");
        assert_eq!(schema_errors(of(default)), [expected]);
    }
    // With a type that has negative ones it is a value of the scalar, and none for the other type.
    let mut b = from(&file(r#""-PT1S""#, "\n  shift(value: Duration = \"-PT2S\"): Duration"));
    b.register::<Both>();
    scalar_kit::fails(&service(b, Both), "{ shift wait }", &[("argument `value`: it is a duration that is out of range", 9, r#"["wait"]"#)], r#"{"shift":"-PT2S","wait":null}"#);
}

/// A default that the code says besides is the same value or another one as texts are, and not as what
/// they come to.
#[test]
fn a_default_of_the_code() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Wait;

    #[resolvers]
    impl Wait {
        fn wait(&self, #[graphql(default = "PT60S")] value: Duration) -> Duration {
            value
        }
    }
    let of = |default: &str| {
        let mut b = from(&format!("type Query {{\n  wait(value: Duration!{default}): Duration!\n}}\nscalar Duration"));
        b.register::<Wait>();
        b
    };
    data(&service(of(r#" = "PT60S""#), Wait), "{ wait }", r#"{"wait":"PT1M"}"#);
    let at = "in schema.graphql at line 2, column 8";
    assert_eq!(schema_errors(of(r#" = "PT1M""#)), [format!("argument `Query.wait(value:)` is `\"PT1M\"` in the schema where it is not given, and is `\"PT60S\"` in the code, {at}")]);
    assert_eq!(schema_errors(of("")), [format!("argument `Query.wait(value:)` has no default in the schema, and is `\"PT60S\"` in the code, {at}")]);
}
