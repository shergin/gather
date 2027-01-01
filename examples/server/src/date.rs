//! `Date`, a scalar of the schema's own.

use std::fmt;
use std::str::FromStr;

use manifold::{Flow, Scalar, ScalarType, Sink, Value};

/// A day of the calendar, written as `1843-09-05`.
#[derive(Scalar, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    pub const FIRST: Date = Date { year: 1, month: 1, day: 1 };
    pub const LAST: Date = Date { year: 9999, month: 12, day: 31 };
}

impl ScalarType for Date {
    const NAME: &'static str = "Date";

    fn read(value: &Value) -> Result<Date, String> {
        value.as_str().ok_or("a date is a string")?.parse()
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.str(&self.to_string())
    }
}

/// For a date that is the default of an argument.
impl From<Date> for Value {
    fn from(date: Date) -> Value {
        date.to_string().into()
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl FromStr for Date {
    type Err = String;

    fn from_str(text: &str) -> Result<Date, String> {
        read(text).ok_or_else(|| format!("`{text}` is not a day written as `1843-09-05`"))
    }
}

fn read(text: &str) -> Option<Date> {
    let digits = |(at, byte): (usize, u8)| if at == 4 || at == 7 { byte == b'-' } else { byte.is_ascii_digit() };
    if text.len() != 10 || !text.bytes().enumerate().all(digits) {
        return None;
    }
    let (year, month, day) = (text[..4].parse().ok()?, text[5..7].parse().ok()?, text[8..].parse().ok()?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    (year > 0 && (1..=days).contains(&day)).then_some(Date { year, month, day })
}
