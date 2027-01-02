//! The types of `time`.

use ::time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcDateTime, UtcOffset};

use super::length;
use super::moment::{self, Day, Moment};

scalar!(OffsetDateTime, moment::TIME, |value| moment::read_time(value, time), |time: &OffsetDateTime, sink| {
    // The crate has offsets of a day and more, and of seconds. There are none in the format: it is
    // the same moment in UTC.
    let seconds = time.offset().whole_seconds();
    let time = if seconds % 60 == 0 && seconds.abs() < 24 * 60 * 60 { Some(*time) } else { time.checked_to_offset(UtcOffset::UTC) };
    moment::write_time(time.map(apart), sink)
});

scalar!(UtcDateTime, moment::TIME, |value| moment::read_time(value, |moment| time(moment)?.checked_to_utc()), |time: &UtcDateTime, sink| moment::write_time(
    Some(apart(PrimitiveDateTime::new(time.date(), time.time()).assume_utc())),
    sink
));

scalar!(Date, moment::DATE, |value| moment::read_date(value, date), |date: &Date, sink| moment::write_date(day(*date), sink));

scalar!(
    Duration,
    length::DURATION,
    |value| length::read(value, |nanos| {
        const SECOND: i128 = 1_000_000_000;
        Some(Duration::new(i64::try_from(nanos / SECOND).ok()?, (nanos % SECOND) as i32))
    }),
    |duration: &Duration, sink| length::write(duration.whole_nanoseconds(), sink)
);

fn date(day: Day) -> Option<Date> {
    Date::from_calendar_date(day.year, Month::try_from(day.month).ok()?, day.day).ok()
}

fn time(moment: Moment) -> Option<OffsetDateTime> {
    let offset = UtcOffset::from_whole_seconds(i32::from(moment.offset) * 60).ok()?;
    let time = Time::from_hms_nano(moment.hour, moment.minute, moment.second, moment.nano).ok()?;
    let time = PrimitiveDateTime::new(date(moment.day)?, time).assume_offset(offset);
    // One that has no time in UTC would be taken, and panic where somebody asks for that.
    time.checked_to_utc().is_some().then_some(time)
}

fn day(date: Date) -> Day {
    Day { year: date.year(), month: date.month().into(), day: date.day() }
}

fn apart(time: OffsetDateTime) -> Moment {
    let offset = (time.offset().whole_seconds() / 60) as i16;
    Moment { day: day(time.date()), hour: time.hour(), minute: time.minute(), second: time.second(), nano: time.nanosecond(), offset }
}
