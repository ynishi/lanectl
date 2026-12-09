//! The fact that a job holds a slot, and whether it still deserves to.
//!
//! A [`Lease`] is [`Active`](Lease::Active) while its job holds the slot and
//! [`Ended`](Lease::Ended) afterwards, and the two are different types: only an
//! [`ActiveLease`] can be renewed or ended, so an ended lease cannot be renewed
//! by mistake.
//!
//! ```text
//!   ActiveLease ──finish────> EndedLease { Finished }          a command ran
//!        │      ──release───> EndedLease { Released }          a manual lease given back
//!        └──────expire─────> EndedLease { Expired(reason) }    the holder was lost
//!
//!   liveness(now, OwnerState)
//!     Alive   ──────────────> Alive
//!     Gone / Replaced ──────> Expired(OwnerGone / OwnerReplaced)
//!     Unknown ── before the heartbeat deadline ──> Alive
//!             ── after it ────────────────────> Expired(HeartbeatOverdue)
//! ```
//!
//! # Invariants
//!
//! - [`ActiveLease::liveness`] is the one place that decides whether a lease is
//!   still alive. A holder that is known to be alive keeps the lease however
//!   long ago it called in: a live build must not lose its slot to a late
//!   heartbeat, or two builds would hold one slot. Only when nothing is known
//!   about the holder does the heartbeat deadline decide.
//! - The deadline is `heartbeat_at + heartbeat_within`. A heartbeat moves
//!   `heartbeat_at` to the time it arrives, so the deadline moves the same
//!   length from there.
//! - How a lease ended is recorded on the lease ([`LeaseEnd`]); the job's
//!   state is changed by the same transition from the same values.

use super::ids::{JobId, LaneName, LeaseId, ResourceClass};
use super::job::{Job, WorkKind};
use super::owner::{Owner, OwnerState, ProcessIdentity};
use super::time::{Span, Timestamp};

/// The conditions a lease is held under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct LeaseTerms {
    heartbeat_within: Span,
}

impl LeaseTerms {
    /// Terms under which the holder must call in at least every
    /// `heartbeat_within`, when nothing else shows it alive.
    pub const fn new(heartbeat_within: Span) -> Self {
        Self { heartbeat_within }
    }

    /// How long the heartbeat may stay silent before the lease can expire.
    pub const fn heartbeat_within(&self) -> Span {
        self.heartbeat_within
    }
}

/// Why a lease was taken away from its holder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum LeaseExpiry {
    /// Its holder is gone.
    OwnerGone,
    /// Its holder's process id is held by another process.
    OwnerReplaced,
    /// Nothing is known about its holder, and the heartbeat went silent past
    /// the deadline.
    HeartbeatOverdue,
}

/// How a lease ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum LeaseEnd {
    /// A command lanectl ran ended.
    Finished,
    /// A manual lease was given back.
    Released,
    /// The lease was taken away.
    Expired(LeaseExpiry),
}

/// The verdict on an active lease. See [`ActiveLease::liveness`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    /// The lease stays.
    Alive,
    /// The lease is taken away, for this reason.
    Expired(LeaseExpiry),
}

/// What every lease records, active or ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub(in crate::domain) struct LeaseCore {
    id: LeaseId,
    job: JobId,
    lane: LaneName,
    class: ResourceClass,
    holder: Owner,
    kind: WorkKind,
    granted_at: Timestamp,
}

impl LeaseCore {
    pub(in crate::domain) fn new(
        id: LeaseId,
        job: JobId,
        lane: LaneName,
        class: ResourceClass,
        holder: Owner,
        kind: WorkKind,
        granted_at: Timestamp,
    ) -> Self {
        Self {
            id,
            job,
            lane,
            class,
            holder,
            kind,
            granted_at,
        }
    }
}

/// A lease whose job holds its slot now.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ActiveLease {
    core: LeaseCore,
    heartbeat_at: Timestamp,
    terms: LeaseTerms,
}

/// A lease that is over.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct EndedLease {
    core: LeaseCore,
    ended_at: Timestamp,
    end: LeaseEnd,
}

/// A lease, active or ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(
        into = "super::restore::StoredLease",
        try_from = "super::restore::StoredLease"
    )
)]
pub enum Lease {
    /// Its job holds the slot.
    Active(ActiveLease),
    /// It is over.
    Ended(EndedLease),
}

macro_rules! core_accessors {
    ($ty:ty) => {
        impl $ty {
            /// The lease's id.
            pub fn id(&self) -> LeaseId {
                self.core.id
            }

            /// The job this lease was granted to.
            pub fn job(&self) -> JobId {
                self.core.job
            }

            /// The lane holding the slot.
            pub fn lane(&self) -> &LaneName {
                &self.core.lane
            }

            /// The kind of slot held.
            pub fn class(&self) -> &ResourceClass {
                &self.core.class
            }

            /// Who holds the slot, with the evidence of its being alive.
            pub fn holder(&self) -> &Owner {
                &self.core.holder
            }

            /// Whether the work is a command lanectl runs or a manual hold.
            pub fn kind(&self) -> WorkKind {
                self.core.kind
            }

            /// When the slot was granted.
            pub fn granted_at(&self) -> Timestamp {
                self.core.granted_at
            }
        }
    };
}

core_accessors!(ActiveLease);
core_accessors!(EndedLease);

impl ActiveLease {
    /// The last time the holder called in; the grant time before any call.
    pub fn heartbeat_at(&self) -> Timestamp {
        self.heartbeat_at
    }

    /// The conditions the lease is held under.
    pub fn terms(&self) -> LeaseTerms {
        self.terms
    }

    /// When the heartbeat deadline falls: `heartbeat_at + heartbeat_within`.
    /// It matters only while nothing else shows the holder alive.
    pub fn heartbeat_deadline(&self) -> Timestamp {
        self.heartbeat_at
            .saturating_add(self.terms.heartbeat_within)
    }

    /// Decides whether this lease is still alive.
    ///
    /// `owner_state` comes from [`Owner::assess`] on this lease's holder.
    ///
    /// - `Alive` keeps the lease, however late the heartbeat is.
    /// - `Gone` and `Replaced` end it at once.
    /// - `Unknown` falls back to the deadline: the lease expires when `now` is
    ///   past [`heartbeat_deadline`](Self::heartbeat_deadline).
    pub fn liveness(&self, now: Timestamp, owner_state: OwnerState) -> Liveness {
        match owner_state {
            OwnerState::Alive => Liveness::Alive,
            OwnerState::Gone => Liveness::Expired(LeaseExpiry::OwnerGone),
            OwnerState::Replaced => Liveness::Expired(LeaseExpiry::OwnerReplaced),
            OwnerState::Unknown => {
                if now > self.heartbeat_deadline() {
                    Liveness::Expired(LeaseExpiry::HeartbeatOverdue)
                } else {
                    Liveness::Alive
                }
            }
        }
    }

    /// Grants `job` a slot on `lane` to `holder`.
    pub(in crate::domain) fn grant(
        id: LeaseId,
        job: &Job,
        lane: LaneName,
        holder: Owner,
        now: Timestamp,
        terms: LeaseTerms,
    ) -> Self {
        let core = LeaseCore::new(
            id,
            job.id(),
            lane,
            job.class().clone(),
            holder,
            job.work().kind(),
            now,
        );
        Self::from_parts(core, now, terms)
    }

    /// Puts an active lease together from its parts, for
    /// [`restore`](super::restore), which has checked them.
    pub(in crate::domain) fn from_parts(
        core: LeaseCore,
        heartbeat_at: Timestamp,
        terms: LeaseTerms,
    ) -> Self {
        Self {
            core,
            heartbeat_at,
            terms,
        }
    }

    /// The holder called in. The time never moves backwards.
    pub(in crate::domain) fn heartbeat(&mut self, now: Timestamp) {
        self.heartbeat_at = self.heartbeat_at.max(now);
    }

    /// Adds a process to the holder's evidence.
    pub(in crate::domain) fn add_process(&mut self, child: ProcessIdentity) {
        self.core.holder.add_process(child);
    }

    /// A command's run ended.
    pub(in crate::domain) fn finish(self, now: Timestamp) -> EndedLease {
        self.end(now, LeaseEnd::Finished)
    }

    /// A manual lease was given back.
    pub(in crate::domain) fn release(self, now: Timestamp) -> EndedLease {
        self.end(now, LeaseEnd::Released)
    }

    /// The lease is taken away.
    pub(in crate::domain) fn expire(self, now: Timestamp, reason: LeaseExpiry) -> EndedLease {
        self.end(now, LeaseEnd::Expired(reason))
    }

    fn end(self, now: Timestamp, end: LeaseEnd) -> EndedLease {
        EndedLease::from_parts(self.core, now, end)
    }
}

impl EndedLease {
    /// When the lease ended.
    pub fn ended_at(&self) -> Timestamp {
        self.ended_at
    }

    /// How the lease ended.
    pub fn end(&self) -> LeaseEnd {
        self.end
    }

    /// Puts an ended lease together from its parts, for
    /// [`restore`](super::restore), which has checked them.
    pub(in crate::domain) fn from_parts(
        core: LeaseCore,
        ended_at: Timestamp,
        end: LeaseEnd,
    ) -> Self {
        Self {
            core,
            ended_at,
            end,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::owner::Evidence;
    use crate::domain::testkit::{at, heartbeat_lease, lease_id, name, pid};

    const WITHIN: Span = Span::from_secs(60);

    #[test]
    fn a_holder_known_to_be_alive_keeps_the_lease_past_the_heartbeat_deadline() {
        let lease = heartbeat_lease(1, at(0), WITHIN);
        let long_after = at(10_000);
        assert!(long_after > lease.heartbeat_deadline());
        assert_eq!(
            lease.liveness(long_after, OwnerState::Alive),
            Liveness::Alive
        );
    }

    #[test]
    fn a_replaced_holder_expires_the_lease_even_with_a_fresh_heartbeat() {
        let lease = heartbeat_lease(1, at(0), WITHIN);
        assert_eq!(
            lease.liveness(at(1), OwnerState::Replaced),
            Liveness::Expired(LeaseExpiry::OwnerReplaced)
        );
    }

    #[test]
    fn a_gone_holder_expires_the_lease_even_with_a_fresh_heartbeat() {
        let lease = heartbeat_lease(1, at(0), WITHIN);
        assert_eq!(
            lease.liveness(at(1), OwnerState::Gone),
            Liveness::Expired(LeaseExpiry::OwnerGone)
        );
    }

    #[test]
    fn an_unknown_holder_expires_only_after_the_deadline() {
        let lease = heartbeat_lease(1, at(0), WITHIN);
        assert_eq!(lease.liveness(at(60), OwnerState::Unknown), Liveness::Alive);
        assert_eq!(
            lease.liveness(at(61), OwnerState::Unknown),
            Liveness::Expired(LeaseExpiry::HeartbeatOverdue)
        );
    }

    #[test]
    fn a_heartbeat_only_lease_expires_after_the_window_and_a_heartbeat_extends_it_by_the_same_length()
     {
        let mut lease = heartbeat_lease(1, at(100), WITHIN);
        assert_eq!(lease.heartbeat_deadline(), at(160));
        assert_eq!(
            lease.liveness(at(160), OwnerState::Unknown),
            Liveness::Alive
        );
        assert_eq!(
            lease.liveness(at(161), OwnerState::Unknown),
            Liveness::Expired(LeaseExpiry::HeartbeatOverdue)
        );

        lease.heartbeat(at(150));
        assert_eq!(lease.heartbeat_deadline(), at(210));
        assert_eq!(
            lease.liveness(at(210), OwnerState::Unknown),
            Liveness::Alive
        );
        assert_eq!(
            lease.liveness(at(211), OwnerState::Unknown),
            Liveness::Expired(LeaseExpiry::HeartbeatOverdue)
        );
    }

    #[test]
    fn a_late_heartbeat_does_not_pull_the_deadline_back() {
        let mut lease = heartbeat_lease(1, at(100), WITHIN);
        lease.heartbeat(at(150));
        lease.heartbeat(at(120));
        assert_eq!(lease.heartbeat_at(), at(150));
    }

    #[test]
    fn the_terms_decide_the_window() {
        let short = heartbeat_lease(1, at(0), Span::from_secs(5));
        assert_eq!(short.terms().heartbeat_within(), Span::from_secs(5));
        assert_eq!(
            short.liveness(at(6), OwnerState::Unknown),
            Liveness::Expired(LeaseExpiry::HeartbeatOverdue)
        );
    }

    #[test]
    fn ending_a_lease_keeps_what_it_recorded_and_says_how_it_ended() {
        let lease = heartbeat_lease(3, at(10), WITHIN);
        let ended = lease.clone().expire(at(99), LeaseExpiry::OwnerGone);
        assert_eq!(ended.id(), lease.id());
        assert_eq!(ended.job(), lease.job());
        assert_eq!(ended.lane(), lease.lane());
        assert_eq!(ended.granted_at(), at(10));
        assert_eq!(ended.ended_at(), at(99));
        assert_eq!(ended.end(), LeaseEnd::Expired(LeaseExpiry::OwnerGone));
        assert_eq!(lease.clone().finish(at(20)).end(), LeaseEnd::Finished);
        assert_eq!(lease.release(at(20)).end(), LeaseEnd::Released);
    }

    #[test]
    fn adding_a_process_changes_what_the_holder_is_judged_by() {
        let mut lease = heartbeat_lease(1, at(0), WITHIN);
        assert_eq!(lease.holder().evidence(), &Evidence::HeartbeatOnly);
        lease.add_process(pid(5, 50));
        assert_eq!(lease.holder().evidence(), &Evidence::process(pid(5, 50)));
        assert_eq!(lease.holder().name(), &name("agent"));
        assert_eq!(lease.id(), lease_id(1));
    }
}
