//! The types of `jiff`.

use ::jiff::civil::{Date, DateTime};
use ::jiff::tz::Offset;
use ::jiff::{SignedDuration, Timestamp};

use super::length;
use super::moment::{self, Day, Moment};

scalar!(Timestamp, moment::TIME, |value| moment::read_time(value, time), |time: &Timestamp, sink| {
    let time = Offset::UTC.to_datetime(*time);
    let (hour, minute, second) = (time.hour() as u8, time.minute() as u8, time.second() as u8);
    moment::write_time(Some(Moment { day: day(time.date()), hour, minute, second, nano: time.subsec_nanosecond() as u32, offset: 0 }), sink)
});

scalar!(Date, moment::DATE, |value| moment::read_date(value, date), |date: &Date, sink| moment::write_date(day(*date), sink));

scalar!(SignedDuration, length::DURATION, |value| length::read(value, SignedDuration::try_from_nanos_i128), |duration: &SignedDuration, sink| length::write(duration.as_nanos(), sink));

fn date(day: Day) -> Option<Date> {
    Date::new(day.year.try_into().ok()?, day.month.try_into().ok()?, day.day.try_into().ok()?).ok()
}

fn time(moment: Moment) -> Option<Timestamp> {
    let time = DateTime::from_parts(
        date(moment.day)?,
        ::jiff::civil::Time::new(moment.hour.try_into().ok()?, moment.minute.try_into().ok()?, moment.second.try_into().ok()?, moment.nano.try_into().ok()?).ok()?,
    );
    Offset::from_seconds(i32::from(moment.offset) * 60).ok()?.to_timestamp(time).ok()
}

fn day(date: Date) -> Day {
    Day { year: date.year().into(), month: date.month() as u8, day: date.day() as u8 }
}
