//! Moments and days: the scalars `Time` and `Date`.

use crate::{ErrorKind, Failure, Flow, Sink, Value};

use super::{Said, Text};

pub(super) const TIME: Said = Said {
    name: "Time",
    specified_by: Some("https://scalars.graphql.org/chillicream/date-time"),
    description: "A moment, with its offset from UTC, as RFC 3339 writes it: `2027-01-02T15:04:05Z`, `2027-01-02T16:04:05.25+01:00`.",
};

pub(super) const DATE: Said =
    Said { name: "Date", specified_by: Some("https://scalars.graphql.org/chillicream/local-date"), description: "A day of the calendar, as RFC 3339 writes it: `2027-01-02`." };

/// A day, or what may be one: that the month has it is for a crate to say.
pub(super) struct Day {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

/// A time of a day at an offset from UTC.
pub(super) struct Moment {
    pub day: Day,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub nano: u32,
    /// In minutes: RFC 3339 has no seconds in it.
    pub offset: i16,
}

impl Day {
    fn of(text: &[u8]) -> Option<Day> {
        let [year @ .., b'-', m1, m2, b'-', d1, d2] = text else { return None };
        let year = <&[u8; 4]>::try_from(year).ok()?;
        Some(Day { year: number(year)? as i32, month: number(&[*m1, *m2])? as u8, day: number(&[*d1, *d2])? as u8 })
    }

    fn put(&self, text: &mut Text) -> Option<()> {
        let year = u64::try_from(self.year).ok().filter(|year| *year <= 9999)?;
        text.number(year, 4);
        text.push("-");
        text.number(self.month.into(), 2);
        text.push("-");
        text.number(self.day.into(), 2);
        Some(())
    }
}

impl Moment {
    fn of(text: &[u8]) -> Option<Moment> {
        let (day, text) = text.split_at_checked(10)?;
        let [b'T' | b't', h1, h2, b':', m1, m2, b':', s1, s2, rest @ ..] = text else { return None };
        let (nano, offset) = match rest {
            [b'.', rest @ ..] => {
                let end = rest.iter().position(|byte| !byte.is_ascii_digit())?;
                let (digits, offset) = rest.split_at(end);
                let missing = 9_u32.checked_sub(digits.len() as u32).filter(|missing| *missing < 9)?;
                (number(digits)? * 10_u32.pow(missing), offset)
            }
            _ => (0, rest),
        };
        let offset = match offset {
            [b'Z' | b'z'] => 0,
            [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
                let minutes = (below(24, *h1, *h2)? as i16) * 60 + below(60, *m1, *m2)? as i16;
                if *sign == b'-' { -minutes } else { minutes }
            }
            _ => return None,
        };
        Some(Moment { day: Day::of(day)?, hour: below(24, *h1, *h2)?, minute: below(60, *m1, *m2)?, second: below(60, *s1, *s2)?, nano, offset })
    }

    fn put(&self, text: &mut Text) -> Option<()> {
        self.day.put(text)?;
        text.push("T");
        text.number(self.hour.into(), 2);
        text.push(":");
        text.number(self.minute.into(), 2);
        text.push(":");
        text.number(self.second.into(), 2);
        text.fraction(self.nano);
        if self.offset == 0 {
            text.push("Z");
        } else {
            let minutes = u64::from(self.offset.unsigned_abs());
            text.push(if self.offset < 0 { "-" } else { "+" });
            text.number(minutes / 60, 2);
            text.push(":");
            text.number(minutes % 60, 2);
        }
        Some(())
    }
}

/// The number that `digits` are, nine at most, if they are nothing but digits.
fn number(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0, |number, digit| digit.is_ascii_digit().then(|| number * 10 + u32::from(digit - b'0')))
}

fn below(bound: u32, ten: u8, one: u8) -> Option<u8> {
    number(&[ten, one]).filter(|number| *number < bound).map(|number| number as u8)
}

/// Reads a moment as what `of` makes of it, or not if there is no such day or it is out of its range.
pub(super) fn read_time<T>(value: &Value, of: impl FnOnce(Moment) -> Option<T>) -> Result<T, String> {
    let moment = value.as_str().and_then(|text| Moment::of(text.as_bytes()));
    moment.and_then(of).ok_or_else(|| "it is not a time with its offset, such as `2027-01-02T15:04:05Z`".to_owned())
}

/// Reads a day as what `of` makes of it, or not if there is no such day.
pub(super) fn read_date<T>(value: &Value, of: impl FnOnce(Day) -> Option<T>) -> Result<T, String> {
    let day = value.as_str().and_then(|text| Day::of(text.as_bytes()));
    day.and_then(of).ok_or_else(|| "it is not a date, such as `2027-01-02`".to_owned())
}

/// Writes a moment. None is one that its crate cannot take apart at its offset.
pub(super) fn write_time(moment: Option<Moment>, sink: &mut Sink) -> Flow {
    let mut text = Text::new();
    match moment.and_then(|moment| moment.put(&mut text)) {
        Some(()) => sink.str(text.as_str()),
        None => sink.error(unwritten()),
    }
}

pub(super) fn write_date(day: Day, sink: &mut Sink) -> Flow {
    let mut text = Text::new();
    match day.put(&mut text) {
        Some(()) => sink.str(text.as_str()),
        None => sink.error(unwritten()),
    }
}

#[cold]
fn unwritten() -> Failure {
    // What the scalar is called is for the schema to say.
    Failure::from("the scalar cannot represent a year before 0 or after 9999").of_kind(ErrorKind::Unrepresentable)
}
