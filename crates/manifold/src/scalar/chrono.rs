//! The types of `chrono`.

use ::chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, TimeDelta, TimeZone, Timelike, Utc};

use super::length;
use super::moment::{self, Day, Moment};

scalar!(DateTime<Utc>, moment::TIME, |value| moment::read_time(value, |moment| Some(time(moment)?.to_utc())), |time: &DateTime<Utc>, sink| moment::write_time(
    Some(apart(time.naive_utc(), 0)),
    sink
));

scalar!(DateTime<FixedOffset>, moment::TIME, |value| moment::read_time(value, time), |time: &DateTime<FixedOffset>, sink| {
    let seconds = time.offset().local_minus_utc();
    let moment = match seconds % 60 {
        0 => time.naive_utc().checked_add_offset(*time.offset()).map(|local| apart(local, (seconds / 60) as i16)),
        // There is no such offset in the format: the same moment in UTC.
        _ => Some(apart(time.naive_utc(), 0)),
    };
    moment::write_time(moment, sink)
});

scalar!(NaiveDate, moment::DATE, |value| moment::read_date(value, date), |date: &NaiveDate, sink| moment::write_date(day(date), sink));

scalar!(
    TimeDelta,
    length::DURATION,
    |value| length::read(value, |nanos| {
        const SECOND: i128 = 1_000_000_000;
        TimeDelta::new(i64::try_from(nanos.div_euclid(SECOND)).ok()?, nanos.rem_euclid(SECOND) as u32)
    }),
    |delta: &TimeDelta, sink| length::write(i128::from(delta.num_seconds()) * 1_000_000_000 + i128::from(delta.subsec_nanos()), sink)
);

fn date(day: Day) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(day.year, day.month.into(), day.day.into())
}

fn time(moment: Moment) -> Option<DateTime<FixedOffset>> {
    let time = date(moment.day)?.and_hms_nano_opt(moment.hour.into(), moment.minute.into(), moment.second.into(), moment.nano)?;
    FixedOffset::east_opt(i32::from(moment.offset) * 60)?.from_local_datetime(&time).single()
}

fn day(date: &impl Datelike) -> Day {
    Day { year: date.year(), month: date.month() as u8, day: date.day() as u8 }
}

fn apart(time: NaiveDateTime, offset: i16) -> Moment {
    // A leap second is the second before it with more than a second of nanoseconds. The format has
    // none: it is the last moment before the next minute.
    let nano = time.nanosecond().min(999_999_999);
    Moment { day: day(&time), hour: time.hour() as u8, minute: time.minute() as u8, second: time.second() as u8, nano, offset }
}
