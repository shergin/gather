//! Random values and random texts of each scalar, held to what this file makes of them by itself: the
//! calendar, the forms and the arithmetic are written here a second time, in another way, and for no crate.
//! Where a crate reads the same texts, it has to read the same.

mod scalar_kit;

use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, TimeDelta, Utc};
use jiff::{SignedDuration, Timestamp};
use rust_decimal::Decimal;
use scalar_kit::*;
use time::{OffsetDateTime, UtcDateTime};
use url::Url;
use uuid::Uuid;

/// How many cases there are of each kind.
const CASES: usize = if cfg!(debug_assertions) { 20_000 } else { 500_000 };

// ---- The calendar -------------------------------------------------------------------------

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_of(year: i64, month: i64) -> i64 {
    match month {
        2 => 28 + i64::from(is_leap(year)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The days from the first of the year 0 to the first of `year`, which is not before it.
fn days_before(year: i64) -> i64 {
    if year == 0 {
        return 0;
    }
    let past = year - 1;
    // The year 0 is a leap year.
    365 * year + past / 4 - past / 100 + past / 400 + 1
}

/// The days from the first of the year 0 to 1970.
const EPOCH: i64 = 719_528;

/// The days since the start of 1970 to a day of the years 0 to 9999, if there is such a day.
fn days(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(1..=12).contains(&month) || day < 1 || day > days_of(year, month) {
        return None;
    }
    Some(days_before(year) + (1..month).map(|month| days_of(year, month)).sum::<i64>() + day - 1 - EPOCH)
}

/// The day so many days after the start of 1970, if it is in the years 0 to 9999.
fn day(days: i64) -> Option<(i64, i64, i64)> {
    let days = Some(days + EPOCH).filter(|days| (0..days_before(10_000)).contains(days))?;
    // A year is never shorter than this makes it, so it is this one or one before it.
    let year = (0..=days / 365).rev().find(|year| days_before(*year) <= days)?;
    let (mut month, mut left) = (1, days - days_before(year));
    while left >= days_of(year, month) {
        left -= days_of(year, month);
        month += 1;
    }
    Some((year, month, left + 1))
}

/// A moment with its offset in minutes as RFC 3339 writes it, if it has a form.
fn time_text(nanos: i128, offset: i64) -> Option<String> {
    let local = nanos + i128::from(offset) * 60 * SECOND;
    let (year, month, day) = day(local.div_euclid(DAY) as i64)?;
    let rest = local.rem_euclid(DAY);
    let (seconds, nanos) = (rest / SECOND, rest % SECOND);
    let fraction = format!(".{nanos:09}");
    let fraction = fraction.trim_end_matches('0').trim_end_matches('.');
    let zone = match offset {
        0 => "Z".to_owned(),
        _ => format!("{}{:02}:{:02}", if offset < 0 { '-' } else { '+' }, offset.abs() / 60, offset.abs() % 60),
    };
    Some(format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{fraction}{zone}", seconds / 3_600, seconds / 60 % 60, seconds % 60))
}

// ---- The texts ----------------------------------------------------------------------------

/// Whether `text` has the form `form`, in which a `9` is any digit and every other character itself.
fn is_like(text: &str, form: &str) -> bool {
    text.len() == form.len() && text.bytes().zip(form.bytes()).all(|(byte, form)| if form == b'9' { byte.is_ascii_digit() } else { byte == form })
}

fn date_days(text: &str) -> Option<i64> {
    let number = |from: usize, to: usize| text[from..to].parse::<i64>().unwrap();
    is_like(text, "9999-99-99").then(|| days(number(0, 4), number(5, 7), number(8, 10)))?
}

/// The moment that a text is, in nanoseconds since the start of 1970, and its offset in minutes.
fn time_parts(text: &str) -> Option<(i128, i64)> {
    let text = text.to_ascii_uppercase();
    let (text, offset) = match text.strip_suffix('Z') {
        Some(text) => (text, 0),
        None => {
            let (text, zone) = text.split_at_checked(text.len().checked_sub(6)?)?;
            if !is_like(zone, "+99:99") && !is_like(zone, "-99:99") {
                return None;
            }
            let (hours, minutes) = (zone[1..3].parse::<i64>().unwrap(), zone[4..].parse::<i64>().unwrap());
            let minutes = (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)?;
            (text, if zone.starts_with('-') { -minutes } else { minutes })
        }
    };
    let (text, fraction) = text.split_once('.').map_or((text, None), |(text, fraction)| (text, Some(fraction)));
    let nanos = match fraction {
        None => 0,
        Some(digits) if (1..=9).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit()) => format!("{digits:0<9}").parse::<i128>().unwrap(),
        Some(_) => return None,
    };
    let (date, time) = text.split_once('T')?;
    let days = date_days(date)?;
    if !is_like(time, "99:99:99") {
        return None;
    }
    let [hour, minute, second] = [0, 3, 6].map(|at| time[at..at + 2].parse::<i128>().unwrap());
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let local = i128::from(days) * DAY + (hour * 3_600 + minute * 60 + second) * SECOND + nanos;
    Some((local - i128::from(offset) * 60 * SECOND, offset))
}

/// What a text is as a duration, in nanoseconds.
fn length_nanos(text: &str) -> Option<i128> {
    let (sign, text) = if let Some(text) = text.strip_prefix('-') { (-1, text) } else { (1, text) };
    let mut left = text.strip_prefix('P')?.chars().peekable();
    // The units that may still come, the last of them first.
    let mut units = vec![('S', SECOND), ('M', 60 * SECOND), ('H', 3_600 * SECOND), ('T', 0), ('D', DAY), ('W', 7 * DAY)];
    let (mut total, mut some, mut done) = (0, false, false);
    while let Some(next) = left.peek() {
        if *next == 'T' {
            // It is passed by once, and what follows is a part.
            while units.pop()?.0 != 'T' {}
            left.next();
            some = false;
            continue;
        }
        let mut number = String::new();
        while let Some(next) = left.next_if(|next| next.is_ascii_digit() || *next == '.') {
            number.push(next);
        }
        let (whole, fraction) = number.split_once('.').unwrap_or((&number, "0"));
        if done || whole.is_empty() || fraction.is_empty() || fraction.contains('.') {
            return None;
        }
        done = number.contains('.');
        let unit = left.next()?;
        let length = loop {
            match units.pop()? {
                ('T', _) => return None,
                (next, length) if next == unit => break length,
                _ => {}
            }
        };
        total += whole.parse::<i128>().ok().filter(|whole| *whole <= u64::MAX.into())? * length;
        // To the nearest, by what eighteen digits say.
        let fraction = &fraction[..fraction.len().min(18)];
        let one = 10_i128.pow(fraction.len() as u32);
        total += (2 * fraction.parse::<i128>().unwrap() * length + one) / (2 * one);
        some = true;
    }
    some.then_some(sign * total)
}

/// A duration in its one form.
fn length_text(nanos: i128) -> String {
    let (sign, left) = if nanos < 0 { ("-", -nanos) } else { ("", nanos) };
    let seconds = left / SECOND;
    let part = |number: i128, unit: &str| if number == 0 { String::new() } else { format!("{number}{unit}") };
    let (days, hours, minutes) = (part(seconds / 86_400, "D"), part(seconds / 3_600 % 24, "H"), part(seconds / 60 % 60, "M"));
    let rest = format!("{}.{:09}", seconds % 60, left % SECOND);
    let rest = rest.trim_end_matches('0').trim_end_matches('.');
    let rest = if left % (60 * SECOND) == 0 { String::new() } else { format!("{rest}S") };
    match format!("{hours}{minutes}{rest}") {
        time if !time.is_empty() => format!("{sign}P{days}T{time}"),
        _ if days.is_empty() => "PT0S".to_owned(),
        _ => format!("{sign}P{days}"),
    }
}

fn uuid_number(text: &str) -> Option<u128> {
    let digits = text.replace('-', "");
    let hyphens: Vec<usize> = text.match_indices('-').map(|(at, _)| at).collect();
    (digits.len() == 32 && hyphens == [8, 13, 18, 23] && !digits.contains('+')).then(|| u128::from_str_radix(&digits, 16).ok())?
}

/// The digits of a decimal number as one integer, and how many of them are after the point.
fn decimal_parts(text: &str) -> Option<(i128, u32)> {
    let are_digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let (sign, text) = if let Some(text) = text.strip_prefix('-') { (-1, text) } else { (1, text) };
    let (number, exponent) = match text.find(['e', 'E']) {
        Some(at) => {
            let digits = text[at + 1..].strip_prefix(['+', '-']).unwrap_or(&text[at + 1..]);
            (&text[..at], are_digits(digits).then(|| text[at + 1..].parse::<i64>().ok())??)
        }
        None => (text, 0),
    };
    let (whole, fraction) = match number.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction).filter(|fraction| are_digits(fraction))?),
        None => (number, ""),
    };
    // Twice as far as the point can be from where it is written, it is not followed.
    if !are_digits(whole) || exponent.abs() > 56 {
        return None;
    }
    let digits: i128 = format!("{whole}{fraction}").trim_start_matches('0').parse().or_else(|wrong| if whole.len() + fraction.len() > 38 { Err(wrong) } else { Ok(0) }).ok()?;
    let scale = fraction.len() as i64 - exponent;
    let digits = if scale < 0 && digits > 0 { digits.checked_mul(10_i128.checked_pow(-scale as u32)?)? } else { digits };
    (scale <= 28 && digits < 1 << 96).then_some((sign * digits, scale.max(0) as u32))
}

// ---- What is random -----------------------------------------------------------------------

/// A moment that is in the years 0 to 9999 or close to them, with any number of digits of a second, and
/// an offset in minutes.
fn moment(random: &mut Random) -> (i128, i64) {
    let [first, end] = [days_before(0), days_before(10_000)].map(|days| i128::from(days - EPOCH) * DAY);
    let nanos = match random.below(8) {
        0 => first + random.within(-2 * DAY, 2 * DAY),
        1 => end + random.within(-3 * DAY, 2 * DAY),
        // The days on which February may end, and the ends of a year.
        2 => i128::from(days_before(random.below(10_000) as i64) - EPOCH + random.pick(&[-1, 0, 58, 59, 60, 364, 365])) * DAY + random.within(0, DAY),
        3 => random.within(-100 * DAY, 100 * DAY),
        _ => random.within(first, end),
    };
    let digits = 10_i128.pow(random.below(10) as u32);
    let offset = match random.below(4) {
        0 => 0,
        1 => random.pick(&[-1_439, -60, -1, 1, 60, 330, 1_439]),
        _ => random.within(-1_439, 1_439) as i64,
    };
    (nanos - nanos.rem_euclid(digits), offset)
}

/// A length of as many bits as not.
fn length(random: &mut Random) -> i128 {
    let most = 1_i128 << random.below(96);
    let nanos = random.within(-most, most);
    match random.below(3) {
        0 => nanos,
        1 => nanos - nanos % random.pick(&[SECOND, 60 * SECOND, 3_600 * SECOND, DAY]),
        _ => nanos - nanos % 10_i128.pow(random.below(10) as u32),
    }
}

/// `text` with one to three changes, of what `letters` has and of itself.
fn changed(random: &mut Random, text: &str, letters: &str) -> String {
    let letters: Vec<char> = letters.chars().collect();
    let mut text: Vec<char> = text.chars().collect();
    for _ in 0..1 + random.below(3) {
        let at = random.below(text.len() + 1);
        let end = (at + random.below(4)).min(text.len());
        match random.below(6) {
            0 | 1 if at < text.len() => text[at] = random.pick(&letters),
            2 => text.insert(at, random.pick(&letters)),
            3 => _ = text.drain(at..end),
            4 => {
                let part = text[at..end].to_vec();
                let to = random.below(text.len() + 1);
                text.splice(to..to, part);
            }
            5 if at + 1 < text.len() => text.swap(at, at + 1),
            _ => {}
        }
    }
    text.into_iter().collect()
}

/// Checks that some of the texts were read and some were not, or nothing was tried.
#[track_caller]
fn both(read: usize, all: usize) {
    assert!(read > all / 50 && read < all * 49 / 50, "{read} of {all} are read");
}

// ---- Times ----------------------------------------------------------------------------------

/// One moment in each type: what each writes, whether it has it at all, and that each reads it as the
/// same. They write the same, since there is one text here for all of them.
#[test]
fn moments_in_every_type() {
    fn check<T: Moment>(moments: &[(i128, i64)]) {
        let name = std::any::type_name::<T>();
        let (mut values, mut texts) = (Vec::new(), Vec::new());
        for &(nanos, offset) in moments {
            let given = time_text(nanos, offset);
            let kept = if T::KEEPS_ITS_OFFSET { offset } else { 0 };
            let value = T::at(nanos, kept as i32 * 60);
            if let Some(given) = &given {
                assert_eq!(read::<T>(given).ok().map(|time| time.parts()), value.as_ref().map(T::parts), "{name} of {given}");
            }
            values.extend(value);
            if T::at(nanos, kept as i32 * 60).is_some() {
                texts.push(time_text(nanos, kept).ok_or_else(|| "the scalar cannot represent a year before 0 or after 9999".to_owned()));
            }
        }
        assert!(values.len() > moments.len() * 9 / 10 && texts.iter().filter(|text| text.is_err()).count() > moments.len() / 100, "{name}");
        for (written, expected) in written(values).iter().zip(&texts) {
            assert_eq!(written, expected, "{name}");
        }
    }
    let mut random = Random::new(1);
    let moments: Vec<(i128, i64)> = (0..CASES).map(|_| moment(&mut random)).collect();
    each!(check::<DateTime<Utc>, DateTime<FixedOffset>, Timestamp, OffsetDateTime, UtcDateTime>(&moments));
}

/// Texts that are almost times, and what each type makes of them: nothing, or what the text says. Two of
/// the crates read such texts themselves, and more of them. What both read is the same.
#[test]
fn texts_that_are_almost_times() {
    let mut random = Random::new(2);
    let mut read_at_all = 0;
    for case in 0..2 * CASES {
        let good = loop {
            let (nanos, offset) = moment(&mut random);
            if let Some(text) = time_text(nanos, offset) {
                break text;
            }
        };
        let text = changed(&mut random, &good, "0123456789012345+-:.TtZz é٣");
        let parts = time_parts(&text);
        read_at_all += usize::from(parts.is_some());
        check::<DateTime<Utc>>(&text, parts);
        check::<DateTime<FixedOffset>>(&text, parts);
        check::<Timestamp>(&text, parts);
        check::<OffsetDateTime>(&text, parts);
        check::<UtcDateTime>(&text, parts);
        if let Some((nanos, offset)) = parts {
            let chronos = DateTime::parse_from_rfc3339(&text).unwrap_or_else(|error| panic!("case {case}, {text:?}: {error}"));
            assert_eq!(chronos.parts(), (nanos, offset as i32 * 60), "{text:?}");
            if let Ok(jiffs) = text.parse::<Timestamp>() {
                assert_eq!(jiffs.parts().0, nanos, "{text:?}");
            }
        }
    }
    both(read_at_all, 2 * CASES);
    fn check<T: Moment>(text: &str, parts: Option<(i128, i64)>) {
        let expected = parts.and_then(|(nanos, offset)| T::at(nanos, if T::KEEPS_ITS_OFFSET { offset as i32 * 60 } else { 0 }));
        assert_eq!(read::<T>(text).ok().map(|time| time.parts()), expected.map(|time| time.parts()), "{} of {text:?}", std::any::type_name::<T>());
    }
}

// ---- Dates ----------------------------------------------------------------------------------

/// Each day of some years, and what would be one if the months were longer.
#[test]
fn every_day_of_a_year() {
    fn check<T: Day>(days: &[(String, i32, u8, u8, bool)]) {
        let (mut values, mut texts) = (Vec::new(), Vec::new());
        for (text, year, month, day, is_there) in days {
            let value = T::of(*year, *month, *day);
            assert_eq!(value.is_some(), *is_there, "{text}");
            assert_eq!(read::<T>(text).ok(), value, "{} of {text}", std::any::type_name::<T>());
            texts.extend(value.is_some().then(|| Ok(text.clone())));
            values.extend(value);
        }
        assert_eq!(written(values), texts);
    }
    let mut all = Vec::new();
    for year in [0, 1, 4, 99, 100, 400, 1582, 1900, 1970, 2000, 2024, 2027, 2100, 9996, 9999] {
        for (month, day) in (0..=13).flat_map(|month| (0..=33).map(move |day| (month, day))) {
            let is_there = days(year, month, day).is_some();
            all.push((format!("{year:04}-{month:02}-{day:02}"), year as i32, month as u8, day as u8, is_there));
        }
    }
    each!(check::<NaiveDate, jiff::civil::Date, time::Date>(&all));
}

#[test]
fn texts_that_are_almost_dates() {
    let mut random = Random::new(3);
    let mut read_at_all = 0;
    for _ in 0..2 * CASES {
        let (year, month, of_month) = day(random.within(0, i128::from(days_before(10_000)) - 1) as i64 - EPOCH).unwrap();
        let text = changed(&mut random, &format!("{year:04}-{month:02}-{of_month:02}"), "012345678901234-+ Té٣");
        let days = date_days(&text);
        read_at_all += usize::from(days.is_some());
        let expected = days.map(|days| day(days).unwrap()).map(|(year, month, day)| (year as i32, month as u8, day as u8));
        check::<NaiveDate>(&text, expected);
        check::<jiff::civil::Date>(&text, expected);
        check::<time::Date>(&text, expected);
        if let Some((year, month, day)) = expected {
            assert_eq!(text.parse::<NaiveDate>().ok(), <NaiveDate as Day>::of(year, month, day), "{text}");
            assert_eq!(text.parse::<jiff::civil::Date>().ok(), <jiff::civil::Date as Day>::of(year, month, day), "{text}");
        }
    }
    both(read_at_all, 2 * CASES);
    fn check<T: Day>(text: &str, expected: Option<(i32, u8, u8)>) {
        assert_eq!(read::<T>(text).ok(), expected.and_then(|(year, month, day)| T::of(year, month, day)), "{} of {text:?}", std::any::type_name::<T>());
    }
}

// ---- Durations --------------------------------------------------------------------------------

#[test]
fn durations_in_every_type() {
    fn check<T: Length>(lengths: &[i128]) {
        let (mut values, mut texts) = (Vec::new(), Vec::new());
        for nanos in lengths {
            let (text, value) = (length_text(*nanos), T::of(*nanos));
            assert_eq!(length_nanos(&text), Some(*nanos), "{text}");
            assert_eq!(read::<T>(&text).ok(), value, "{} of {text}", std::any::type_name::<T>());
            texts.extend(value.is_some().then_some(Ok(text)));
            values.extend(value);
        }
        assert!(values.len() > lengths.len() / 3);
        assert_eq!(written(values), texts);
    }
    let mut random = Random::new(4);
    let lengths: Vec<i128> = (0..CASES).map(|_| length(&mut random)).collect();
    each!(check::<Duration, TimeDelta, SignedDuration, time::Duration>(&lengths));
}

/// Texts of every form that a duration has, most of which are not the one that it is written in, as they
/// are and with something changed.
#[test]
fn texts_that_are_almost_durations() {
    let mut random = Random::new(5);
    let mut read_at_all = 0;
    for case in 0..3 * CASES {
        let mut good = if random.once_in(4) { "-P" } else { "P" }.to_owned();
        let few = 1 + random.below(6);
        for (at, unit) in ["W", "D", "T", "H", "M", "S"].into_iter().enumerate() {
            if unit == "T" {
                good.push('T');
            } else if random.below(6) < few {
                let most = 10_i128.pow(random.pick(&[1, 1, 2, 2, 3, 5, 12, 20]));
                good.push_str(&random.within(0, most).to_string());
                if at == 5 || random.once_in(8) {
                    let digits = 1 + random.below(18);
                    good.push_str(&format!(".{:0digits$}", random.within(0, 10_i128.pow(digits as u32) - 1)));
                }
                good.push_str(unit);
            }
        }
        let text = match random.below(3) {
            0 => good.trim_end_matches('T').to_owned(),
            1 => good,
            _ => changed(&mut random, &good, "0123456789PTWDHMSYpts.-+ é٣"),
        };
        let nanos = length_nanos(&text);
        read_at_all += usize::from(nanos.is_some());
        check::<Duration>(&text, nanos);
        check::<TimeDelta>(&text, nanos);
        check::<SignedDuration>(&text, nanos);
        check::<time::Duration>(&text, nanos);
        // Without days and with nine digits at most, `jiff` reads them too.
        if let (Ok(jiffs), Some(nanos)) = (text.parse::<SignedDuration>(), nanos) {
            assert_eq!(jiffs.as_nanos(), nanos, "case {case}, {text}");
        }
    }
    both(read_at_all, 3 * CASES);
    fn check<T: Length>(text: &str, nanos: Option<i128>) {
        assert_eq!(read::<T>(text).ok(), nanos.and_then(T::of), "{} of {text:?}", std::any::type_name::<T>());
    }
}

// ---- The others --------------------------------------------------------------------------------

#[test]
fn uuids_and_what_is_almost_one() {
    let mut random = Random::new(6);
    let (mut values, mut texts, mut read_at_all) = (Vec::new(), Vec::new(), 0);
    for _ in 0..CASES {
        let number = u128::from(random.next()) << 64 | u128::from(random.next());
        let number = if random.once_in(4) { number >> random.below(128) } else { number };
        let digits = format!("{number:032x}");
        let text = [&digits[..8], &digits[8..12], &digits[12..16], &digits[16..20], &digits[20..]].join("-");
        assert_eq!(read::<Uuid>(&text), Ok(Uuid::from_u128(number)));
        values.push(Uuid::from_u128(number));
        let text_of_another = changed(&mut random, &text, "0123456789abcdefABCDEF0123456789abcdefg-{}+ é");
        texts.push(Ok(text));
        let other = read::<Uuid>(&text_of_another).ok();
        assert_eq!(other.map(|id| id.as_u128()), uuid_number(&text_of_another), "{text_of_another:?}");
        if other.is_some() {
            assert_eq!(other, Uuid::try_parse(&text_of_another).ok());
            read_at_all += 1;
        }
    }
    both(read_at_all, CASES);
    assert_eq!(written(values), texts);
}

/// A URL is what the crate reads, and what is written is read as the same one.
#[test]
fn urls_and_what_is_almost_one() {
    let mut random = Random::new(7);
    let (mut urls, mut count) = (Vec::new(), 0);
    for _ in 0..CASES {
        let scheme = random.pick(&["https://", "http://", "ftp://", "file://", "mailto:", "a+b://", "wss://"]);
        let host = random.pick(&["example.com", "é.example", "user:pass@h", "127.0.0.1", "[::1]", "h:8080", "a%20b", ""]);
        let path = random.pick(&["", "/", "/a/b/../c", "/a b", "/é", "/%zz", "//x", "/./"]);
        let query = random.pick(&["", "?", "?a=b&c", "?é=\"", "#", "#f g", "?a#b#c"]);
        let good = format!("{scheme}{host}{path}{query}");
        let text = if random.once_in(3) { good } else { changed(&mut random, &good, "abz019:/?#[]@%.-+ \\\"<>{}^`é\u{2028}\t\n") };
        let url = Url::parse(&text).ok();
        assert_eq!(read::<Url>(&text).ok(), url, "{text:?}");
        count += 1;
        urls.extend(url);
    }
    both(urls.len(), count);
    for (written, url) in written(urls.clone()).into_iter().zip(urls) {
        let text = written.unwrap();
        assert_eq!(text, url.as_str());
        assert_eq!(read::<Url>(&text).as_ref(), Ok(&url), "{text:?}");
    }
}

#[test]
fn decimals_and_what_is_almost_one() {
    let mut random = Random::new(8);
    let (mut values, mut texts, mut read_at_all) = (Vec::new(), Vec::new(), 0);
    for _ in 0..3 * CASES {
        // A number of digits and a place for the point that are about as far as it can be.
        let bits = random.below(98);
        let digits = random.within(0, (1_i128 << bits) - 1).to_string();
        let after = random.below(31);
        let digits = format!("{digits:0>width$}", width = after + 1);
        let (whole, fraction) = digits.split_at(digits.len() - after);
        let mut good = if random.once_in(3) { "-" } else { "" }.to_owned() + whole;
        if !fraction.is_empty() {
            good = format!("{good}.{fraction}");
        }
        if random.once_in(2) {
            let most = random.pick(&[3, 30, 30, 100]);
            good = format!("{good}{}{}{}", random.pick(&["e", "E"]), random.pick(&["", "+", "-", "-"]), random.below(most));
        }
        let text = if random.once_in(3) { changed(&mut random, &good, "01234567890123456789.eE+- _é٣") } else { good };
        let parts = decimal_parts(&text);
        let value = read::<Decimal>(&text).ok();
        assert_eq!(value.map(|value| (value.mantissa(), value.scale())), parts, "{text:?}");
        let Some(value) = value else { continue };
        read_at_all += 1;
        // The crate has a function of its own for exponents, which rounds the number before it moves the
        // point.
        match text.split_once(['e', 'E']) {
            None => assert_eq!(Decimal::from_str_exact(&text), Ok(value), "{text:?}"),
            Some((number, _)) if Decimal::from_str_exact(number).is_ok() => {
                assert!(Decimal::from_scientific(&text).is_ok_and(|theirs| theirs == value) || Decimal::from_scientific(&text).is_err(), "{text:?}")
            }
            Some(_) => {}
        }
        values.push(value);
        let (number, scale) = parts.unwrap();
        let digits = format!("{:0>width$}", number.abs(), width = scale as usize + 1);
        let (whole, fraction) = digits.split_at(digits.len() - scale as usize);
        texts.push(Ok(format!("{}{whole}{}{fraction}", if number < 0 { "-" } else { "" }, if scale > 0 { "." } else { "" })));
    }
    both(read_at_all, 3 * CASES);
    for (value, text) in values.iter().zip(&texts) {
        let again = read::<Decimal>(text.as_ref().unwrap()).unwrap();
        assert_eq!((again, again.scale()), (*value, value.scale()));
    }
    assert_eq!(written(values), texts);
}
