//! Whether a resource can be read, and when to say that it cannot (rule R-H3).
//!
//! ```text
//!                     read failed                      failing for `hold`
//!   Readable ────────────────────> Failing { since } ───────────────────────> FailingReported { since }
//!      ▲                                │ read ok                                  │  ProbeFailing, once
//!      │                                ▼                                          │
//!      ├────────────────────────── Readable (nothing recorded)                     │ read ok
//!      └───────────────────────────────────────────────────────────────────────────┘
//!                                    ProbeBack, once
//! ```
//!
//! # Invariants
//!
//! - A reading that failed says nothing about the resource, so it never moves
//!   the [`GaugeState`](super::GaugeState); this state is the only thing a
//!   failed read changes (see [`GaugeRecord::assess`](super::GaugeRecord::assess)).
//! - Failing is reported once, after it has lasted the holding time, and its
//!   end is reported once, and only when the failing was reported. A failure
//!   that ends before the holding time records nothing, as a shortage that
//!   ends early does.
//! - A holding time of zero reports the first failed read.

use super::gauge_id::GaugeId;
use super::view::ProbeView;
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::WatchEvent;

/// Whether a resource can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum ProbeState {
    /// The last read worked.
    Readable,
    /// Reads have failed since `since`, for less than the holding time.
    Failing {
        /// The first failed read of this run of failures.
        since: Timestamp,
    },
    /// Reads have failed since `since`, and that was reported.
    FailingReported {
        /// The first failed read of this run of failures.
        since: Timestamp,
    },
}

impl ProbeState {
    /// The state after a read at `now` that worked (`read`) or did not, with
    /// the event to record. `hold` is how long reads must fail before that is
    /// reported.
    #[must_use]
    pub fn assess(
        self,
        gauge: &GaugeId,
        read: bool,
        now: Timestamp,
        hold: Span,
    ) -> (Self, Option<WatchEvent>) {
        match (self, read) {
            (Self::Readable, true) => (Self::Readable, None),
            (Self::Failing { .. }, true) => (Self::Readable, None),
            (Self::FailingReported { .. }, true) => (
                Self::Readable,
                Some(WatchEvent::ProbeBack {
                    at: now,
                    gauge: gauge.clone(),
                }),
            ),
            (Self::Readable, false) => Self::failing(now, gauge, now, hold),
            (Self::Failing { since }, false) => Self::failing(since, gauge, now, hold),
            (Self::FailingReported { since }, false) => (Self::FailingReported { since }, None),
        }
    }

    fn failing(
        since: Timestamp,
        gauge: &GaugeId,
        now: Timestamp,
        hold: Span,
    ) -> (Self, Option<WatchEvent>) {
        if now.since(since) >= hold {
            (
                Self::FailingReported { since },
                Some(WatchEvent::ProbeFailing {
                    at: now,
                    gauge: gauge.clone(),
                }),
            )
        } else {
            (Self::Failing { since }, None)
        }
    }

    /// Whether a read that moved the state from `self` to `next` moved it
    /// into a failing state: from readable to failing, or from failing to
    /// failing reported. A state that stays as it was is not a move, so a
    /// resource that keeps failing is one move and not one for every read.
    pub const fn turned_failing(self, next: Self) -> bool {
        matches!(
            (self, next),
            (
                Self::Readable,
                Self::Failing { .. } | Self::FailingReported { .. }
            ) | (Self::Failing { .. }, Self::FailingReported { .. })
        )
    }

    /// How the state reads to a person: since when reads fail, when they do.
    pub const fn view(self) -> ProbeView {
        match self {
            Self::Readable => ProbeView::Readable,
            Self::Failing { since } | Self::FailingReported { since } => {
                ProbeView::Failing { since }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, secs};

    const KIND: &GaugeId = &GaugeId::Memory;

    fn failing_event(now: i64) -> Option<WatchEvent> {
        Some(WatchEvent::ProbeFailing {
            at: at(now),
            gauge: GaugeId::Memory,
        })
    }

    #[test]
    fn a_readable_resource_that_is_read_again_stays_readable_and_silent() {
        let done = ProbeState::Readable.assess(KIND, true, at(0), secs(60));
        assert_eq!(done, (ProbeState::Readable, None));
    }

    #[test]
    fn the_first_failed_read_starts_the_hold_and_records_nothing() {
        let done = ProbeState::Readable.assess(KIND, false, at(100), secs(60));
        assert_eq!(done, (ProbeState::Failing { since: at(100) }, None));
    }

    #[test]
    fn failing_that_lasts_the_hold_is_reported_once_with_its_first_time() {
        let failing = ProbeState::Failing { since: at(100) };
        let early = failing.assess(KIND, false, at(159), secs(60));
        assert_eq!(early, (failing, None));
        let reported = failing.assess(KIND, false, at(160), secs(60));
        assert_eq!(
            reported,
            (
                ProbeState::FailingReported { since: at(100) },
                failing_event(160)
            )
        );
        let later = reported.0.assess(KIND, false, at(10_000), secs(60));
        assert_eq!(
            later,
            (ProbeState::FailingReported { since: at(100) }, None)
        );
    }

    #[test]
    fn failing_that_ends_before_the_hold_records_nothing() {
        let failing = ProbeState::Failing { since: at(100) };
        let done = failing.assess(KIND, true, at(130), secs(60));
        assert_eq!(done, (ProbeState::Readable, None));
    }

    #[test]
    fn a_read_after_a_reported_failure_records_the_return_once() {
        let reported = ProbeState::FailingReported { since: at(100) };
        let back = reported.assess(KIND, true, at(200), secs(60));
        assert_eq!(
            back,
            (
                ProbeState::Readable,
                Some(WatchEvent::ProbeBack {
                    at: at(200),
                    gauge: GaugeId::Memory
                })
            )
        );
        let again = back.0.assess(KIND, true, at(260), secs(60));
        assert_eq!(again, (ProbeState::Readable, None));
    }

    #[test]
    fn a_hold_of_zero_reports_the_first_failed_read() {
        let done = ProbeState::Readable.assess(KIND, false, at(100), secs(0));
        assert_eq!(
            done,
            (
                ProbeState::FailingReported { since: at(100) },
                failing_event(100)
            )
        );
    }

    #[test]
    fn a_state_says_since_when_reads_fail() {
        assert_eq!(ProbeState::Readable.view(), ProbeView::Readable);
        assert_eq!(
            ProbeState::Failing { since: at(1) }.view(),
            ProbeView::Failing { since: at(1) }
        );
        assert_eq!(
            ProbeState::FailingReported { since: at(2) }.view(),
            ProbeView::Failing { since: at(2) }
        );
    }

    #[test]
    fn only_a_step_into_failing_is_a_turn_and_staying_is_not() {
        let failing = ProbeState::Failing { since: at(1) };
        let reported = ProbeState::FailingReported { since: at(1) };
        assert!(ProbeState::Readable.turned_failing(failing));
        assert!(ProbeState::Readable.turned_failing(reported));
        assert!(failing.turned_failing(reported));
        assert!(!failing.turned_failing(failing));
        assert!(!reported.turned_failing(reported));
        assert!(!reported.turned_failing(ProbeState::Readable));
        assert!(!failing.turned_failing(ProbeState::Readable));
        assert!(!ProbeState::Readable.turned_failing(ProbeState::Readable));
    }
}
