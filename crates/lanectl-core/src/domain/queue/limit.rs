//! How long a wait may last, and when it is over (rules R-P1 and R-P2); and
//! how long a run may hold its slot ([`HoldLimit`]).
//!
//! A caller says how long it is willing to wait as a [`WaitLimit`]; the wait
//! turns it into a [`Deadline`] once, from the clock's reading when it began.
//! This module is the only code that says when a wait ends by time.
//!
//! ```text
//!   WaitLimit::Within(span) ──deadline(now)──> Deadline::At(now + span)
//!   WaitLimit::Unlimited ────deadline(now)──> Deadline::Never
//!
//!   Deadline::nap(now, poll)   At(t), time left      ──> Some(min(left, poll))
//!                              At(t), none left      ──> None   (the wait is over by time)
//!                              Never                 ──> Some(poll)
//!
//!   HoldLimit::overrun(granted, now)   Within(l), now - granted >= l ──> Some(Overrun)
//!                                      otherwise, and Unlimited      ──> None
//! ```
//!
//! # Invariants
//!
//! - [`WaitLimit::Unlimited`] never ends a wait by time. Such a wait ends only
//!   when a slot is granted, a signal comes, no slot can come by waiting, or
//!   the job is taken out of the line by someone else.
//! - A deadline is made once and each pass asks it how long to sleep, so a
//!   pause that ends early never extends a limited wait.
//! - A limit that would reach past the end of time is the end of time
//!   ([`Timestamp::saturating_add`]), as the limit of a long wait always was.

use crate::domain::time::{Span, Timestamp};

/// How long a caller is willing to wait for a slot, or for another job to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitLimit {
    /// Give up after this long.
    Within(Span),
    /// Never give up because of time.
    Unlimited,
}

/// The point at which a wait is over by time, if there is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deadline {
    /// Over at this time.
    At(Timestamp),
    /// Never over by time.
    Never,
}

impl WaitLimit {
    /// The deadline of a wait that begins at `now`.
    pub fn deadline(self, now: Timestamp) -> Deadline {
        match self {
            Self::Within(span) => Deadline::At(now.saturating_add(span)),
            Self::Unlimited => Deadline::Never,
        }
    }
}

impl Deadline {
    /// The moment it is over at, or `None` for [`Deadline::Never`].
    pub const fn moment(self) -> Option<Timestamp> {
        match self {
            Self::At(at) => Some(at),
            Self::Never => None,
        }
    }

    /// Whether it is over at `now`.
    pub fn is_over(self, now: Timestamp) -> bool {
        matches!(self, Self::At(at) if now >= at)
    }

    /// How long to sleep before looking again at `now`, when polls are `poll`
    /// apart: never past the deadline. `None` when the time is up.
    pub fn nap(self, now: Timestamp, poll: Span) -> Option<Span> {
        match self {
            Self::Never => Some(poll),
            Self::At(at) => {
                let left = at.since(now);
                if left.as_micros() == 0 {
                    None
                } else {
                    Some(left.min(poll))
                }
            }
        }
    }
}

/// How long a run may hold its slot: the time limit of a job, as a CI job has
/// one. Counted from the grant of the lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum HoldLimit {
    /// The slot is taken back after this long.
    Within(Span),
    /// The slot is held for as long as the run lasts.
    Unlimited,
}

/// A run that held its slot past its limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Overrun {
    /// The limit it had.
    pub limit: Span,
    /// How long it had held the slot when that was seen.
    pub held: Span,
}

impl HoldLimit {
    /// Whether a slot granted at `granted` is past this limit at `now`, and by
    /// how much it was held. [`HoldLimit::Unlimited`] never is.
    pub fn overrun(self, granted: Timestamp, now: Timestamp) -> Option<Overrun> {
        match self {
            Self::Within(limit) => {
                let held = now.since(granted);
                (held >= limit).then_some(Overrun { limit, held })
            }
            Self::Unlimited => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, secs};

    #[test]
    fn a_hold_is_over_its_limit_from_the_moment_the_limit_has_passed() {
        let limit = HoldLimit::Within(secs(60));
        assert_eq!(limit.overrun(at(100), at(159)), None);
        assert_eq!(
            limit.overrun(at(100), at(160)),
            Some(Overrun {
                limit: secs(60),
                held: secs(60)
            })
        );
        assert_eq!(
            limit.overrun(at(100), at(175)),
            Some(Overrun {
                limit: secs(60),
                held: secs(75)
            })
        );
    }

    #[test]
    fn an_unlimited_hold_is_never_over() {
        let far = Timestamp::from_micros(i64::MAX);
        assert_eq!(HoldLimit::Unlimited.overrun(at(0), far), None);
    }

    #[test]
    fn a_limit_in_seconds_ends_that_long_after_the_start() {
        assert_eq!(
            WaitLimit::Within(secs(30)).deadline(at(100)),
            Deadline::At(at(130))
        );
    }

    #[test]
    fn an_unlimited_wait_has_no_deadline() {
        assert_eq!(WaitLimit::Unlimited.deadline(at(100)), Deadline::Never);
    }

    #[test]
    fn a_limit_past_the_end_of_time_is_the_end_of_time() {
        let far = Span::from_micros(u64::MAX);
        assert_eq!(
            WaitLimit::Within(far).deadline(at(1)),
            Deadline::At(Timestamp::from_micros(i64::MAX))
        );
    }

    #[test]
    fn a_nap_is_the_poll_interval_but_never_past_the_deadline() {
        let deadline = Deadline::At(at(10));
        assert_eq!(deadline.nap(at(0), secs(2)), Some(secs(2)));
        assert_eq!(deadline.nap(at(9), secs(2)), Some(secs(1)));
        assert_eq!(deadline.nap(at(10), secs(2)), None);
        assert_eq!(deadline.nap(at(11), secs(2)), None);
    }

    #[test]
    fn a_deadline_says_its_moment_and_whether_it_is_over() {
        let deadline = Deadline::At(at(10));
        assert_eq!(deadline.moment(), Some(at(10)));
        assert!(!deadline.is_over(at(9)));
        assert!(deadline.is_over(at(10)));
        assert!(deadline.is_over(at(11)));
        assert_eq!(Deadline::Never.moment(), None);
        assert!(!Deadline::Never.is_over(Timestamp::from_micros(i64::MAX)));
    }

    #[test]
    fn a_wait_with_no_deadline_naps_one_poll_at_any_time() {
        assert_eq!(Deadline::Never.nap(at(0), secs(2)), Some(secs(2)));
        assert_eq!(
            Deadline::Never.nap(Timestamp::from_micros(i64::MAX), secs(2)),
            Some(secs(2))
        );
    }
}
