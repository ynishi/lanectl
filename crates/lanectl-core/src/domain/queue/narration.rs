//! What a waiting job says about its wait, and when (rules R-W2 to R-W8).
//!
//! A job that waits for a slot is silent by nature: nothing it does shows a
//! person that it is alive and why it has no slot. [`Narration`] is the only
//! code that decides whether to speak at a poll, and what to call what it says.
//!
//! ```text
//!   LinePosition (one per poll that read the line) + now
//!        │ Narration::next
//!        ▼
//!   first position of the wait ───────────────────────────────> Began        R-W2
//!   another kind of reason than the last one told ────────────> NewReason    R-W3
//!   same kind, another set of holders ────────────────────────> NewHolders   R-W4
//!   told last at least `every` ago ───────────────────────────> Still        R-W5
//!   otherwise ────────────────────────────────────────────────> Quiet        R-W6
//!
//!   Narration::granted: the slot came, after a wait that began ─> Granted      R-W9
//!                       the slot was free at once ─────────────> Quiet
//!
//!   Voice::record ──> Some(JobWaiting) for Began and NewReason only          R-W8
//! ```
//!
//! # Invariants
//!
//! - A poll that could not read the line does not call [`Narration::next`]
//!   (rule R-W7): the narration keeps the last position it was told, so a busy
//!   store neither speaks nor forgets.
//! - What was told last is what the next position is compared with, and the
//!   [`Reminder`] decides when [`Voice::Still`] is due: it counts from the last
//!   telling, whatever was told. A position that is not told (`Quiet`) changes
//!   neither, so a change that comes and goes between two tellings is not told.
//! - `waited` of [`Voice::Still`] is what the reminder returns: counted from the
//!   first position of the wait, not from the last telling.
//! - Only a change of the kind of reason is kept in the record of the job
//!   (rule R-W8). A change of holders or the passing of time is not, so the
//!   events of one job are bounded by the number of times its reason changed
//!   kind.

use std::collections::BTreeSet;

use super::outlook::LinePosition;
use super::place::WaitReason;
use super::reminder::Reminder;
use crate::domain::event::JobWaiting;
use crate::domain::ids::OwnerName;
use crate::domain::time::{Span, Timestamp};

/// What a wait says at one poll.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Voice {
    /// The wait began: where the job stands.
    Began(LinePosition),
    /// The kind of reason changed.
    NewReason(LinePosition),
    /// The kind of reason is the same, and the holders are not.
    NewHolders(LinePosition),
    /// Nothing changed, and the interval since the last telling is over.
    Still {
        /// Where the job stands.
        position: LinePosition,
        /// How long the wait has lasted.
        waited: Span,
    },
    /// The wait is over: the job got its slot after waiting this long. Said
    /// only by a wait that said it began.
    Granted {
        /// How long the wait lasted.
        waited: Span,
    },
    /// Nothing to say now.
    Quiet,
}

impl Voice {
    /// What the record of the job keeps of this voice: the kind of reason and
    /// the number ahead, for the voices that start a new stretch of the wait.
    pub fn record(&self) -> Option<JobWaiting> {
        match self {
            Self::Began(position) | Self::NewReason(position) => Some(JobWaiting {
                kind: position.reason.kind(),
                ahead: position.ahead,
            }),
            // The grant has its own event, `LeaseGranted`.
            Self::NewHolders(_) | Self::Still { .. } | Self::Granted { .. } | Self::Quiet => None,
        }
    }

    /// Whether there is something to say.
    pub fn is_quiet(&self) -> bool {
        matches!(self, Self::Quiet)
    }
}

/// What was told last, and when to remind that the wait goes on.
#[derive(Debug, Clone)]
struct Told {
    position: LinePosition,
    reminder: Reminder,
}

/// The state of what one wait has said so far.
#[derive(Debug, Clone)]
pub struct Narration {
    every: Span,
    told: Option<Told>,
}

impl Narration {
    /// A narration that has said nothing, and says that a wait goes on after
    /// `every` of silence.
    pub fn new(every: Span) -> Self {
        Self { every, told: None }
    }

    /// What the wait says at a poll that found the job at `position` at `now`.
    pub fn next(&mut self, position: &LinePosition, now: Timestamp) -> Voice {
        let Some(told) = &mut self.told else {
            self.told = Some(Told {
                position: position.clone(),
                reminder: Reminder::new(self.every, now),
            });
            return Voice::Began(position.clone());
        };
        let voice = if told.position.reason.kind() != position.reason.kind() {
            told.reminder.said(now);
            Voice::NewReason(position.clone())
        } else if holders(&told.position.reason) != holders(&position.reason) {
            told.reminder.said(now);
            Voice::NewHolders(position.clone())
        } else if let Some(waited) = told.reminder.due(now) {
            Voice::Still {
                position: position.clone(),
                waited,
            }
        } else {
            return Voice::Quiet;
        };
        told.position = position.clone();
        voice
    }

    /// What the wait says when the job gets its slot at `now`: how long it
    /// waited, or nothing when it never said that it waited (a slot that was
    /// free at once).
    pub fn granted(&self, now: Timestamp) -> Voice {
        match &self.told {
            Some(told) => Voice::Granted {
                waited: told.reminder.lasted(now),
            },
            None => Voice::Quiet,
        }
    }
}

/// The holders a reason names, as a set: the order of the list is not a change.
fn holders(reason: &WaitReason) -> BTreeSet<&OwnerName> {
    match reason {
        WaitReason::NoFreeSlot { holders } => holders.iter().collect(),
        WaitReason::BehindOthers
        | WaitReason::NoCapableLane
        | WaitReason::LaneOff
        | WaitReason::WorkspaceBeingCleaned
        | WaitReason::ResourcesShort
        | WaitReason::ResourcesUnknown
        | WaitReason::BurstSettling { .. } => BTreeSet::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::queue::outlook::WaitKind;
    use crate::domain::testkit::{at, secs};

    fn held_by(names: &[&str], ahead: usize) -> LinePosition {
        LinePosition::new(
            ahead,
            WaitReason::NoFreeSlot {
                holders: names.iter().map(|n| OwnerName::new(*n).unwrap()).collect(),
            },
        )
    }

    fn narration() -> Narration {
        Narration::new(secs(60))
    }

    #[test]
    fn the_first_position_of_a_wait_is_told_as_the_beginning() {
        let mut narration = narration();
        let position = held_by(&["a"], 2);
        assert_eq!(
            narration.next(&position, at(0)),
            Voice::Began(position.clone())
        );
    }

    #[test]
    fn a_position_that_did_not_change_is_quiet_until_the_interval_is_over() {
        let mut narration = narration();
        let position = held_by(&["a"], 2);
        narration.next(&position, at(0));
        assert_eq!(narration.next(&position, at(2)), Voice::Quiet);
        assert_eq!(narration.next(&position, at(59)), Voice::Quiet);
        assert_eq!(
            narration.next(&position, at(60)),
            Voice::Still {
                position: position.clone(),
                waited: secs(60)
            }
        );
    }

    #[test]
    fn the_interval_counts_from_the_last_telling_and_the_length_from_the_beginning() {
        let mut narration = narration();
        let position = held_by(&["a"], 0);
        narration.next(&position, at(0));
        narration.next(&position, at(60));
        assert_eq!(narration.next(&position, at(100)), Voice::Quiet);
        assert_eq!(
            narration.next(&position, at(120)),
            Voice::Still {
                position,
                waited: secs(120)
            }
        );
    }

    #[test]
    fn another_number_ahead_alone_is_quiet() {
        let mut narration = narration();
        narration.next(&held_by(&["a"], 3), at(0));
        assert_eq!(narration.next(&held_by(&["a"], 1), at(2)), Voice::Quiet);
    }

    #[test]
    fn another_kind_of_reason_is_told_at_once() {
        let mut narration = narration();
        narration.next(&held_by(&["a"], 1), at(0));
        let behind = LinePosition::new(1, WaitReason::BehindOthers);
        assert_eq!(
            narration.next(&behind, at(2)),
            Voice::NewReason(behind.clone())
        );
        assert_eq!(narration.next(&behind, at(4)), Voice::Quiet);
    }

    #[test]
    fn another_set_of_holders_of_one_kind_is_told_at_once() {
        let mut narration = narration();
        narration.next(&held_by(&["a"], 1), at(0));
        let changed = held_by(&["b"], 1);
        assert_eq!(
            narration.next(&changed, at(2)),
            Voice::NewHolders(changed.clone())
        );
        assert_eq!(narration.next(&changed, at(4)), Voice::Quiet);
    }

    #[test]
    fn the_order_of_the_holders_is_not_a_change() {
        let mut narration = narration();
        narration.next(&held_by(&["a", "b"], 1), at(0));
        assert_eq!(
            narration.next(&held_by(&["b", "a"], 1), at(2)),
            Voice::Quiet
        );
    }

    #[test]
    fn a_change_that_comes_and_goes_between_two_tellings_is_not_told_twice() {
        let mut narration = narration();
        narration.next(&held_by(&["a"], 1), at(0));
        assert!(matches!(
            narration.next(&held_by(&["b"], 1), at(2)),
            Voice::NewHolders(_)
        ));
        assert_eq!(narration.next(&held_by(&["b"], 1), at(4)), Voice::Quiet);
    }

    #[test]
    fn a_telling_starts_the_interval_again() {
        let mut narration = narration();
        narration.next(&held_by(&["a"], 1), at(0));
        narration.next(&held_by(&["b"], 1), at(50));
        assert_eq!(narration.next(&held_by(&["b"], 1), at(109)), Voice::Quiet);
        assert!(matches!(
            narration.next(&held_by(&["b"], 1), at(110)),
            Voice::Still { .. }
        ));
    }

    #[test]
    fn a_slot_that_came_after_a_wait_says_how_long_it_lasted_and_is_not_recorded() {
        let mut narration = narration();
        narration.next(&held_by(&["a"], 1), at(0));
        narration.next(&held_by(&["a"], 1), at(60));
        let voice = narration.granted(at(75));
        assert_eq!(voice, Voice::Granted { waited: secs(75) });
        assert_eq!(voice.record(), None);
    }

    #[test]
    fn a_slot_that_was_free_at_once_says_nothing() {
        assert_eq!(narration().granted(at(5)), Voice::Quiet);
    }

    #[test]
    fn only_the_beginning_and_a_new_kind_of_reason_are_recorded() {
        let position = held_by(&["a"], 2);
        let expected = Some(JobWaiting {
            kind: WaitKind::NoFreeSlot,
            ahead: 2,
        });
        assert_eq!(Voice::Began(position.clone()).record(), expected);
        assert_eq!(Voice::NewReason(position.clone()).record(), expected);
        assert_eq!(Voice::NewHolders(position.clone()).record(), None);
        assert_eq!(
            Voice::Still {
                position,
                waited: secs(60)
            }
            .record(),
            None
        );
        assert_eq!(Voice::Quiet.record(), None);
    }
}
