//! Holding a workspace for a cleaning, so that nothing starts in it while its
//! output is removed (rules R-C2 to R-C4, decision DEC-11).
//!
//! A [`Cleaning`] is a fact kept in the [`Queue`], beside the leases: a group of
//! workspaces, the process that holds them, and when the hold began and ends.
//!
//! ```text
//!   hold_for_cleaning(group, name, process, now, until)
//!        any active lease runs a job in the group      ──> InUse(Leased)
//!        any waiting job is for a workspace of the group ──> InUse(Waiting)
//!        another cleaning shares a workspace with it   ──> InUse(AlreadyHeld)
//!        otherwise                                      ──> Held(Cleaning)   (kept in the queue)
//!
//!   place(job)            a job for a workspace of a cleaning's group waits:
//!                         Waiting { ahead: 0, reason: WorkspaceBeingCleaned }
//!
//!   Cleaning::liveness(owner state, now)
//!        holder Gone | Replaced  ──> Expired(Gone | Replaced)
//!        now >= until            ──> Expired(TimeUp)      even while the holder lives
//!        otherwise               ──> Alive
//!   reap ends every cleaning that is not Alive; release_cleaning ends the one
//!   of a target
//! ```
//!
//! # Invariants
//!
//! - A cleaning and a lease never exist for overlapping workspaces at once: a
//!   hold is refused while a lease, a waiting job or another hold touches the
//!   group, and a job for a held workspace is not granted a slot, because
//!   `place` is the one function that grants.
//! - A cleaning is held by a process: it is made from a [`ProcessIdentity`]
//!   and keeps it as the evidence of its owner, so a cleaning that names no
//!   process cannot be made, and whether its holder is alive is asked of the
//!   same [`Owner::assess`] as for a lease.
//! - [`Cleaning::liveness`] is the one place that decides whether a hold is
//!   over. The time limit applies whether the holder is alive, gone or not
//!   known: the holder is often the daemon, which lives for days, and a
//!   removal that failed must not keep jobs waiting. (A lease is not cut at a
//!   fixed time, because a long build is not a dead holder; a hold is, because
//!   a removal that long is.)
//! - The group is fixed when the hold is taken. A workspace that overlaps it
//!   and is first used later is not in it.
//! - A hold covers the workspace keys in its group, compared exactly. A job
//!   for a path inside the held workspace that was never seen as a workspace
//!   before the hold has another key, so it is not made to wait.
//! - A hold is made and ended inside the same transaction as the use case's
//!   other changes to the queue; the queue does not see the clock or the
//!   process table, so the caller gives the time and has reaped first.

use super::Queue;
use crate::domain::cleanup::WorkspaceGroup;
use crate::domain::ids::{OwnerName, WorkspaceKey};
use crate::domain::owner::{Evidence, Owner, OwnerState, ProcessIdentity};
use crate::domain::time::Timestamp;

/// A group of workspaces held for a cleaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleaning {
    group: WorkspaceGroup,
    holder: Owner,
    began_at: Timestamp,
    until: Timestamp,
}

/// Why a hold is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleaningExpiry {
    /// The holder's process is gone.
    Gone,
    /// The holder's process id is held by another process now.
    Replaced,
    /// The time limit of the hold has come.
    TimeUp,
}

/// The verdict on a hold. See [`Cleaning::liveness`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleaningLiveness {
    /// The hold stays.
    Alive,
    /// The hold is over, for this reason.
    Expired(CleaningExpiry),
}

impl Cleaning {
    /// A hold of `group` that `holder` takes at `began_at` and that ends at
    /// `until`. The holder is an owner named `name` whose evidence of being
    /// alive is that one process.
    pub(in crate::domain) fn begin(
        group: WorkspaceGroup,
        name: OwnerName,
        holder: ProcessIdentity,
        began_at: Timestamp,
        until: Timestamp,
    ) -> Self {
        Self {
            group,
            holder: Owner::new(name, Evidence::process(holder)),
            began_at,
            until,
        }
    }

    /// Puts a hold together from its stored parts, for
    /// [`restore`](crate::domain::restore), which has checked them.
    #[cfg(any(feature = "infra", test))]
    pub(in crate::domain) fn from_parts(
        group: WorkspaceGroup,
        holder: Owner,
        began_at: Timestamp,
        until: Timestamp,
    ) -> Self {
        Self {
            group,
            holder,
            began_at,
            until,
        }
    }

    /// The workspaces held.
    pub fn group(&self) -> &WorkspaceGroup {
        &self.group
    }

    /// The workspace that is being cleaned.
    pub fn target(&self) -> &WorkspaceKey {
        self.group.target()
    }

    /// Who holds it, and the process that proves they are alive.
    pub fn holder(&self) -> &Owner {
        &self.holder
    }

    /// When the hold began.
    pub fn began_at(&self) -> Timestamp {
        self.began_at
    }

    /// When the hold ends, whether or not its holder is alive.
    pub fn until(&self) -> Timestamp {
        self.until
    }

    /// Decides whether the hold is over (rule R-C4).
    ///
    /// `owner_state` comes from [`Owner::assess`] on the hold's holder. A
    /// holder that is gone or replaced ends the hold; otherwise it ends when
    /// `now` has reached `until`, whether the holder is alive or not known.
    pub fn liveness(&self, owner_state: OwnerState, now: Timestamp) -> CleaningLiveness {
        match owner_state {
            OwnerState::Gone => CleaningLiveness::Expired(CleaningExpiry::Gone),
            OwnerState::Replaced => CleaningLiveness::Expired(CleaningExpiry::Replaced),
            OwnerState::Alive | OwnerState::Unknown if now >= self.until => {
                CleaningLiveness::Expired(CleaningExpiry::TimeUp)
            }
            OwnerState::Alive | OwnerState::Unknown => CleaningLiveness::Alive,
        }
    }
}

/// What in the queue stops a hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InUse {
    /// An active lease runs a job in a workspace of the group.
    Leased,
    /// A job waits for a workspace of the group.
    Waiting,
    /// Another cleaning holds a workspace of the group.
    AlreadyHeld,
}

/// The answer to a request to hold a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldDecision {
    /// The group is held; the cleaning is in the queue.
    Held(Cleaning),
    /// It is not, because something in the queue uses it.
    InUse(InUse),
}

impl Queue {
    /// This queue with the holds that are in force. The queue is assembled by
    /// [`Queue::new`] without any, so a caller that stores holds gives them
    /// here, in any order.
    #[must_use]
    pub fn with_cleanings(mut self, mut cleanings: Vec<Cleaning>) -> Self {
        cleanings.sort_by(|a, b| a.target().cmp(b.target()));
        self.cleanings = cleanings;
        self
    }

    /// The holds in force, in order of their target.
    pub fn cleanings(&self) -> &[Cleaning] {
        &self.cleanings
    }

    /// Holds `group` for a cleaning if nothing in the queue uses it (rule
    /// R-C2), and keeps the hold in the queue.
    ///
    /// The queue is the one the caller has just reaped, so a lease whose holder
    /// is gone is no longer a reason to refuse. `holder` is the process that
    /// holds the group, named `holder_name`; the hold ends at `until`.
    pub fn hold_for_cleaning(
        &mut self,
        group: WorkspaceGroup,
        holder_name: OwnerName,
        holder: ProcessIdentity,
        now: Timestamp,
        until: Timestamp,
    ) -> HoldDecision {
        if self
            .held
            .iter()
            .any(|held| group.contains(held.job.job().workspace()))
        {
            return HoldDecision::InUse(InUse::Leased);
        }
        if self
            .waiting
            .iter()
            .any(|entry| group.contains(entry.job().workspace()))
        {
            return HoldDecision::InUse(InUse::Waiting);
        }
        if self
            .cleanings
            .iter()
            .any(|cleaning| cleaning.group().shares_a_workspace_with(&group))
        {
            return HoldDecision::InUse(InUse::AlreadyHeld);
        }
        let cleaning = Cleaning::begin(group, holder_name, holder, now, until);
        self.cleanings.push(cleaning.clone());
        self.cleanings.sort_by(|a, b| a.target().cmp(b.target()));
        HoldDecision::Held(cleaning)
    }

    /// Ends the hold whose target is `target`, and returns it; `None` when
    /// there is none.
    pub fn release_cleaning(&mut self, target: &WorkspaceKey) -> Option<Cleaning> {
        let at = self
            .cleanings
            .iter()
            .position(|cleaning| cleaning.target() == target)?;
        Some(self.cleanings.remove(at))
    }

    /// Ends `held` if it is still the hold of its target, and returns it. A
    /// hold that ended at its time limit and was taken again by another process
    /// is not `held` any more and is left alone.
    pub fn release_held(&mut self, held: &Cleaning) -> Option<Cleaning> {
        let at = self
            .cleanings
            .iter()
            .position(|cleaning| cleaning == held)?;
        Some(self.cleanings.remove(at))
    }

    /// Whether a job for `workspace` must wait because a hold in force covers
    /// it. Used by [`Queue::place`], which is where a hold stops a job.
    pub(super) fn is_being_cleaned(&self, workspace: &WorkspaceKey) -> bool {
        self.cleanings
            .iter()
            .any(|cleaning| cleaning.group().contains(workspace))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::domain::job::Priority;
    use crate::domain::owner::OwnerObservation;
    use crate::domain::queue::{GrantDecision, Placement, ReapTiming, WaitReason};
    use crate::domain::testkit::{
        at, class, job_id, lease_id, name, owner_named, pid, queue_of, terms,
    };
    use crate::domain::time::Span;

    fn key(raw: &str) -> WorkspaceKey {
        WorkspaceKey::new(raw).unwrap()
    }

    fn group(target: &str, others: &[&str]) -> WorkspaceGroup {
        WorkspaceGroup::new(key(target), others.iter().map(|other| key(other)))
    }

    fn work_in(queue: &mut Queue, n: u8, workspace: &str) {
        let spec = crate::domain::job::JobSpec::new(
            owner_named("agent"),
            crate::domain::testkit::manual_work(),
            key(workspace),
            class("build"),
            Priority::default(),
        );
        queue.enqueue(spec, job_id(n), at(1));
    }

    fn lease_in(queue: &mut Queue, n: u8, workspace: &str) {
        work_in(queue, n, workspace);
        let crate::domain::queue::WaiterLookup::Queued(waiter) =
            queue.keep_waiting(job_id(n), at(1))
        else {
            panic!("job {n} is not waiting");
        };
        let granted = waiter.try_grant(lease_id(n), at(1), owner_named("agent"), terms(60));
        assert!(matches!(granted, GrantDecision::Granted { .. }));
    }

    fn hold(queue: &mut Queue, group: WorkspaceGroup) -> HoldDecision {
        queue.hold_for_cleaning(group, name("lanectl-daemon"), pid(7, 1), at(10), at(100))
    }

    fn roomy() -> Queue {
        queue_of(&[("local", &[("build", 8)])])
    }

    #[test]
    fn a_free_group_is_held_and_the_hold_is_in_the_queue() {
        let mut queue = roomy();
        let decision = hold(&mut queue, group("/w/a", &["/w/a/b"]));
        let HoldDecision::Held(cleaning) = decision else {
            panic!("not held: {decision:?}");
        };
        assert_eq!(cleaning.target(), &key("/w/a"));
        assert_eq!(cleaning.holder().name().as_str(), "lanectl-daemon");
        assert_eq!(cleaning.holder().evidence(), &Evidence::process(pid(7, 1)));
        assert_eq!((cleaning.began_at(), cleaning.until()), (at(10), at(100)));
        assert_eq!(queue.cleanings(), [cleaning]);
    }

    #[test]
    fn a_lease_in_a_workspace_of_the_group_refuses_the_hold_in_both_directions_of_nesting() {
        // The lease is in the inner workspace and the target is the outer one.
        let mut queue = roomy();
        lease_in(&mut queue, 1, "/w/a/b");
        assert_eq!(
            hold(&mut queue, group("/w/a", &["/w/a/b"])),
            HoldDecision::InUse(InUse::Leased)
        );
        // The lease is in the outer workspace and the target is the inner one.
        let mut queue = roomy();
        lease_in(&mut queue, 1, "/w/a");
        assert_eq!(
            hold(&mut queue, group("/w/a/b", &["/w/a"])),
            HoldDecision::InUse(InUse::Leased)
        );
        // The lease is in the target itself.
        let mut queue = roomy();
        lease_in(&mut queue, 1, "/w/a");
        assert_eq!(
            hold(&mut queue, group("/w/a", &[])),
            HoldDecision::InUse(InUse::Leased)
        );
        assert!(queue.cleanings().is_empty());
    }

    #[test]
    fn a_lease_in_a_workspace_that_does_not_overlap_does_not_refuse_it() {
        let mut queue = roomy();
        lease_in(&mut queue, 1, "/w/other");
        assert!(matches!(
            hold(&mut queue, group("/w/a", &["/w/a/b"])),
            HoldDecision::Held(_)
        ));
    }

    #[test]
    fn a_waiting_job_in_a_workspace_of_the_group_refuses_the_hold_in_both_directions() {
        let mut queue = roomy();
        work_in(&mut queue, 1, "/w/a/b");
        assert_eq!(
            hold(&mut queue, group("/w/a", &["/w/a/b"])),
            HoldDecision::InUse(InUse::Waiting)
        );
        let mut queue = roomy();
        work_in(&mut queue, 1, "/w/a");
        assert_eq!(
            hold(&mut queue, group("/w/a/b", &["/w/a"])),
            HoldDecision::InUse(InUse::Waiting)
        );
    }

    #[test]
    fn another_hold_that_shares_a_workspace_refuses_it_and_one_that_shares_none_does_not() {
        let mut queue = roomy();
        assert!(matches!(
            hold(&mut queue, group("/w/a", &["/w/a/b"])),
            HoldDecision::Held(_)
        ));
        // Nested the other way round: its group holds a workspace of the first.
        assert_eq!(
            hold(&mut queue, group("/w/a/b", &["/w/a"])),
            HoldDecision::InUse(InUse::AlreadyHeld)
        );
        // The same target.
        assert_eq!(
            hold(&mut queue, group("/w/a", &[])),
            HoldDecision::InUse(InUse::AlreadyHeld)
        );
        assert!(matches!(
            hold(&mut queue, group("/w/z", &[])),
            HoldDecision::Held(_)
        ));
        assert_eq!(queue.cleanings().len(), 2);
    }

    #[test]
    fn a_job_for_a_held_workspace_waits_with_the_reason_and_is_not_counted_ahead_of_others() {
        let mut queue = roomy();
        assert!(matches!(
            hold(&mut queue, group("/w/a", &["/w/a/b"])),
            HoldDecision::Held(_)
        ));
        // Job 1 is for a held workspace and is first in line; jobs 2 and 3 are
        // for another workspace of the same class.
        work_in(&mut queue, 1, "/w/a/b");
        work_in(&mut queue, 2, "/w/other");
        work_in(&mut queue, 3, "/w/other");
        let placements: Vec<_> = queue.waiting().into_iter().map(|(_, p)| p).collect();
        assert_eq!(
            placements,
            vec![
                Placement::Waiting {
                    ahead: 0,
                    reason: WaitReason::WorkspaceBeingCleaned
                },
                Placement::Open {
                    lane: crate::domain::testkit::lane_name("local")
                },
                Placement::Open {
                    lane: crate::domain::testkit::lane_name("local")
                },
            ]
        );
    }

    #[test]
    fn a_held_job_does_not_take_the_slot_it_is_waiting_for_when_a_hold_ends_it_gets_one() {
        let mut queue = roomy();
        let held = hold(&mut queue, group("/w/a", &[]));
        let HoldDecision::Held(cleaning) = held else {
            panic!("not held");
        };
        work_in(&mut queue, 1, "/w/a");
        let crate::domain::queue::WaiterLookup::Queued(waiter) =
            queue.keep_waiting(job_id(1), at(2))
        else {
            panic!("not waiting");
        };
        let decision = waiter.try_grant(lease_id(1), at(2), owner_named("agent"), terms(60));
        assert!(
            matches!(
                decision,
                GrantDecision::Waiting {
                    ahead: 0,
                    reason: WaitReason::WorkspaceBeingCleaned,
                    ..
                }
            ),
            "{decision:?}"
        );
        assert_eq!(queue.release_cleaning(cleaning.target()), Some(cleaning));
        let crate::domain::queue::WaiterLookup::Queued(waiter) =
            queue.keep_waiting(job_id(1), at(3))
        else {
            panic!("not waiting");
        };
        let decision = waiter.try_grant(lease_id(1), at(3), owner_named("agent"), terms(60));
        assert!(matches!(decision, GrantDecision::Granted { .. }));
    }

    #[test]
    fn a_hold_whose_holder_is_gone_or_replaced_ends_whatever_the_time() {
        let cleaning = Cleaning::begin(group("/w/a", &[]), name("d"), pid(7, 1), at(10), at(100));
        assert_eq!(
            cleaning.liveness(OwnerState::Gone, at(11)),
            CleaningLiveness::Expired(CleaningExpiry::Gone)
        );
        assert_eq!(
            cleaning.liveness(OwnerState::Replaced, at(11)),
            CleaningLiveness::Expired(CleaningExpiry::Replaced)
        );
    }

    #[test]
    fn a_hold_ends_at_its_time_limit_whether_the_holder_is_alive_or_not_known() {
        let cleaning = Cleaning::begin(group("/w/a", &[]), name("d"), pid(7, 1), at(10), at(100));
        for state in [OwnerState::Alive, OwnerState::Unknown] {
            assert_eq!(
                cleaning.liveness(state, at(99)),
                CleaningLiveness::Alive,
                "{state:?}"
            );
            assert_eq!(
                cleaning.liveness(state, at(100)),
                CleaningLiveness::Expired(CleaningExpiry::TimeUp),
                "{state:?}"
            );
            assert_eq!(
                cleaning.liveness(state, at(5000)),
                CleaningLiveness::Expired(CleaningExpiry::TimeUp),
                "{state:?}"
            );
        }
    }

    #[test]
    fn the_liveness_of_the_holder_is_the_assess_of_the_owner_and_no_rule_of_its_own() {
        let holder = pid(7, 1);
        let cleaning = Cleaning::begin(group("/w/a", &[]), name("d"), holder, at(10), at(100));
        let cases = [
            (
                OwnerObservation::Present {
                    started_at: holder.started_at(),
                },
                CleaningLiveness::Alive,
            ),
            (
                OwnerObservation::Absent,
                CleaningLiveness::Expired(CleaningExpiry::Gone),
            ),
            (
                OwnerObservation::Present {
                    started_at: at(999),
                },
                CleaningLiveness::Expired(CleaningExpiry::Replaced),
            ),
            (OwnerObservation::Unreadable, CleaningLiveness::Alive),
        ];
        for (observation, expected) in cases {
            let seen = HashMap::from([(holder, observation)]);
            let state = cleaning.holder().assess(&seen);
            assert_eq!(
                cleaning.liveness(state, at(11)),
                expected,
                "{observation:?}"
            );
        }
    }

    #[test]
    fn a_reap_ends_the_holds_that_are_over_and_keeps_the_others() {
        let (alive, gone, late) = (pid(1, 1), pid(2, 1), pid(3, 1));
        let make = |target: &str, process, until| {
            Cleaning::begin(group(target, &[]), name("d"), process, at(10), at(until))
        };
        let mut queue = roomy().with_cleanings(vec![
            make("/w/alive", alive, 100),
            make("/w/gone", gone, 100),
            make("/w/late", late, 50),
        ]);
        let present = |process: ProcessIdentity| OwnerObservation::Present {
            started_at: process.started_at(),
        };
        let seen = HashMap::from([
            (alive, present(alive)),
            (gone, OwnerObservation::Absent),
            (late, present(late)),
        ]);
        let reaped = queue.reap(at(60), &seen, ReapTiming::new(Span::from_secs(30)));
        let ended: Vec<_> = reaped
            .cleanings
            .iter()
            .map(|(cleaning, why)| (cleaning.target().as_str().to_owned(), *why))
            .collect();
        assert_eq!(
            ended,
            [
                ("/w/gone".to_owned(), CleaningExpiry::Gone),
                ("/w/late".to_owned(), CleaningExpiry::TimeUp)
            ]
        );
        let kept: Vec<_> = queue
            .cleanings()
            .iter()
            .map(|c| c.target().as_str())
            .collect();
        assert_eq!(kept, ["/w/alive"]);
        let second = queue.reap(at(61), &seen, ReapTiming::new(Span::from_secs(30)));
        assert!(second.cleanings.is_empty());
    }

    #[test]
    fn the_holders_of_the_holds_are_among_the_processes_to_observe() {
        let holder = pid(9, 9);
        let cleaning = Cleaning::begin(group("/w/a", &[]), name("d"), holder, at(10), at(100));
        let queue = roomy().with_cleanings(vec![cleaning]);
        assert_eq!(queue.owners_to_observe(), vec![holder]);
    }

    #[test]
    fn a_hold_is_released_by_its_target_and_a_hold_that_is_not_there_is_none() {
        let mut queue = roomy();
        let HoldDecision::Held(cleaning) = hold(&mut queue, group("/w/a", &["/w/a/b"])) else {
            panic!("not held");
        };
        assert_eq!(queue.release_cleaning(&key("/w/a/b")), None);
        assert_eq!(queue.release_cleaning(&key("/w/a")), Some(cleaning));
        assert!(queue.cleanings().is_empty());
        assert_eq!(queue.release_cleaning(&key("/w/a")), None);
    }

    #[test]
    fn releasing_what_was_held_leaves_a_hold_another_process_took_in_its_place() {
        let mut queue = roomy();
        let HoldDecision::Held(first) = hold(&mut queue, group("/w/a", &[])) else {
            panic!("not held");
        };
        // The first hold ended at its time limit and another process held the
        // workspace after it.
        queue.release_cleaning(&key("/w/a"));
        let HoldDecision::Held(second) = queue.hold_for_cleaning(
            group("/w/a", &[]),
            name("another"),
            pid(8, 1),
            at(200),
            at(300),
        ) else {
            panic!("not held");
        };
        assert_eq!(queue.release_held(&first), None);
        assert_eq!(queue.cleanings(), std::slice::from_ref(&second));
        assert_eq!(queue.release_held(&second), Some(second));
    }

    #[test]
    fn a_queue_made_with_holds_has_them_in_order_of_their_target_and_new_has_none() {
        let make =
            |target: &str| Cleaning::begin(group(target, &[]), name("d"), pid(1, 1), at(1), at(9));
        let queue = roomy().with_cleanings(vec![make("/w/b"), make("/w/a")]);
        let targets: Vec<_> = queue
            .cleanings()
            .iter()
            .map(|c| c.target().as_str())
            .collect();
        assert_eq!(targets, ["/w/a", "/w/b"]);
        assert!(roomy().cleanings().is_empty());
    }
}
