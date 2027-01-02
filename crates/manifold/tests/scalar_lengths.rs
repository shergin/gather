//! The scalar `Duration`: what is written for a value of each Rust type, and what each reads and
//! refuses.

mod scalar_kit;

use std::time::Duration;

use chrono::TimeDelta;
use jiff::SignedDuration;
use scalar_kit::*;

const NO_DURATION: &str = "it is not a duration, such as `P1DT2H30M`";
const CALENDAR: &str = "years and months have no fixed length, and days do: `P30D`";
const RANGE: &str = "it is a duration that is out of range";

const MINUTE: i128 = 60 * SECOND;
const HOUR: i128 = 60 * MINUTE;
const WEEK: i128 = 7 * DAY;

/// Each form in which a duration is read, its nanoseconds, and as what they are written.
const DURATIONS: [(&str, i128, &str); 58] = [
    ("PT0S", 0, "PT0S"),
    ("P0D", 0, "PT0S"),
    ("P0W", 0, "PT0S"),
    ("PT0H", 0, "PT0S"),
    ("PT0.0S", 0, "PT0S"),
    ("P0W0DT0H0M0.000000000S", 0, "PT0S"),
    // Each part alone.
    ("PT1S", SECOND, "PT1S"),
    ("PT1M", MINUTE, "PT1M"),
    ("PT1H", HOUR, "PT1H"),
    ("P1D", DAY, "P1D"),
    ("P1W", WEEK, "P7D"),
    // Two of them, and more.
    ("P1W1D", WEEK + DAY, "P8D"),
    ("P1WT1H", WEEK + HOUR, "P7DT1H"),
    ("P1DT1S", DAY + SECOND, "P1DT1S"),
    ("P1DT1M", DAY + MINUTE, "P1DT1M"),
    ("PT1H1S", HOUR + SECOND, "PT1H1S"),
    ("PT1M30S", MINUTE + 30 * SECOND, "PT1M30S"),
    ("P1DT2H30M", DAY + 2 * HOUR + 30 * MINUTE, "P1DT2H30M"),
    ("P2W3DT4H5M6.789S", 2 * WEEK + 3 * DAY + 4 * HOUR + 5 * MINUTE + 6_789_000_000, "P17DT4H5M6.789S"),
    // As much of a part as there is, and zeros before it.
    ("PT59S", 59 * SECOND, "PT59S"),
    ("PT60S", MINUTE, "PT1M"),
    ("PT61S", MINUTE + SECOND, "PT1M1S"),
    ("PT3600S", HOUR, "PT1H"),
    ("PT59M", 59 * MINUTE, "PT59M"),
    ("PT90M", HOUR + 30 * MINUTE, "PT1H30M"),
    ("PT23H59M59.999999999S", DAY - 1, "PT23H59M59.999999999S"),
    ("PT24H", DAY, "P1D"),
    ("PT86400S", DAY, "P1D"),
    ("PT86401S", DAY + SECOND, "P1DT1S"),
    ("PT36H", DAY + 12 * HOUR, "P1DT12H"),
    ("P10D", 10 * DAY, "P10D"),
    ("P30D", 30 * DAY, "P30D"),
    ("P400D", 400 * DAY, "P400D"),
    ("PT007M", 7 * MINUTE, "PT7M"),
    ("P0000000000000000000000000001D", DAY, "P1D"),
    // Parts of a second.
    ("PT0.5S", SECOND / 2, "PT0.5S"),
    ("PT0.50S", SECOND / 2, "PT0.5S"),
    ("PT1.05S", SECOND + 50_000_000, "PT1.05S"),
    ("PT0.000000001S", 1, "PT0.000000001S"),
    ("PT0.123456789S", 123_456_789, "PT0.123456789S"),
    ("PT59.999999999S", MINUTE - 1, "PT59.999999999S"),
    ("P1DT0.1S", DAY + SECOND / 10, "P1DT0.1S"),
    // And of whichever part is the last.
    ("PT1.5M", 90 * SECOND, "PT1M30S"),
    ("PT0.5H", 30 * MINUTE, "PT30M"),
    ("PT1H0.25M", HOUR + 15 * SECOND, "PT1H15S"),
    ("P0.5D", 12 * HOUR, "PT12H"),
    ("P1.5W", 10 * DAY + 12 * HOUR, "P10DT12H"),
    ("P1W0.5D", WEEK + 12 * HOUR, "P7DT12H"),
    // More than nine digits go to the nearest nanosecond.
    ("PT0.1234567894S", 123_456_789, "PT0.123456789S"),
    ("PT0.1234567895S", 123_456_790, "PT0.12345679S"),
    ("PT0.0000000004999S", 0, "PT0S"),
    ("PT0.0000000005S", 1, "PT0.000000001S"),
    ("PT0.99999999949S", SECOND - 1, "PT0.999999999S"),
    ("PT0.9999999999S", SECOND, "PT1S"),
    ("PT59.9999999999S", MINUTE, "PT1M"),
    ("PT0.1H", 6 * MINUTE, "PT6M"),
    // A third of an hour, and of a week.
    ("PT0.333333333333333333H", 20 * MINUTE, "PT20M"),
    ("P0.333333333333333333W", WEEK / 3, "P2DT8H"),
];

#[test]
fn durations_that_are_read() {
    fn check<T: Length>() {
        let values: Vec<(&str, T, &str)> = DURATIONS.iter().map(|(given, nanos, expected)| (*given, T::of(*nanos).unwrap(), *expected)).collect();
        reads::<T>(&values);
    }
    each!(check::<Duration, TimeDelta, SignedDuration, time::Duration>());
}

/// With a sign before all of it, for the types that have one.
#[test]
fn negative_durations() {
    fn check<T: Length>() {
        let negative: Vec<(String, i128, String)> = DURATIONS.iter().map(|(given, nanos, expected)| (format!("-{given}"), -nanos, format!("-{expected}"))).collect();
        // Nothing has no sign.
        let values: Vec<(&str, T, &str)> = negative.iter().map(|(given, nanos, expected)| (&**given, T::of(*nanos).unwrap(), if *nanos == 0 { "PT0S" } else { expected })).collect();
        reads::<T>(&values);
    }
    each!(check::<TimeDelta, SignedDuration, time::Duration>());
    refuses::<Duration>(RANGE, &["-PT1S", "-PT0.000000001S", "-P1D", "-P1W"]);
    reads::<Duration>(&[("-PT0S", Duration::ZERO, "PT0S"), ("-PT0.0000000001S", Duration::ZERO, "PT0S")]);
}

/// The shortest and the longest of each type have a text, and what is one nanosecond beyond, or a great
/// deal, is refused as what it is.
#[test]
fn the_ends_of_each_type() {
    fn check<T: Length>(texts: [&str; 2], beyond: &[&str]) {
        let [least, most] = T::ENDS;
        reads::<T>(&[(texts[0], least, texts[0]), (texts[1], most, texts[1])]);
        refuses::<T>(RANGE, beyond);
        let nines = "9".repeat(100_000);
        for huge in [
            "18446744073709551615W",
            "18446744073709551616D",
            "18446744073709551615WT18446744073709551615H18446744073709551615M",
            "99999999999999999999.5D",
            &format!("{nines}D"),
            &format!("T{nines}S"),
        ] {
            let [huge, negative] = ["P", "-P"].map(|start| format!("{start}{huge}{}", if huge.ends_with('M') { "18446744073709551615.999999999999S" } else { "" }));
            refuses::<T>(RANGE, &[&huge, &negative]);
        }
    }
    check::<Duration>(["PT0S", "P213503982334601DT7H15.999999999S"], &["P213503982334601DT7H16S", "PT18446744073709551616S", "PT18446744073709551615.9999999999S"]);
    check::<TimeDelta>(
        ["-P106751991167DT7H12M55.807S", "P106751991167DT7H12M55.807S"],
        &["P106751991167DT7H12M55.807000001S", "-P106751991167DT7H12M55.807000001S", "P106751991167DT7H12M56S", "PT9223372036854775807S", "PT9223372036854775808S"],
    );
    let beyond = ["P106751991167300DT15H30M8S", "-P106751991167300DT15H30M9S", "-PT9223372036854775808.9999999999S", "PT9223372036854775808S"];
    let texts = ["-P106751991167300DT15H30M8.999999999S", "P106751991167300DT15H30M7.999999999S"];
    check::<SignedDuration>(texts, &beyond);
    check::<time::Duration>(texts, &beyond);
}

#[test]
fn texts_that_are_no_duration() {
    let long = ["1", "P", "PT", "."].map(|part| part.repeat(50_000));
    let texts = [
        "",
        " ",
        "P",
        "-P",
        "PT",
        "-PT",
        "-",
        "--P1D",
        "+P1D",
        "P-1D",
        "P+1D",
        "-P-1D",
        "1D",
        "D",
        "PD",
        "PTS",
        "P1",
        "PT1",
        "1",
        "90",
        "1 hour",
        "1h",
        "1:30:00",
        "01:00:00",
        "one day",
        // A letter in the other case.
        "p1d",
        "P1d",
        "Pt1S",
        "PT1s",
        // A part on the other side of the `T`, or the `T` with nothing after it, or twice.
        "P1S",
        "P1H",
        "PT1D",
        "PT1W",
        "P1DT",
        "P1D1H",
        "PT1HT1M",
        "P1DT1DT1S",
        "PTT1S",
        "T1S",
        // In another order, or twice.
        "P1D1W",
        "PT1M1H",
        "PT1S1M",
        "PT1S1H",
        "P1D1D",
        "PT1S1S",
        "PT1H1H",
        // A fraction that is none, or that is of another part than the last.
        "P1.D",
        "P.5D",
        "PT.S",
        "PT1.S",
        "PT.5S",
        "PT1.5.5S",
        "PT1..5S",
        "PT1,5S",
        "PT1.-5S",
        "PT1.5",
        "P0.5DT1H",
        "P1.5W1D",
        "PT0.5H1M",
        "PT1.5M1S",
        "PT1.0H1S",
        "PT1e3S",
        // Something around it or in it.
        " PT1S",
        "PT1S ",
        "PT1S\n",
        "PT1S\0",
        "P 1D",
        "P1 D",
        "P1DPT1H",
        "P1D,T1H",
        "P1Q",
        "PéD",
        "P1é",
        "P1Dé",
        "éP1D",
        "P१D",
        "PT१S",
        "P0001-01-01T00:00:00",
        "2027-01-02T15:04:05Z",
        "PT1S/PT1S",
        &long[0],
        &long[1],
        &long[2],
        &long[3],
    ];
    each!(refuses::<Duration, TimeDelta, SignedDuration, time::Duration>(NO_DURATION, &texts));
    for value in no_strings() {
        assert_eq!(<Duration as manifold::InputType>::read(Some(&value)), Err(NO_DURATION.to_owned()), "{value}");
        assert_eq!(<time::Duration as manifold::InputType>::read(Some(&value)), Err(NO_DURATION.to_owned()), "{value}");
    }
}

/// Whoever sends a year or a month is told what to send. It is a month only before the `T`.
#[test]
fn years_and_months() {
    let texts = ["P1Y", "P1M", "-P1M", "P0Y", "P0M", "P1Y2M", "P1M1D", "P1Y1D", "P2M1W", "P1YT1M", "P1.5Y", "P1Y2M3DT4H5M6S", "P99999999999999999999Y", "P1Y1Y"];
    each!(refuses::<Duration, TimeDelta, SignedDuration, time::Duration>(CALENDAR, &texts));
    reads::<Duration>(&[("PT1M", Duration::from_secs(60), "PT1M")]);
}

#[test]
fn something_else_in_each_place() {
    fn check<T: Length>() {
        for good in ["P1W2DT3H4M5.678S", "-PT1H30M", "P1D", "PT0.0000000005S", "P18446744073709551615WT18446744073709551615S"] {
            spoiled(good, |text| assert!(text.is_ascii() || read::<T>(text).is_err(), "{text:?}"));
            spoiled(good, |text| _ = read::<T>(text));
        }
    }
    each!(check::<Duration, TimeDelta, SignedDuration, time::Duration>());
}
