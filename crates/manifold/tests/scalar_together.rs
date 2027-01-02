//! Several Rust types with values of one scalar: two of the library's in one schema, and one of the
//! application's own beside them. What one of them reads is a value of the scalar, whichever came first.

mod derive_kit;
mod scalar_kit;

use std::any::type_name;

use chrono::{DateTime, FixedOffset, NaiveDate, TimeDelta, Utc};
use derive_kit::{mistake, two_rust_types};
use jiff::{SignedDuration, Timestamp};
use manifold::*;
use scalar_kit::{One, each};
use time::{OffsetDateTime, UtcDateTime};

type StdDuration = std::time::Duration;

const RANGE: &str = "it is a duration that is out of range";
const NO_TIME: &str = "it is not a time with its offset, such as `2027-01-02T15:04:05Z`";

// ---- Two in one schema ----------------------------------------------------------------------

/// A service with a field that writes what it is given as an `A`, one for a `B`, and for each one that
/// counts a list. The two types are registered in this order.
#[track_caller]
fn pair<A: scalar_kit::Scalar, B: scalar_kit::Scalar>() -> Service {
    pair_in::<A, B>(Schema::builder())
}

/// The same in a schema that has something already.
#[track_caller]
fn pair_in<A: scalar_kit::Scalar, B: scalar_kit::Scalar>(mut b: SchemaBuilder) -> Service {
    struct Query;
    let query = b.object::<Query>("Query");
    let (first, second) = (b.register_scalar::<A>(), b.register_scalar::<B>());
    assert_eq!(first.id(), second.id(), "{} and {}", type_name::<A>(), type_name::<B>());
    b.field(query, "a", first, |_: &Query, Args(One(value)): Args<One<A>>| value.clone()).args::<One<A>>();
    b.field(query, "b", second, |_: &Query, Args(One(value)): Args<One<B>>| value.clone()).args::<One<B>>();
    b.field(query, "countA", INT, |_: &Query, Args(One(value)): Args<One<Vec<A>>>| value.len() as i32).args::<One<Vec<A>>>();
    b.field(query, "countB", INT, |_: &Query, Args(One(value)): Args<One<Vec<B>>>| value.len() as i32).args::<One<Vec<B>>>();
    let schema = scalar_kit::built(b);
    assert_eq!(schema.definition().to_string().matches("\nscalar ").count(), 1);
    scalar_kit::serve(schema.serve().query(Query))
}

/// Both are given one value, by the document and by one variable.
#[track_caller]
fn share<A: scalar_kit::Scalar, B: scalar_kit::Scalar>(text: &str) {
    let service = pair::<A, B>();
    let document = format!("query($v: {}!) {{ a(value: $v) b(value: $v) countA(value: [$v, {text:?}]) countB(value: [$v]) one: a(value: {text:?}) other: b(value: {text:?}) }}", A::NAME);
    let reply = scalar_kit::ask_with(&service, &document, Some(&format!(r#"{{"v":{text:?}}}"#)), Request::default());
    let expected = format!(r#"{{"data":{{"a":{text:?},"b":{text:?},"countA":2,"countB":1,"one":{text:?},"other":{text:?}}}}}"#);
    assert_eq!(reply, expected, "{} and {}", type_name::<A>(), type_name::<B>());
}

/// Any two of them, in either order.
#[test]
fn any_pair_of_types() {
    macro_rules! pairs {
        ([$($a:ty),*], $all:tt, $text:literal) => { $(pairs!(@ $a, $all, $text);)* };
        (@ $a:ty, [$($b:ty),*], $text:literal) => { $(share::<$a, $b>($text);)* };
    }
    pairs!(
        [DateTime<Utc>, DateTime<FixedOffset>, Timestamp, OffsetDateTime, UtcDateTime],
        [DateTime<Utc>, DateTime<FixedOffset>, Timestamp, OffsetDateTime, UtcDateTime],
        "2027-01-02T15:04:05.25Z"
    );
    pairs!([NaiveDate, jiff::civil::Date, time::Date], [NaiveDate, jiff::civil::Date, time::Date], "2024-02-29");
    pairs!([StdDuration, TimeDelta, SignedDuration, time::Duration], [StdDuration, TimeDelta, SignedDuration, time::Duration], "P1DT2H30M0.5S");
}

/// A value that the one type has and the other has not is a value of the scalar, in whichever order the
/// two are registered: the field of the one answers it, and that of the other fails.
#[track_caller]
fn only_one_has<Has: scalar_kit::Scalar, Lacks: scalar_kit::Scalar>(text: &str, wrong: &str) {
    for (service, has, lacks, count) in [(pair::<Has, Lacks>(), "a", "b", "countB"), (pair::<Lacks, Has>(), "b", "a", "countA")] {
        let document = format!("query($v: {}!) {{ {has}(value: $v) {lacks}(value: $v) {count}(value: [$v]) }}", Has::NAME);
        let column = |field: &str| document.find(&format!(" {field}(")).unwrap() as u32 + 2;
        let listed = format!("in item 1, {wrong}");
        let errors = [(wrong, column(lacks), &*format!(r#"["{lacks}"]"#)), (&*listed, column(count), &*format!(r#"["{count}"]"#))];
        let expected = scalar_kit::failed(&errors, &format!(r#"{{"{has}":"{text}","{lacks}":null,"{count}":null}}"#));
        let reply = scalar_kit::ask_with(&service, &document, Some(&format!(r#"{{"v":"{text}"}}"#)), Request::default());
        assert_eq!(reply, expected, "{} and not {}", type_name::<Has>(), type_name::<Lacks>());
        // And as a literal, which is held to the scalar with the document.
        let reply = scalar_kit::ask(&service, &format!(r#"{{ {has}(value: "{text}") {lacks}(value: "{text}") }}"#));
        assert!(reply.ends_with(&format!(r#""data":{{"{has}":"{text}","{lacks}":null}}}}"#)), "{reply}");
    }
}

#[test]
fn a_value_that_one_of_two_types_has() {
    only_one_has::<TimeDelta, StdDuration>("-PT1S", RANGE);
    only_one_has::<SignedDuration, StdDuration>("-P1DT0.000000001S", RANGE);
    only_one_has::<time::Duration, StdDuration>("-PT1M", RANGE);
    only_one_has::<StdDuration, TimeDelta>("P106751991168D", RANGE);
    only_one_has::<StdDuration, time::Duration>("P106751991167301D", RANGE);
    only_one_has::<SignedDuration, TimeDelta>("-P106751991168D", RANGE);
    only_one_has::<DateTime<Utc>, Timestamp>("9999-12-31T12:00:00Z", NO_TIME);
    only_one_has::<OffsetDateTime, Timestamp>("9999-12-31T23:59:59+23:59", NO_TIME);
    only_one_has::<DateTime<FixedOffset>, UtcDateTime>("9999-12-31T23:59:59-00:01", NO_TIME);
    only_one_has::<DateTime<FixedOffset>, OffsetDateTime>("9999-12-31T23:59:59-00:01", NO_TIME);
}

/// What neither has is refused with the request, and so is what only a type has that is not in the schema.
#[test]
fn a_value_that_no_type_has() {
    fn refuses(service: &Service, scalar: &str, text: &str, wrong: &str) {
        let expected = format!(r#"{{"errors":[{{"message":"`\"{text}\"` is not a value of `{scalar}!`: {wrong}","locations":[{{"line":1,"column":12}}]}}]}}"#);
        assert_eq!(scalar_kit::ask(service, &format!(r#"{{ a(value: "{text}") }}"#)), expected);
        let reply = scalar_kit::ask_with(service, &format!("query($v: {scalar}!) {{ b(value: $v) }}"), Some(&format!(r#"{{"v":"{text}"}}"#)), Request::default());
        assert!(reply.contains(wrong) && !reply.contains("\"data\""), "{reply}");
    }
    refuses(&pair::<StdDuration, StdDuration>(), "Duration", "-PT1S", RANGE);
    for service in [pair::<StdDuration, TimeDelta>(), pair::<TimeDelta, StdDuration>()] {
        refuses(&service, "Duration", "P213503982334602D", RANGE);
        refuses(&service, "Duration", "P1Y", "years and months have no fixed length, and days do: `P30D`");
        refuses(&service, "Duration", "1h", "it is not a duration, such as `P1DT2H30M`");
    }
    for service in [pair::<Timestamp, UtcDateTime>(), pair::<UtcDateTime, Timestamp>()] {
        refuses(&service, "Time", "9999-12-31T23:59:59-00:01", NO_TIME);
    }
}

/// A third type and a fourth are heard too.
#[test]
fn more_than_two_types() {
    #[derive(Object)]
    struct Query;

    #[resolvers]
    impl Query {
        fn first(&self, value: StdDuration) -> StdDuration {
            value
        }

        fn second(&self, value: Option<SignedDuration>, other: Option<StdDuration>) -> Vec<Option<StdDuration>> {
            vec![value.and_then(|value| value.try_into().ok()), other]
        }

        fn third(&self, value: TimeDelta) -> TimeDelta {
            value
        }

        fn fourth(&self, value: Vec<time::Duration>) -> Vec<time::Duration> {
            value
        }
    }
    let document = r#"{ third(value: "-PT1S") first(value: "P1D") fourth(value: ["-P1D", "P106751991167300D"]) second(value: "PT1S", other: "PT2S") }"#;
    derive_kit::check(Query, document, r#"{"third":"-PT1S","first":"P1D","fourth":["-P1D","P106751991167300D"],"second":["PT1S","PT2S"]}"#);
    let schema = derive_kit::schema::<Query>().definition().to_string();
    assert_eq!(schema.matches("scalar ").count(), 1, "{schema}");
}

/// A default is held to all of them as well, when the schema is whole.
#[test]
fn a_default_that_one_of_two_types_has() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Alone;

    #[resolvers]
    impl Alone {
        fn wait(&self, #[graphql(default = "-PT1S")] value: StdDuration) -> StdDuration {
            value
        }
    }
    assert_eq!(mistake::<Alone>(), format!("the default of argument `Query.wait(value:)` is `\"-PT1S\"`, which is not a value of `Duration!`: {RANGE}"));

    #[derive(Object)]
    struct Query;

    #[resolvers]
    impl Query {
        fn wait(&self, #[graphql(default = "-PT1S")] value: StdDuration) -> Option<StdDuration> {
            Some(value)
        }

        fn shift(&self, #[graphql(default = "-PT1S")] value: TimeDelta) -> TimeDelta {
            value
        }
    }
    derive_kit::check(Query, r#"{ shift wait(value: "PT1S") }"#, r#"{"shift":"-PT1S","wait":"PT1S"}"#);
    let failed = scalar_kit::failed(&[(&format!("argument `value`: {RANGE}"), 9, r#"["wait"]"#)], r#"{"shift":"-PT1S","wait":null}"#);
    assert_eq!(derive_kit::ask(Query, "{ shift wait }"), failed);
}

// ---- Two that are not one ---------------------------------------------------------------------

const DATE_TIME: &str = "https://scalars.graphql.org/chillicream/date-time";

/// Scalars of an application: each a name and its specification.
macro_rules! scalars {
    ($($(#[$meta:meta])* $name:ident: $as:literal, $specified:expr;)*) => {$(
        #[derive(Scalar, Clone, Debug, PartialEq)]
        $(#[$meta])*
        struct $name;

        impl ScalarType for $name {
            const NAME: &'static str = $as;
            const SPECIFIED_BY: Option<&'static str> = $specified;

            fn read(value: &Value) -> Result<$name, String> {
                value.as_str().filter(|text| *text == "now").map(|_| $name).ok_or_else(|| "it is not now".to_owned())
            }

            fn write(&self, sink: &mut Sink) -> Flow {
                sink.str("now")
            }
        }
    )*};
}
scalars! {
    Unsaid: "Time", None;
    UnsaidToo: "Time", None;
    Elsewhere: "Time", Some("https://example.com/time");
    Longer: "Time", Some("https://scalars.graphql.org/chillicream/date-time/");
    Empty: "Time", Some("");
    /// Now, or any other time.
    Now: "Time", Some(DATE_TIME);
    Silent: "Time", Some(DATE_TIME);
    Other: "Moment", Some(DATE_TIME);
}

/// Two Rust types of one name are two scalars, unless both say one specification. Which is first says
/// only which is named first.
#[test]
fn types_of_one_name_and_not_one_specification() {
    #[track_caller]
    fn two<A: ScalarType, B: ScalarType>() {
        #[track_caller]
        fn of<A: ScalarType, B: ScalarType>() {
            struct Query;
            let mut b = Schema::builder();
            let query = b.object::<Query>("Query");
            b.field(query, "x", INT, |_: &Query| 1);
            let (first, second, again) = (b.register_scalar::<A>(), b.register_scalar::<B>(), b.register_scalar::<B>());
            assert_eq!([first.id(), first.id()], [second.id(), again.id()]);
            assert_eq!(scalar_kit::schema_errors(b), [two_rust_types::<A, B>("Time")]);
        }
        of::<A, B>();
        of::<B, A>();
    }
    two::<Unsaid, UnsaidToo>();
    two::<Unsaid, Elsewhere>();
    two::<Elsewhere, Longer>();
    two::<Empty, Unsaid>();
    fn beside<T: ScalarType>() {
        two::<T, Unsaid>();
        two::<T, Elsewhere>();
        two::<T, Longer>();
        two::<T, Empty>();
    }
    each!(beside::<DateTime<Utc>, DateTime<FixedOffset>, Timestamp, OffsetDateTime, UtcDateTime>());
}

/// A third type is told from the first, also where the two before it are one scalar.
#[test]
fn a_third_type_that_is_another_scalar() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct Root {
        a: DateTime<Utc>,
        b: Timestamp,
        c: Unsaid,
        d: Now,
    }
    assert_eq!(mistake::<Root>(), two_rust_types::<DateTime<Utc>, Unsaid>("Time"));
}

/// A name that an object type, an enum or an input object has is theirs.
#[test]
fn a_name_of_another_kind_of_type() {
    #[derive(Object)]
    struct Time {
        hour: i32,
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct ObjectFirst {
        time: Time,
        at: DateTime<Utc>,
    }
    assert_eq!(mistake::<ObjectFirst>(), two_rust_types::<Time, DateTime<Utc>>("Time"));

    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(dead_code)]
    struct ScalarFirst {
        at: DateTime<Utc>,
        time: Time,
    }
    assert_eq!(mistake::<ScalarFirst>(), two_rust_types::<DateTime<Utc>, Time>("Time"));

    #[derive(Enum, Clone, Copy)]
    #[graphql(name = "Date")]
    enum Weekday {
        Monday,
    }

    #[derive(InputObject, Clone)]
    #[graphql(name = "Duration")]
    #[allow(dead_code)]
    struct Length {
        hours: i32,
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Others {
        at: NaiveDate,
    }

    #[resolvers]
    impl Others {
        fn day(&self) -> Weekday {
            Weekday::Monday
        }

        fn long(&self, _length: Length) -> StdDuration {
            StdDuration::ZERO
        }
    }
    let _ = |others: Others| others.at;
    // What a field returns is asked for before what it is given.
    assert_eq!(mistake::<Others>(), [two_rust_types::<NaiveDate, Weekday>("Date"), two_rust_types::<StdDuration, Length>("Duration")].join("\n"));
}

/// A scalar without a Rust type that has the name is defined beside the other.
#[test]
fn a_scalar_of_no_rust_type() {
    struct Query;
    let with = |add: fn(&mut SchemaBuilder)| {
        let mut b = Schema::builder();
        let query = b.object::<Query>("Query");
        b.field(query, "x", INT, |_: &Query| 1);
        add(&mut b);
        scalar_kit::schema_errors(b)
    };
    let first = with(|b| {
        b.scalar("Time");
        b.register_scalar::<DateTime<Utc>>();
    });
    let last = with(|b| {
        b.register_scalar::<DateTime<Utc>>();
        b.scalar("Time");
    });
    assert_eq!([first, last], [["type `Time` is defined twice"], ["type `Time` is defined twice"]]);
}

// ---- One of the application's own ---------------------------------------------------------------

/// With the name and the specification of a scalar of the library, a type of the application's own is that
/// scalar, and its values are values of it. Another name is another scalar.
#[test]
fn a_type_of_the_applications_own() {
    #[derive(Object)]
    struct Query;

    #[resolvers]
    impl Query {
        fn library(&self, value: DateTime<Utc>) -> Option<DateTime<Utc>> {
            Some(value)
        }

        fn own(&self, value: Now) -> Option<Now> {
            Some(value)
        }

        fn other(&self) -> Other {
            Other
        }
    }
    let schema = derive_kit::schema::<Query>().definition().to_string();
    let scalars = format!("\"\"\"Now, or any other time.\"\"\"\nscalar Time @specifiedBy(url: \"{DATE_TIME}\")\n\nscalar Moment @specifiedBy(url: \"{DATE_TIME}\")");
    assert!(schema.trim_end().ends_with(&scalars), "{schema}");
    let text = "2027-01-02T15:04:05Z";
    derive_kit::check(Query, &format!(r#"{{ library(value: "{text}") own(value: "now") other }}"#), &format!(r#"{{"library":"{text}","own":"now","other":"now"}}"#));
    let errors = [(&*format!("argument `value`: {NO_TIME}"), 3, r#"["library"]"#), ("argument `value`: it is not now", 25, r#"["own"]"#)];
    assert_eq!(derive_kit::ask(Query, &format!(r#"{{ library(value: "now") own(value: "{text}") }}"#)), scalar_kit::failed(&errors, r#"{"library":null,"own":null}"#));
    // What is wrong with a value of neither is what the first says.
    let refused = derive_kit::refused(Query, r#"{ library(value: "soon") }"#, None);
    assert!(refused.ends_with(NO_TIME), "{refused}");
}

/// Two scalars of one specification are one where the schema gives the one of them the other's name.
#[test]
fn a_name_that_brings_two_together() {
    for other_is_first in [true, false] {
        struct Query;
        let mut b = Schema::builder();
        let query = b.object::<Query>("Query");
        if other_is_first {
            b.register_scalar::<Other>();
        }
        b.register_scalar_as::<DateTime<Utc>>("Moment");
        let (other, time) = (b.register_scalar::<Other>(), b.register_scalar::<Timestamp>());
        assert_eq!(other.id(), time.id());
        b.field(query, "at", time, |_: &Query, Args(One(value)): Args<One<Timestamp>>| *value).args::<One<Timestamp>>();
        let service = scalar_kit::service(b, Query);
        scalar_kit::data(&service, r#"{ at(value: "2027-01-02T15:04:05Z") }"#, r#"{"at":"2027-01-02T15:04:05Z"}"#);
        assert!(scalar_kit::ask(&service, r#"{ at(value: "now") }"#).contains(r#""data":{"at":null}"#));
    }
}

/// The documentation of a type comes before what the library says, whichever is first.
#[test]
fn the_description_of_two_types() {
    fn described<A: OutputType<Kind = Leaf>, B: OutputType<Kind = Leaf>>() -> Option<String> {
        struct Query;
        let mut b = Schema::builder();
        let query = b.object::<Query>("Query");
        b.field(query, "x", INT, |_: &Query| 1);
        let _ = (A::ty(&mut b), B::ty(&mut b));
        scalar_kit::built(b).definition().type_named("Time").unwrap().description().map(str::to_owned)
    }
    let library = <DateTime<Utc> as ScalarType>::DESCRIPTION;
    assert_eq!(described::<DateTime<Utc>, Timestamp>().as_deref(), library);
    assert_eq!(described::<Timestamp, Silent>().as_deref(), library);
    assert_eq!(described::<Now, Timestamp>().as_deref(), Some("Now, or any other time."));
    assert_eq!(described::<Timestamp, Now>().as_deref(), Some("Now, or any other time."));
    assert_eq!(described::<Silent, Silent>(), None);
}

/// A type of its own says in its `ScalarType` where it is specified and what it is. Its documentation
/// comes before that.
#[test]
fn what_a_type_says_of_itself() {
    macro_rules! scalar {
        ($(#[$meta:meta])* $name:ident) => {
            #[derive(Scalar)]
            $(#[$meta])*
            struct $name;

            impl ScalarType for $name {
                const NAME: &'static str = stringify!($name);
                const SPECIFIED_BY: Option<&'static str> = Some(concat!("https://example.com/", stringify!($name)));
                const DESCRIPTION: Option<&'static str> = Some("For who reads the schema.");

                fn read(_: &Value) -> Result<$name, String> {
                    Ok($name)
                }

                fn write(&self, sink: &mut Sink) -> Flow {
                    sink.str(Self::NAME)
                }
            }
        };
    }
    scalar!(Plain);
    scalar!(
        /// Documented.
        Documented
    );
    #[derive(Object)]
    struct Query {
        plain: Plain,
        documented: Documented,
    }
    derive_kit::check_schema::<Query>(
        r#"
type Query {
  plain: Plain!
  documented: Documented!
}

"""For who reads the schema."""
scalar Plain @specifiedBy(url: "https://example.com/Plain")

"""Documented."""
scalar Documented @specifiedBy(url: "https://example.com/Documented")"#,
    );
    derive_kit::check(Query { plain: Plain, documented: Documented }, "{ plain documented }", r#"{"plain":"Plain","documented":"Documented"}"#);
}

/// A check of an application: a time is given in UTC.
fn in_utc(value: &Value) -> Result<(), String> {
    if value.as_str().is_some_and(|text| text.ends_with('Z')) { Ok(()) } else { Err("it is not in UTC".to_owned()) }
}

/// What an application checks the values of a scalar with stays, whatever other type has values of it.
#[test]
fn a_check_of_the_applications_own() {
    struct Query;
    let refused = |more: fn(&mut SchemaBuilder)| {
        let mut b = Schema::builder();
        let (query, time) = (b.object::<Query>("Query"), b.register_scalar::<DateTime<Utc>>());
        b.field(query, "at", time, |_: &Query, Args(One(value)): Args<One<DateTime<Utc>>>| *value).args::<One<DateTime<Utc>>>();
        b.check(time, in_utc);
        more(&mut b);
        scalar_kit::ask(&scalar_kit::service(b, Query), r#"{ at(value: "2027-01-02T15:04:05+01:00") }"#)
    };
    let alone = refused(|_| ());
    assert!(alone.contains("it is not in UTC") && !alone.contains("\"data\""), "{alone}");
    assert_eq!(refused(|b| _ = b.register_scalar::<DateTime<Utc>>()), alone);
    assert_eq!(refused(|b| _ = b.register_scalar::<Timestamp>()), alone);
}

/// Holds the scalar, which is called `name`, to `in_utc` and to nothing else before a field is asked.
#[track_caller]
fn held_to_the_check(b: SchemaBuilder, name: &str) {
    let service = pair_in::<DateTime<Utc>, Timestamp>(b);
    for field in ["a", "b"] {
        let ask = |text: &str| {
            let literal = scalar_kit::ask(&service, &format!(r#"{{ {field}(value: "{text}") }}"#));
            let variable = scalar_kit::ask_with(&service, &format!("query($v: {name}!) {{ {field}(value: $v) }}"), Some(&format!(r#"{{"v":"{text}"}}"#)), Request::default());
            [literal, variable]
        };
        let good = "2027-01-02T15:04:05Z";
        assert_eq!(ask(good), [(); 2].map(|()| format!(r#"{{"data":{{"{field}":"{good}"}}}}"#)));
        // Both types read this one, and the check has the say.
        for refused in ask("2027-01-02T15:04:05+01:00") {
            assert!(refused.contains(&format!("`{name}!`: it is not in UTC")) && !refused.contains("\"data\""), "{refused}");
        }
        // Neither reads this one, which the check lets through: it is an error of the field.
        for failed in ask("soonZ") {
            assert!(failed.contains(NO_TIME) && failed.ends_with(&format!(r#""data":{{"{field}":null}}}}"#)), "{failed}");
        }
    }
}

/// A check that is given when two types are there takes the place of what both read.
#[test]
fn a_check_after_two_types() {
    let mut b = Schema::builder();
    let (time, other) = (b.register_scalar::<DateTime<Utc>>(), b.register_scalar::<Timestamp>());
    assert_eq!(time.id(), other.id());
    b.check(time, in_utc);
    held_to_the_check(b, "Time");
}

/// A type that joins a scalar with another name is held to the check of that scalar, whether the type
/// is given the name too or has it from the first.
#[test]
fn a_check_of_a_scalar_with_another_name() {
    for join in [SchemaBuilder::register_scalar::<Timestamp>, |b: &mut SchemaBuilder| b.register_scalar_as::<Timestamp>("Moment")] {
        let mut b = Schema::builder();
        let moment = b.register_scalar_as::<DateTime<Utc>>("Moment");
        b.check(moment, in_utc);
        assert_eq!(join(&mut b).id(), moment.id());
        held_to_the_check(b, "Moment");
    }
}
