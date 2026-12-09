//! The line of waiting jobs, the leases that hold slots, and the rules that
//! connect them.
//!
//! A [`Queue`] is a snapshot read inside one transaction: the lanes from the
//! settings, the waiting jobs, the active leases with their running jobs, and
//! any ended lease or dropped job the caller asked about by id. Every change is
//! a method of the queue that changes it in place and returns the new
//! [`Job`] and [`Lease`] values with
//! their [`Event`](super::event::Event)s, so the caller stores what it is given
//! and builds no state of its own.
//!
//! ```text
//!   enqueue ──> Waiter ──try_grant──> Granted { job, lease, event }
//!                 │  ▲                    │
//!                 │  └── Waiting ◄── place(): Open | Burst | NoFreeSlot | BehindOthers |
//!                 │                                NoCapableLane | LaneOff | ResourcesShort |
//!                 │                                ResourcesUnknown | BurstSettling
//!                 └──cancel──> Cancelled
//!
//!   with_burst(BurstGate)  what the machine has room for, read in the same transaction
//!   reap(observations) ──> expires leases, drops waiters, ends holds ──> Reaped
//!   heartbeat / attach_child / finish_run / release / lose_run  (by lease id)
//!   keep_waiting(job id) ──> Waiter | Dropped | NotFound
//!   hold_for_cleaning / release_cleaning  (a workspace held for a cleaning)
//!   hold_all  (every known workspace held at once, for a sweep)
//!   hold_idle (only the workspaces nothing uses held at once, for a sweep of a critical shortage of disk)
//! ```
//!
//! Submodules, one per decision:
//!
//! - `place`: whether a waiting job gets a slot now ([`Placement`]).
//! - `burst`: what the queue is told of the machine before it gives a slot
//!   above a lane's capacity ([`Headroom`], [`BurstGate`]).
//! - `outlook`: where a waiting job stands ([`LinePosition`]) and whether
//!   waiting can change it ([`WaitOutlook`]).
//! - `limit`: how long a wait may last and when it is over by time
//!   ([`WaitLimit`], [`Deadline`]).
//! - `narration`: whether a wait speaks at a poll, and what it calls what it
//!   says ([`Narration`], [`Voice`]).
//! - `reminder`: when a wait that has nothing new to say says that it goes on
//!   ([`Reminder`]).
//! - `waiter`: the handle to one waiting job and the changes made through it.
//! - `reap`: removing leases and waiters whose owner is lost, and the holds
//!   that are over.
//! - `lease_ops`: finding a lease by its id, and the changes that keep it alive.
//! - `ending`: ending a lease and its job together.
//! - `cleaning`: holding workspaces for a cleaning ([`Cleaning`]).
//!
//! # Invariants
//!
//! - Slots are granted by priority (higher first), then by arrival. Order is
//!   compared only among jobs of one class that can share a lane; a job that
//!   cannot be placed anywhere does not hold up the others.
//! - A slot is granted only through [`Waiter::try_grant`], which asks
//!   `place` first, and `place` asks [`Lane::rooms`](super::lane::Lane::rooms),
//!   so no lane ever holds more leases of a class than its capacity, or its
//!   burst ceiling when it has one. No other path creates an active lease.
//! - A queue that was given no [`BurstGate`] has [`BurstGate::closed`], so it
//!   never gives a slot above a capacity.
//! - A job and its lease change together: granting, finishing, releasing and
//!   expiring each return both new values from one call.
//! - A [`Waiter`] borrows the queue exclusively, so a "this job is in the line"
//!   fact cannot be kept past the next change to the line.
//! - A workspace held for a cleaning has no lease and no waiting job, and a job
//!   for it is not given a slot while the hold lasts; the hold ends when its
//!   holder is gone or at its time limit, whichever is first (see `cleaning`).
//!
//! # Errors
//!
//! Transitions return a decision enum and never an error. Only
//! [`Queue::new`] can fail, with a [`RestoreError`], when the stored jobs and
//! leases it is given contradict each other.

mod burst;
mod cleaning;
mod ending;
mod lease_ops;
mod limit;
mod narration;
mod outlook;
mod place;
mod reap;
mod reminder;
mod waiter;

use std::collections::BTreeSet;

pub use burst::{BurstGate, Headroom};
pub use cleaning::{
    AllHold, AllHoldReceipt, Cleaning, CleaningExpiry, CleaningLiveness, HoldDecision, HoldReceipt,
    InUse,
};
pub use ending::{FinishDecision, LoseDecision, ReleaseDecision};
pub use lease_ops::{AttachDecision, HeartbeatDecision, LeaseLookup};
pub use limit::{Deadline, HoldLimit, Overrun, WaitLimit};
pub use narration::{Narration, Voice};
pub use outlook::{LinePosition, WaitKind, WaitOutlook};
pub use place::{Placement, WaitReason};
pub use reap::{ReapTiming, Reaped};
pub use reminder::Reminder;
pub use waiter::{Cancelled, Enqueued, GrantDecision, Waiter, WaiterLookup};

use super::ids::{JobId, LeaseId, WorkspaceKey};
use super::job::{Job, JobStage, QueuedJob, RunningJob, WaiterExpiry};
use super::lane::Lane;
use super::lease::{ActiveLease, EndedLease, Lease};
use super::owner::ProcessIdentity;
use super::restore::RestoreError;

/// An active lease with the running job it holds a slot for.
#[derive(Debug, Clone)]
struct Held {
    lease: ActiveLease,
    job: RunningJob,
}

/// The lanes, the line of waiting jobs and the leases, as of one moment.
#[derive(Debug, Clone)]
pub struct Queue {
    /// In name order, so the choice of lane is the same every time.
    lanes: Vec<Lane>,
    /// In line order: priority first, then arrival.
    waiting: Vec<QueuedJob>,
    held: Vec<Held>,
    ended: Vec<EndedLease>,
    dropped: Vec<(JobId, WaiterExpiry)>,
    /// The workspaces held for a cleaning, in order of their target.
    cleanings: Vec<Cleaning>,
    /// What the machine has room for above the lanes' capacities.
    burst: BurstGate,
}

impl Queue {
    /// Assembles a queue from stored values, with no workspace held; the holds
    /// in force are given by [`Queue::with_cleanings`].
    ///
    /// `jobs` may hold jobs in any state: waiting and running ones are kept,
    /// dropped ones are remembered so [`Queue::keep_waiting`] can say so, and
    /// jobs in any other end state are ignored. `leases` may hold active and
    /// ended leases.
    ///
    /// # Errors
    ///
    /// [`RestoreError`] when two lanes, jobs or leases share a name or id,
    /// when an active lease has no running job, or when a running job has no
    /// active lease: such a snapshot cannot have come from this queue's own
    /// transitions.
    pub fn new(lanes: Vec<Lane>, jobs: Vec<Job>, leases: Vec<Lease>) -> Result<Self, RestoreError> {
        let lanes = sorted_lanes(lanes)?;
        let (mut waiting, mut running, dropped) = split_jobs(jobs)?;
        let (held, ended) = pair_leases(leases, &mut running)?;
        if let Some(orphan) = running.first() {
            return Err(RestoreError::RunningJobWithoutLease { job: orphan.id() });
        }
        waiting.sort_by_key(QueuedJob::order_key);
        Ok(Self {
            lanes,
            waiting,
            held,
            ended,
            dropped,
            cleanings: Vec::new(),
            burst: BurstGate::closed(),
        })
    }

    /// The queue told what the machine has room for above the lanes'
    /// capacities. Without it the gate is [`BurstGate::closed`], and no slot
    /// above a capacity is given.
    #[must_use]
    pub fn with_burst(self, burst: BurstGate) -> Self {
        Self { burst, ..self }
    }

    /// The lanes, in name order.
    pub fn lanes(&self) -> &[Lane] {
        &self.lanes
    }

    /// The active leases, for showing who holds what.
    pub fn active_leases(&self) -> impl Iterator<Item = &ActiveLease> {
        self.held.iter().map(|held| &held.lease)
    }

    /// Each active lease with the workspace its job runs in, which is the
    /// pairing the guard judges a lease that names no process by.
    pub fn workspaces_in_use(&self) -> impl Iterator<Item = (&ActiveLease, &WorkspaceKey)> {
        self.held
            .iter()
            .map(|held| (&held.lease, held.job.job().workspace()))
    }

    /// The processes that hold the holds in force: the evidence of the holder
    /// of each [`Cleaning`], which is the pairing the guard covers a process
    /// below a cleaning by (rule R-U13). It is the one place the queue says
    /// who holds a hold for the guard.
    ///
    /// A hold whose holder is gone or whose time is over is not in the queue
    /// once [`Queue::reap`] has run (see [`Cleaning::liveness`]), so the queue
    /// the guard asks is the reaped one, and nothing is checked again here.
    pub fn cleaning_holders(&self) -> impl Iterator<Item = ProcessIdentity> + '_ {
        self.cleanings
            .iter()
            .flat_map(|cleaning| cleaning.holder().evidence().identities().copied())
    }

    /// Every process the queue knows as someone's: the holder of each active
    /// lease and the owner of the job it runs, the owner of each waiting job
    /// and the holder of each hold for a cleaning. This is the guard's own
    /// question, which [`owners_to_observe`](Self::owners_to_observe) (what the
    /// reap needs looked up, which leaves out the owner of a running job) is not
    /// reused for: a process below a stray that is one of these is never
    /// followed as a stray.
    pub fn known_owners(&self) -> BTreeSet<ProcessIdentity> {
        let held = self.held.iter().flat_map(|held| {
            held.lease
                .holder()
                .evidence()
                .identities()
                .chain(held.job.job().owner().evidence().identities())
        });
        let waiting = self
            .waiting
            .iter()
            .flat_map(|entry| entry.job().owner().evidence().identities());
        let cleaners = self
            .cleanings
            .iter()
            .flat_map(|cleaning| cleaning.holder().evidence().identities());
        held.chain(waiting).chain(cleaners).copied().collect()
    }

    /// The processes whose state [`Queue::reap`] needs observed: those that
    /// tell whether a lease holder, a waiting job's owner or the holder of a
    /// cleaning is alive, each once. The caller looks them up outside any
    /// transaction and passes the result to `reap`.
    pub fn owners_to_observe(&self) -> Vec<ProcessIdentity> {
        let holders = self
            .held
            .iter()
            .flat_map(|held| held.lease.holder().evidence().identities());
        let waiters = self
            .waiting
            .iter()
            .flat_map(|entry| entry.job().owner().evidence().identities());
        let cleaners = self
            .cleanings
            .iter()
            .flat_map(|cleaning| cleaning.holder().evidence().identities());
        let unique: BTreeSet<ProcessIdentity> =
            holders.chain(waiters).chain(cleaners).copied().collect();
        unique.into_iter().collect()
    }
}

fn sorted_lanes(mut lanes: Vec<Lane>) -> Result<Vec<Lane>, RestoreError> {
    lanes.sort_by(|a, b| a.name().cmp(b.name()));
    let mut names = BTreeSet::new();
    for lane in &lanes {
        if !names.insert(lane.name()) {
            return Err(RestoreError::Duplicate {
                record: "lane",
                id: lane.name().to_string(),
            });
        }
    }
    Ok(lanes)
}

type Dropped = Vec<(JobId, WaiterExpiry)>;

fn split_jobs(jobs: Vec<Job>) -> Result<(Vec<QueuedJob>, Vec<RunningJob>, Dropped), RestoreError> {
    let mut ids = BTreeSet::new();
    let (mut waiting, mut running, mut dropped) = (Vec::new(), Vec::new(), Vec::new());
    for job in jobs {
        if !ids.insert(job.id()) {
            return Err(RestoreError::Duplicate {
                record: "job",
                id: job.id().to_string(),
            });
        }
        match job.into_stage() {
            JobStage::Queued(entry) => waiting.push(entry),
            JobStage::Running(entry) => running.push(entry),
            JobStage::Dropped { id, reason } => dropped.push((id, reason)),
            JobStage::Settled => {}
        }
    }
    Ok((waiting, running, dropped))
}

fn pair_leases(
    leases: Vec<Lease>,
    running: &mut Vec<RunningJob>,
) -> Result<(Vec<Held>, Vec<EndedLease>), RestoreError> {
    let mut ids: BTreeSet<LeaseId> = BTreeSet::new();
    let (mut held, mut ended) = (Vec::new(), Vec::new());
    for lease in leases {
        let (id, active) = match lease {
            Lease::Active(active) => (active.id(), Some(active)),
            Lease::Ended(over) => {
                let id = over.id();
                ended.push(over);
                (id, None)
            }
        };
        if !ids.insert(id) {
            return Err(RestoreError::Duplicate {
                record: "lease",
                id: id.to_string(),
            });
        }
        if let Some(lease) = active {
            let position = running
                .iter()
                .position(|job| job.lease() == lease.id() && job.id() == lease.job())
                .ok_or(RestoreError::LeaseWithoutRunningJob { lease: lease.id() })?;
            held.push(Held {
                lease,
                job: running.swap_remove(position),
            });
        }
    }
    Ok((held, ended))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::job::Priority;
    use crate::domain::owner::Evidence;
    use crate::domain::testkit::{
        active_lease_with_job, at, enqueue_job_as, finished_pair, grant_as, job_id, lane, lease_id,
        manual_work, owner_with, pid, queue_of, spec_for, terms, waiting_job,
    };

    #[test]
    fn lanes_are_kept_in_name_order_whatever_the_order_given() {
        let lanes = vec![
            lane("zeta", &[("build", 1)], true),
            lane("alpha", &[("build", 1)], true),
        ];
        let queue = Queue::new(lanes, Vec::new(), Vec::new()).unwrap();
        let names: Vec<_> = queue.lanes().iter().map(|l| l.name().to_string()).collect();
        assert_eq!(names, ["alpha", "zeta"]);
    }

    #[test]
    fn two_lanes_of_one_name_are_refused() {
        let lanes = vec![
            lane("a", &[("build", 1)], true),
            lane("a", &[("build", 2)], true),
        ];
        let err = Queue::new(lanes, Vec::new(), Vec::new()).unwrap_err();
        assert_eq!(
            err,
            RestoreError::Duplicate {
                record: "lane",
                id: "a".into()
            }
        );
    }

    #[test]
    fn two_jobs_of_one_id_are_refused() {
        let job = waiting_job(1, at(0));
        let err = Queue::new(Vec::new(), vec![job.clone(), job], Vec::new()).unwrap_err();
        assert!(matches!(err, RestoreError::Duplicate { record: "job", .. }));
    }

    #[test]
    fn an_active_lease_must_come_with_its_running_job() {
        let (lease, _job) = active_lease_with_job(1, at(0));
        let err =
            Queue::new(Vec::new(), Vec::new(), vec![Lease::Active(lease.clone())]).unwrap_err();
        assert_eq!(
            err,
            RestoreError::LeaseWithoutRunningJob { lease: lease.id() }
        );
    }

    #[test]
    fn a_running_job_must_come_with_its_active_lease() {
        let (_lease, job) = active_lease_with_job(1, at(0));
        let err = Queue::new(Vec::new(), vec![job.clone()], Vec::new()).unwrap_err();
        assert_eq!(err, RestoreError::RunningJobWithoutLease { job: job.id() });
    }

    #[test]
    fn a_lease_with_its_job_is_accepted_and_shows_among_the_active_leases() {
        let (lease, job) = active_lease_with_job(1, at(0));
        let queue = Queue::new(
            vec![lane("local", &[("build", 1)], true)],
            vec![job],
            vec![Lease::Active(lease.clone())],
        )
        .unwrap();
        assert_eq!(queue.active_leases().collect::<Vec<_>>(), vec![&lease]);
    }

    #[test]
    fn ended_leases_and_settled_jobs_are_accepted_and_hold_nothing() {
        let (ended, finished) = finished_pair(1);
        let queue = Queue::new(
            vec![lane("local", &[("build", 1)], true)],
            vec![finished],
            vec![Lease::Ended(ended)],
        )
        .unwrap();
        assert_eq!(queue.active_leases().count(), 0);
        assert!(queue.owners_to_observe().is_empty());
    }

    #[test]
    fn owners_to_observe_lists_each_holder_and_waiter_process_once() {
        let shared = pid(1, 10);
        let (holder_only, waiter_only) = (pid(2, 20), pid(3, 30));
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        let holder = owner_with(
            "holder",
            Evidence::processes(vec![shared, holder_only]).unwrap(),
        );
        grant_as(&mut queue, 1, holder, at(0));
        let waiter = owner_with(
            "waiter",
            Evidence::processes(vec![shared, waiter_only]).unwrap(),
        );
        enqueue_job_as(&mut queue, 2, waiter, Priority::default(), at(1));
        let heartbeat_only = owner_with("hb", Evidence::HeartbeatOnly);
        enqueue_job_as(&mut queue, 3, heartbeat_only, Priority::default(), at(2));

        assert_eq!(
            queue.owners_to_observe(),
            vec![shared, holder_only, waiter_only]
        );
    }

    #[test]
    fn each_active_lease_is_paired_with_the_workspace_its_job_runs_in() {
        let mut queue = queue_of(&[("local", &[("build", 2)])]);
        assert_eq!(queue.workspaces_in_use().count(), 0);
        grant_as(&mut queue, 1, owner_named_agent("a"), at(0));
        grant_as(&mut queue, 2, owner_named_agent("b"), at(1));
        let pairs: Vec<_> = queue
            .workspaces_in_use()
            .map(|(lease, workspace)| (lease.id(), workspace.as_str().to_owned()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                (lease_id(1), "/work/ws".to_owned()),
                (lease_id(2), "/work/ws".to_owned())
            ]
        );
    }

    #[test]
    fn the_holders_of_the_holds_in_force_are_given_to_the_guard_and_a_reaped_hold_is_not() {
        use crate::domain::cleanup::WorkspaceGroup;
        use crate::domain::owner::OwnerObservation;
        use crate::domain::testkit::name;
        use crate::domain::time::Span;
        use std::collections::HashMap;

        let (kept, gone) = (pid(7, 70), pid(8, 80));
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        assert_eq!(queue.cleaning_holders().count(), 0);
        for (target, holder) in [("/w/kept", kept), ("/w/gone", gone)] {
            let group = WorkspaceGroup::new(WorkspaceKey::new(target).unwrap(), []);
            let held = queue.hold_for_cleaning(group, name("d"), holder, at(0), at(1000));
            assert!(matches!(held, HoldDecision::Held(_)));
        }
        let mut holders: Vec<_> = queue.cleaning_holders().collect();
        holders.sort();
        assert_eq!(holders, [kept, gone]);

        let seen = HashMap::from([
            (
                kept,
                OwnerObservation::Present {
                    started_at: kept.started_at(),
                },
            ),
            (gone, OwnerObservation::Absent),
        ]);
        queue.reap(at(5), &seen, ReapTiming::new(Span::from_secs(30)));
        assert_eq!(queue.cleaning_holders().collect::<Vec<_>>(), [kept]);
    }

    fn owner_named_agent(name: &str) -> crate::domain::owner::Owner {
        owner_with(name, Evidence::HeartbeatOnly)
    }

    #[test]
    fn a_running_job_owner_is_not_observed_only_its_lease_holder_is() {
        let (job_owner, holder) = (pid(5, 50), pid(6, 60));
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        let spec = spec_for(
            owner_with("asker", Evidence::process(job_owner)),
            manual_work(),
            Priority::default(),
            "build",
        );
        let queued = queue.enqueue(spec, job_id(1), at(0));
        let granted = queued.waiter.try_grant(
            lease_id(1),
            at(0),
            owner_with("holder", Evidence::process(holder)),
            terms(60),
        );
        assert!(matches!(granted, GrantDecision::Granted { .. }));
        assert_eq!(queue.owners_to_observe(), vec![holder]);
    }

    #[test]
    fn known_owners_are_every_process_the_queue_knows_as_someones_each_once() {
        use crate::domain::cleanup::WorkspaceGroup;
        use crate::domain::testkit::name;

        let (job_owner, holder, waiter, cleaner) = (pid(5, 50), pid(6, 60), pid(7, 70), pid(8, 80));
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        assert!(queue.known_owners().is_empty());
        let spec = spec_for(
            owner_with("asker", Evidence::process(job_owner)),
            manual_work(),
            Priority::default(),
            "build",
        );
        let queued = queue.enqueue(spec, job_id(1), at(0));
        let granted = queued.waiter.try_grant(
            lease_id(1),
            at(0),
            owner_with(
                "holder",
                Evidence::processes(vec![holder, job_owner]).unwrap(),
            ),
            terms(60),
        );
        assert!(matches!(granted, GrantDecision::Granted { .. }));
        enqueue_job_as(
            &mut queue,
            2,
            owner_with("waiter", Evidence::process(waiter)),
            Priority::default(),
            at(1),
        );
        let heartbeat_only = owner_with("hb", Evidence::HeartbeatOnly);
        enqueue_job_as(&mut queue, 3, heartbeat_only, Priority::default(), at(2));
        let group = WorkspaceGroup::new(WorkspaceKey::new("/w/cleaned").unwrap(), []);
        let held = queue.hold_for_cleaning(group, name("d"), cleaner, at(3), at(1000));
        assert!(matches!(held, HoldDecision::Held(_)));

        assert_eq!(
            queue.known_owners().into_iter().collect::<Vec<_>>(),
            [job_owner, holder, waiter, cleaner],
            "the owner of the running job is known, which owners_to_observe leaves out"
        );
    }
}
