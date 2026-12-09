//! The JSON a command prints: the serde of the domain's value of its result.
//!
//! Every command prints one line, the JSON of the value its use case returned
//! (an externally tagged enum, as serde writes it). `status` is the one result
//! that is not a domain value: its report is mapped to [`StatusDto`], which is
//! also read back by a client.
//!
//! ```text
//!   dto.rs          to_json, and the reasons several results share
//!   dto/report      status
//!   dto/clean       the holds of status
//!   dto/keep        a keep, as status shows it
//!   dto/daemon      the daemon's part of status
//!   dto/guard       the guard's part of status
//!   dto/health      the health check's part of status
//! ```
//!
//! # Invariants
//!
//! - The JSON describes the result only. The exit code is not part of it: it
//!   is decided by [`exit_code`](super::exit::exit_code) and given to the
//!   shell.
//! - The JSON of `status` read back and written again is the same text.

pub(in crate::cli) mod clean;
pub(in crate::cli) mod daemon;
pub(in crate::cli) mod guard;
pub(in crate::cli) mod health;
pub(in crate::cli) mod keep;
pub(in crate::cli) mod report;

use lanectl::domain::lease::LeaseExpiry;
use lanectl::domain::queue::WaitReason;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(in crate::cli) use self::report::StatusDto;
use super::exit::CliOutcome;

/// The JSON text of an outcome, or `None` for the text of `--help`.
///
/// # Errors
///
/// The serializer's error, which only a value that cannot be written as JSON
/// would cause.
pub fn to_json(outcome: &CliOutcome) -> Result<Option<String>, serde_json::Error> {
    let json = match outcome {
        CliOutcome::Help(_) => return Ok(None),
        CliOutcome::Shown(shown) => return Ok(shown.json.clone()),
        CliOutcome::Run(report) => serde_json::to_string(report),
        CliOutcome::Acquire(report) => serde_json::to_string(report),
        CliOutcome::Release(decision) => serde_json::to_string(decision),
        CliOutcome::Heartbeat(decision) => serde_json::to_string(decision),
        CliOutcome::Status(status) => serde_json::to_string(status),
        CliOutcome::History(report) => serde_json::to_string(report),
        CliOutcome::Log(report) => serde_json::to_string(report),
        CliOutcome::NoSuchWatchEvent(seq) => serde_json::to_string(seq),
        CliOutcome::Inbox(report) => serde_json::to_string(report),
        CliOutcome::Wait { watched, report } => {
            serde_json::to_string(&serde_json::json!({ "watched": watched, "report": report }))
        }
        CliOutcome::Daemon(outcome) => serde_json::to_string(outcome),
        CliOutcome::Clean(report) | CliOutcome::CleanCancelled { report, .. } => {
            serde_json::to_string(report)
        }
        CliOutcome::Worktrees(report) | CliOutcome::WorktreesCancelled { report, .. } => {
            serde_json::to_string(report)
        }
        CliOutcome::Keep(declaration) => serde_json::to_string(declaration),
        CliOutcome::Unkeep(report) => serde_json::to_string(report),
        CliOutcome::ServiceInstall(report) => serde_json::to_string(report),
        CliOutcome::ServiceUninstall(report) => serde_json::to_string(report),
        CliOutcome::ServiceStatus(state) => serde_json::to_string(state),
        CliOutcome::ConfigShow(lines) => serde_json::to_string(lines.as_slice()),
        CliOutcome::ConfigShowDaemon(shown) => serde_json::to_string(shown),
    };
    json.map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum LeaseExpiryDto {
    OwnerGone,
    OwnerReplaced,
    HeartbeatOverdue,
}

impl From<LeaseExpiry> for LeaseExpiryDto {
    fn from(expiry: LeaseExpiry) -> Self {
        match expiry {
            LeaseExpiry::OwnerGone => Self::OwnerGone,
            LeaseExpiry::OwnerReplaced => Self::OwnerReplaced,
            LeaseExpiry::HeartbeatOverdue => Self::HeartbeatOverdue,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::cli) enum WaitReasonDto {
    NoFreeSlot { holders: Vec<String> },
    BehindOthers,
    NoCapableLane,
    LaneOff,
    WorkspaceBeingCleaned,
    ResourcesShort,
    ResourcesUnknown,
    BurstSettling { until_micros: i64 },
}

impl From<&WaitReason> for WaitReasonDto {
    fn from(reason: &WaitReason) -> Self {
        match reason {
            WaitReason::NoFreeSlot { holders } => Self::NoFreeSlot {
                holders: holders.iter().map(ToString::to_string).collect(),
            },
            WaitReason::BehindOthers => Self::BehindOthers,
            WaitReason::NoCapableLane => Self::NoCapableLane,
            WaitReason::LaneOff => Self::LaneOff,
            WaitReason::WorkspaceBeingCleaned => Self::WorkspaceBeingCleaned,
            WaitReason::ResourcesShort => Self::ResourcesShort,
            WaitReason::ResourcesUnknown => Self::ResourcesUnknown,
            WaitReason::BurstSettling { until } => Self::BurstSettling {
                until_micros: until.as_micros(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_for_memory_or_swap_is_written_by_its_kind() {
        let short = serde_json::to_value(WaitReasonDto::from(&WaitReason::ResourcesShort)).unwrap();
        assert_eq!(short, serde_json::json!({ "kind": "resources_short" }));
        let unknown =
            serde_json::to_value(WaitReasonDto::from(&WaitReason::ResourcesUnknown)).unwrap();
        assert_eq!(unknown, serde_json::json!({ "kind": "resources_unknown" }));
        let settling = serde_json::to_value(WaitReasonDto::from(&WaitReason::BurstSettling {
            until: lanectl::domain::time::Timestamp::from_micros(1_700_000_060_000_000),
        }))
        .unwrap();
        assert_eq!(
            settling,
            serde_json::json!({ "kind": "burst_settling", "until_micros": 1_700_000_060_000_000_i64 })
        );
    }

    #[test]
    fn help_has_no_json_form() {
        assert_eq!(to_json(&CliOutcome::Help("usage".into())).unwrap(), None);
    }
}
