//! Rebuilding a job, a lease, the daemon's beat or a hold for a cleaning from
//! what a store kept.
//!
//! A store keeps flat fields. This module is the one way back from them to a
//! [`Job`](super::job::Job), a [`Lease`](super::lease::Lease), a
//! [`DaemonBeat`](super::watch::DaemonBeat) or a
//! [`Cleaning`](super::queue::Cleaning), and it refuses
//! a combination of fields that no sequence of transitions could have produced.
//! Every other way to make a job or a lease is a transition of the
//! [`Queue`](super::queue::Queue), which changes a job and its lease together;
//! this module bypasses that, so it is visible to the crate only, and the
//! architecture rules keep use cases out of it. Only the store adapter in the
//! infrastructure layer uses it.
//!
//! ```text
//!   stored fields ──> job() / lease() ──┬─> Ok(Job | Lease)
//!   (flat, optional)  checks the state  └─> Err(RestoreError)   a field is missing, present
//!                     against the fields                         when it should not be, or the
//!                                                                end does not fit the work
//! ```
//!
//! The checks for a job are in `stored_job`, those for a lease in
//! `stored_lease` and those for the beat in `stored_beat`; all report through
//! [`RestoreError`].
//!
//! # Invariants
//!
//! - A state has exactly the fields that belong to it: a queued job has
//!   `seen_at` and nothing else, a finished job has its start, its end time and
//!   how it ended, and so on. A field present in a state that does not own it is
//!   refused, as is a missing one.
//! - How a job or lease ended must fit its work: a command ends as `Ran` /
//!   `Finished`, a manual hold as `Released`. A command that was "released" is
//!   a record that cannot be true.
//!
//! # Errors
//!
//! A [`RestoreError`] means the stored record is corrupt or was written by
//! something other than the transitions. It names the record, the state and the
//! field so the store adapter can report which row is wrong.

#[cfg(any(feature = "infra", test))]
mod stored_beat;
#[cfg(any(feature = "infra", test))]
mod stored_cleaning;
#[cfg(any(feature = "infra", test))]
mod stored_job;
#[cfg(any(feature = "infra", test))]
mod stored_lease;

use thiserror::Error;

use super::ids::{JobId, LeaseId};
use super::job::WorkKind;

#[cfg(feature = "infra")]
pub(crate) use stored_beat::{BeatRecord, beat};
#[cfg(feature = "infra")]
pub(crate) use stored_cleaning::{CleaningRecord, cleaning};
#[cfg(feature = "infra")]
pub(crate) use stored_job::{JobRecord, JobStatus, job};
#[cfg(feature = "infra")]
pub(crate) use stored_lease::{LeaseRecord, LeaseStatus, lease};

/// Why a stored record or a set of stored records was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RestoreError {
    /// A state needs a field the record does not have.
    #[error("{record} in state {state} has no {field}")]
    MissingField {
        /// Which kind of record: `job` or `lease`.
        record: &'static str,
        /// The state the record claims.
        state: &'static str,
        /// The missing field.
        field: &'static str,
    },
    /// A state does not own a field the record has.
    #[error("{record} in state {state} must not have {field}")]
    UnexpectedField {
        /// Which kind of record: `job` or `lease`.
        record: &'static str,
        /// The state the record claims.
        state: &'static str,
        /// The field that does not belong.
        field: &'static str,
    },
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

/// The record and state being checked, for error messages.
#[cfg(any(feature = "infra", test))]
struct Ctx {
    record: &'static str,
    state: &'static str,
}

#[cfg(any(feature = "infra", test))]
impl Ctx {
    /// The field's value, or the error naming it as missing.
    fn need<T>(&self, value: Option<T>, field: &'static str) -> Result<T, RestoreError> {
        value.ok_or(RestoreError::MissingField {
            record: self.record,
            state: self.state,
            field,
        })
    }

    /// Refuses any present field that is not in `owned`.
    fn only(&self, present: &[(&'static str, bool)], owned: &[&str]) -> Result<(), RestoreError> {
        match present
            .iter()
            .find(|(field, is_present)| *is_present && !owned.contains(field))
        {
            Some((field, _)) => Err(RestoreError::UnexpectedField {
                record: self.record,
                state: self.state,
                field,
            }),
            None => Ok(()),
        }
    }
}
