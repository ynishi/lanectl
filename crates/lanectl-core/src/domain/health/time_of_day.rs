//! A time of day with its offset from UTC, as a daily schedule names it.
//!
//! ```text
//!   TimeOfDay::new(hour, minute, offset_minutes) ──> TimeOfDay { minute of the day, offset }
//!        │ next_after(t)          local time = t + offset
//!        ▼
//!   the first instant after t at which the local time is that time of day
//! ```
//!
//! # Invariants
//!
//! - The hour is from 0 to 23, the minute from 0 to 59 and the offset at most
//!   23 hours and 59 minutes either way. A value that holds anything else
//!   cannot be made.
//! - The offset is part of the value. Nothing here reads a time zone, the
//!   environment or a clock, so the same value means the same instants on every
//!   machine, and a change of summer time somewhere is not seen: a user who
//!   wants a time in such a zone writes the offset that holds and changes it
//!   when the zone does.
//! - [`TimeOfDay::next_after`] is strictly after its argument, so a schedule
//!   that fell due at the time of day is not due again at once.
//!
//! # Errors
//!
//! [`InvalidTimeOfDay`] says which part is out of range.

use std::fmt;

use thiserror::Error;

use crate::domain::time::Timestamp;

const MICROS_PER_MINUTE: i64 = 60_000_000;
const MINUTES_PER_DAY: i64 = 1440;
const MICROS_PER_DAY: i64 = MINUTES_PER_DAY * MICROS_PER_MINUTE;

/// The largest offset from UTC, in minutes, either way: 23 hours and 59
/// minutes.
const MAX_OFFSET_MINUTES: i16 = 1439;

/// Why a time of day cannot be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidTimeOfDay {
    /// The hour was past 23.
    #[error("the hour must be from 0 to 23")]
    Hour,
    /// The minute was past 59.
    #[error("the minute must be from 0 to 59")]
    Minute,
    /// The offset from UTC was more than 23 hours and 59 minutes either way.
    #[error("the offset from UTC must be at most 23:59 either way")]
    Offset,
}

/// A time of day, such as 03:00, and the offset from UTC it is read in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct TimeOfDay {
    /// Minutes since local midnight: from 0 to 1439.
    minute_of_day: u16,
    /// Minutes the local time is ahead of UTC: from -1439 to 1439.
    offset_minutes: i16,
}

impl TimeOfDay {
    /// The time `hour`:`minute` at `offset_minutes` from UTC (positive is
    /// east of it).
    ///
    /// # Errors
    ///
    /// [`InvalidTimeOfDay`] when the hour is past 23, the minute is past 59 or
    /// the offset is more than 23 hours and 59 minutes either way.
    pub fn new(hour: u8, minute: u8, offset_minutes: i16) -> Result<Self, InvalidTimeOfDay> {
        if hour > 23 {
            return Err(InvalidTimeOfDay::Hour);
        }
        if minute > 59 {
            return Err(InvalidTimeOfDay::Minute);
        }
        if !(-MAX_OFFSET_MINUTES..=MAX_OFFSET_MINUTES).contains(&offset_minutes) {
            return Err(InvalidTimeOfDay::Offset);
        }
        Ok(Self {
            minute_of_day: u16::from(hour)
                .saturating_mul(60)
                .saturating_add(u16::from(minute)),
            offset_minutes,
        })
    }

    /// The first instant strictly after `t` at which the local time (`t` plus
    /// the offset) is this time of day. At the end of time it stays there.
    pub fn next_after(self, t: Timestamp) -> Timestamp {
        let offset = i64::from(self.offset_minutes).saturating_mul(MICROS_PER_MINUTE);
        let target = i64::from(self.minute_of_day).saturating_mul(MICROS_PER_MINUTE);
        let local = t.as_micros().saturating_add(offset);
        let day = local.div_euclid(MICROS_PER_DAY);
        let day = if local.rem_euclid(MICROS_PER_DAY) < target {
            day
        } else {
            day.saturating_add(1)
        };
        let next_local = day.saturating_mul(MICROS_PER_DAY).saturating_add(target);
        // Near the end of time the sum saturates, and taking the offset off
        // again could land before `t`: it stays at `t` instead.
        Timestamp::from_micros(next_local.saturating_sub(offset)).max(t)
    }
}

impl fmt::Display for TimeOfDay {
    /// `HH:MM`, then `Z` when the offset is zero, else `+HH:MM` or `-HH:MM`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02}:{:02}",
            self.minute_of_day / 60,
            self.minute_of_day % 60
        )?;
        if self.offset_minutes == 0 {
            return f.write_str("Z");
        }
        let sign = if self.offset_minutes < 0 { '-' } else { '+' };
        let offset = self.offset_minutes.unsigned_abs();
        write!(f, "{sign}{:02}:{:02}", offset / 60, offset % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::at;

    const HOUR: i64 = 3600;
    const DAY: i64 = 24 * HOUR;

    fn time(hour: u8, minute: u8, offset_minutes: i16) -> TimeOfDay {
        TimeOfDay::new(hour, minute, offset_minutes).unwrap()
    }

    #[test]
    fn the_next_time_of_day_at_offset_zero_is_on_the_same_day_before_it_and_the_next_day_from_it() {
        let three = time(3, 0, 0);
        // (after, next)
        let cases = [
            (0, 3 * HOUR),
            (3 * HOUR - 1, 3 * HOUR),
            (3 * HOUR, DAY + 3 * HOUR),
            (3 * HOUR + 1, DAY + 3 * HOUR),
            (DAY - 1, DAY + 3 * HOUR),
            (-1, 3 * HOUR),
            (-DAY, -DAY + 3 * HOUR),
        ];
        for (after, next) in cases {
            assert_eq!(three.next_after(at(after)), at(next), "after {after}");
        }
    }

    #[test]
    fn the_next_time_of_day_east_of_utc_is_read_on_the_local_day() {
        // 03:00 at +09:00 is 18:00 UTC of the day before.
        let three = time(3, 0, 540);
        let first = -6 * HOUR;
        let cases = [
            // 00:40 local, before the time on the same local day.
            (-30_000, first),
            (first - 1, first),
            // Exactly at the time: the next day.
            (first, first + DAY),
            (first + 1, first + DAY),
            // 09:00 UTC is 18:00 local: after the time on that local day.
            (0, first + DAY),
        ];
        for (after, next) in cases {
            assert_eq!(three.next_after(at(after)), at(next), "after {after}");
        }
    }

    #[test]
    fn the_next_time_of_day_is_found_across_local_midnight() {
        let three = time(3, 0, 540);
        // 15:00 UTC is local midnight at +09:00: 03:00 comes three hours on.
        assert_eq!(
            three.next_after(at(15 * HOUR)),
            at(18 * HOUR),
            "just past local midnight"
        );
        // 14:59:59 UTC is the last second of the local day before.
        assert_eq!(three.next_after(at(15 * HOUR - 1)), at(18 * HOUR));
        // A time just before midnight local is reached from the evening.
        let late = time(23, 59, 540);
        assert_eq!(late.next_after(at(14 * HOUR)), at(15 * HOUR - 60));
        assert_eq!(
            late.next_after(at(15 * HOUR - 60)),
            at(DAY + 15 * HOUR - 60)
        );
    }

    #[test]
    fn the_next_time_of_day_west_of_utc_is_read_on_the_local_day() {
        // 03:00 at -05:00 is 08:00 UTC.
        let three = time(3, 0, -300);
        let cases = [
            // 19:00 local of the day before: this local day's 03:00 is next.
            (0, 8 * HOUR),
            (8 * HOUR - 1, 8 * HOUR),
            (8 * HOUR, DAY + 8 * HOUR),
            (DAY, DAY + 8 * HOUR),
            (-1, 8 * HOUR),
        ];
        for (after, next) in cases {
            assert_eq!(three.next_after(at(after)), at(next), "after {after}");
        }
    }

    #[test]
    fn the_next_time_of_day_at_the_end_of_time_stays_there() {
        let three = time(3, 0, 0);
        let end = Timestamp::from_micros(i64::MAX);
        assert_eq!(three.next_after(end), end);
        assert_eq!(time(3, 0, 540).next_after(end), end, "east of UTC");
        assert_eq!(time(3, 0, -300).next_after(end), end, "west of UTC");
    }

    #[test]
    fn a_time_of_day_is_refused_when_a_part_is_out_of_range() {
        assert!(TimeOfDay::new(23, 59, 1439).is_ok());
        assert!(TimeOfDay::new(0, 0, -1439).is_ok());
        assert_eq!(TimeOfDay::new(24, 0, 0), Err(InvalidTimeOfDay::Hour));
        assert_eq!(TimeOfDay::new(3, 60, 0), Err(InvalidTimeOfDay::Minute));
        assert_eq!(TimeOfDay::new(3, 0, 1440), Err(InvalidTimeOfDay::Offset));
        assert_eq!(TimeOfDay::new(3, 0, -1440), Err(InvalidTimeOfDay::Offset));
    }

    #[test]
    fn a_time_of_day_is_shown_as_the_hour_the_minute_and_the_offset() {
        let cases = [
            (time(3, 0, 0), "03:00Z"),
            (time(3, 0, 540), "03:00+09:00"),
            (time(3, 30, -330), "03:30-05:30"),
            (time(23, 59, 1439), "23:59+23:59"),
            (time(0, 5, -1439), "00:05-23:59"),
        ];
        for (value, text) in cases {
            assert_eq!(value.to_string(), text);
        }
    }
}
