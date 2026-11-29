//! The terms a worktree must meet to be removed (rule R-W2).
//!
//! ```text
//!   grace   always: made at least this long ago              (default 900 s)
//!   idle    optional: not touched for at least this long      (not looked at unless written)
//!   pushed  every commit reachable from HEAD is on a remote   (default true)
//!   merged  HEAD is in the project's main branch              (default false)
//!   a worktree is a candidate when it meets every term that is written
//! ```
//!
//! # Invariants
//!
//! - A set of terms always asks for something besides the grace: `pushed`,
//!   `merged` or `idle`. A set that asks for nothing would remove every
//!   worktree that is old enough, and cannot be made.
//! - `grace` and `idle` are longer than zero.
//! - Whether a term is written is a value of the terms, so [`plan`](super::plan)
//!   reads an unreadable fact only for a term that is written.
//!
//! # Errors
//!
//! [`InvalidTerms`] for a set that cannot be made.

use thiserror::Error;

use crate::domain::time::Span;

/// Why a set of terms cannot be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidTerms {
    /// `grace` was zero.
    #[error("grace must be longer than zero")]
    NoGrace,
    /// `idle` was written as zero.
    #[error("idle must be longer than zero")]
    NoIdle,
    /// Neither `pushed`, `merged` nor `idle` was asked for.
    #[error("at least one of pushed, merged and idle must be asked for")]
    NoTerm,
}

/// What a worktree must satisfy, besides the shields that no setting turns
/// off, to be a candidate for removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalTerms {
    grace: Span,
    idle: Option<Span>,
    pushed: bool,
    merged: bool,
}

impl RemovalTerms {
    /// Checks the terms and wraps them.
    ///
    /// # Errors
    ///
    /// [`InvalidTerms`] when `grace` or `idle` is zero, or when no term is
    /// asked for.
    pub fn new(
        grace: Span,
        idle: Option<Span>,
        pushed: bool,
        merged: bool,
    ) -> Result<Self, InvalidTerms> {
        if grace.as_micros() == 0 {
            return Err(InvalidTerms::NoGrace);
        }
        if idle.is_some_and(|idle| idle.as_micros() == 0) {
            return Err(InvalidTerms::NoIdle);
        }
        if idle.is_none() && !pushed && !merged {
            return Err(InvalidTerms::NoTerm);
        }
        Ok(Self {
            grace,
            idle,
            pushed,
            merged,
        })
    }

    /// How long a worktree is left alone after it was made.
    pub const fn grace(&self) -> Span {
        self.grace
    }

    /// How long a worktree must not have been touched, when that is asked.
    pub const fn idle(&self) -> Option<Span> {
        self.idle
    }

    /// Whether every commit must be on a remote.
    pub const fn pushed(&self) -> bool {
        self.pushed
    }

    /// Whether HEAD must be in the main branch.
    pub const fn merged(&self) -> bool {
        self.merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(n: u64) -> Span {
        Span::from_secs(n)
    }

    #[test]
    fn terms_that_ask_for_something_are_made() {
        let cases = [
            (secs(900), None, true, false),
            (secs(900), None, false, true),
            (secs(900), Some(secs(60)), false, false),
            (secs(1), Some(secs(1)), true, true),
        ];
        for (grace, idle, pushed, merged) in cases {
            let terms = RemovalTerms::new(grace, idle, pushed, merged).unwrap();
            assert_eq!(
                (terms.grace(), terms.idle(), terms.pushed(), terms.merged()),
                (grace, idle, pushed, merged)
            );
        }
    }

    #[test]
    fn terms_that_cannot_be_made_say_why() {
        let cases = [
            (secs(0), None, true, false, InvalidTerms::NoGrace),
            (secs(900), Some(secs(0)), true, false, InvalidTerms::NoIdle),
            (secs(900), None, false, false, InvalidTerms::NoTerm),
        ];
        for (grace, idle, pushed, merged, expected) in cases {
            assert_eq!(
                RemovalTerms::new(grace, idle, pushed, merged),
                Err(expected)
            );
        }
    }
}
