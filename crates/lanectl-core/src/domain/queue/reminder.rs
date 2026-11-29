//! When to say again that something still goes on (rule R-P6).
//!
//! A wait that has nothing new to say is silent, and a silent command looks
//! like a stuck one. [`Reminder`] is the one place that decides that it is time
//! to say "still waiting": the wait for a slot ([`Narration`](super::Narration))
//! and the wait for another job to end (`wait`) both ask it.
//!
//! ```text
//!   Reminder::new(every, began)
//!        │
//!        ├─ due(now)   at least `every` since the last saying ──> Some(now - began), the last saying moves to now
//!        │             otherwise ─────────────────────────────> None, nothing moves
//!        └─ said(now)  something else was said at `now` ───────> the last saying moves to now
//! ```
//!
//! # Invariants
//!
//! - The interval counts from the last thing said, whatever it was: a reminder
//!   right after a change would only repeat it. [`Reminder::said`] is how the
//!   other things said are counted.
//! - The length [`Reminder::due`] returns counts from the beginning of the
//!   wait, not from the last saying.
//! - A clock that stepped backwards never makes a reminder due
//!   ([`Timestamp::since`] is zero then).

use crate::domain::time::{Span, Timestamp};

/// The state of when a wait last said something, and how often it repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reminder {
    every: Span,
    began: Timestamp,
    said_at: Timestamp,
}

impl Reminder {
    /// A reminder for a wait that began at `began`, and that has just said so:
    /// it is due again after `every`.
    pub fn new(every: Span, began: Timestamp) -> Self {
        Self {
            every,
            began,
            said_at: began,
        }
    }

    /// Whether to say "still" at `now`: the length of the wait so far when
    /// `every` has passed since the last saying, and the last saying moves to
    /// `now`. `None` otherwise, and nothing moves.
    pub fn due(&mut self, now: Timestamp) -> Option<Span> {
        if now.since(self.said_at) >= self.every {
            self.said_at = now;
            Some(now.since(self.began))
        } else {
            None
        }
    }

    /// Counts something else said at `now`, so the next reminder is due
    /// `every` after it.
    pub fn said(&mut self, now: Timestamp) {
        self.said_at = now;
    }

    /// How long the wait has lasted at `now`.
    pub fn lasted(&self, now: Timestamp) -> Span {
        now.since(self.began)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, secs};

    fn reminder() -> Reminder {
        Reminder::new(secs(60), at(0))
    }

    #[test]
    fn it_is_not_due_before_the_interval_is_over() {
        let mut reminder = reminder();
        assert_eq!(reminder.due(at(2)), None);
        assert_eq!(reminder.due(at(59)), None);
    }

    #[test]
    fn it_is_due_at_the_interval_with_the_length_from_the_beginning() {
        let mut reminder = reminder();
        assert_eq!(reminder.due(at(60)), Some(secs(60)));
    }

    #[test]
    fn the_interval_counts_from_the_last_reminder_and_the_length_from_the_beginning() {
        let mut reminder = reminder();
        reminder.due(at(60));
        assert_eq!(reminder.due(at(100)), None);
        assert_eq!(reminder.due(at(120)), Some(secs(120)));
    }

    #[test]
    fn a_reminder_that_is_not_due_moves_nothing() {
        let mut reminder = reminder();
        assert_eq!(reminder.due(at(30)), None);
        assert_eq!(reminder.due(at(60)), Some(secs(60)));
    }

    #[test]
    fn something_else_said_starts_the_interval_again() {
        let mut reminder = reminder();
        reminder.said(at(50));
        assert_eq!(reminder.due(at(109)), None);
        assert_eq!(reminder.due(at(110)), Some(secs(110)));
    }

    #[test]
    fn a_clock_that_stepped_backwards_is_never_due() {
        let mut reminder = Reminder::new(secs(60), at(100));
        assert_eq!(reminder.due(at(10)), None);
    }

    #[test]
    fn the_length_of_the_wait_is_counted_from_the_beginning() {
        assert_eq!(reminder().lasted(at(75)), secs(75));
    }
}
