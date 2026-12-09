//! Following other jobs until they end (rules R-P3 to R-P5).
//!
//! `wait` follows a job, the job of a lease, or the jobs of an owner. Which jobs
//! it follows is fixed at the start; whether they have ended is read from jobs
//! as the next writing command would find them, so a job whose owner has died
//! counts as ended even though nothing has written that yet.
//!
//! ```text
//!   Watched (a job, a lease's job, an owner)
//!        │ begin(found)         the jobs the store has for it, as the next writer finds them
//!        ▼
//!   Unknown                 no record of it                    ──> the caller has nothing to follow
//!   NothingLive(last)       a record, and every job of it ended ──> nothing to wait for
//!   Watching(WatchSet)      jobs that have not ended: the set is those jobs, fixed
//!                                │ step(jobs of the set, as the next writer finds them)
//!                                ▼
//!                           Live(n)          n of the set have not ended
//!                           Ended(jobs)      all ended, oldest queued first
//! ```
//!
//! # Invariants
//!
//! - The set of a [`WatchSet`] is the jobs that had not ended when the watch
//!   began and nothing else: a job queued later under the same owner name is
//!   not followed.
//! - [`Watched::begin`] and [`WatchSet::step`] read the jobs they are given and
//!   nothing else; whether a job's owner is alive is decided before them, by
//!   the reap that produced those jobs ([`Reaped::settle`](super::queue::Reaped::settle)).
//! - A job of the set that is not among the jobs given to `step` is not known
//!   to have ended, so it counts as live.
//! - A watch of an owner begins with the jobs of that name only, whatever else
//!   was found.

use std::collections::BTreeSet;

use super::ids::{JobId, LeaseId, OwnerQuery};
use super::job::Job;

/// What `wait` follows: exactly one of a job, a lease, an owner.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Watched {
    /// This job.
    Job(JobId),
    /// The job this lease was granted to.
    Lease(LeaseId),
    /// The jobs that were asked for under this name.
    Owner(OwnerQuery),
}

/// How a watch begins.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "one value is made for each call of `wait`; a box would only hide the job"
)]
pub enum Begun {
    /// The store has no record of what was named.
    Unknown,
    /// There is a record, and every job in it has ended: nothing to wait for.
    /// This is the last job of the record, the one queued last.
    NothingLive(Job),
    /// Jobs that have not ended, to follow until they do.
    Watching(WatchSet),
}

/// Whether the jobs of a [`WatchSet`] have ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchStep {
    /// This many of the set have not ended.
    Live(usize),
    /// All of the set ended; the jobs as they ended, the one queued first
    /// first.
    Ended(Vec<Job>),
}

/// The jobs a watch follows, by id, fixed when the watch began.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchSet {
    ids: BTreeSet<JobId>,
}

fn ended(job: &Job) -> bool {
    job.ended_at().is_some()
}

impl Watched {
    /// How a watch of this begins, given the jobs the store has for it: a job
    /// or the job of a lease, the one job; an owner, the jobs that have not
    /// ended and the last job it asked for.
    pub fn begin(&self, found: &[Job]) -> Begun {
        let mut found: Vec<&Job> = found
            .iter()
            .filter(|job| match self {
                Self::Job(id) => job.id() == *id,
                Self::Lease(_) => true,
                Self::Owner(query) => query.matches(job.owner().name()),
            })
            .collect();
        found.sort_by_key(|job| job.id());
        found.dedup_by_key(|job| job.id());
        let live: BTreeSet<JobId> = found
            .iter()
            .filter(|job| !ended(job))
            .map(|job| job.id())
            .collect();
        if !live.is_empty() {
            return Begun::Watching(WatchSet { ids: live });
        }
        match found
            .into_iter()
            .max_by_key(|job| (job.queued_at(), job.id()))
        {
            Some(last) => Begun::NothingLive(last.clone()),
            None => Begun::Unknown,
        }
    }
}

impl WatchSet {
    /// The jobs the watch follows.
    pub fn ids(&self) -> impl Iterator<Item = JobId> + '_ {
        self.ids.iter().copied()
    }

    /// How many jobs the watch follows.
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether the watch follows no job. A set made by [`Watched::begin`] is
    /// never empty.
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Whether the jobs of the set have ended, given the jobs the store has
    /// for them now. A job that is not among `jobs` has not been seen to end.
    pub fn step(&self, jobs: &[Job]) -> WatchStep {
        let mut members: Vec<&Job> = jobs
            .iter()
            .filter(|job| self.ids.contains(&job.id()))
            .collect();
        members.sort_by_key(|job| job.id());
        members.dedup_by_key(|job| job.id());
        let live = self.ids.len() - members.iter().filter(|job| ended(job)).count();
        if live > 0 {
            return WatchStep::Live(live);
        }
        members.sort_by_key(|job| (job.queued_at(), job.id()));
        WatchStep::Ended(members.into_iter().cloned().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::job::{CancelReason, JobEnd, RunOutcome};
    use crate::domain::lane::Slot;
    use crate::domain::testkit::{
        at, dropped_job, job_id, lease_id, owner_query, queued_job, waiting_job,
    };

    fn running(n: u8, queued: i64) -> Job {
        let (queued, _) = queued_job(n, at(queued));
        queued
            .start(lease_id(n), at(queued_after(n)), Slot::Capacity)
            .0
            .job()
            .clone()
    }

    fn queued_after(n: u8) -> i64 {
        100 + i64::from(n)
    }

    fn finished(n: u8, queued: i64) -> Job {
        let (queued, _) = queued_job(n, at(queued));
        let (running, _) = queued.start(lease_id(n), at(queued_after(n)), Slot::Capacity);
        let end = JobEnd::Ran(RunOutcome::Completed(
            crate::domain::job::ChildExit::Exited(1),
        ));
        running.finish(at(200), end).0
    }

    fn cancelled(n: u8, queued: i64) -> Job {
        queued_job(n, at(queued))
            .0
            .cancel(at(50), CancelReason::WaitTimeout)
            .0
    }

    fn watching(begun: Begun) -> WatchSet {
        match begun {
            Begun::Watching(set) => set,
            other => panic!("not watching: {other:?}"),
        }
    }

    #[test]
    fn a_name_with_no_record_is_unknown() {
        assert_eq!(Watched::Job(job_id(1)).begin(&[]), Begun::Unknown);
        assert_eq!(Watched::Lease(lease_id(1)).begin(&[]), Begun::Unknown);
        assert_eq!(
            Watched::Owner(owner_query("agent")).begin(&[]),
            Begun::Unknown
        );
    }

    #[test]
    fn a_job_that_has_not_ended_is_watched() {
        let job = waiting_job(1, at(10));
        let set = watching(Watched::Job(job_id(1)).begin(&[job]));
        assert_eq!(set.ids().collect::<Vec<_>>(), vec![job_id(1)]);
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn a_job_that_has_ended_leaves_nothing_to_wait_for_and_is_the_last_of_the_record() {
        let job = finished(1, 10);
        assert_eq!(
            Watched::Job(job_id(1)).begin(std::slice::from_ref(&job)),
            Begun::NothingLive(job)
        );
    }

    #[test]
    fn the_lease_of_a_job_is_followed_as_that_job_is() {
        let job = running(1, 10);
        let set = watching(Watched::Lease(lease_id(1)).begin(&[job]));
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn an_owner_is_followed_by_the_jobs_that_have_not_ended_and_no_other() {
        let live = running(1, 10);
        let ended = finished(2, 5);
        let other = {
            let mut queue = crate::domain::testkit::queue_of(&[("local", &[("build", 1)])]);
            let spec = crate::domain::testkit::spec_for(
                crate::domain::testkit::owner_named("someone"),
                crate::domain::testkit::command_work(),
                Default::default(),
                "build",
            );
            queue.enqueue(spec, job_id(3), at(1)).job
        };
        let set = watching(Watched::Owner(owner_query("agent")).begin(&[live, ended, other]));
        assert_eq!(set.ids().collect::<Vec<_>>(), vec![job_id(1)]);
    }

    #[test]
    fn an_owner_whose_jobs_have_all_ended_gives_the_last_of_them() {
        let early = finished(1, 5);
        let late = cancelled(2, 20);
        assert_eq!(
            Watched::Owner(owner_query("agent")).begin(&[early, late.clone()]),
            Begun::NothingLive(late)
        );
    }

    #[test]
    fn a_job_found_twice_is_followed_once() {
        let job = running(1, 10);
        let set = watching(Watched::Owner(owner_query("agent")).begin(&[job.clone(), job]));
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn a_set_is_live_while_any_job_of_it_has_not_ended() {
        let (a, b) = (running(1, 10), running(2, 11));
        let set = watching(Watched::Owner(owner_query("agent")).begin(&[a.clone(), b]));
        assert_eq!(set.step(&[a, finished(2, 11)]), WatchStep::Live(1));
    }

    #[test]
    fn a_set_has_ended_when_every_job_of_it_has_and_they_come_back_oldest_queued_first() {
        let (a, b) = (running(1, 20), running(2, 10));
        let set = watching(Watched::Owner(owner_query("agent")).begin(&[a, b]));
        let (a_end, b_end) = (finished(1, 20), cancelled(2, 10));
        assert_eq!(
            set.step(&[a_end.clone(), b_end.clone()]),
            WatchStep::Ended(vec![b_end, a_end])
        );
    }

    #[test]
    fn a_job_queued_after_the_start_is_not_followed() {
        let first = running(1, 10);
        let set =
            watching(Watched::Owner(owner_query("agent")).begin(std::slice::from_ref(&first)));
        let later = waiting_job(2, at(300));
        assert_eq!(
            set.step(&[finished(1, 10), later]),
            WatchStep::Ended(vec![finished(1, 10)])
        );
    }

    #[test]
    fn a_job_of_the_set_that_was_not_given_has_not_been_seen_to_end() {
        let (a, b) = (running(1, 10), running(2, 11));
        let set = watching(Watched::Owner(owner_query("agent")).begin(&[a, b]));
        assert_eq!(set.step(&[finished(1, 10)]), WatchStep::Live(1));
    }

    #[test]
    fn a_job_dropped_from_the_line_has_ended() {
        let waiting = waiting_job(1, at(0));
        let set = watching(Watched::Job(job_id(1)).begin(&[waiting]));
        let dropped = dropped_job(1, crate::domain::job::WaiterExpiry::OwnerGone);
        assert_eq!(
            set.step(std::slice::from_ref(&dropped)),
            WatchStep::Ended(vec![dropped])
        );
    }
}
