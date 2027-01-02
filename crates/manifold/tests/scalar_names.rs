//! `register_scalar_as`: a scalar under another name than its Rust types have for it, when it may be
//! given, whom it holds for, and what a client sees of it.

mod derive_kit;
mod scalar_kit;

use std::any::type_name;
use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use derive_kit::two_rust_types;
use jiff::Timestamp;
use manifold::*;
use rust_decimal::Decimal;
use scalar_kit::{ask, ask_with, built, data, schema_errors, serve, service};
use url::Url;
use uuid::Uuid;

/// What is said of giving the type `T` the name `name`, where its scalar is `known`.
fn already<T>(known: &str, name: &str) -> String {
    format!("`{}` is the scalar `{known}` already, and cannot be `{name}` too: another name is given before the scalar is used", type_name::<T>())
}

/// What is said of giving the type `T` a name that is built in.
fn built_in<T>(name: &str) -> String {
    format!("`{name}` is built in, and `{}` is no type of it: a field returns one that is, as an `Id` is for `ID`", type_name::<T>())
}

/// A builder with nothing in it but a query type that has a field.
fn empty() -> SchemaBuilder {
    struct Query;
    let mut b = Schema::builder();
    let query = b.object::<Query>("Query");
    b.field(query, "x", INT, |_: &Query| 1);
    b
}

/// What is wrong with a schema whose builder was told `tell`.
#[track_caller]
fn wrong(tell: impl FnOnce(&mut SchemaBuilder)) -> Vec<String> {
    let mut b = empty();
    tell(&mut b);
    schema_errors(b)
}

// ---- What a client sees -----------------------------------------------------------------------

#[derive(Object)]
struct Query {
    at: Option<DateTime<Utc>>,
}

#[resolvers]
impl Query {
    fn same(&self, value: DateTime<Utc>) -> DateTime<Utc> {
        value
    }

    fn or(&self, #[graphql(default = "2027-01-02T15:04:05Z")] value: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
        value
    }
}

fn renamed(name: &str) -> Service {
    let mut b = Schema::builder();
    b.register_scalar_as::<DateTime<Utc>>(name);
    b.register::<Query>();
    service(b, Query { at: None })
}

/// The name is the one of the scalar everywhere, for the Rust type that was not named as well.
#[test]
fn a_schema_with_another_name() {
    let mut b = Schema::builder();
    b.register_scalar_as::<DateTime<Utc>>("DateTime");
    b.register::<Query>();
    assert_eq!(
        built(b).definition().to_string().trim(),
        r#""""A moment, with its offset from UTC, as RFC 3339 writes it: `2027-01-02T15:04:05Z`, `2027-01-02T16:04:05.25+01:00`."""
scalar DateTime @specifiedBy(url: "https://scalars.graphql.org/chillicream/date-time")

type Query {
  at: DateTime
  same(value: DateTime!): DateTime!
  or(value: DateTime! = "2027-01-02T15:04:05Z"): DateTime!
}"#
    );
}

/// A variable is of the scalar by its name in the schema, and by no other.
#[test]
fn variables_with_another_name() {
    let given = Some(r#"{"v":"2027-01-02T15:04:05Z"}"#);
    let answered = r#"{"data":{"same":"2027-01-02T15:04:05Z","or":"2027-01-02T15:04:05Z"}}"#;
    for (name, other) in [("DateTime", "Time"), ("Time", "DateTime")] {
        let service = renamed(name);
        let with = |name: &str| ask_with(&service, &format!("query($v: {name}!) {{ same(value: $v) or(value: $v) }}"), given, Request::default());
        assert_eq!(with(name), answered);
        let refused = with(other);
        assert!(refused.contains(&format!("`{other}`")) && !refused.contains("\"data\""), "{refused}");
        let refused = ask(&service, r#"{ same(value: "soon") }"#);
        assert!(refused.contains(&format!("is not a value of `{name}!`: it is not a time")), "{refused}");
    }
}

/// Each scalar of the library by introspection, by its own name and by another.
#[test]
fn introspection() {
    #[derive(Object)]
    struct Query {
        time: DateTime<Utc>,
        date: NaiveDate,
        duration: Duration,
        uuid: Uuid,
        url: Url,
        decimal: Decimal,
    }
    let query = || Query { time: DateTime::UNIX_EPOCH, date: NaiveDate::MIN, duration: Duration::ZERO, uuid: Uuid::nil(), url: Url::parse("a:b").unwrap(), decimal: Decimal::ONE };
    const SCALARS: [(&str, &str, &str, Option<&str>); 6] = [
        (
            "Time",
            "DateTime",
            "A moment, with its offset from UTC, as RFC 3339 writes it: `2027-01-02T15:04:05Z`, `2027-01-02T16:04:05.25+01:00`.",
            Some("https://scalars.graphql.org/chillicream/date-time"),
        ),
        ("Date", "Day", "A day of the calendar, as RFC 3339 writes it: `2027-01-02`.", Some("https://scalars.graphql.org/chillicream/local-date")),
        ("Duration", "TimeSpan", "A length of time, as ISO 8601 writes it, with days of 24 hours: `P1DT2H30M`, `PT0.5S`.", Some("https://scalars.graphql.org/chillicream/duration")),
        ("UUID", "Uuid", "A UUID, as RFC 9562 writes it: `550e8400-e29b-41d4-a716-446655440000`.", Some("https://scalars.graphql.org/chillicream/uuid")),
        ("URL", "Uri", "A URL, with its scheme: `https://example.com/`.", Some("https://url.spec.whatwg.org/")),
        ("Decimal", "Money", r#"A decimal number with all its digits, in a string: `"12.50"`. A number is taken for one, as it is written."#, None),
    ];
    let mut b = Schema::builder();
    b.register::<Query>();
    let own = service(b, query());
    let mut b = Schema::builder();
    b.register_scalar_as::<DateTime<Utc>>("DateTime");
    b.register_scalar_as::<NaiveDate>("Day");
    b.register_scalar_as::<Duration>("TimeSpan");
    b.register_scalar_as::<Uuid>("Uuid");
    b.register_scalar_as::<Url>("Uri");
    b.register_scalar_as::<Decimal>("Money");
    b.register::<Query>();
    let renamed = service(b, query());
    for (name, other, description, url) in SCALARS {
        for (service, name, not) in [(&own, name, other), (&renamed, other, name)] {
            let url = url.map_or("null".to_owned(), |url| format!("{url:?}"));
            let expected = format!(r#"{{"__type":{{"kind":"SCALAR","name":"{name}","description":{description:?},"specifiedByURL":{url}}}}}"#);
            data(service, &format!("{{ __type(name: \"{name}\") {{ kind name description specifiedByURL }} }}"), &expected);
            data(service, &format!("{{ __type(name: \"{not}\") {{ name }} }}"), r#"{"__type":null}"#);
        }
    }
}

/// An error of a value is about the scalar by the name that the client knows.
#[test]
#[ignore = "the error has the name of the library"]
fn errors_with_another_name() {
    let mut b = Schema::builder();
    b.register_scalar_as::<DateTime<Utc>>("Moment");
    b.register::<Query>();
    let reply = ask(&service(b, Query { at: Some(DateTime::<Utc>::MAX_UTC) }), "{ at }");
    assert!(reply.contains("cannot represent a year before 0 or after 9999") && !reply.contains("Time"), "{reply}");
}

// ---- When a name is given ---------------------------------------------------------------------

/// What is done with a Rust type: it is used, or is given one of two names.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Use,
    Name(&'static str),
}

/// Every order in which three Rust types of one scalar are used and are given names, in a few steps. Each
/// has the name that was given to it, or else the first that was given to the scalar, or else its own. Once
/// one was used under its own name another one is an error, so that no order makes two scalars of one
/// that nobody named twice.
#[test]
fn names_in_every_order() {
    const STEPS: [Step; 4] = [Step::Use, Step::Name("Time"), Step::Name("DateTime"), Step::Name("Moment")];
    const LONG: u32 = if cfg!(debug_assertions) { 3 } else { 4 };
    fn take<T: ScalarType>(b: &mut SchemaBuilder, step: Step) -> Type<Leaf> {
        match step {
            Step::Use => b.register_scalar::<T>(),
            Step::Name(name) => b.register_scalar_as::<T>(name),
        }
    }
    /// A Rust type: what takes a step with it, and its name.
    type Taken = (fn(&mut SchemaBuilder, Step) -> Type<Leaf>, &'static str);
    let types: [Taken; 3] =
        [(take::<DateTime<Utc>>, type_name::<DateTime<Utc>>()), (take::<DateTime<FixedOffset>>, type_name::<DateTime<FixedOffset>>()), (take::<Timestamp>, type_name::<Timestamp>())];
    let choices = STEPS.len() * types.len();
    for number in 0..choices.pow(LONG) {
        let steps = (0..LONG).map(|place| number / choices.pow(place) % choices).map(|choice| (choice % types.len(), STEPS[choice / types.len()]));
        let mut b = empty();
        // The name of each type that has one, and that of the scalar, with whether it was given.
        let (mut names, mut scalar, mut errors) = (HashMap::new(), None::<(&str, bool)>, Vec::new());
        for (ty, step) in steps.clone() {
            let (take, rust) = types[ty];
            let taken = take(&mut b, step);
            let name = match step {
                Step::Use => names.get(&ty).copied().or(scalar.map(|(name, _)| name)).unwrap_or("Time"),
                Step::Name(name) => match names.get(&ty).copied().or(scalar.filter(|(_, given)| !given).map(|(name, _)| name)) {
                    Some(known) if known != name => {
                        errors.push(format!("`{rust}` is the scalar `{known}` already, and cannot be `{name}` too: another name is given before the scalar is used"));
                        known
                    }
                    _ => name,
                },
            };
            scalar.get_or_insert((name, step != Step::Use));
            names.insert(ty, name);
            assert_eq!(b.data().name(taken.id()), name, "{:?}", steps.clone().collect::<Vec<_>>());
        }
        match b.build() {
            Ok(_) => assert_eq!(errors, [""; 0], "{:?}", steps.collect::<Vec<_>>()),
            Err(error) => assert_eq!(error.to_string(), errors.join("\n"), "{:?}", steps.collect::<Vec<_>>()),
        }
    }
}

/// It is an error of the schema that says which Rust type it is, and the scalar stays what it was.
#[test]
fn a_name_that_comes_too_late() {
    let messages = wrong(|b| {
        b.register_scalar::<DateTime<Utc>>();
        b.register_scalar_as::<DateTime<Utc>>("DateTime");
    });
    assert_eq!(messages, [already::<DateTime<Utc>>("Time", "DateTime")]);
    // By a field of a type that was registered.
    let messages = wrong(|b| {
        #[derive(Object)]
        struct Post {
            id: Uuid,
        }
        let _ = |post: Post| post.id;
        b.register::<Post>();
        b.register_scalar_as::<Uuid>("Uuid");
    });
    assert_eq!(messages, [already::<Uuid>("UUID", "Uuid")]);
    // By another Rust type of the scalar.
    let messages = wrong(|b| {
        b.register_scalar::<DateTime<Utc>>();
        b.register_scalar_as::<Timestamp>("DateTime");
    });
    assert_eq!(messages, [already::<Timestamp>("Time", "DateTime")]);
    // Two names, and no use between them. A scalar that is specified nowhere is one Rust type.
    let messages = wrong(|b| {
        b.register_scalar_as::<DateTime<Utc>>("DateTime");
        b.register_scalar_as::<DateTime<Utc>>("Moment");
        b.register_scalar_as::<Decimal>("Money");
        b.register_scalar_as::<Decimal>("Decimal");
    });
    assert_eq!(messages, [already::<DateTime<Utc>>("DateTime", "Moment"), already::<Decimal>("Money", "Decimal")]);
}

#[test]
fn a_name_that_is_the_same_again() {
    let mut b = empty();
    let first = b.register_scalar_as::<DateTime<Utc>>("DateTime");
    let again = b.register_scalar_as::<DateTime<Utc>>("DateTime");
    let used = b.register_scalar::<DateTime<Utc>>();
    let after = b.register_scalar_as::<DateTime<Utc>>("DateTime");
    let other = b.register_scalar_as::<Timestamp>("DateTime");
    assert_eq!([again.id(), used.id(), after.id(), other.id()], [first.id(); 4]);
    // The type's own name is one that can be given too, before it is used and after.
    let own = b.register_scalar_as::<Uuid>("UUID");
    assert_eq!([b.register_scalar::<Uuid>().id(), b.register_scalar_as::<Uuid>("UUID").id()], [own.id(); 2]);
    let used = b.register_scalar::<Decimal>();
    assert_eq!(b.register_scalar_as::<Decimal>("Decimal").id(), used.id());
    assert_eq!(built(b).definition().to_string().matches("scalar ").count(), 3);
}

/// It is the name of one scalar, and not of every one that is called alike: another specification, or none,
/// makes another one, which has its own name.
#[test]
fn a_name_for_one_of_two_scalars() {
    macro_rules! clock {
        ($name:ident, $specified:expr) => {
            #[derive(Scalar)]
            struct $name;

            impl ScalarType for $name {
                const NAME: &'static str = "Time";
                const SPECIFIED_BY: Option<&'static str> = $specified;

                fn read(_: &Value) -> Result<$name, String> {
                    Ok($name)
                }

                fn write(&self, sink: &mut Sink) -> Flow {
                    sink.str("noon")
                }
            }
        };
    }
    clock!(Clock, Some("https://example.com/clock"));
    clock!(Plain, None);
    fn beside<T: ScalarType>() {
        let mut b = empty();
        b.register_scalar_as::<DateTime<Utc>>("DateTime");
        let (clock, time) = (b.register_scalar::<T>(), b.register_scalar::<Timestamp>());
        let names = [clock, time].map(|ty| b.data().name(ty.id()).to_owned());
        assert_eq!(names, ["Time", "DateTime"]);
        built(b);
    }
    beside::<Clock>();
    beside::<Plain>();
}

/// Two Rust types of the scalar may be two scalars, if both are said to be. A value of the one is then no
/// value of the other.
#[test]
fn a_scalar_that_is_made_two() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Two {
        created: DateTime<Utc>,
        updated: Timestamp,
    }

    #[resolvers]
    impl Two {
        fn since(&self, value: DateTime<Utc>) -> bool {
            value < self.created
        }
    }
    let mut b = Schema::builder();
    b.register_scalar_as::<Timestamp>("Instant");
    b.register_scalar_as::<DateTime<Utc>>("Time");
    b.register::<Two>();
    let schema = built(b);
    let text = schema.definition().to_string();
    assert!(text.trim_end().ends_with("type Query {\n  created: Time!\n  updated: Instant!\n  since(value: Time!): Boolean!\n}"), "{text}");
    let service = serve(schema.serve().query(Two { created: DateTime::UNIX_EPOCH, updated: Timestamp::UNIX_EPOCH }));
    let since = |name: &str| ask_with(&service, &format!("query($v: {name}!) {{ since(value: $v) }}"), Some(r#"{"v":"1969-12-31T00:00:00Z"}"#), Request::default());
    assert_eq!(since("Time"), r#"{"data":{"since":true}}"#);
    assert!(since("Instant").contains("`Instant!`") && !since("Instant").contains("\"data\""), "{}", since("Instant"));
}

// ---- Names that are taken, or are none ----------------------------------------------------------

#[test]
fn a_name_that_another_type_has() {
    #[derive(Object)]
    struct DateTimes {
        x: i32,
    }

    #[derive(Enum, Clone, Copy)]
    #[allow(dead_code)]
    enum Level {
        Low,
    }
    let _ = |times: DateTimes| times.x;
    // Another scalar of the library, before it is used and after.
    let messages = wrong(|b| {
        b.register_scalar_as::<Uuid>("Time");
        b.register_scalar::<DateTime<Utc>>();
    });
    assert_eq!(messages, [two_rust_types::<Uuid, DateTime<Utc>>("Time")]);
    let messages = wrong(|b| {
        b.register_scalar::<DateTime<Utc>>();
        b.register_scalar_as::<Uuid>("Time");
        b.register_scalar_as::<Decimal>("Time");
    });
    assert_eq!(messages, [two_rust_types::<DateTime<Utc>, Decimal>("Time"), two_rust_types::<DateTime<Utc>, Uuid>("Time")]);
    // Two of them under a third name.
    let messages = wrong(|b| {
        b.register_scalar_as::<Uuid>("Text");
        b.register_scalar_as::<Url>("Text");
    });
    assert_eq!(messages, [two_rust_types::<Uuid, Url>("Text")]);
    // An object type and an enum, on either side.
    let messages = wrong(|b| {
        b.register::<DateTimes>();
        b.register_scalar_as::<DateTime<Utc>>("DateTimes");
    });
    assert_eq!(messages, [two_rust_types::<DateTimes, DateTime<Utc>>("DateTimes")]);
    let messages = wrong(|b| {
        b.register_scalar_as::<DateTime<Utc>>("DateTimes");
        b.register::<DateTimes>();
    });
    assert_eq!(messages, [two_rust_types::<DateTime<Utc>, DateTimes>("DateTimes")]);
    let messages = wrong(|b| {
        b.register_scalar_as::<DateTime<Utc>>("Level");
        b.register_enum::<Level>();
    });
    assert_eq!(messages, [two_rust_types::<DateTime<Utc>, Level>("Level")]);
    // And one that was added by hand.
    let messages = wrong(|b| _ = b.register_scalar_as::<DateTime<Utc>>("Query"));
    assert!(messages.contains(&"type `Query` is defined twice".to_owned()), "{messages:?}");
}

/// A built-in scalar is no name for another one, whether the schema gives it that or the type has it. It
/// is said once for a Rust type.
#[test]
fn a_name_that_is_built_in() {
    for name in ["Int", "Float", "String", "Boolean", "ID"] {
        assert_eq!(wrong(|b| _ = b.register_scalar_as::<Uuid>(name)), [built_in::<Uuid>(name)]);
        let messages = wrong(|b| {
            b.register_scalar_as::<Uuid>(name);
            b.register_scalar_as::<Uuid>(name);
            b.register_scalar::<Uuid>();
        });
        assert_eq!(messages, [built_in::<Uuid>(name)]);
        // Each Rust type of the scalar comes to it.
        let messages = wrong(|b| {
            b.register_scalar_as::<DateTime<Utc>>(name);
            b.register_scalar::<Timestamp>();
        });
        assert_eq!(messages, [built_in::<DateTime<Utc>>(name), built_in::<Timestamp>(name)]);
    }

    /// A type of an application, whose name is a mistake.
    #[derive(Scalar, Clone)]
    struct Key(i64);

    impl ScalarType for Key {
        const NAME: &'static str = "ID";

        fn read(value: &Value) -> Result<Key, String> {
            value.as_i32().map(|key| Key(key.into())).ok_or_else(|| "it is no key".to_owned())
        }

        fn write(&self, sink: &mut Sink) -> Flow {
            sink.int(self.0)
        }
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        id: Key,
        name: Id,
    }

    #[resolvers]
    impl Root {
        fn find(&self, id: Key, #[graphql(default = "a")] name: Id) -> Option<Key> {
            (name == self.name).then_some(id)
        }
    }
    let _ = |root: Root| (root.id, root.name);
    let messages = derive_kit::mistake::<Root>();
    assert!(messages.lines().any(|message| message == built_in::<Key>("ID")), "{messages}");
    let mut b = Schema::builder();
    b.register_scalar_as::<Key>("Key");
    b.register::<Root>();
    let text = built(b).definition().to_string();
    assert!(text.trim_end().ends_with("type Query {\n  id: Key!\n  name: ID!\n  find(id: Key!, name: ID! = \"a\"): Key\n}"), "{text}");
}

/// Of a type with documentation there is that much to say, and no more, of a built-in name.
#[test]
#[ignore = "the description is refused as well"]
fn a_type_with_documentation_and_a_built_in_name() {
    /// Cents of a price.
    #[derive(Scalar)]
    struct Cents;

    impl ScalarType for Cents {
        const NAME: &'static str = "Int";

        fn read(_: &Value) -> Result<Cents, String> {
            Ok(Cents)
        }

        fn write(&self, sink: &mut Sink) -> Flow {
            sink.int(1)
        }
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct Root {
        price: Cents,
        prices: Vec<Cents>,
    }
    assert_eq!(derive_kit::mistake::<Root>(), built_in::<Cents>("Int"));
}

#[test]
fn a_name_that_is_none() {
    for name in ["", " ", "no name", "1st", "Date-Time", "chrono::DateTime", "Zeit é", "Time!", "[Time]", "@time"] {
        assert_eq!(wrong(|b| _ = b.register_scalar_as::<DateTime<Utc>>(name)), [format!("type `{name}` has a name that is not a name of the language")]);
    }
    assert_eq!(wrong(|b| _ = b.register_scalar_as::<DateTime<Utc>>("__Time")), ["type `__Time` has a name that starts with `__`, which is kept for introspection"]);
}

// ---- A type of the application's own -------------------------------------------------------------

/// Any scalar can be given another name, and its documentation goes with it.
#[test]
fn a_type_of_the_applications_own() {
    /// A whole number of cents.
    #[derive(Scalar, Clone)]
    struct Cents(i64);

    impl ScalarType for Cents {
        const NAME: &'static str = "Cents";

        fn read(value: &Value) -> Result<Cents, String> {
            value.as_i32().map(|cents| Cents(cents.into())).ok_or_else(|| "it is not a whole number of cents".to_owned())
        }

        fn write(&self, sink: &mut Sink) -> Flow {
            sink.int(self.0)
        }
    }

    #[derive(Object)]
    struct Query {
        price: Cents,
    }
    let mut b = Schema::builder();
    b.register_scalar_as::<Cents>("Money");
    b.register::<Query>();
    let schema = built(b);
    assert_eq!(schema.definition().to_string().trim(), "\"\"\"A whole number of cents.\"\"\"\nscalar Money\n\ntype Query {\n  price: Money!\n}");
    data(&serve(schema.serve().query(Query { price: Cents(5) })), "{ price }", r#"{"price":5}"#);
}
