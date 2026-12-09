//! The shape of `--json`: one serializable type per command, mapped from the
//! use case's result.
//!
//! The domain's types carry no serde. What a script reads is these types, so
//! changing the JSON is a change here and the domain is untouched. The result
//! of `status` is held as its type, [`StatusDto`], from the moment it is made:
//! the JSON is it written, its text is drawn from it
//! ([`status_text`](super::text::status_text)), and it is also read back from
//! the JSON (it derives `Deserialize` and `JsonSchema`), so the text a JSON
//! that was read back gives is the text of the report it was written from (see
//! [`report`] for the keys that carry what the text says). The name of the
//! variant of a result is the value of its `"outcome"` field:
//!
//! ```text
//!   {"outcome":"granted","lease":"<uuid>"}
//!   {"outcome":"busy","ahead":0,"reason":{"kind":"no_free_slot","holders":["alpha"]}}
//!   {"outcome":"ran","child":{"state":"exited","code":7}}
//!   {"outcome":"cancelled","reason":{"kind":"timeout"}}
//!   {"outcome":"released","lease":"<uuid>"}
//!   {"outcome":"status","lanes":[..],"expiring":[..],"waiting":[..],"cleaning":[..],"keeps":[..],
//!    "daemon":{"state":"running","pid":4242,"started_at_micros":..,"beat_at_micros":..,"settings":{"from":"daemon"}},
//!    "guard":{"mode":"shadow","current":true,"strays":[..],"recently_cleared":[..],"loads":[..]},
//!    "health":{"current":true,"watched":[{"kind":"disk","path":"/","state":"ok","probe":{"state":"readable"}}]}}
//!   {"outcome":"history","jobs":[..],"count":2,"oldest_queued_at_micros":0}
//!   {"outcome":"log","lines":[{"source":"job","at_micros":0,"job":"<uuid>","kind":"job_queued","detail":null},..]}
//!   {"outcome":"ended","jobs":[..]}   {"outcome":"nothing_to_wait_for","job":{..}}   {"outcome":"unknown"}
//!   {"outcome":"stopped","reason":{"kind":"timeout"},"live":1}
//!   {"outcome":"daemon_finished"}
//!   {"outcome":"daemon_abandoned"}
//!   {"outcome":"daemon_already_running","state_dir":".."}
//!   {"outcome":"clean","mode":"dry_run","workspaces":[{"workspace":"..","removed":[{"recipe":"cargo","dir":"target","bytes":0}],"kept":[{"kind":"workspace","reason":"recently_used"}]}]}
//!   {"outcome":"clean",..,"kept":[{"kind":"workspace","reason":"declared","keep":{"origin":"declared","id":"<uuid>","path":"..","owner":"..","at_micros":0,"until_micros":null}}]}
//!   {"outcome":"clean",..,"kept":[{"kind":"workspace","reason":"keep_unknown","keep":{"origin":"settings","path":".."}}]}
//!   {"outcome":"kept","keep":{"origin":"declared","id":"<uuid>","path":"..","owner":"..","at_micros":0,"until_micros":null},"replaced":null}
//!   {"outcome":"unkept","path":"..","owner":"..","removed":null,"standing":[{"origin":"settings","path":".."}]}
//!   {"outcome":"config","settings":[{"key":"..","value":..,"origin":".."}]}
//!   {"outcome":"service_installed","file":"..","before":"nothing"}
//!   {"outcome":"service_install_plan","steps":[{"step":"write_file","path":"..","content":".."},
//!    {"step":"run","program":"launchctl","arguments":[".."],"absent":[{"exit":{"kind":"code","code":113},"stderr_contains":null}]}]}
//!   {"outcome":"service_uninstalled","file":".."}
//!   {"outcome":"service_not_installed"}
//!   {"outcome":"service_uninstall_plan","steps":[..]}
//!   {"outcome":"service_status","state":"installed","file":"..","run":{"state":"running","pid":123},"definition":"current"}
//!
//!   dto.rs          to_json, and the reasons several results share
//!   dto/results     run, acquire, release, heartbeat
//!   dto/report      status, config show
//!   dto/history     history, log, inbox, wait
//!   dto/clean       clean, and the holds of status
//!   dto/keep        keep, unkeep, and a keep wherever it is shown
//!   dto/daemon      daemon, and the daemon's part of status
//!   dto/guard       the guard's part of status
//!   dto/health      the health check's part of status
//!   dto/service     service install, uninstall, status
//! ```
//!
//! # Invariants
//!
//! - Every JSON object printed has an `"outcome"` field first.
//! - Times are microseconds since the Unix epoch in fields ending in
//!   `_micros`; lengths of time in settings are seconds.
//! - A cause is the list of messages from the failure down to its root cause.
//! - The JSON describes the result only. The exit code is not part of it: it
//!   is decided by [`exit_code`](super::exit::exit_code) and given to the
//!   shell.
//! - The JSON of `status` read back and written again is the same text, and
//!   the text drawn from it is the same.

pub(in crate::cli) mod clean;
pub(in crate::cli) mod daemon;
pub(in crate::cli) mod guard;
pub(in crate::cli) mod health;
mod history;
pub(in crate::cli) mod keep;
pub(in crate::cli) mod report;
mod results;
mod service;
mod worktrees;

use lanectl::app::{WaitEnd, WaiterGone};
use lanectl::domain::job::{Signal, WaiterExpiry};
use lanectl::domain::lease::{LeaseEnd, LeaseExpiry};
use lanectl::domain::queue::WaitReason;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use self::clean::CleanDto;
use self::daemon::DaemonDto;
use self::history::{HistoryDto, InboxDto, LogDto, NoSuchEventDto, WaitDto};
use self::keep::{KeptDto, UnkeptDto};
pub(in crate::cli) use self::report::StatusDto;
use self::report::{ConfigDto, DaemonConfigDto};
use self::results::{AcquireDto, HeartbeatDto, ReleaseDto, RunDto};
use self::service::{ServiceInstallDto, ServiceStatusDto, ServiceUninstallDto};
use self::worktrees::WorktreesDto;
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
        CliOutcome::Run(report) => serde_json::to_string(&RunDto::from(report)),
        CliOutcome::Acquire(report) => serde_json::to_string(&AcquireDto::from(report)),
        CliOutcome::Release(decision) => serde_json::to_string(&ReleaseDto::from(decision)),
        CliOutcome::Heartbeat(decision) => serde_json::to_string(&HeartbeatDto::from(decision)),
        CliOutcome::Status(status) => serde_json::to_string(status),
        CliOutcome::History(report) => serde_json::to_string(&HistoryDto::from(report)),
        CliOutcome::Log(report) => serde_json::to_string(&LogDto::from(report)),
        CliOutcome::NoSuchWatchEvent(seq) => serde_json::to_string(&NoSuchEventDto::from(*seq)),
        CliOutcome::Inbox(report) => serde_json::to_string(&InboxDto::from(report)),
        CliOutcome::Wait { report, .. } => serde_json::to_string(&WaitDto::from(report)),
        CliOutcome::Daemon(outcome) => serde_json::to_string(&DaemonDto::from(outcome)),
        CliOutcome::Clean(report) | CliOutcome::CleanCancelled { report, .. } => {
            serde_json::to_string(&CleanDto::from(report))
        }
        CliOutcome::Worktrees(report) | CliOutcome::WorktreesCancelled { report, .. } => {
            serde_json::to_string(&WorktreesDto::from(report))
        }
        CliOutcome::Keep(declaration) => serde_json::to_string(&KeptDto::from(declaration)),
        CliOutcome::Unkeep(report) => serde_json::to_string(&UnkeptDto::from(report)),
        CliOutcome::ServiceInstall(report) => {
            serde_json::to_string(&ServiceInstallDto::from(report))
        }
        CliOutcome::ServiceUninstall(report) => {
            serde_json::to_string(&ServiceUninstallDto::from(report))
        }
        CliOutcome::ServiceStatus(state) => serde_json::to_string(&ServiceStatusDto::from(state)),
        CliOutcome::ConfigShow(lines) => serde_json::to_string(&ConfigDto::from(lines.as_slice())),
        CliOutcome::ConfigShowDaemon(shown) => serde_json::to_string(&DaemonConfigDto::from(shown)),
    };
    json.map(Some)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SignalDto {
    Interrupt,
    Terminate,
    Hangup,
}

impl From<Signal> for SignalDto {
    fn from(signal: Signal) -> Self {
        match signal {
            Signal::Interrupt => Self::Interrupt,
            Signal::Terminate => Self::Terminate,
            Signal::Hangup => Self::Hangup,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum WaitEndDto {
    Timeout,
    Signal { signal: SignalDto },
}

impl From<WaitEnd> for WaitEndDto {
    fn from(end: WaitEnd) -> Self {
        match end {
            WaitEnd::Timeout => Self::Timeout,
            WaitEnd::Signal(signal) => Self::Signal {
                signal: signal.into(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum WaiterExpiryDto {
    OwnerGone,
    OwnerReplaced,
    SeenStale,
}

impl From<WaiterExpiry> for WaiterExpiryDto {
    fn from(expiry: WaiterExpiry) -> Self {
        match expiry {
            WaiterExpiry::OwnerGone => Self::OwnerGone,
            WaiterExpiry::OwnerReplaced => Self::OwnerReplaced,
            WaiterExpiry::SeenStale => Self::SeenStale,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum GoneDto {
    Dropped { why: WaiterExpiryDto },
    NotFound,
}

impl From<WaiterGone> for GoneDto {
    fn from(gone: WaiterGone) -> Self {
        match gone {
            WaiterGone::Dropped(why) => Self::Dropped { why: why.into() },
            WaiterGone::NotFound => Self::NotFound,
        }
    }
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

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum LeaseEndDto {
    Finished,
    Released,
    Expired { why: LeaseExpiryDto },
}

impl From<LeaseEnd> for LeaseEndDto {
    fn from(end: LeaseEnd) -> Self {
        match end {
            LeaseEnd::Finished => Self::Finished,
            LeaseEnd::Released => Self::Released,
            LeaseEnd::Expired(why) => Self::Expired { why: why.into() },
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

    /// The JSON an outcome prints, parsed.
    pub(super) fn json_of(outcome: CliOutcome) -> serde_json::Value {
        let text = to_json(&outcome).unwrap().unwrap();
        serde_json::from_str(&text).unwrap()
    }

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
