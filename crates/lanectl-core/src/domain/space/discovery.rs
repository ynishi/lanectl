//! How long the places one discovery walk found are used, before a reclaim
//! walks again.
//!
//! ```text
//!   found_fresh(made, now)
//!        made after now (the clock stepped back)     ──> false
//!        now - made < FOUND_FRESH_FOR (6 h)          ──> true    the places kept are used
//!        otherwise                                   ──> false   a new walk is made
//! ```
//!
//! # Invariants
//!
//! - [`found_fresh`] is the one place that says whether the places a walk
//!   found may stand for what is on the disk now. A place kept that is gone
//!   is dropped when it is looked at; a place made since is found by the next
//!   walk: when this age is past, or when the places kept are used up and
//!   space is still wanted.

use crate::domain::time::{Span, Timestamp};

/// How long the places a discovery walk found are used.
pub const FOUND_FRESH_FOR: Span = Span::from_secs(6 * 60 * 60);

/// Whether the places a walk made at `made` found are still used at `now`.
pub fn found_fresh(made: Timestamp, now: Timestamp) -> bool {
    made <= now && now.since(made) < FOUND_FRESH_FOR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_walk_found_is_used_for_six_hours() {
        let made = Timestamp::from_micros(1_000_000_000);
        assert!(found_fresh(made, made));
        assert!(found_fresh(
            made,
            made.saturating_add(Span::from_secs(3600))
        ));
        assert!(!found_fresh(made, made.saturating_add(FOUND_FRESH_FOR)));
        assert!(!found_fresh(made, made.saturating_sub(Span::from_secs(1))));
    }
}
