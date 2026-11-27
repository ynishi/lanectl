//! The clock port over the system's wall clock and tokio's timer.
//!
//! ```text
//!   now()        SystemTime::now() ──since the Unix epoch──> Timestamp (µs)
//!   sleep(span)  tokio::time::sleep(span)                     resolves later, cancel safe
//! ```
//!
//! # Invariants
//!
//! - `now` is the wall clock, so it agrees across processes that share a
//!   store; it can step, which the domain treats as no time having passed.
//!   A time before 1970 is negative, and one past the range of a
//!   [`Timestamp`] is clamped to its end instead of wrapping.
//! - `sleep` is tokio's timer: dropping it cancels the wait and blocks
//!   nothing. It needs a tokio runtime with the timer enabled.

use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::app::ports::Clock;
use crate::domain::time::{Span, Timestamp};

/// The real clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct TokioClock;

/// Microseconds as an `i64`, clamped to its range.
fn clamped_micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

impl Clock for TokioClock {
    fn now(&self) -> Timestamp {
        let micros = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(after) => clamped_micros(after),
            Err(before) => clamped_micros(before.duration()).saturating_neg(),
        };
        Timestamp::from_micros(micros)
    }

    fn sleep(&self, span: Span) -> impl Future<Output = ()> + Send {
        tokio::time::sleep(Duration::from_micros(span.as_micros()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_is_the_system_time_in_microseconds() {
        let before = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros();
        let now = TokioClock.now().as_micros();
        let after = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros();
        let now = u128::try_from(now).unwrap();
        assert!(before <= now && now <= after, "{before} {now} {after}");
    }

    #[test]
    fn a_duration_past_the_range_is_clamped() {
        assert_eq!(clamped_micros(Duration::MAX), i64::MAX);
        assert_eq!(clamped_micros(Duration::from_micros(7)), 7);
    }

    #[tokio::test]
    async fn sleep_waits_at_least_the_span() {
        let started = std::time::Instant::now();
        TokioClock.sleep(Span::from_micros(20_000)).await;
        assert!(started.elapsed() >= Duration::from_millis(20));
    }

    #[tokio::test]
    async fn a_dropped_sleep_does_not_hold_up_the_caller() {
        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout(
            Duration::from_millis(10),
            TokioClock.sleep(Span::from_secs(60)),
        )
        .await;
        assert!(outcome.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
