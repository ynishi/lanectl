//! The lengths of time the use cases and the store work to.
//!
//! The defaults are values with a reason, not guesses:
//!
//! ```text
//!   heartbeat interval   10 s     how often a running `run` renews its lease
//!   heartbeat deadline   60 s     6 intervals; decides only when nothing else shows the holder alive
//!   poll interval         2 s     how often a waiting job looks for a free slot
//!   waiting stale after  30 s     15 polls; a wait unseen this long is dropped, alive owner or not
//!   wait timeout       3600 s     how long `run` and `acquire --wait` wait by default
//!   signal grace         10 s     how long a child has after a forwarded signal before it is killed
//!   store busy timeout    5 s     how long the store waits for another process's write
//!   daemon tick          60 s     how often the daemon frees the slots of holders that are gone
//!   guard tick            5 s     how often the daemon reads the process table for builds outside a lease
//!   probe timeout        10 s     how long the health check waits for one read of a resource
//!   wait notice every    60 s     how often a wait that has nothing new to say says it is still waiting
//!   burst settle         60 s     how long after a slot above a capacity the next waits; one daemon tick, so the
//!                                 health check reads memory and swap with the new build running before another
//! ```
//!
//! # Invariants
//!
//! - Every length is greater than zero ([`Settings::layered`](super::Settings::layered)
//!   refuses a zero), so no loop spins on a zero sleep and no deadline is
//!   already past when it is made.
//! - `waiter_stale_after` is longer than `poll_interval`, and
//!   `heartbeat_within` is longer than `heartbeat_interval` (also refused by
//!   `layered` otherwise), so a waiting job is seen, and a running `run`
//!   renews its lease, before its limit runs out.

use crate::domain::queue::ReapTiming;
use crate::domain::time::Span;

/// The lengths of time that govern waiting, renewing, signalling and the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    pub(super) heartbeat_interval: Span,
    pub(super) heartbeat_within: Span,
    pub(super) poll_interval: Span,
    pub(super) waiter_stale_after: Span,
    pub(super) wait_timeout: Span,
    pub(super) signal_grace: Span,
    pub(super) store_busy_timeout: Span,
    pub(super) daemon_tick: Span,
    pub(super) guard_tick: Span,
    pub(super) probe_timeout: Span,
    pub(super) wait_notice_every: Span,
    pub(super) burst_settle: Span,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            heartbeat_interval: Span::from_secs(10),
            heartbeat_within: Span::from_secs(60),
            poll_interval: Span::from_secs(2),
            waiter_stale_after: Span::from_secs(30),
            wait_timeout: Span::from_secs(3600),
            signal_grace: Span::from_secs(10),
            store_busy_timeout: Span::from_secs(5),
            daemon_tick: Span::from_secs(60),
            guard_tick: Span::from_secs(5),
            probe_timeout: Span::from_secs(10),
            wait_notice_every: Span::from_secs(60),
            burst_settle: Span::from_secs(60),
        }
    }
}

impl Timing {
    /// How often a running `run` renews its lease.
    pub const fn heartbeat_interval(&self) -> Span {
        self.heartbeat_interval
    }

    /// How long a lease's heartbeat may stay silent before the lease can
    /// expire, when nothing else shows its holder alive. It is the default of
    /// every lease that no `--ttl` sets.
    pub const fn heartbeat_within(&self) -> Span {
        self.heartbeat_within
    }

    /// How often a waiting job looks for a free slot.
    pub const fn poll_interval(&self) -> Span {
        self.poll_interval
    }

    /// How long a wait may go unseen before it is dropped.
    pub const fn waiter_stale_after(&self) -> Span {
        self.waiter_stale_after
    }

    /// How long `run` and `acquire --wait` wait for a slot by default.
    pub const fn wait_timeout(&self) -> Span {
        self.wait_timeout
    }

    /// How long a child has after a forwarded signal before it is killed.
    pub const fn signal_grace(&self) -> Span {
        self.signal_grace
    }

    /// How long the store waits for another process's write before it reports
    /// that it is busy. The store adapter applies it when it opens.
    pub const fn store_busy_timeout(&self) -> Span {
        self.store_busy_timeout
    }

    /// How often the daemon runs its long round, which frees the slots of
    /// holders that are gone.
    pub const fn daemon_tick(&self) -> Span {
        self.daemon_tick
    }

    /// How often the daemon's guard loop reads the process table and follows
    /// the builds that no lease covers. A build is flagged only after
    /// `guard.confirm_after`, which is at least two of these.
    pub const fn guard_tick(&self) -> Span {
        self.guard_tick
    }

    /// How long the health check waits for one read of one resource. A read
    /// that takes longer is given up as a failed read, so a mount that does
    /// not answer cannot hold the daemon's rounds.
    pub const fn probe_timeout(&self) -> Span {
        self.probe_timeout
    }

    /// How long a wait that has nothing new to say stays silent before it says
    /// that it is still waiting.
    pub const fn wait_notice_every(&self) -> Span {
        self.wait_notice_every
    }

    /// How long after a slot above a lane's capacity (its burst) is granted
    /// the next such slot waits, so the health check can see what the last one
    /// uses before another is given. Slots within the capacity never wait for
    /// it.
    pub const fn burst_settle(&self) -> Span {
        self.burst_settle
    }

    /// The limits [`Queue::reap`](crate::domain::queue::Queue::reap) applies.
    pub const fn reap_timing(&self) -> ReapTiming {
        ReapTiming::new(self.waiter_stale_after)
    }
}

/// The lengths of time one layer writes down; the ones it leaves out are `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PartialTiming {
    /// See [`Timing::heartbeat_interval`].
    pub heartbeat_interval: Option<Span>,
    /// See [`Timing::heartbeat_within`].
    pub heartbeat_within: Option<Span>,
    /// See [`Timing::poll_interval`].
    pub poll_interval: Option<Span>,
    /// See [`Timing::waiter_stale_after`].
    pub waiter_stale_after: Option<Span>,
    /// See [`Timing::wait_timeout`].
    pub wait_timeout: Option<Span>,
    /// See [`Timing::signal_grace`].
    pub signal_grace: Option<Span>,
    /// See [`Timing::store_busy_timeout`].
    pub store_busy_timeout: Option<Span>,
    /// See [`Timing::daemon_tick`].
    pub daemon_tick: Option<Span>,
    /// See [`Timing::guard_tick`].
    pub guard_tick: Option<Span>,
    /// See [`Timing::probe_timeout`].
    pub probe_timeout: Option<Span>,
    /// See [`Timing::wait_notice_every`].
    pub wait_notice_every: Option<Span>,
    /// See [`Timing::burst_settle`].
    pub burst_settle: Option<Span>,
}
