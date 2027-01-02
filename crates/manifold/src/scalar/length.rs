//! Lengths of time: the scalar `Duration`.

use crate::{Flow, Sink, Value};

use super::{Said, Text};

pub(super) const DURATION: Said = Said {
    name: "Duration",
    specified_by: Some("https://scalars.graphql.org/chillicream/duration"),
    description: "A length of time, as ISO 8601 writes it, with days of 24 hours: `P1DT2H30M`, `PT0.5S`.",
};

const SECOND: i128 = 1_000_000_000;
const MINUTE: i128 = 60 * SECOND;
const HOUR: i128 = 60 * MINUTE;
const DAY: i128 = 24 * HOUR;

/// The parts of a duration, in their order, each with how many nanoseconds it is: those before the `T`
/// and those after it. A year and a month are not always as long.
const DATE: &[(char, Option<i128>)] = &[('Y', None), ('M', None), ('W', Some(7 * DAY)), ('D', Some(DAY))];
const TIME: &[(char, Option<i128>)] = &[('H', Some(HOUR)), ('M', Some(MINUTE)), ('S', Some(SECOND))];

/// Reads a duration as what `of` makes of its nanoseconds, or not if they are out of its range.
pub(super) fn read<T>(value: &Value, of: impl FnOnce(i128) -> Option<T>) -> Result<T, String> {
    let text = value.as_str().ok_or(Wrong::Form);
    text.and_then(nanos).and_then(|nanos| of(nanos).ok_or(Wrong::Range)).map_err(|wrong| {
        match wrong {
            Wrong::Form => "it is not a duration, such as `P1DT2H30M`",
            Wrong::Calendar => "years and months have no fixed length, and days do: `P30D`",
            Wrong::Range => "it is a duration that is out of range",
        }
        .to_owned()
    })
}

enum Wrong {
    Form,
    Calendar,
    Range,
}

fn nanos(text: &str) -> Result<i128, Wrong> {
    let (negative, text) = text.strip_prefix('-').map_or((false, text), |text| (true, text));
    let text = text.strip_prefix('P').ok_or(Wrong::Form)?;
    let (date, time) = match text.split_once('T') {
        // Something is to come after a `T`, and after a `P`.
        Some((_, "")) => return Err(Wrong::Form),
        Some(parts) => parts,
        None if text.is_empty() => return Err(Wrong::Form),
        None => (text, ""),
    };
    let (mut total, mut last) = (0, false);
    for (mut text, units) in [(date, DATE), (time, TIME)] {
        let mut units = units.iter();
        while !text.is_empty() {
            let end = text.find(|next: char| !next.is_ascii_digit() && next != '.').ok_or(Wrong::Form)?;
            let (number, rest) = text.split_at(end);
            // What was passed by is not found again: each part comes once, and after those before it.
            let &(unit, length) = units.find(|(unit, _)| rest.starts_with(*unit)).ok_or(Wrong::Form)?;
            text = &rest[unit.len_utf8()..];
            let (whole, fraction) = number.split_once('.').map_or((number, None), |(whole, fraction)| (whole, Some(fraction)));
            // Only the last part may have a fraction.
            if last || whole.is_empty() || fraction.is_some_and(|digits| digits.is_empty() || digits.contains('.')) {
                return Err(Wrong::Form);
            }
            last = fraction.is_some();
            let length = length.ok_or(Wrong::Calendar)?;
            // None of these is near the bound of an `i128`: 2^64 weeks are about 2^113 nanoseconds.
            total += i128::from(whole.parse::<u64>().map_err(|_| Wrong::Range)?) * length;
            total += fraction.map_or(0, |digits| part(digits, length));
        }
    }
    Ok(if negative { -total } else { total })
}

/// The nanoseconds in the part of `length` that `digits` are after the point, to the nearest one. A
/// third of an hour is told from what it is not by more than nine digits, and eighteen are enough.
fn part(digits: &str, length: i128) -> i128 {
    const ONE: i128 = 10_i128.pow(18);
    let digits = digits.bytes().chain(std::iter::repeat(b'0')).take(18);
    let of_one = digits.fold(0, |number, digit| number * 10 + i128::from(digit - b'0'));
    (of_one * length + ONE / 2) / ONE
}

/// Writes a duration of `nanos` nanoseconds: in days, and nothing above them.
pub(super) fn write(nanos: i128, sink: &mut Sink) -> Flow {
    let length = nanos.unsigned_abs();
    let whole = |unit: i128, above: i128| (length % above.unsigned_abs() / unit.unsigned_abs()) as u64;
    let mut text = Text::new();
    text.push(if nanos < 0 { "-P" } else { "P" });
    let days = (length / DAY.unsigned_abs()) as u64;
    if days > 0 {
        text.number(days, 1);
        text.push("D");
    }
    let (hours, minutes, seconds, rest) = (whole(HOUR, DAY), whole(MINUTE, HOUR), whole(SECOND, MINUTE), whole(1, SECOND));
    if length % DAY.unsigned_abs() > 0 || days == 0 {
        text.push("T");
    }
    for (number, unit) in [(hours, "H"), (minutes, "M")] {
        if number > 0 {
            text.number(number, 1);
            text.push(unit);
        }
    }
    if seconds > 0 || rest > 0 || length == 0 {
        text.number(seconds, 1);
        text.fraction(rest as u32);
        text.push("S");
    }
    sink.str(text.as_str())
}
