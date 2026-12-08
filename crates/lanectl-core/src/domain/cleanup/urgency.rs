//! How pressing a cleaning is, and which workspaces a sweep holds because of it.
//!
//! ```text
//!   OrderRank::urgency() ──> Urgency { Routine | Critical }     (a cleaning of an order of the health check)
//!   a person's `clean`   ──> Urgency::Routine
//!
//!   Sweep::decide(facts with the Urgency) ──> Ask(Hold(process, HoldScope))
//!        Routine ──> HoldScope::All     every known workspace; a lease or a waiting job refuses the hold
//!        Critical ──> HoldScope::Idle   the workspaces nothing uses; those in use are left out of the hold
//! ```
//!
//! # Invariants
//!
//! - Whether an order is critical is [`OrderRank`](crate::domain::health::OrderRank)'s
//!   to say ([`OrderRank::urgency`](crate::domain::health::OrderRank::urgency)),
//!   and what a critical cleaning changes about a sweep is
//!   [`Sweep::decide`](super::Sweep::decide)'s: this module only names the two
//!   values. A caller passes the [`Urgency`] on and does not compare it.
//! - A cleaning that nobody made urgent is [`Urgency::Routine`], which is the
//!   behaviour a cleaning had before urgency existed.

/// How pressing a cleaning is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Urgency {
    /// An ordinary cleaning: a person's, a schedule's, or the reaction to a
    /// warning.
    #[default]
    Routine,
    /// The reaction to a critical shortage of disk: the space is needed more
    /// than the builds that may be using what a sweep removes.
    Critical,
}

/// Which of the known workspaces a sweep holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoldScope {
    /// Every known workspace, as one hold; the hold is refused when any of
    /// them is in use.
    All,
    /// The known workspaces that nothing uses (no lease, no waiting job, no
    /// other hold), as one hold. The ones in use are not held.
    Idle,
}
