//! What the tests of the scalars of other crates share: what a field writes for a value, what an
//! argument reads from a text, and numbers that look random.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

#[path = "../schema_kit/mod.rs"]
mod schema_kit;

use std::fmt::Debug;

use manifold::*;
pub use schema_kit::*;

/// A Rust type that is a scalar, with what the tests ask of one.
pub trait Scalar: ScalarType + InputType<Kind = Leaf> + OutputType<Kind = Leaf> + Output + OutputRef + Clone + Debug + PartialEq + Send + Sync {}

impl<T: ScalarType + InputType<Kind = Leaf> + OutputType<Kind = Leaf> + Output + OutputRef + Clone + Debug + PartialEq + Send + Sync> Scalar for T {}

struct All<T>(Vec<T>);

/// What a field writes for each of `values`: its text, or its error.
#[track_caller]
pub fn written<T: Scalar>(values: Vec<T>) -> Vec<Result<String, String>> {
    let count = values.len();
    let mut b = Schema::builder();
    let (query, ty) = (b.object::<All<T>>("Query"), b.register_scalar::<T>());
    b.field(query, "all", ty.list(), by_ref(|query: &All<T>| &query.0));
    let Reply::Answered(response) = block_on(service(b, All(values)).execute("{ all }", None, None, Request::default())) else { panic!("the request is right") };
    let data = plan::json::parse(std::str::from_utf8(&response.data).unwrap()).unwrap();
    let texts = data.get("all").and_then(Value::as_list).expect("a list");
    assert_eq!(texts.len(), count);
    let mut errors = response.errors.iter();
    let mut text = |value: &Value| value.as_str().map(str::to_owned).ok_or_else(|| errors.next().expect("a null has an error").message.to_string());
    let all = texts.iter().map(&mut text).collect();
    assert!(errors.next().is_none());
    all
}

/// What a field writes for `value`, which has a text.
#[track_caller]
pub fn text<T: Scalar>(value: T) -> String {
    written(vec![value]).remove(0).unwrap_or_else(|error| panic!("{error}"))
}

/// One argument, `value`.
pub struct One<T>(pub T);

impl<T: InputType + Send + Sync + 'static> Arguments for One<T> {
    fn declare(schema: &mut SchemaBuilder, arguments: &mut ArgumentList) {
        let ty = T::ty(schema);
        arguments.argument("value", ty);
    }

    fn read(arguments: &ArgumentSet) -> Result<Self, String> {
        T::read(arguments.get("value")).map(One)
    }
}

/// A service whose one field, `same`, writes what it is given as `value`.
#[track_caller]
pub fn same<T: Scalar>() -> Service {
    struct Query;
    let mut b = Schema::builder();
    let (query, ty) = (b.object::<Query>("Query"), b.register_scalar::<T>());
    b.field(query, "same", ty, |_: &Query, Args(One(value)): Args<One<T>>| value.clone()).args::<One<T>>();
    service(b, Query)
}

/// What an argument reads from the string `text`.
pub fn read<T: Scalar>(text: &str) -> Result<T, String> {
    <T as InputType>::read(Some(&Value::from(text)))
}

/// Checks that each text is read as its value, that the value is written as the other text, and that
/// this is read as the same again.
#[track_caller]
pub fn reads<T: Scalar>(cases: &[(&str, T, &str)]) {
    let texts = written(cases.iter().map(|(_, value, _)| value.clone()).collect());
    for ((given, value, expected), text) in cases.iter().zip(texts) {
        let name = std::any::type_name::<T>();
        assert_eq!(read::<T>(given).as_ref(), Ok(value), "{name} of {given:?}");
        assert_eq!(text.as_deref(), Ok(*expected), "{name} {value:?}");
        assert_eq!(read::<T>(expected).as_ref(), Ok(value), "{name} of {expected:?}");
    }
}

/// Checks that none of `texts` is read, each for the reason `wrong`.
#[track_caller]
pub fn refuses<T: Scalar>(wrong: &str, texts: &[&str]) {
    for text in texts {
        assert_eq!(read::<T>(text), Err(wrong.to_owned()), "{} of {text:?}", std::any::type_name::<T>());
    }
}

/// The values that are no string, each of which no scalar takes that is written as one.
pub fn no_strings() -> [Value; 7] {
    let list = Value::List(vec![Value::from("2027-01-02")]);
    [Value::Null, Value::from(20270102), Value::from(1.5), Value::from(true), Value::enumeration("P1D"), list, Value::from([("day", "2027-01-02")])]
}

// ---- Random numbers ---------------------------------------------------------------------

/// A sequence of numbers that looks random and depends on its seed alone.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Random {
        Random(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number from `from` to `to`, both of which it may be.
    pub fn within(&mut self, from: i128, to: i128) -> i128 {
        let wide = u128::from(self.next()) << 64 | u128::from(self.next());
        from + (wide % (to - from + 1) as u128) as i128
    }

    /// A number from 0 up to `end`, which is left out.
    pub fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    /// True once in `n` times.
    pub fn once_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

// ---- Moments, days and durations, as each crate has them --------------------------------

pub const SECOND: i128 = 1_000_000_000;
pub const DAY: i128 = 86_400 * SECOND;

/// A type whose values are moments, which its own crate makes and takes apart.
pub trait Moment: Scalar {
    /// The moment that is `nanos` after the start of 1970, at an offset of `offset` seconds if the
    /// type keeps one, and if it has such a moment.
    fn at(nanos: i128, offset: i32) -> Option<Self>;
    /// The nanoseconds after the start of 1970, and the offset in seconds. Two values are equal
    /// for their crates whatever offsets they have.
    fn parts(&self) -> (i128, i32);
    const KEEPS_ITS_OFFSET: bool;
}

fn seconds(nanos: i128) -> Option<(i64, u32)> {
    Some((i64::try_from(nanos.div_euclid(SECOND)).ok()?, nanos.rem_euclid(SECOND) as u32))
}

impl Moment for chrono::DateTime<chrono::Utc> {
    fn at(nanos: i128, _: i32) -> Option<Self> {
        let (seconds, nanos) = seconds(nanos)?;
        chrono::DateTime::from_timestamp(seconds, nanos)
    }
    fn parts(&self) -> (i128, i32) {
        (i128::from(self.timestamp()) * SECOND + i128::from(self.timestamp_subsec_nanos()), 0)
    }
    const KEEPS_ITS_OFFSET: bool = false;
}

impl Moment for chrono::DateTime<chrono::FixedOffset> {
    fn at(nanos: i128, offset: i32) -> Option<Self> {
        Some(chrono::DateTime::<chrono::Utc>::at(nanos, 0)?.with_timezone(&chrono::FixedOffset::east_opt(offset)?))
    }
    fn parts(&self) -> (i128, i32) {
        (self.to_utc().parts().0, self.offset().local_minus_utc())
    }
    const KEEPS_ITS_OFFSET: bool = true;
}

impl Moment for jiff::Timestamp {
    fn at(nanos: i128, _: i32) -> Option<Self> {
        jiff::Timestamp::from_nanosecond(nanos).ok()
    }
    fn parts(&self) -> (i128, i32) {
        (self.as_nanosecond(), 0)
    }
    const KEEPS_ITS_OFFSET: bool = false;
}

impl Moment for time::OffsetDateTime {
    fn at(nanos: i128, offset: i32) -> Option<Self> {
        time::OffsetDateTime::from_unix_timestamp_nanos(nanos).ok()?.checked_to_offset(time::UtcOffset::from_whole_seconds(offset).ok()?)
    }
    fn parts(&self) -> (i128, i32) {
        (self.unix_timestamp_nanos(), self.offset().whole_seconds())
    }
    const KEEPS_ITS_OFFSET: bool = true;
}

impl Moment for time::UtcDateTime {
    fn at(nanos: i128, _: i32) -> Option<Self> {
        time::UtcDateTime::from_unix_timestamp_nanos(nanos).ok()
    }
    fn parts(&self) -> (i128, i32) {
        (self.unix_timestamp_nanos(), 0)
    }
    const KEEPS_ITS_OFFSET: bool = false;
}

/// A type whose values are days.
pub trait Day: Scalar {
    fn of(year: i32, month: u8, day: u8) -> Option<Self>;
}

impl Day for chrono::NaiveDate {
    fn of(year: i32, month: u8, day: u8) -> Option<Self> {
        chrono::NaiveDate::from_ymd_opt(year, month.into(), day.into())
    }
}

impl Day for jiff::civil::Date {
    fn of(year: i32, month: u8, day: u8) -> Option<Self> {
        jiff::civil::Date::new(year.try_into().ok()?, month as i8, day as i8).ok()
    }
}

impl Day for time::Date {
    fn of(year: i32, month: u8, day: u8) -> Option<Self> {
        time::Date::from_calendar_date(year, time::Month::try_from(month).ok()?, day).ok()
    }
}

/// A type whose values are durations.
pub trait Length: Scalar {
    /// The duration of `nanos` nanoseconds, if the type has it.
    fn of(nanos: i128) -> Option<Self>;
    fn nanos(&self) -> i128;
    /// The shortest and the longest.
    const ENDS: [Self; 2];
}

impl Length for std::time::Duration {
    fn of(nanos: i128) -> Option<Self> {
        Some(std::time::Duration::new((nanos.div_euclid(SECOND)).try_into().ok()?, nanos.rem_euclid(SECOND) as u32))
    }
    fn nanos(&self) -> i128 {
        self.as_nanos() as i128
    }
    const ENDS: [Self; 2] = [std::time::Duration::ZERO, std::time::Duration::MAX];
}

impl Length for chrono::TimeDelta {
    fn of(nanos: i128) -> Option<Self> {
        let (seconds, nanos) = seconds(nanos)?;
        chrono::TimeDelta::new(seconds, nanos)
    }
    fn nanos(&self) -> i128 {
        i128::from(self.num_seconds()) * SECOND + i128::from(self.subsec_nanos())
    }
    const ENDS: [Self; 2] = [chrono::TimeDelta::MIN, chrono::TimeDelta::MAX];
}

impl Length for jiff::SignedDuration {
    fn of(nanos: i128) -> Option<Self> {
        Some(jiff::SignedDuration::new((nanos / SECOND).try_into().ok()?, (nanos % SECOND) as i32))
    }
    fn nanos(&self) -> i128 {
        self.as_nanos()
    }
    const ENDS: [Self; 2] = [jiff::SignedDuration::MIN, jiff::SignedDuration::MAX];
}

impl Length for time::Duration {
    fn of(nanos: i128) -> Option<Self> {
        Some(time::Duration::new((nanos / SECOND).try_into().ok()?, (nanos % SECOND) as i32))
    }
    fn nanos(&self) -> i128 {
        self.whole_nanoseconds()
    }
    const ENDS: [Self; 2] = [time::Duration::MIN, time::Duration::MAX];
}

/// Calls `$function` for each of the types.
#[allow(unused_macros)]
macro_rules! each {
    ($function:ident::<$($ty:ty),*>$arguments:tt) => {
        $($crate::scalar_kit::each!(@ $function $ty, $arguments);)*
    };
    (@ $function:ident $ty:ty, $arguments:tt) => {
        $function::<$ty>$arguments
    };
}
#[allow(unused_imports)]
pub(crate) use each;

/// Hands `text` over with something else in each place: a byte that is not ASCII, one that is, and
/// nothing, and with each of them between two bytes. None of these is to panic, whatever is made of it.
pub fn spoiled(text: &str, mut each: impl FnMut(&str)) {
    for (at, kept) in text.char_indices() {
        let (before, after) = (&text[..at], &text[at + kept.len_utf8()..]);
        each(before);
        each(after);
        for other in ["", "é", "५", "\u{2028}", "😀", "\0", "-", "+", ".", ":", " ", "T", "9", "0"] {
            each(&format!("{before}{other}{after}"));
            each(&format!("{before}{other}{kept}{after}"));
        }
    }
}
