//! Whether the owner of a work copy has ended, and when (requirement REQ-35,
//! decision DEC-33).
//!
//! ```text
//!   WorkOwner::holder_ask() ──> HolderAsk::{ Session(OwnerQuery) | Workspaces }     what the app reads
//!   what was read           ──> HolderSeen::{ Session { open, last_ended } | Workspaces { open, uses } }
//!   HolderEnd::of(&HolderSeen) ──> Active | Ended(Timestamp) | Unknown(HolderDoubt)
//! ```
//!
//! # Invariants
//!
//! - A session is not a process lanectl holds: the process a `run` records is
//!   lanectl's own, and it is gone as soon as the job is. So a session is taken
//!   to have ended when no job of its name is open, at the end of the one of
//!   its jobs that ended last (by the time it ended, not by when it was queued).
//!   That is an approximation, and it is the one the decision records; the gap
//!   (a session that lives on while it has no job) is covered by the grace and
//!   by a copy that any process works inside being kept.
//! - A job owner is the jobs run in the root of the copy or in a workspace
//!   inside it: ended when none of them is open, at the newest use of those
//!   workspaces.
//! - A [`HolderSeen`] has one variant for each [`HolderAsk`], and
//!   [`HolderEnd::of`] takes nothing else, so what was read cannot be of
//!   another kind than the owner asks for.
//! - No job at all, or no use at all, is not an end: the owner is unknown and
//!   the copy stays.
//! - Nothing here reads the store or the clock.
//!
//! # Errors
//!
//! None: what is not known is [`HolderEnd::Unknown`].

use super::holding::WorkOwner;
use crate::domain::cleanup::WorkspaceUse;
use crate::domain::ids::OwnerQuery;
use crate::domain::job::Job;
use crate::domain::time::Timestamp;

/// What to read to tell whether the owner of a work copy has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HolderAsk {
    /// The jobs of the session's name: the ones that have not ended, and the
    /// one that ended last.
    Session(OwnerQuery),
    /// The jobs run in the root or in a workspace inside it, and the uses of
    /// those workspaces.
    Workspaces,
}

impl WorkOwner {
    /// What to read for this owner.
    pub fn holder_ask(&self) -> HolderAsk {
        match self {
            Self::Job => HolderAsk::Workspaces,
            Self::Session(name) => HolderAsk::Session(OwnerQuery::from(name)),
        }
    }
}

/// What was read for the owner of a work copy. Made by the app from a
/// [`HolderAsk`]: one variant for each.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "one value is made for each work copy and read at once; a box would only hide the job"
)]
pub enum HolderSeen {
    /// The jobs of the session's name that have not ended, and the job of that
    /// name that ended last (by when it ended).
    Session {
        /// The jobs that have not ended.
        open: Vec<Job>,
        /// The job that ended last.
        last_ended: Option<Job>,
    },
    /// The jobs in the root or in a workspace inside it that have not ended,
    /// and the uses of those workspaces.
    Workspaces {
        /// The jobs that have not ended.
        open: Vec<Job>,
        /// The newest use of each of those workspaces that a job was run in.
        uses: Vec<WorkspaceUse>,
    },
}

impl HolderSeen {
    /// What was read for a session, from the jobs of its name: the ones that
    /// have not ended are `open`, and of the ones that have, the job that
    /// ended last is `last_ended` (not the one queued last: a job queued first
    /// may end last).
    pub fn session(jobs: Vec<Job>) -> Self {
        let (open, ended): (Vec<Job>, Vec<Job>) =
            jobs.into_iter().partition(|job| job.ended_at().is_none());
        let last_ended = ended
            .into_iter()
            .max_by_key(|job| (job.ended_at(), job.id()));
        Self::Session { open, last_ended }
    }

    /// What was read for a job owner, from the jobs in the root or inside it
    /// (the ones that have not ended are `open`) and the uses of the
    /// workspaces there. A job among `jobs` that has ended (one the reap shows
    /// as ended before anything has written it) is a use at the time it
    /// ended, so its end counts as the stored uses do and the grace runs from
    /// it, not from an older use.
    pub fn workspaces(jobs: Vec<Job>, mut uses: Vec<WorkspaceUse>) -> Self {
        let (open, ended): (Vec<Job>, Vec<Job>) =
            jobs.into_iter().partition(|job| job.ended_at().is_none());
        uses.extend(ended.into_iter().filter_map(|job| {
            job.ended_at().map(|at| WorkspaceUse {
                workspace: job.workspace().clone(),
                last_used: at,
            })
        }));
        Self::Workspaces { open, uses }
    }
}

/// Why it is not known whether the owner has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum HolderDoubt {
    /// No job of the session's name, or no use of the workspaces, was ever
    /// recorded, so there is nothing to say when it ended.
    NoJob,
}

/// Whether the owner of a work copy has ended, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolderEnd {
    /// It has not: a job is open.
    Active,
    /// It has, at this time.
    Ended(Timestamp),
    /// It is not known.
    Unknown(HolderDoubt),
}

impl HolderEnd {
    /// Whether the owner has ended, and when, from what was read. Nothing but
    /// the [`HolderSeen`] is taken, so the owner and what was read for it
    /// cannot disagree in kind.
    ///
    /// - A job that is open: [`Active`](Self::Active).
    /// - A session with no job that ended, or a job owner with no use of its
    ///   workspaces: [`Unknown`](Self::Unknown).
    /// - Otherwise it ended when the session's last job ended, or at the
    ///   newest use of the workspaces.
    pub fn of(seen: &HolderSeen) -> Self {
        match seen {
            HolderSeen::Session { open, last_ended } => {
                if !open.is_empty() {
                    return Self::Active;
                }
                match last_ended.as_ref().and_then(Job::ended_at) {
                    Some(at) => Self::Ended(at),
                    None => Self::Unknown(HolderDoubt::NoJob),
                }
            }
            HolderSeen::Workspaces { open, uses } => {
                if !open.is_empty() {
                    return Self::Active;
                }
                match uses.iter().map(|used| used.last_used).max() {
                    Some(at) => Self::Ended(at),
                    None => Self::Unknown(HolderDoubt::NoJob),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::{OwnerName, WorkspaceKey};
    use crate::domain::job::WaiterExpiry;
    use crate::domain::testkit::{at, name, queued_job, waiting_job};

    /// A job queued at `queued` that ended at `ended`.
    fn ended(n: u8, queued: i64, ended: i64) -> Job {
        queued_job(n, at(queued))
            .0
            .drop_stale(at(ended), WaiterExpiry::OwnerGone)
            .0
    }

    fn used(workspace: &str, last: i64) -> WorkspaceUse {
        WorkspaceUse {
            workspace: WorkspaceKey::new(workspace).unwrap(),
            last_used: at(last),
        }
    }

    #[test]
    fn a_job_owner_asks_for_the_workspaces_and_a_session_for_its_name() {
        assert_eq!(WorkOwner::Job.holder_ask(), HolderAsk::Workspaces);
        let session = WorkOwner::Session(name("agent-1"));
        assert_eq!(
            session.holder_ask(),
            HolderAsk::Session(OwnerQuery::new("agent-1").unwrap())
        );
        // The query is the name as it is spelt, also for a name of the form
        // `run-<number>` a user never claims.
        assert_eq!(
            WorkOwner::Session(OwnerName::restore("run-7").unwrap()).holder_ask(),
            HolderAsk::Session(OwnerQuery::new("run-7").unwrap())
        );
    }

    #[test]
    fn a_session_with_an_open_job_is_active_whatever_else_ended() {
        let seen = HolderSeen::session(vec![waiting_job(1, at(5)), ended(2, 1, 9)]);
        assert_eq!(HolderEnd::of(&seen), HolderEnd::Active);
    }

    #[test]
    fn a_session_with_no_job_is_not_known_to_have_ended() {
        assert_eq!(
            HolderEnd::of(&HolderSeen::session(Vec::new())),
            HolderEnd::Unknown(HolderDoubt::NoJob)
        );
    }

    #[test]
    fn a_session_ended_when_its_job_that_ended_last_did_not_when_the_job_queued_last_did() {
        // Queued first, ended last; the other was queued later and ended sooner.
        let seen = HolderSeen::session(vec![ended(1, 0, 50), ended(2, 10, 20)]);
        assert_eq!(HolderEnd::of(&seen), HolderEnd::Ended(at(50)));
        // The order the jobs come in does not matter.
        let seen = HolderSeen::session(vec![ended(2, 10, 20), ended(1, 0, 50)]);
        assert_eq!(HolderEnd::of(&seen), HolderEnd::Ended(at(50)));
    }

    #[test]
    fn a_session_whose_last_ended_job_was_not_ended_is_not_known() {
        // Built by hand, as the app does not: the job is not over.
        let seen = HolderSeen::Session {
            open: Vec::new(),
            last_ended: Some(waiting_job(1, at(5))),
        };
        assert_eq!(HolderEnd::of(&seen), HolderEnd::Unknown(HolderDoubt::NoJob));
    }

    #[test]
    fn a_job_owner_with_an_open_job_is_active() {
        let seen = HolderSeen::workspaces(vec![waiting_job(1, at(5))], vec![used("/w/a", 5)]);
        assert_eq!(HolderEnd::of(&seen), HolderEnd::Active);
    }

    #[test]
    fn a_job_owner_with_no_use_is_not_known() {
        assert_eq!(
            HolderEnd::of(&HolderSeen::workspaces(Vec::new(), Vec::new())),
            HolderEnd::Unknown(HolderDoubt::NoJob)
        );
    }

    #[test]
    fn a_job_owner_ended_at_the_newest_use_of_its_workspaces() {
        let seen = HolderSeen::workspaces(
            vec![ended(1, 0, 3)],
            vec![used("/w/a", 30), used("/w/a/b", 70), used("/w/a/c", 40)],
        );
        assert_eq!(HolderEnd::of(&seen), HolderEnd::Ended(at(70)));
    }

    #[test]
    fn a_job_owner_whose_job_the_reap_shows_as_ended_ended_then_and_not_at_an_older_use() {
        // The stored use is of when the job was queued (10); the reap shows it
        // ended at 500 before anything wrote that.
        let seen = HolderSeen::workspaces(vec![ended(1, 10, 500)], vec![used("/w/a", 10)]);
        assert_eq!(HolderEnd::of(&seen), HolderEnd::Ended(at(500)));
    }

    #[test]
    fn a_job_that_has_ended_is_not_open_for_either_owner() {
        let seen = HolderSeen::workspaces(vec![ended(1, 0, 3)], vec![used("/w/a", 3)]);
        assert!(matches!(
            &seen,
            HolderSeen::Workspaces { open, .. } if open.is_empty()
        ));
        let seen = HolderSeen::session(vec![ended(1, 0, 3)]);
        assert!(matches!(
            &seen,
            HolderSeen::Session { open, last_ended: Some(_) } if open.is_empty()
        ));
    }
}
