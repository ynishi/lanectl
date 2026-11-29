//! Whether enough of a hold is left to start a removal.
//!
//! ```text
//!   the hold ends at   taken + cleanup.max_hold
//!   a removal starts only when   now + cleanup.work_budget  <=  the end of the hold
//! ```
//!
//! # Invariants
//!
//! - The same budget cleanup counts its work in (`cleanup.work_budget`) is the
//!   room a removal is given: a removal is not started with less of the hold
//!   left than that. A removal that then outlasts the hold is a known limit
//!   (the design says so), not something this decides.
//! - Pure: the times are arguments.

use crate::domain::time::{Span, Timestamp};

/// Whether at least `needs` of a hold taken at `taken` that lasts `max_hold`
/// is left at `now`.
pub fn hold_has_room(taken: Timestamp, max_hold: Span, now: Timestamp, needs: Span) -> bool {
    now.saturating_add(needs) <= taken.saturating_add(max_hold)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_micros(secs * 1_000_000)
    }

    #[test]
    fn a_removal_is_started_only_when_the_budget_still_fits_in_the_hold() {
        let (hold, needs) = (Span::from_secs(1800), Span::from_secs(900));
        assert!(hold_has_room(at(100), hold, at(100), needs));
        assert!(
            hold_has_room(at(100), hold, at(1000), needs),
            "exactly the budget is left"
        );
        assert!(!hold_has_room(at(100), hold, at(1001), needs));
        assert!(!hold_has_room(at(100), hold, at(5000), needs));
    }
}
