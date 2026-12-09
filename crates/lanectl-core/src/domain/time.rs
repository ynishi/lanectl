//! Points in time and lengths of time, as plain numbers.
//!
//! The domain never reads a clock. The application gets the current
//! [`Timestamp`] from a port and passes it to every rule that needs it, so a
//! rule is a function of its arguments and a test can place events anywhere on
//! the time line.
//!
//! # Invariants
//!
//! - A [`Timestamp`] is microseconds since the Unix epoch, a [`Span`] is a
//!   non-negative number of microseconds.
//! - Arithmetic saturates instead of failing. A deadline that would overflow is
//!   the end of time, which is the right answer for "never expires", and a
//!   clock that moved backwards gives a span of zero, not a negative one.

/// A point in time: microseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Timestamp(i64);

/// A length of time in microseconds. It cannot be negative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Span(u64);

const MICROS_PER_SEC: u64 = 1_000_000;

impl Timestamp {
    /// A timestamp from microseconds since the Unix epoch.
    pub const fn from_micros(micros: i64) -> Self {
        Self(micros)
    }

    /// Microseconds since the Unix epoch.
    pub const fn as_micros(&self) -> i64 {
        self.0
    }

    /// This point moved later by `span`. At the end of time it stays there.
    pub fn saturating_add(self, span: Span) -> Self {
        let delta = i64::try_from(span.0).unwrap_or(i64::MAX);
        Self(self.0.saturating_add(delta))
    }

    /// This point moved earlier by `span`. At the start of time it stays there.
    pub fn saturating_sub(self, span: Span) -> Self {
        let delta = i64::try_from(span.0).unwrap_or(i64::MAX);
        Self(self.0.saturating_sub(delta))
    }

    /// How long after `earlier` this point is; zero when `earlier` is not
    /// earlier, so a clock that stepped backwards never makes a negative wait.
    pub fn since(self, earlier: Self) -> Span {
        Span(u64::try_from(self.0.saturating_sub(earlier.0)).unwrap_or(0))
    }
}

impl Span {
    /// A span of `micros` microseconds.
    pub const fn from_micros(micros: u64) -> Self {
        Self(micros)
    }

    /// A span of `secs` seconds, capped at the longest span.
    pub const fn from_secs(secs: u64) -> Self {
        Self(secs.saturating_mul(MICROS_PER_SEC))
    }

    /// The length in microseconds.
    pub const fn as_micros(&self) -> u64 {
        self.0
    }

    /// The length in whole seconds, rounded down.
    pub const fn as_secs(&self) -> u64 {
        self.0 / MICROS_PER_SEC
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_a_span_moves_the_point_later_by_exactly_that_length() {
        let t = Timestamp::from_micros(10).saturating_add(Span::from_micros(5));
        assert_eq!(t.as_micros(), 15);
    }

    #[test]
    fn adding_past_the_end_of_time_stays_at_the_end() {
        let t = Timestamp::from_micros(i64::MAX - 1).saturating_add(Span::from_micros(u64::MAX));
        assert_eq!(t.as_micros(), i64::MAX);
    }

    #[test]
    fn subtracting_a_span_moves_the_point_earlier_and_stops_at_the_start_of_time() {
        let t = Timestamp::from_micros(10).saturating_sub(Span::from_micros(4));
        assert_eq!(t.as_micros(), 6);
        let start =
            Timestamp::from_micros(i64::MIN + 1).saturating_sub(Span::from_micros(u64::MAX));
        assert_eq!(start.as_micros(), i64::MIN);
    }

    #[test]
    fn since_measures_forward_and_is_zero_when_the_clock_went_back() {
        let early = Timestamp::from_micros(1_000);
        let late = Timestamp::from_micros(4_000);
        assert_eq!(late.since(early), Span::from_micros(3_000));
        assert_eq!(early.since(late), Span::from_micros(0));
        assert_eq!(
            Timestamp::from_micros(i64::MAX).since(Timestamp::from_micros(i64::MIN)),
            Span::from_micros(u64::try_from(i64::MAX).unwrap())
        );
    }

    #[test]
    fn seconds_convert_to_microseconds_and_back() {
        let span = Span::from_secs(90);
        assert_eq!(span.as_micros(), 90_000_000);
        assert_eq!(span.as_secs(), 90);
        assert_eq!(Span::from_secs(u64::MAX).as_micros(), u64::MAX);
    }
}
