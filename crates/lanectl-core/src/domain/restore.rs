//! Rebuilding a job or a lease from what a store kept.
//!
//! A store keeps a job as a [`StoredJob`] and a lease as a [`StoredLease`]:
//! what the domain holds, each state with its own fields and no other. This
//! module is the one way back from them to a [`Job`](super::job::Job) or a
//! [`Lease`](super::lease::Lease), and it refuses the one thing that shape
//! does not rule out: an end that does not fit the work. Every other way to
//! make a job or a lease is a transition of the
//! [`Queue`](super::queue::Queue), which changes a job and its lease together;
//! this module bypasses that, so it is visible to the crate only, and the
//! architecture rules keep use cases out of it. Only the store adapter in the
//! infrastructure layer uses it.
//!
//! ```text
//!   Job   ──into──> StoredJob { id, spec, state } ──serde──> JSON
//!   JSON  ──serde──> StoredJob ──try_from──┬─> Ok(Job)
//!                                          └─> Err(RestoreError::WorkEndMismatch)
//!   Lease ──into──> StoredLease { id, job, lane, class, holder, kind, granted_at,
//!                                 stands: Active { heartbeat_at, heartbeat_within }
//!                                       | Ended { at, end } }  ──serde──> JSON
//!   JSON  ──serde──> StoredLease ──try_from──> Ok(Lease) | Err(RestoreError::WorkEndMismatch)
//! ```
//!
//! # Invariants
//!
//! - How a job or lease ended must fit its work: a command ends as `Ran` /
//!   `Finished`, a manual hold as `Released`. A command that was "released" is
//!   a record that cannot be true.
//!
//! # Errors
//!
//! A [`RestoreError`] means the stored record is corrupt or was written by
//! something other than the transitions.

use thiserror::Error;

use super::ids::{JobId, LeaseId};
use super::job::WorkKind;

#[cfg(feature = "infra")]
pub(crate) use stored::{Stands, StoredJob, StoredLease};

/// Why a stored record or a set of stored records was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RestoreError {
    /// The way the record ended does not fit its kind of work.
    #[error("a {work:?} {record} cannot end as {end}")]
    WorkEndMismatch {
        /// Which kind of record: `job` or `lease`.
        record: &'static str,
        /// The kind of work the record is for.
        work: WorkKind,
        /// How it claims to have ended.
        end: &'static str,
    },
    /// Two records of one kind share a name or an id.
    #[error("two {record} records share {id}")]
    Duplicate {
        /// Which kind of record: `lane`, `job` or `lease`.
        record: &'static str,
        /// The shared name or id.
        id: String,
    },
    /// An active lease whose job is not among the running jobs given.
    #[error("active lease {lease} has no running job")]
    LeaseWithoutRunningJob {
        /// The lease.
        lease: LeaseId,
    },
    /// A running job whose lease is not among the active leases given.
    #[error("running job {job} has no active lease")]
    RunningJobWithoutLease {
        /// The job.
        job: JobId,
    },
}

#[cfg(feature = "infra")]
mod stored {
    use serde::{Deserialize, Serialize};

    use super::RestoreError;
    use crate::domain::ids::{JobId, LaneName, LeaseId, ResourceClass};
    use crate::domain::job::{Job, JobEnd, JobSpec, JobState, WorkKind};
    use crate::domain::lease::{ActiveLease, EndedLease, Lease, LeaseCore, LeaseEnd, LeaseTerms};
    use crate::domain::owner::Owner;
    use crate::domain::time::{Span, Timestamp};

    /// A job as a store keeps it.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub(crate) struct StoredJob {
        pub(crate) id: JobId,
        pub(crate) spec: JobSpec,
        pub(crate) state: JobState,
    }

    impl From<Job> for StoredJob {
        fn from(job: Job) -> Self {
            Self {
                id: job.id(),
                spec: job.spec().clone(),
                state: job.state().clone(),
            }
        }
    }

    impl TryFrom<StoredJob> for Job {
        type Error = RestoreError;

        fn try_from(stored: StoredJob) -> Result<Self, RestoreError> {
            if let JobState::Finished { end, .. } = &stored.state {
                let work = stored.spec.work().kind();
                match (work, end) {
                    (WorkKind::Command, JobEnd::Ran(_))
                    | (WorkKind::Manual, JobEnd::Released { .. }) => {}
                    (_, JobEnd::Ran(_)) => return Err(mismatch("job", work, "Ran")),
                    (_, JobEnd::Released { .. }) => {
                        return Err(mismatch("job", work, "Released"));
                    }
                }
            }
            Ok(Self::from_parts(stored.id, stored.spec, stored.state))
        }
    }

    /// How a stored lease stands: active, or ended.
    #[derive(Debug, Clone, Copy, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub(crate) enum Stands {
        Active {
            heartbeat_at: Timestamp,
            heartbeat_within: Span,
        },
        Ended {
            at: Timestamp,
            end: LeaseEnd,
        },
    }

    /// A lease as a store keeps it: what every lease has, and how it stands.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub(crate) struct StoredLease {
        pub(crate) id: LeaseId,
        pub(crate) job: JobId,
        pub(crate) lane: LaneName,
        pub(crate) class: ResourceClass,
        pub(crate) holder: Owner,
        pub(crate) kind: WorkKind,
        pub(crate) granted_at: Timestamp,
        pub(crate) stands: Stands,
    }

    /// The stored form of `$lease`, an active or an ended lease, standing so.
    macro_rules! stored_lease {
        ($lease:expr, $stands:expr) => {
            StoredLease {
                id: $lease.id(),
                job: $lease.job(),
                lane: $lease.lane().clone(),
                class: $lease.class().clone(),
                holder: $lease.holder().clone(),
                kind: $lease.kind(),
                granted_at: $lease.granted_at(),
                stands: $stands,
            }
        };
    }

    impl From<Lease> for StoredLease {
        fn from(lease: Lease) -> Self {
            match lease {
                Lease::Active(active) => stored_lease!(
                    active,
                    Stands::Active {
                        heartbeat_at: active.heartbeat_at(),
                        heartbeat_within: active.terms().heartbeat_within(),
                    }
                ),
                Lease::Ended(ended) => stored_lease!(
                    ended,
                    Stands::Ended {
                        at: ended.ended_at(),
                        end: ended.end(),
                    }
                ),
            }
        }
    }

    impl TryFrom<StoredLease> for Lease {
        type Error = RestoreError;

        fn try_from(stored: StoredLease) -> Result<Self, RestoreError> {
            let kind = stored.kind;
            let core = LeaseCore::new(
                stored.id,
                stored.job,
                stored.lane,
                stored.class,
                stored.holder,
                kind,
                stored.granted_at,
            );
            match stored.stands {
                Stands::Active {
                    heartbeat_at,
                    heartbeat_within,
                } => Ok(Self::Active(ActiveLease::from_parts(
                    core,
                    heartbeat_at,
                    LeaseTerms::new(heartbeat_within),
                ))),
                Stands::Ended { at, end } => {
                    let needs = match end {
                        LeaseEnd::Finished => Some((WorkKind::Command, "Finished")),
                        LeaseEnd::Released => Some((WorkKind::Manual, "Released")),
                        LeaseEnd::Expired(_) => None,
                    };
                    if let Some((work, name)) = needs
                        && work != kind
                    {
                        return Err(mismatch("lease", kind, name));
                    }
                    Ok(Self::Ended(EndedLease::from_parts(core, at, end)))
                }
            }
        }
    }

    fn mismatch(record: &'static str, work: WorkKind, end: &'static str) -> RestoreError {
        RestoreError::WorkEndMismatch { record, work, end }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::domain::job::{ChildExit, RunOutcome};
        use crate::domain::testkit::{
            at, class, command_spec, job_id, lane_name, lease_id, manual_spec, owner_named,
        };

        fn finished(spec: JobSpec, end: JobEnd) -> StoredJob {
            StoredJob {
                id: job_id(1),
                spec,
                state: JobState::Finished {
                    queued_at: at(1),
                    started_at: at(2),
                    finished_at: at(3),
                    end,
                },
            }
        }

        fn ran() -> JobEnd {
            JobEnd::Ran(RunOutcome::Completed(ChildExit::Exited(0)))
        }

        fn released() -> JobEnd {
            JobEnd::Released { result: None }
        }

        #[test]
        fn a_finished_job_comes_back_only_with_an_end_that_fits_its_work() {
            assert!(Job::try_from(finished(command_spec(), ran())).is_ok());
            assert!(Job::try_from(finished(manual_spec(), released())).is_ok());
            assert_eq!(
                Job::try_from(finished(command_spec(), released())),
                Err(mismatch("job", WorkKind::Command, "Released"))
            );
            assert_eq!(
                Job::try_from(finished(manual_spec(), ran())),
                Err(mismatch("job", WorkKind::Manual, "Ran"))
            );
        }

        fn ended(kind: WorkKind, end: LeaseEnd) -> StoredLease {
            StoredLease {
                id: lease_id(1),
                job: job_id(1),
                lane: lane_name("local"),
                class: class("build"),
                holder: owner_named("agent"),
                kind,
                granted_at: at(1),
                stands: Stands::Ended { at: at(2), end },
            }
        }

        #[test]
        fn an_ended_lease_comes_back_only_with_an_end_that_fits_its_work() {
            assert!(Lease::try_from(ended(WorkKind::Command, LeaseEnd::Finished)).is_ok());
            assert!(Lease::try_from(ended(WorkKind::Manual, LeaseEnd::Released)).is_ok());
            assert_eq!(
                Lease::try_from(ended(WorkKind::Manual, LeaseEnd::Finished)),
                Err(mismatch("lease", WorkKind::Manual, "Finished"))
            );
            assert_eq!(
                Lease::try_from(ended(WorkKind::Command, LeaseEnd::Released)),
                Err(mismatch("lease", WorkKind::Command, "Released"))
            );
        }

        #[test]
        fn a_job_and_a_lease_read_back_from_their_stored_form_as_they_were() {
            let job = Job::try_from(finished(command_spec(), ran())).unwrap();
            let text = serde_json::to_string(&job).unwrap();
            assert_eq!(serde_json::from_str::<Job>(&text).unwrap(), job);
            let lease = Lease::try_from(ended(WorkKind::Command, LeaseEnd::Finished)).unwrap();
            let text = serde_json::to_string(&lease).unwrap();
            assert_eq!(serde_json::from_str::<Lease>(&text).unwrap(), lease);
        }
    }
}
