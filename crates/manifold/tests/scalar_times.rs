//! The scalars `Time` and `Date`: what is written for a value of each Rust type, and what each reads and
//! refuses. What a value is to be is said by the type's own crate, and never by the scalar.

mod scalar_kit;

use chrono::{FixedOffset, NaiveDate, Utc};
use scalar_kit::*;
use time::{OffsetDateTime, UtcDateTime, UtcOffset};

const NO_TIME: &str = "it is not a time with its offset, such as `2027-01-02T15:04:05Z`";
const NO_DATE: &str = "it is not a date, such as `2027-01-02`";
const NO_YEAR_OF_A_TIME: &str = "Time cannot represent a year before 0 or after 9999";
const NO_YEAR_OF_A_DATE: &str = "Date cannot represent a year before 0 or after 9999";

const HOUR: i32 = 3_600;
/// 2027-01-02T15:04:05Z.
const NOW: i128 = 1_798_902_245 * SECOND;
/// The first nanosecond of the year 0, and the one after the last of the year 9999.
const YEARS: [i128; 2] = [-62_167_219_200 * SECOND, 253_402_300_800 * SECOND];
/// The last one that a `jiff::Timestamp` has: 9999-12-30T22:00:00.999999999Z.
const JIFF_ENDS: i128 = YEARS[1] - 26 * 3_600 * SECOND + SECOND - 1;

/// The value of the moment at the offset, if the type keeps it, and its parts.
#[track_caller]
fn at<T: Moment>(nanos: i128, offset: i32) -> T {
    T::at(nanos, offset).unwrap_or_else(|| panic!("{} has no {nanos} at {offset}", std::any::type_name::<T>()))
}

/// What the type reads from `text`, as its parts.
fn parts<T: Moment>(text: &str) -> Result<(i128, i32), String> {
    read::<T>(text).map(|time| time.parts())
}

// ---- Times that are read ----------------------------------------------------------------

/// Each form in which a time is read: its moment, its offset in seconds and, for a type that keeps the
/// offset and for one in UTC, as what it is written.
#[test]
fn times_that_are_read() {
    const TIMES: [(&str, i128, i32, &str, &str); 27] = [
        ("2027-01-02T15:04:05Z", NOW, 0, "2027-01-02T15:04:05Z", "2027-01-02T15:04:05Z"),
        // In either case, as RFC 3339 has it.
        ("2027-01-02t15:04:05z", NOW, 0, "2027-01-02T15:04:05Z", "2027-01-02T15:04:05Z"),
        ("2027-01-02t16:04:05.5+01:00", NOW + SECOND / 2, HOUR, "2027-01-02T16:04:05.5+01:00", "2027-01-02T15:04:05.5Z"),
        // An offset of zero, which has one form of its own.
        ("2027-01-02T15:04:05+00:00", NOW, 0, "2027-01-02T15:04:05Z", "2027-01-02T15:04:05Z"),
        ("2027-01-02T15:04:05-00:00", NOW, 0, "2027-01-02T15:04:05Z", "2027-01-02T15:04:05Z"),
        // Others, with the day before and the day after in UTC.
        ("2027-01-02T20:34:05+05:30", NOW, 5 * HOUR + 1_800, "2027-01-02T20:34:05+05:30", "2027-01-02T15:04:05Z"),
        ("2027-01-02T14:34:05-00:30", NOW, -1_800, "2027-01-02T14:34:05-00:30", "2027-01-02T15:04:05Z"),
        ("2027-01-02T15:05:05+00:01", NOW, 60, "2027-01-02T15:05:05+00:01", "2027-01-02T15:04:05Z"),
        ("2027-01-03T15:03:05+23:59", NOW, 24 * HOUR - 60, "2027-01-03T15:03:05+23:59", "2027-01-02T15:04:05Z"),
        ("2027-01-01T15:05:05-23:59", NOW, 60 - 24 * HOUR, "2027-01-01T15:05:05-23:59", "2027-01-02T15:04:05Z"),
        ("2027-01-01T00:30:00+01:00", 1_798_759_800 * SECOND, HOUR, "2027-01-01T00:30:00+01:00", "2026-12-31T23:30:00Z"),
        // One digit of a second to nine, and the zeros that need not be there.
        ("2027-01-02T15:04:05.1Z", NOW + 100_000_000, 0, "2027-01-02T15:04:05.1Z", "2027-01-02T15:04:05.1Z"),
        ("2027-01-02T15:04:05.12Z", NOW + 120_000_000, 0, "2027-01-02T15:04:05.12Z", "2027-01-02T15:04:05.12Z"),
        ("2027-01-02T15:04:05.1234Z", NOW + 123_400_000, 0, "2027-01-02T15:04:05.1234Z", "2027-01-02T15:04:05.1234Z"),
        ("2027-01-02T15:04:05.12345678Z", NOW + 123_456_780, 0, "2027-01-02T15:04:05.12345678Z", "2027-01-02T15:04:05.12345678Z"),
        ("2027-01-02T15:04:05.123456789Z", NOW + 123_456_789, 0, "2027-01-02T15:04:05.123456789Z", "2027-01-02T15:04:05.123456789Z"),
        ("2027-01-02T15:04:05.000000001Z", NOW + 1, 0, "2027-01-02T15:04:05.000000001Z", "2027-01-02T15:04:05.000000001Z"),
        ("2027-01-02T15:04:05.050Z", NOW + 50_000_000, 0, "2027-01-02T15:04:05.05Z", "2027-01-02T15:04:05.05Z"),
        ("2027-01-02T15:04:05.0Z", NOW, 0, "2027-01-02T15:04:05Z", "2027-01-02T15:04:05Z"),
        ("2027-01-02T15:04:05.000000000-01:00", NOW + 3_600 * SECOND, -HOUR, "2027-01-02T15:04:05-01:00", "2027-01-02T16:04:05Z"),
        // The ends of a day, and the days that only some years have.
        ("1970-01-01T00:00:00Z", 0, 0, "1970-01-01T00:00:00Z", "1970-01-01T00:00:00Z"),
        ("1969-12-31T23:59:59.999999999Z", -1, 0, "1969-12-31T23:59:59.999999999Z", "1969-12-31T23:59:59.999999999Z"),
        ("2000-02-29T00:00:00Z", 951_782_400 * SECOND, 0, "2000-02-29T00:00:00Z", "2000-02-29T00:00:00Z"),
        ("2024-02-29T23:59:59Z", 1_709_251_199 * SECOND, 0, "2024-02-29T23:59:59Z", "2024-02-29T23:59:59Z"),
        // The first year that a text may have, and the last time that each of the types has.
        ("0000-01-01T00:00:00Z", YEARS[0], 0, "0000-01-01T00:00:00Z", "0000-01-01T00:00:00Z"),
        ("0000-02-29T12:00:00Z", YEARS[0] + 59 * DAY + DAY / 2, 0, "0000-02-29T12:00:00Z", "0000-02-29T12:00:00Z"),
        ("9999-12-30T22:00:00.999999999Z", JIFF_ENDS, 0, "9999-12-30T22:00:00.999999999Z", "9999-12-30T22:00:00.999999999Z"),
    ];
    fn check<T: Moment>() {
        let name = std::any::type_name::<T>();
        for (given, nanos, offset, kept, in_utc) in TIMES {
            let (offset, expected) = if T::KEEPS_ITS_OFFSET { (offset, kept) } else { (0, in_utc) };
            assert_eq!(parts::<T>(given), Ok((nanos, offset)), "{name} of {given:?}");
            assert_eq!(text(at::<T>(nanos, offset)), expected, "{name} of {given:?}");
            assert_eq!(parts::<T>(expected), Ok((nanos, offset)), "{name} of {expected:?}");
        }
    }
    each!(check::<chrono::DateTime<Utc>, chrono::DateTime<FixedOffset>, jiff::Timestamp, OffsetDateTime, UtcDateTime>());
}

/// The types do not end at the same moment. What one of them does not have is refused by it, and is a time
/// for another one.
#[test]
fn times_that_not_every_type_has() {
    let ends = "9999-12-31T23:59:59.999999999Z";
    each!(has::<chrono::DateTime<Utc>, chrono::DateTime<FixedOffset>, OffsetDateTime, UtcDateTime>(ends));
    fn has<T: Moment>(ends: &str) {
        assert_eq!(parts::<T>(ends), Ok((YEARS[1] - 1, 0)));
        assert_eq!(text(at::<T>(YEARS[1] - 1, 0)), ends);
    }
    refuses::<jiff::Timestamp>(NO_TIME, &["9999-12-30T22:00:01Z", ends, "9999-12-30T23:00:01+01:00"]);

    // A year of the text that is another one in UTC, before the first and after the last. What keeps
    // the offset writes it as it was. What does not has no text for it.
    let (before, after) = ("0000-01-01T00:00:00+00:01", "9999-12-31T23:59:59-00:01");
    let (first, last) = (YEARS[0] - 60 * SECOND, YEARS[1] + 59 * SECOND);
    assert_eq!(parts::<chrono::DateTime<FixedOffset>>(before), Ok((first, 60)));
    assert_eq!(parts::<chrono::DateTime<FixedOffset>>(after), Ok((last, -60)));
    assert_eq!(text(at::<chrono::DateTime<FixedOffset>>(first, 60)), before);
    assert_eq!(text(at::<chrono::DateTime<FixedOffset>>(last, -60)), after);
    assert_eq!(parts::<OffsetDateTime>(before), Ok((first, 60)));
    assert_eq!(text(at::<OffsetDateTime>(first, 60)), before);
    each!(no_year::<chrono::DateTime<Utc>, jiff::Timestamp, UtcDateTime>(before, first));
    each!(no_year::<chrono::DateTime<Utc>>(after, last));
    fn no_year<T: Moment>(given: &str, nanos: i128) {
        assert_eq!(parts::<T>(given), Ok((nanos, 0)));
        assert_eq!(written(vec![at::<T>(nanos, 0)]), [Err(NO_YEAR_OF_A_TIME.to_owned())]);
    }
    // These would have such a value, and panic where somebody asks for it in UTC.
    each!(refuses::<jiff::Timestamp, OffsetDateTime, UtcDateTime>(NO_TIME, &[after, "9999-12-31T23:59:59.999999999-23:59"]));
}

// ---- Times that are not ------------------------------------------------------------------

#[test]
fn texts_that_are_no_time() {
    let long = ["1", "0", "9"].map(|digit| format!("2027-01-02T15:04:05.{}Z", digit.repeat(100_000)));
    let texts = [
        "",
        " ",
        "Z",
        "now",
        "2027",
        "2027-01-02",
        "15:04:05Z",
        "2027-01-02T",
        "2027-01-02T15:04Z",
        "2027-01-02T15Z",
        // No offset, and what is none.
        "2027-01-02T15:04:05",
        "2027-01-02T15:04:05.5",
        "2027-01-02T15:04:05.",
        "2027-01-02T15:04:05+",
        "2027-01-02T15:04:05+01",
        "2027-01-02T15:04:05+0100",
        "2027-01-02T15:04:05+1:00",
        "2027-01-02T15:04:05+01:0",
        "2027-01-02T15:04:05+01:00:00",
        "2027-01-02T15:04:05 01:00",
        "2027-01-02T15:04:05*01:00",
        "2027-01-02T15:04:05+24:00",
        "2027-01-02T15:04:05-24:00",
        "2027-01-02T15:04:05+25:00",
        "2027-01-02T15:04:05+00:60",
        "2027-01-02T15:04:05+-1:00",
        "2027-01-02T15:04:05\u{2212}01:00",
        "2027-01-02T15:04:05ZZ",
        "2027-01-02T15:04:05Z+01:00",
        "2027-01-02T15:04:05 UTC",
        "2027-01-02T15:04:05 Z",
        "2027-01-02T15:04:05Z[UTC]",
        // Another character between the day and its time.
        "2027-01-02 15:04:05Z",
        "2027-01-02_15:04:05Z",
        "2027-01-0215:04:05Z",
        // No such day, hour, minute or second.
        "2027-00-02T15:04:05Z",
        "2027-13-02T15:04:05Z",
        "2027-01-00T15:04:05Z",
        "2027-01-32T15:04:05Z",
        "2027-02-29T15:04:05Z",
        "1900-02-29T15:04:05Z",
        "2024-02-30T15:04:05Z",
        "2027-04-31T15:04:05Z",
        "2027-01-02T24:00:00Z",
        "2027-01-02T15:60:05Z",
        "2027-01-02T15:04:61Z",
        "2027-01-02T99:99:99Z",
        // The character after `9`.
        "2027-01-0:T15:04:05Z",
        "2027-01-02T15:04:0:Z",
        // Not one of a second more either, which some minutes had.
        "2016-12-31T23:59:60Z",
        "2016-12-31T23:59:60.5Z",
        // No digit, ten of them, and something else than a digit.
        "2027-01-02T15:04:05.Z",
        "2027-01-02T15:04:05.+01:00",
        "2027-01-02T15:04:05.1234567890Z",
        "2027-01-02T15:04:05.0000000000Z",
        "2027-01-02T15:04:05,5Z",
        "2027-01-02T15:04:05.5.5Z",
        "2027-01-02T15:04:05.-5Z",
        "2027-01-02T15:04:05.5eZ",
        // Another number of digits, or a sign.
        "27-01-02T15:04:05Z",
        "02027-01-02T15:04:05Z",
        "+2027-01-02T15:04:05Z",
        "-2027-01-02T15:04:05Z",
        "-001-01-02T15:04:05Z",
        "10000-01-01T00:00:00Z",
        "2027-1-2T15:04:05Z",
        "2027-01-02T5:04:05Z",
        "2027-01-02T+5:04:05Z",
        "2027-01-02T15:-4:05Z",
        "20270102T150405Z",
        "2027-002T15:04:05Z",
        "2027-W01-2T15:04:05Z",
        // Something around it.
        " 2027-01-02T15:04:05Z",
        "2027-01-02T15:04:05Z ",
        "2027-01-02T15:04:05Z\n",
        "2027-01-02T15:04:05Z\0",
        "\"2027-01-02T15:04:05Z\"",
        "1798902245",
        "é",
        "2027-01-0éT15:04:05Z",
        "२०२७-०१-०२T१५:०४:०५Z",
        &long[0],
        &long[1],
        &long[2],
    ];
    each!(refuses::<chrono::DateTime<Utc>, chrono::DateTime<FixedOffset>, jiff::Timestamp, OffsetDateTime, UtcDateTime>(NO_TIME, &texts));
}

#[test]
fn values_that_are_no_text() {
    fn check<T: Scalar>(wrong: &str) {
        for value in no_strings() {
            assert_eq!(<T as manifold::InputType>::read(Some(&value)), Err(wrong.to_owned()), "{value}");
        }
    }
    each!(check::<chrono::DateTime<Utc>, chrono::DateTime<FixedOffset>, jiff::Timestamp, OffsetDateTime, UtcDateTime>(NO_TIME));
    each!(check::<NaiveDate, jiff::civil::Date, time::Date>(NO_DATE));
}

/// Nothing in any place of a text makes a panic, and nothing that is not ASCII is read.
#[test]
fn something_else_in_each_place() {
    fn time<T: Moment>() {
        for good in ["2027-01-02T15:04:05Z", "2024-02-29t23:59:59.123456789+23:59", "0000-01-01T00:00:00.0-00:00"] {
            spoiled(good, |text| assert!(text.is_ascii() || parts::<T>(text) == Err(NO_TIME.to_owned()), "{text:?}"));
            spoiled(good, |text| _ = read::<T>(text));
        }
    }
    fn date<T: Day>() {
        spoiled("2024-02-29", |text| assert!(text.is_ascii() || read::<T>(text) == Err(NO_DATE.to_owned()), "{text:?}"));
        spoiled("2024-02-29", |text| _ = read::<T>(text));
    }
    each!(time::<chrono::DateTime<Utc>, chrono::DateTime<FixedOffset>, jiff::Timestamp, OffsetDateTime, UtcDateTime>());
    each!(date::<NaiveDate, jiff::civil::Date, time::Date>());
}

// ---- Times that are written ---------------------------------------------------------------

/// A year that has not four digits is an error of the field, and the others are answered. It is the year
/// at the offset of the value, for it is that which would be written.
#[test]
fn years_that_cannot_be_written() {
    let wrong = || Err(NO_YEAR_OF_A_TIME.to_owned());
    let right = |text: &str| Ok(text.to_owned());
    let of = |moments: &[(i128, i32)]| written(moments.iter().map(|(nanos, offset)| at::<chrono::DateTime<FixedOffset>>(*nanos, *offset)).collect());
    let [first, end] = YEARS;
    assert_eq!(of(&[(first - 1, 0), (first, 0), (end - 1, 0), (end, 0)]), [wrong(), right("0000-01-01T00:00:00Z"), right("9999-12-31T23:59:59.999999999Z"), wrong()]);
    assert_eq!(of(&[(first, -60), (first - SECOND, 60), (end, -60), (end - SECOND, 60)]), [wrong(), right("0000-01-01T00:00:59+00:01"), right("9999-12-31T23:59:00-00:01"), wrong()]);
    // An offset that is not written does not bring the year back.
    assert_eq!(of(&[(first - SECOND, 61), (end, -61)]), [wrong(), wrong()]);

    let (least, most) = (chrono::DateTime::<Utc>::MIN_UTC, chrono::DateTime::<Utc>::MAX_UTC);
    assert_eq!(written(vec![least, most]), [wrong(), wrong()]);
    // Their local time is one that the crate does not have.
    let [west, east] = [-86_399, 86_399].map(|offset| FixedOffset::east_opt(offset).unwrap());
    let [further_west, further_east] = [60 - 24 * HOUR, 24 * HOUR - 60].map(|offset| FixedOffset::east_opt(offset).unwrap());
    let all = [least, most].into_iter().flat_map(|time| [west, east, further_west, further_east].map(|offset| time.with_timezone(&offset)));
    assert_eq!(written(all.collect()), vec![wrong(); 8]);

    assert_eq!(written(vec![jiff::Timestamp::MIN, jiff::Timestamp::MAX]), [wrong(), right("9999-12-30T22:00:00.999999999Z")]);
    assert_eq!(written(vec![UtcDateTime::MIN, UtcDateTime::MAX]), [wrong(), right("9999-12-31T23:59:59.999999999Z")]);
    let least = time::PrimitiveDateTime::MIN.assume_utc();
    let most = time::PrimitiveDateTime::MAX;
    let odd = [-1, 1].map(|seconds| UtcOffset::from_whole_seconds(seconds).unwrap());
    let values = vec![least, most.assume_utc(), most.assume_offset(odd[0]), most.assume_offset(odd[1]), time::PrimitiveDateTime::MIN.assume_offset(odd[1])];
    // The third one is in the year 10000 in UTC, which the crate does not have.
    assert_eq!(written(values), [wrong(), right("9999-12-31T23:59:59.999999999Z"), wrong(), right("9999-12-31T23:59:58.999999999Z"), wrong()]);
}

/// The error is told from a failure of the resolver by its kind, and stands at the value.
#[test]
fn a_year_is_an_error_at_its_place() {
    use manifold::*;

    #[derive(Object)]
    struct Query {
        at: Vec<Option<chrono::DateTime<Utc>>>,
        day: Option<NaiveDate>,
        x: i32,
    }
    let mut b = Schema::builder();
    b.register::<Query>();
    let query = Query { at: vec![Some(at(NOW, 0)), None, Some(at(YEARS[1], 0))], day: NaiveDate::from_ymd_opt(-1, 1, 1), x: 1 };
    let service = service(b, query);
    fails(&service, "{ at day x }", &[(NO_YEAR_OF_A_TIME, 3, r#"["at",2]"#), (NO_YEAR_OF_A_DATE, 6, r#"["day"]"#)], r#"{"at":["2027-01-02T15:04:05Z",null,null],"day":null,"x":1}"#);
    let Reply::Answered(response) = block_on(service.execute("{ at day }", None, None, Request::default())) else { panic!("the request is right") };
    assert_eq!(response.errors.iter().map(|error| error.kind).collect::<Vec<_>>(), [ErrorKind::Unrepresentable; 2]);
}

/// Offsets with seconds in them, as places had before they had zones, have no form. The moment is the
/// same one in UTC.
#[test]
fn an_offset_with_seconds() {
    for (offset, expected) in [
        (1_172, "2027-01-02T15:04:05Z"),
        (1, "2027-01-02T15:04:05Z"),
        (-1, "2027-01-02T15:04:05Z"),
        (59, "2027-01-02T15:04:05Z"),
        (-61, "2027-01-02T15:04:05Z"),
        (86_399, "2027-01-02T15:04:05Z"),
        (60, "2027-01-02T15:05:05+00:01"),
        (-3_660, "2027-01-02T14:03:05-01:01"),
    ] {
        assert_eq!(text(at::<chrono::DateTime<FixedOffset>>(NOW, offset)), expected, "{offset}");
        assert_eq!(text(at::<OffsetDateTime>(NOW, offset)), expected, "{offset}");
    }
}

/// `time` has offsets of a day and more, up to 26 hours, which have no form either.
#[test]
#[ignore = "such an offset is written as it is, and no scalar reads it"]
fn an_offset_of_a_day_and_more() {
    for offset in [24 * HOUR, 25 * HOUR + 3_540, -24 * HOUR, 60 - 26 * HOUR] {
        assert_eq!(text(at::<OffsetDateTime>(NOW, offset)), "2027-01-02T15:04:05Z", "{offset}");
    }
}

/// `chrono` has the second that some minutes are longer by, as more than a second of nanoseconds. There is
/// no text for it: it is the last moment before it is over, at whatever second and offset it is.
#[test]
fn leap_seconds_of_chrono() {
    let second = |hour, minute, second, nanos| NaiveDate::from_ymd_opt(2016, 12, 31).unwrap().and_hms_nano_opt(hour, minute, second, nanos).unwrap().and_utc();
    let leap = [1_000_000_000, 1_500_000_000, 1_999_999_999].map(|nanos| second(23, 59, 59, nanos));
    assert_eq!(written(leap.to_vec()), vec![Ok("2016-12-31T23:59:59.999999999Z".to_owned()); 3]);
    let there = leap.map(|leap| leap.with_timezone(&FixedOffset::east_opt(HOUR).unwrap()));
    assert_eq!(written(there.to_vec()), vec![Ok("2017-01-01T00:59:59.999999999+01:00".to_owned()); 3]);
    let odd = leap.map(|leap| leap.with_timezone(&FixedOffset::east_opt(-7).unwrap()));
    assert_eq!(written(odd.to_vec()), vec![Ok("2016-12-31T23:59:59.999999999Z".to_owned()); 3]);
    use chrono::Timelike;
    assert_eq!(text(second(12, 0, 30, 0).with_nanosecond(1_250_000_000).unwrap()), "2016-12-31T12:00:30.999999999Z");
    assert_eq!(text(second(23, 59, 59, 999_999_998)), "2016-12-31T23:59:59.999999998Z");
}

// ---- Dates --------------------------------------------------------------------------------

#[test]
fn dates() {
    fn check<T: Day>() {
        let day = |year, month, day| T::of(year, month, day).unwrap();
        reads::<T>(&[
            ("2027-01-02", day(2027, 1, 2), "2027-01-02"),
            ("2027-10-20", day(2027, 10, 20), "2027-10-20"),
            ("2027-12-31", day(2027, 12, 31), "2027-12-31"),
            ("2024-02-29", day(2024, 2, 29), "2024-02-29"),
            ("2000-02-29", day(2000, 2, 29), "2000-02-29"),
            ("0000-02-29", day(0, 2, 29), "0000-02-29"),
            ("0000-01-01", day(0, 1, 1), "0000-01-01"),
            ("0007-08-09", day(7, 8, 9), "0007-08-09"),
            ("0999-11-30", day(999, 11, 30), "0999-11-30"),
            ("9999-12-31", day(9999, 12, 31), "9999-12-31"),
        ]);
        let long = "1".repeat(100_000);
        let texts = [
            "",
            " ",
            "today",
            "2027",
            "2027-01",
            "2027-01-",
            "2027-1-2",
            "27-01-02",
            "2027/01/02",
            "2027.01.02",
            "20270102",
            "02-01-2027",
            "2027-002",
            "2027-W01-2",
            "2027-01-02T15:04:05Z",
            "2027-01-02Z",
            "2027-00-02",
            "2027-13-02",
            "2027-01-00",
            "2027-01-32",
            "2027-02-29",
            "1900-02-29",
            "2024-02-30",
            "2027-04-31",
            "10000-01-01",
            "+2027-01-02",
            "-2027-01-02",
            "-001-01-02",
            "02027-01-02",
            "2027--1-02",
            "2027-01-+2",
            "2027-01-0:",
            " 2027-01-02",
            "2027-01-02 ",
            "2027-01-02\n",
            "202é-01-02",
            "é27-01-02",
            "2027‐01‐02",
            "२०२७-०१-०२",
            &long,
        ];
        refuses::<T>(NO_DATE, &texts);
        // The day before the first that has a text.
        assert_eq!(written(vec![day(-1, 12, 31), day(-9999, 1, 1)]), vec![Err(NO_YEAR_OF_A_DATE.to_owned()); 2]);
    }
    each!(check::<NaiveDate, jiff::civil::Date, time::Date>());
    // Only this one has later years.
    let after = [NaiveDate::from_ymd_opt(10_000, 1, 1).unwrap(), NaiveDate::MIN, NaiveDate::MAX];
    assert_eq!(written(after.to_vec()), vec![Err(NO_YEAR_OF_A_DATE.to_owned()); 3]);
    let ends = |text: &str| [Err(NO_YEAR_OF_A_DATE.to_owned()), Ok(text.to_owned())];
    assert_eq!(written(vec![jiff::civil::Date::MIN, jiff::civil::Date::MAX]), ends("9999-12-31"));
    assert_eq!(written(vec![time::Date::MIN, time::Date::MAX]), ends("9999-12-31"));
}
