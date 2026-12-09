//! The JSON of `run`, `acquire`, `release` and `heartbeat`.

use lanectl::app::{AcquireReport, RunReport, Untracked};
use lanectl::domain::job::{ChildExit, SpawnFailure};
use lanectl::domain::queue::{HeartbeatDecision, LinePosition, ReleaseDecision};
use serde::Serialize;

use super::{GoneDto, LeaseEndDto, LeaseExpiryDto, WaitEndDto, WaitReasonDto};
use crate::cli::error::causes;

#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum ChildDto {
    Exited { code: i32 },
    Signaled { signal: u8 },
}

impl From<ChildExit> for ChildDto {
    fn from(exit: ChildExit) -> Self {
        match exit {
            ChildExit::Exited(code) => Self::Exited { code },
            ChildExit::Signaled(signal) => Self::Signaled {
                signal: signal.get(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum FailureDto {
    NotFound,
    NotExecutable,
    Other,
}

impl From<SpawnFailure> for FailureDto {
    fn from(failure: SpawnFailure) -> Self {
        match failure {
            SpawnFailure::NotFound => Self::NotFound,
            SpawnFailure::NotExecutable => Self::NotExecutable,
            SpawnFailure::Other => Self::Other,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum UntrackedDto {
    Unidentified { causes: Vec<String> },
    LeaseEnded { end: LeaseEndDto },
    LeaseNotFound,
    NotWritten { causes: Vec<String> },
    NotRecorded { causes: Vec<String> },
}

impl From<&Untracked> for UntrackedDto {
    fn from(untracked: &Untracked) -> Self {
        match untracked {
            Untracked::Unidentified(error) => Self::Unidentified {
                causes: causes(error),
            },
            Untracked::LeaseEnded(end) => Self::LeaseEnded { end: (*end).into() },
            Untracked::LeaseNotFound => Self::LeaseNotFound,
            Untracked::NotWritten(error) => Self::NotWritten {
                causes: causes(error),
            },
            Untracked::NotRecorded(error) => Self::NotRecorded {
                causes: causes(error),
            },
        }
    }
}

/// The JSON of `run`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum RunDto {
    Ran {
        child: ChildDto,
    },
    NotStarted {
        failure: FailureDto,
        causes: Vec<String>,
    },
    Cancelled {
        reason: WaitEndDto,
        last: PositionDto,
    },
    Unservable {
        position: PositionDto,
    },
    WaiterGone {
        reason: GoneDto,
    },
    ChildUntracked {
        reason: UntrackedDto,
    },
    /// The slot was held past its limit and the command was stopped.
    OverLimit {
        child: ChildDto,
        limit_secs: u64,
        held_secs: u64,
    },
}

impl From<&RunReport> for RunDto {
    fn from(report: &RunReport) -> Self {
        match report {
            RunReport::Ran(exit) => Self::Ran {
                child: (*exit).into(),
            },
            RunReport::NotStarted { failure, source } => Self::NotStarted {
                failure: (*failure).into(),
                causes: causes(source),
            },
            RunReport::Cancelled { end, last } => Self::Cancelled {
                reason: (*end).into(),
                last: last.into(),
            },
            RunReport::Unservable(position) => Self::Unservable {
                position: position.into(),
            },
            RunReport::WaiterGone(gone) => Self::WaiterGone {
                reason: (*gone).into(),
            },
            RunReport::ChildUntracked(untracked) => Self::ChildUntracked {
                reason: untracked.into(),
            },
            RunReport::OverLimit { exit, overrun } => Self::OverLimit {
                child: (*exit).into(),
                limit_secs: overrun.limit.as_micros() / 1_000_000,
                held_secs: overrun.held.as_micros() / 1_000_000,
            },
        }
    }
}

/// The JSON of `acquire`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum AcquireDto {
    Granted {
        lease: String,
    },
    Busy {
        ahead: usize,
        reason: WaitReasonDto,
    },
    Unservable {
        position: PositionDto,
    },
    Cancelled {
        reason: WaitEndDto,
        last: PositionDto,
    },
    WaiterGone {
        reason: GoneDto,
    },
}

/// Where a wait stood: how many were ahead, and why it had no slot.
#[derive(Debug, Serialize)]
pub(super) struct PositionDto {
    ahead: usize,
    reason: WaitReasonDto,
}

impl From<&LinePosition> for PositionDto {
    fn from(position: &LinePosition) -> Self {
        Self {
            ahead: position.ahead,
            reason: (&position.reason).into(),
        }
    }
}

impl From<&AcquireReport> for AcquireDto {
    fn from(report: &AcquireReport) -> Self {
        match report {
            AcquireReport::Granted { lease } => Self::Granted {
                lease: lease.to_string(),
            },
            AcquireReport::Busy { ahead, reason } => Self::Busy {
                ahead: *ahead,
                reason: reason.into(),
            },
            AcquireReport::Unservable(position) => Self::Unservable {
                position: position.into(),
            },
            AcquireReport::Cancelled { end, last } => Self::Cancelled {
                reason: (*end).into(),
                last: last.into(),
            },
            AcquireReport::WaiterGone(gone) => Self::WaiterGone {
                reason: (*gone).into(),
            },
        }
    }
}

/// The JSON of `release`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum ReleaseDto {
    Released { lease: String },
    AlreadyReleased,
    AlreadyExpired { reason: LeaseExpiryDto },
    NotReleasable,
    NotFound,
}

impl From<&ReleaseDecision> for ReleaseDto {
    fn from(decision: &ReleaseDecision) -> Self {
        match decision {
            ReleaseDecision::Released { lease, .. } => Self::Released {
                lease: lease.id().to_string(),
            },
            ReleaseDecision::AlreadyReleased => Self::AlreadyReleased,
            ReleaseDecision::AlreadyExpired(reason) => Self::AlreadyExpired {
                reason: (*reason).into(),
            },
            ReleaseDecision::NotReleasable => Self::NotReleasable,
            ReleaseDecision::NotFound => Self::NotFound,
        }
    }
}

/// The JSON of `heartbeat`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum HeartbeatDto {
    Renewed {
        lease: String,
        heartbeat_at_micros: i64,
    },
    Ended {
        end: LeaseEndDto,
    },
    NotFound,
}

impl From<&HeartbeatDecision> for HeartbeatDto {
    fn from(decision: &HeartbeatDecision) -> Self {
        match decision {
            HeartbeatDecision::Renewed(lease) => Self::Renewed {
                lease: lease.id().to_string(),
                heartbeat_at_micros: lease.heartbeat_at().as_micros(),
            },
            HeartbeatDecision::Ended(end) => Self::Ended { end: (*end).into() },
            HeartbeatDecision::NotFound => Self::NotFound,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::json_of;
    use super::*;
    use crate::cli::exit::CliOutcome;
    use crate::cli::testkit;
    use lanectl::app::ports::{IdentifyError, RunnerError};
    use lanectl::app::{WaitEnd, WaiterGone};
    use lanectl::domain::job::{TerminationSignal, WaiterExpiry};
    use lanectl::domain::lease::{LeaseEnd, LeaseExpiry};
    use lanectl::domain::queue::WaitReason;
    use serde_json::json;
    use std::io;

    #[test]
    fn a_run_reports_its_variant_as_the_outcome() {
        let exited = json_of(CliOutcome::Run(RunReport::Ran(ChildExit::Exited(7))));
        assert_eq!(
            exited,
            json!({"outcome": "ran", "child": {"state": "exited", "code": 7}})
        );
        let signal = TerminationSignal::new(15).unwrap();
        let signaled = json_of(CliOutcome::Run(RunReport::Ran(ChildExit::Signaled(signal))));
        assert_eq!(
            signaled,
            json!({"outcome": "ran", "child": {"state": "signaled", "signal": 15}})
        );
        let timeout = json_of(CliOutcome::Run(RunReport::Cancelled {
            end: WaitEnd::Timeout,
            last: LinePosition::new(1, WaitReason::BehindOthers),
        }));
        assert_eq!(
            timeout,
            json!({
                "outcome": "cancelled",
                "reason": {"kind": "timeout"},
                "last": {"ahead": 1, "reason": {"kind": "behind_others"}},
            })
        );
        let unservable = json_of(CliOutcome::Run(RunReport::Unservable(LinePosition::new(
            0,
            WaitReason::NoCapableLane,
        ))));
        assert_eq!(
            unservable,
            json!({
                "outcome": "unservable",
                "position": {"ahead": 0, "reason": {"kind": "no_capable_lane"}},
            })
        );
        let dropped = WaiterGone::Dropped(WaiterExpiry::SeenStale);
        let gone = json_of(CliOutcome::Run(RunReport::WaiterGone(dropped)));
        assert_eq!(
            gone,
            json!({"outcome": "waiter_gone", "reason": {"kind": "dropped", "why": "seen_stale"}})
        );
    }

    #[test]
    fn a_command_that_did_not_start_carries_every_cause() {
        let cause = io::Error::other("no such file");
        let report = RunReport::NotStarted {
            failure: SpawnFailure::NotFound,
            source: RunnerError::NotFound(Box::new(cause)),
        };
        assert_eq!(
            json_of(CliOutcome::Run(report)),
            json!({
                "outcome": "not_started",
                "failure": "not_found",
                "causes": ["the program was not found", "no such file"],
            })
        );
        let untracked = RunReport::ChildUntracked(Untracked::Unidentified(IdentifyError::NotFound));
        assert_eq!(
            json_of(CliOutcome::Run(untracked)),
            json!({
                "outcome": "child_untracked",
                "reason": {"kind": "unidentified", "causes": ["no such process"]},
            })
        );
    }

    #[test]
    fn acquire_reports_the_lease_or_why_there_is_none() {
        let (_, lease) = testkit::granted();
        let granted = json_of(CliOutcome::Acquire(AcquireReport::Granted {
            lease: lease.id(),
        }));
        assert_eq!(
            granted,
            json!({"outcome": "granted", "lease": lease.id().to_string()})
        );
        let busy = AcquireReport::Busy {
            ahead: 2,
            reason: WaitReason::NoFreeSlot {
                holders: vec![lease.holder().name().clone()],
            },
        };
        assert_eq!(
            json_of(CliOutcome::Acquire(busy)),
            json!({
                "outcome": "busy",
                "ahead": 2,
                "reason": {"kind": "no_free_slot", "holders": ["alpha"]},
            })
        );
    }

    #[test]
    fn release_and_heartbeat_report_each_decision_by_name() {
        let (mut queue, lease) = testkit::granted();
        let renewed = queue.heartbeat(lease.id(), testkit::at(9));
        assert_eq!(
            json_of(CliOutcome::Heartbeat(renewed)),
            json!({
                "outcome": "renewed",
                "lease": lease.id().to_string(),
                "heartbeat_at_micros": 9_000_000,
            })
        );
        let released = queue.release(lease.id(), testkit::at(10), None);
        assert_eq!(
            json_of(CliOutcome::Release(released)),
            json!({"outcome": "released", "lease": lease.id().to_string()})
        );
        let again = queue.release(lease.id(), testkit::at(11), None);
        assert_eq!(
            json_of(CliOutcome::Release(again)),
            json!({"outcome": "already_released"})
        );
        let ended = HeartbeatDecision::Ended(LeaseEnd::Expired(LeaseExpiry::HeartbeatOverdue));
        assert_eq!(
            json_of(CliOutcome::Heartbeat(ended)),
            json!({
                "outcome": "ended",
                "end": {"kind": "expired", "why": "heartbeat_overdue"},
            })
        );
        assert_eq!(
            json_of(CliOutcome::Release(ReleaseDecision::NotFound)),
            json!({"outcome": "not_found"})
        );
    }
}
