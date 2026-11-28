//! A time given on the command line (`keep --until`), as RFC 3339.
//!
//! ```text
//!   2026-12-01T09:30:00Z            UTC, the form `status` prints
//!   2026-12-01T18:30:00+09:00       an offset from UTC
//!   2026-12-01T09:30:00.5Z          a fraction of a second, to the microsecond
//! ```
//!
//! # Invariants
//!
//! - It is the form this command prints times in, with the offset and the
//!   fraction RFC 3339 also allows, and nothing else: no local time, no
//!   date alone, no words. A time that is not a real moment (a 30th of
//!   February, an hour 24) is refused with what is wrong.
//! - The year is 1970 to 9999: a keep that ends before the epoch has no
//!   meaning, and a longer year has no four digits.
//! - The result is the instant in microseconds since the Unix epoch, which is
//!   what the domain holds, whatever offset was written.
//!
//! # Errors
//!
//! The text says what is wrong, for the usage message of the argument.

use lanectl::domain::time::Timestamp;

/// The time `raw` names.
///
/// # Errors
///
/// What is wrong with `raw`, in words.
pub fn parse(raw: &str) -> Result<Timestamp, String> {
    let bad = |why: &str| {
        format!(
            "{why}; write it as RFC 3339, such as 2026-12-01T09:30:00Z or 2026-12-01T18:30:00+09:00"
        )
    };
    let bytes = raw.as_bytes();
    let digits = |from: usize, len: usize| -> Option<i64> {
        let part = bytes.get(from..from + len)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    let at = |index: usize, wanted: &[u8]| bytes.get(index).is_some_and(|b| wanted.contains(b));
    let shaped = at(4, b"-") && at(7, b"-") && at(10, b"Tt") && at(13, b":") && at(16, b":");
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        digits(0, 4),
        digits(5, 2),
        digits(8, 2),
        digits(11, 2),
        digits(14, 2),
        digits(17, 2),
    ) else {
        return Err(bad("not a date and time"));
    };
    if !shaped {
        return Err(bad("not a date and time"));
    }
    if !(1970..=9999).contains(&year) {
        return Err(bad("the year must be 1970 to 9999"));
    }
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return Err(bad("there is no such day"));
    }
    if hour > 23 || minute > 59 || second > 59 {
        return Err(bad("there is no such time of day"));
    }
    let mut rest = 19;
    let mut micros = 0_i64;
    if at(rest, b".") {
        let start = rest + 1;
        let end = bytes
            .iter()
            .skip(start)
            .position(|b| !b.is_ascii_digit())
            .map_or(bytes.len(), |n| start + n);
        if end == start {
            return Err(bad("the fraction of a second has no digits"));
        }
        // The first six digits are the microseconds; more are below them.
        for place in 0..6 {
            let digit = bytes
                .get(start + place)
                .filter(|_| start + place < end)
                .map_or(0, |b| i64::from(b - b'0'));
            micros = micros * 10 + digit;
        }
        rest = end;
    }
    let offset = match bytes.get(rest..) {
        Some(b"Z" | b"z") => 0,
        Some([b'+' | b'-', ..]) => {
            let sign = if at(rest, b"-") { -1 } else { 1 };
            let shaped = bytes.len() == rest + 6 && at(rest + 3, b":");
            match (shaped, digits(rest + 1, 2), digits(rest + 4, 2)) {
                (true, Some(hours), Some(minutes)) if hours <= 23 && minutes <= 59 => {
                    sign * (hours * 3600 + minutes * 60)
                }
                _ => return Err(bad("the offset from UTC must be like +09:00")),
            }
        }
        _ => {
            return Err(bad(
                "the time must end with Z or an offset from UTC such as +09:00",
            ));
        }
    };
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    seconds
        .checked_mul(1_000_000)
        .and_then(|whole| whole.checked_add(micros))
        .map(Timestamp::from_micros)
        .ok_or_else(|| bad("the time is out of range"))
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The day count since 1970-01-01 of a date of the proleptic Gregorian
/// calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn micros(raw: &str) -> i64 {
        parse(raw).unwrap().as_micros()
    }

    #[test]
    fn utc_times_are_the_instants_status_prints() {
        assert_eq!(micros("1970-01-01T00:00:00Z"), 0);
        assert_eq!(micros("2023-11-14T22:13:20Z"), 1_700_000_000_000_000);
        assert_eq!(micros("2024-02-29T00:00:00Z"), 1_709_164_800_000_000);
        assert_eq!(micros("2023-11-14T22:13:20z"), 1_700_000_000_000_000);
        assert_eq!(micros("2023-11-14t22:13:20Z"), 1_700_000_000_000_000);
    }

    #[test]
    fn an_offset_moves_the_instant_to_the_utc_one() {
        let utc = micros("2023-11-14T22:13:20Z");
        assert_eq!(micros("2023-11-15T07:13:20+09:00"), utc);
        assert_eq!(micros("2023-11-14T17:13:20-05:00"), utc);
        assert_eq!(micros("2023-11-14T22:13:20+00:00"), utc);
        assert_eq!(micros("2023-11-14T22:43:20+00:30"), utc);
    }

    #[test]
    fn a_fraction_is_read_to_the_microsecond_and_the_rest_is_dropped() {
        let whole = micros("2023-11-14T22:13:20Z");
        assert_eq!(micros("2023-11-14T22:13:20.5Z"), whole + 500_000);
        assert_eq!(micros("2023-11-14T22:13:20.000001Z"), whole + 1);
        assert_eq!(micros("2023-11-14T22:13:20.1234569Z"), whole + 123_456);
        assert_eq!(
            micros("2023-11-14T22:13:20.25+01:00"),
            whole - 3_600_000_000 + 250_000
        );
    }

    #[test]
    fn what_is_not_a_real_moment_is_refused_with_a_reason() {
        let cases = [
            ("", "not a date and time"),
            ("tomorrow", "not a date and time"),
            ("2023-11-14", "not a date and time"),
            ("2023-11-14 22:13:20Z", "not a date and time"),
            ("2023-13-14T22:13:20Z", "no such day"),
            ("2023-02-29T22:13:20Z", "no such day"),
            ("2023-04-31T22:13:20Z", "no such day"),
            ("2023-11-00T22:13:20Z", "no such day"),
            ("2023-11-14T24:13:20Z", "no such time of day"),
            ("2023-11-14T22:60:20Z", "no such time of day"),
            ("2023-11-14T22:13:60Z", "no such time of day"),
            ("1969-12-31T23:59:59Z", "1970 to 9999"),
            ("2023-11-14T22:13:20", "end with Z"),
            ("2023-11-14T22:13:20+9", "offset"),
            ("2023-11-14T22:13:20+24:00", "offset"),
            ("2023-11-14T22:13:20+09:60", "offset"),
            ("2023-11-14T22:13:20.Z", "no digits"),
            ("2023-11-14T22:13:20Zjunk", "end with Z"),
        ];
        for (raw, why) in cases {
            let error = parse(raw).unwrap_err();
            assert!(error.contains(why), "{raw:?}: {error}");
        }
    }

    #[test]
    fn a_leap_day_exists_only_in_a_leap_year() {
        assert!(parse("2024-02-29T00:00:00Z").is_ok());
        assert!(parse("2100-02-29T00:00:00Z").is_err());
        assert!(parse("2000-02-29T00:00:00Z").is_ok());
    }

    #[test]
    fn the_last_instant_of_9999_is_in_range() {
        assert_eq!(micros("9999-12-31T23:59:59Z"), 253_402_300_799_000_000);
    }
}
