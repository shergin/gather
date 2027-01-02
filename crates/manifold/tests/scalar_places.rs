//! Each Rust type that is a scalar of this library in each place where a value of it can stand: as what a
//! field and a method give, in every container, and as what a request gives, a literal, a variable, in a
//! list, in an input object and as a default.

mod derive_kit;
mod scalar_kit;

/// What a request gives for a scalar in one place, beside three texts of it.
struct Texts {
    /// The name of the scalar in the schema.
    scalar: &'static str,
    /// Two texts that are written as they are read.
    one: &'static str,
    other: &'static str,
    /// One that is none, and what is wrong with it.
    wrong: &'static str,
    said: &'static str,
}

impl Texts {
    /// `text` with its texts put in, each in its quotes: for `#`, `One`, `Two` and `Bad`.
    fn put(&self, text: &str) -> String {
        let quoted = |text: &str| format!("\"{text}\"");
        text.replace('#', self.scalar).replace("One", &quoted(self.one)).replace("Two", &quoted(self.other)).replace("Bad", &quoted(self.wrong))
    }
}

const TIME: Texts = Texts {
    scalar: "Time",
    one: "2027-01-02T15:04:05Z",
    other: "1969-07-20T20:17:40.25Z",
    wrong: "2027-01-02T15:04:05",
    said: "it is not a time with its offset, such as `2027-01-02T15:04:05Z`",
};
const DATE: Texts = Texts { scalar: "Date", one: "2027-01-02", other: "1969-07-20", wrong: "2027-02-29", said: "it is not a date, such as `2027-01-02`" };
const DURATION: Texts = Texts { scalar: "Duration", one: "PT1H30M", other: "P10DT0.5S", wrong: "90", said: "it is not a duration, such as `P1DT2H30M`" };
const UUID: Texts = Texts {
    scalar: "UUID",
    one: "550e8400-e29b-41d4-a716-446655440000",
    other: "01234567-89ab-cdef-0123-456789abcdef",
    wrong: "550e8400e29b41d4a716446655440000",
    said: "it is not a UUID, such as `550e8400-e29b-41d4-a716-446655440000`",
};
const URL: Texts =
    Texts { scalar: "URL", one: "https://example.com/", other: "http://127.0.0.1:8080/a?b=c", wrong: "example.com", said: "it is not a URL with its scheme, such as `https://example.com/`" };
const DECIMAL: Texts = Texts { scalar: "Decimal", one: "12.50", other: "-0.001", wrong: "a dozen", said: "it is not a decimal number, such as `12.50`" };

/// The tests of one Rust type, in a module of their own.
macro_rules! places {
    ($($module:ident: $ty:ty, $texts:ident, $one:literal;)*) => {$(
        mod $module {
            use std::sync::Arc;

            use manifold::*;

            use crate::derive_kit::*;
            use crate::{$texts as TEXTS, scalar_kit};

            type T = $ty;

            fn read(text: &str) -> T {
                scalar_kit::read::<T>(text).unwrap()
            }

            fn one() -> T {
                read(TEXTS.one)
            }

            fn two() -> T {
                read(TEXTS.other)
            }

            // ---- Going out ------------------------------------------------------------------

            #[derive(Object)]
            #[graphql(name = "Query")]
            struct Out {
                kept: T,
                maybe: Option<T>,
                none: Option<T>,
                list: Vec<T>,
                holes: Vec<Option<T>>,
                lists: Option<Vec<Vec<T>>>,
                shared: Arc<T>,
                boxed: Box<T>,
                slice: Box<[T]>,
            }

            #[resolvers]
            impl Out {
                fn owned(&self) -> T {
                    self.kept.clone()
                }

                fn lent(&self) -> &T {
                    &self.kept
                }

                fn some(&self) -> Option<&T> {
                    self.maybe.as_ref()
                }

                fn all(&self) -> &[T] {
                    &self.list
                }

                fn each(&self) -> Vec<&T> {
                    self.list.iter().collect()
                }

                fn right(&self) -> Result<T, String> {
                    Ok(self.kept.clone())
                }

                fn wrong(&self) -> Result<Option<T>, String> {
                    Err("not today".to_owned())
                }

                fn pointer(&self) -> Arc<T> {
                    Arc::clone(&self.shared)
                }

                async fn later(&self) -> Result<Option<T>, String> {
                    Ok(Some(self.kept.clone()))
                }

                async fn batch(all: Vec<&Self>) -> Vec<T> {
                    all.iter().map(|out| out.kept.clone()).collect()
                }
            }

            fn out() -> Out {
                Out {
                    kept: one(),
                    maybe: Some(two()),
                    none: None,
                    list: vec![one(), two()],
                    holes: vec![None, Some(two())],
                    lists: Some(vec![vec![], vec![two(), one()]]),
                    shared: Arc::new(two()),
                    boxed: Box::new(one()),
                    slice: [two()].into(),
                }
            }

            /// Its type in a schema is the same one in each container, and so is what is written.
            #[test]
            fn given_by_a_field() {
                let schema = schema::<Out>().definition().to_string();
                let fields = TEXTS.put(
                    "type Query {
  kept: #!
  maybe: #
  none: #
  list: [#!]!
  holes: [#]!
  lists: [[#!]!]
  shared: #!
  boxed: #!
  slice: [#!]!
  owned: #!
  lent: #!
  some: #
  all: [#!]!
  each: [#!]!
  right: #!
  wrong: #
  pointer: #!
  later: #
  batch: #!
}",
                );
                assert!(schema.contains(&fields), "{schema}");
                assert_eq!(schema.matches("\nscalar ").count(), 1, "{schema}");
                check(
                    out(),
                    "{ kept maybe none list holes lists shared boxed slice owned lent some all each right pointer later batch }",
                    &TEXTS.put(
                        r#"{"kept":One,"maybe":Two,"none":null,"list":[One,Two],"holes":[null,Two],"lists":[[],[Two,One]],"shared":Two,"boxed":One,"slice":[Two],"owned":One,"lent":One,"some":Two,"all":[One,Two],"each":[One,Two],"right":One,"pointer":Two,"later":One,"batch":One}"#,
                    ),
                );
                assert_eq!(ask(out(), "{ wrong }"), r#"{"errors":[{"message":"not today","locations":[{"line":1,"column":3}],"path":["wrong"]}],"data":{"wrong":null}}"#);
            }

            // ---- Coming in ------------------------------------------------------------------

            #[derive(InputObject, Clone, Debug)]
            struct Holds {
                value: T,
                #[graphql(default = $one)]
                or: T,
                #[graphql(default = vec![$one])]
                list: Vec<T>,
                option: Option<T>,
                maybe: Maybe<T>,
                inner: Option<Box<Holds>>,
            }

            #[derive(Arguments)]
            struct Between {
                from: T,
                #[graphql(default = $one)]
                to: Maybe<T>,
            }

            #[derive(Object)]
            struct Query;

            #[resolvers]
            impl Query {
                fn same(&self, value: T) -> T {
                    value
                }

                fn option(&self, value: Option<T>) -> Option<T> {
                    value
                }

                fn maybe(&self, value: Maybe<T>) -> Vec<Option<T>> {
                    match value {
                        Maybe::Omitted => vec![],
                        Maybe::Null => vec![None],
                        Maybe::Given(value) => vec![Some(value)],
                    }
                }

                fn list(&self, values: Vec<T>) -> Vec<T> {
                    values
                }

                fn lent(&self, values: &[T]) -> Vec<T> {
                    values.to_vec()
                }

                fn holes(&self, values: Vec<Option<T>>) -> Vec<Option<T>> {
                    values
                }

                fn boxed(&self, value: Box<T>) -> Box<T> {
                    value
                }

                fn or(&self, #[graphql(default = $one)] value: T) -> T {
                    value
                }

                fn or_null(&self, #[graphql(default = $one)] value: Option<T>) -> Option<T> {
                    value
                }

                fn object(&self, holds: Holds) -> Vec<Option<T>> {
                    let maybe = match holds.maybe {
                        Maybe::Omitted => vec![],
                        Maybe::Null => vec![None],
                        Maybe::Given(value) => vec![Some(value)],
                    };
                    let inner = holds.inner.map(|inner| inner.value);
                    [Some(holds.value), Some(holds.or)].into_iter().chain(holds.list.into_iter().map(Some)).chain([holds.option, inner]).chain(maybe).collect()
                }

                fn between(&self, Args(between): Args<Between>) -> Vec<Option<T>> {
                    vec![Some(between.from.clone()), if let Maybe::Given(to) = &between.to { Some(to.clone()) } else { None }]
                }

                async fn later(&self, value: T) -> T {
                    value
                }
            }

            #[track_caller]
            fn gives(document: &str, variables: Option<&str>, data: &str) {
                let variables = variables.map(|variables| TEXTS.put(variables));
                assert_eq!(ask_with(Query, &TEXTS.put(document), variables.as_deref()), format!(r#"{{"data":{}}}"#, TEXTS.put(data)), "{document}");
            }

            #[test]
            fn given_as_a_literal() {
                gives(
                    "{ same(value: One) later(value: Two) option none: option(value: null) some: option(value: Two) boxed(value: Two) }",
                    None,
                    r#"{"same":One,"later":Two,"option":null,"none":null,"some":Two,"boxed":Two}"#,
                );
                gives("{ maybe null: maybe(value: null) some: maybe(value: Two) }", None, r#"{"maybe":[],"null":[null],"some":[Two]}"#);
                gives("{ list(values: [One, Two]) lent(values: [Two]) none: list(values: []) one: list(values: Two) holes(values: [null, One]) }", None, r#"{"list":[One,Two],"lent":[Two],"none":[],"one":[Two],"holes":[null,One]}"#);
                gives("{ between(from: Two) to: between(from: One, to: Two) }", None, r#"{"between":[Two,One],"to":[One,Two]}"#);
                gives("{ object(holds: {value: Two}) }", None, r#"{"object":[Two,One,One,null,null]}"#);
                gives(
                    "{ object(holds: {value: One, or: Two, list: [Two, One], option: Two, maybe: Two, inner: {value: One}}) }",
                    None,
                    r#"{"object":[One,Two,Two,One,Two,One,Two]}"#,
                );
                gives(&format!(r#"{{ same(value: """{}""") }}"#, TEXTS.one), None, r#"{"same":One}"#);
            }

            #[test]
            fn given_as_a_variable() {
                gives("query($v: #!) { same(value: $v) later(value: $v) option(value: $v) or(value: $v) }", Some(r#"{"v":Two}"#), r#"{"same":Two,"later":Two,"option":Two,"or":Two}"#);
                let maybe = "query($v: #) { option(value: $v) maybe(value: $v) }";
                gives(maybe, Some("{}"), r#"{"option":null,"maybe":[]}"#);
                gives(maybe, Some(r#"{"v":null}"#), r#"{"option":null,"maybe":[null]}"#);
                gives(maybe, Some(r#"{"v":One}"#), r#"{"option":One,"maybe":[One]}"#);
                gives("query($v: [#!]!, $w: #!) { list(values: $v) lent(values: [$w, One]) }", Some(r#"{"v":[Two,One],"w":Two}"#), r#"{"list":[Two,One],"lent":[Two,One]}"#);
                gives("query($v: Holds!) { object(holds: $v) }", Some(r#"{"v":{"value":Two,"list":[],"maybe":null}}"#), r#"{"object":[Two,One,null,null,null]}"#);
                gives("query($v: #!) { object(holds: {value: $v, list: [$v], inner: {value: $v}}) }", Some(r#"{"v":Two}"#), r#"{"object":[Two,One,Two,null,Two]}"#);
            }

            #[test]
            fn given_by_a_default() {
                gives("{ or orNull null: orNull(value: null) }", None, r#"{"or":One,"orNull":One,"null":null}"#);
                gives("query($v: # = Two) { same: or(value: $v) orNull(value: $v) }", None, r#"{"same":Two,"orNull":Two}"#);
                gives("query($v: # = Two) { orNull(value: $v) }", Some(r#"{"v":One}"#), r#"{"orNull":One}"#);
                let schema = schema::<Query>().definition().to_string();
                for part in ["or(value: #! = One): #!", "orNull(value: # = One): #", "between(from: #!, to: # = One): [#]!", "  or: #! = One\n", "  list: [#!]! = [One]\n"] {
                    assert!(schema.contains(&TEXTS.put(part)), "{part} is not in\n{schema}");
                }
            }

            /// What is no value of the scalar is refused before anything runs, wherever it stands.
            #[test]
            fn refused_with_the_request() {
                let refuses = |document: &str, variables: Option<&str>| {
                    let variables = variables.map(|variables| TEXTS.put(variables));
                    let refusal = refused(Query, &TEXTS.put(document), variables.as_deref());
                    assert!(refusal.ends_with(TEXTS.said), "{document}: {refusal}");
                    refusal
                };
                assert_eq!(refuses("{ same(value: Bad) }", None), format!("Validation: 1:15: {} {}", TEXTS.put("`Bad` is not a value of `#!`:"), TEXTS.said));
                assert_eq!(
                    refuses("query($v: #!) { same(value: $v) }", Some(r#"{"v":Bad}"#)),
                    format!("Variables: 1:7: variable `$v`: {} {}", TEXTS.put("`Bad` is not a value of `#!`:"), TEXTS.said)
                );
                for document in ["{ option(value: Bad) }", "{ maybe(value: Bad) }", "{ or(value: Bad) }", "{ object(holds: {value: One, or: Bad}) }", "{ object(holds: {value: One, inner: {value: Bad}}) }", "query($v: # = Bad) { option(value: $v) }", "{ same(value: true) }", "{ same(value: [One]) }", "{ same(value: {value: One}) }", "{ same(value: RED) }"] {
                    refuses(document, None);
                }
                assert!(refuses("{ list(values: [One, Bad]) }", None).contains("in item 2, "));
                assert!(refuses("{ object(holds: {value: One, list: [Two, One, Bad]}) }", None).contains("in field `list`, in item 3, "));
                assert!(refuses("query($v: [#!]!) { list(values: $v) }", Some(r#"{"v":[One,Two,Bad]}"#)).contains("in item 3, "));
                assert!(refuses("query($v: Holds!) { object(holds: $v) }", Some(r#"{"v":{"value":One,"maybe":Bad}}"#)).contains("in field `maybe`, "));
                // Null is not for the scalar to say anything of.
                assert!(refused(Query, "{ same(value: null) }", None).ends_with(&TEXTS.put("`#!` cannot be null")));
            }

            /// What reads a value by hand, outside of a request, says what is wrong too.
            #[test]
            fn read_by_hand() {
                assert_eq!(<T as InputType>::read(Some(&Value::from(TEXTS.one))), Ok(one()));
                assert_eq!(<T as InputType>::read(Some(&Value::Null)), Err(TEXTS.said.to_owned()));
                assert_eq!(<T as InputType>::read(None), Err(TEXTS.put("it is not a value of `#`")));
                assert_eq!(<Vec<Option<T>> as InputType>::read(Some(&Value::from(vec![Some(TEXTS.other), None]))), Ok(vec![Some(two()), None]));
                assert_eq!(<Vec<T> as InputType>::read(Some(&Value::from(vec![TEXTS.other, TEXTS.wrong]))), Err(format!("in item 2, {}", TEXTS.said)));
            }
        }
    )*};
}
places! {
    chrono_utc: chrono::DateTime<chrono::Utc>, TIME, "2027-01-02T15:04:05Z";
    chrono_fixed: chrono::DateTime<chrono::FixedOffset>, TIME, "2027-01-02T15:04:05Z";
    jiff_timestamp: jiff::Timestamp, TIME, "2027-01-02T15:04:05Z";
    time_offset: time::OffsetDateTime, TIME, "2027-01-02T15:04:05Z";
    time_utc: time::UtcDateTime, TIME, "2027-01-02T15:04:05Z";
    chrono_date: chrono::NaiveDate, DATE, "2027-01-02";
    jiff_date: jiff::civil::Date, DATE, "2027-01-02";
    time_date: time::Date, DATE, "2027-01-02";
    std_duration: std::time::Duration, DURATION, "PT1H30M";
    chrono_delta: chrono::TimeDelta, DURATION, "PT1H30M";
    jiff_duration: jiff::SignedDuration, DURATION, "PT1H30M";
    time_duration: time::Duration, DURATION, "PT1H30M";
    uuid: uuid::Uuid, UUID, "550e8400-e29b-41d4-a716-446655440000";
    url: url::Url, URL, "https://example.com/";
    decimal: rust_decimal::Decimal, DECIMAL, "12.50";
}
