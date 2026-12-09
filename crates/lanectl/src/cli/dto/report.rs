//! The JSON of `status` and `config show`.
//!
//! ```text
//!   StatusReport ──From──> StatusDto ──serde──> the JSON of `status --json`
//!                              │  ^
//!                              │  └──serde── the JSON a client reads back
//!                              └──> text::status_text ──> the text of `status`
//! ```
//!
//! [`StatusDto`] is the one form `status` is shown from: the JSON is it
//! written, and the text is drawn from it (by the command that made the report,
//! or by one that read the JSON back). So it is read back as well as written,
//! and it carries what the text says that the use case decided, not only the
//! values the decision was made from:
//!
//! - see the modules of the guard's and the health check's parts for theirs
//!   (`root_started_at_micros`, `stale`).
//!
//! # Invariants
//!
//! - What `status --json` prints for a report is the same before and after the
//!   keys above were added, but for them; each is left out where it says
//!   nothing.
//! - Writing a [`StatusDto`], reading it back and writing it again gives the
//!   same text, and the text drawn from what was read back is the text drawn
//!   from what was written.

use std::collections::BTreeMap;

use lanectl::app::{ExpiringLease, LaneStatus, StatusReport, WaitingEntry};
use lanectl::domain::job::{JobState, Work, WorkKind};
use lanectl::domain::lane::{LaneKind, Slot};
use lanectl::domain::lease::ActiveLease;
use lanectl::domain::queue::{HoldLimit, Placement};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::clean::CleaningDto;
use super::daemon::DaemonStateDto;
use super::guard::GuardDto;
use super::health::HealthDto;
use super::keep::KeepDto;
use super::{LeaseExpiryDto, WaitReasonDto};

/// Whether lanectl runs the work of a job (`command`) or its requester does
/// (`manual`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum WorkKindDto {
    Command,
    Manual,
}

impl From<WorkKind> for WorkKindDto {
    fn from(kind: WorkKind) -> Self {
        match kind {
            WorkKind::Command => Self::Command,
            WorkKind::Manual => Self::Manual,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::cli) enum WorkDto {
    Command { program: String, args: Vec<String> },
    Manual { what: String },
}

impl From<&Work> for WorkDto {
    fn from(work: &Work) -> Self {
        match work {
            Work::Command(line) => Self::Command {
                program: line.program().to_owned(),
                args: line.args().to_vec(),
            },
            Work::Manual { what } => Self::Manual { what: what.clone() },
        }
    }
}

/// The slot of a lease granted above the capacity: `burst`. A lease within the
/// capacity has no slot written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum SlotDto {
    Burst,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct LeaseDto {
    pub(in crate::cli) lease: String,
    pub(in crate::cli) owner: String,
    pub(in crate::cli) class: String,
    pub(in crate::cli) work: WorkKindDto,
    pub(in crate::cli) granted_at_micros: i64,
    pub(in crate::cli) heartbeat_at_micros: i64,
    /// `burst` for a lease granted above the capacity; left out for one
    /// within it, so such a lease is written as it always was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) slot: Option<SlotDto>,
    /// How long a run may hold the slot, from its grant: the daemon writes it
    /// for each run it keeps; left out for a manual lease, and when the store
    /// was read without the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) max_hold: Option<MaxHoldDto>,
}

/// The limit of a run's hold: seconds, or none.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::cli) enum MaxHoldDto {
    Within { secs: f64 },
    Unlimited,
}

impl From<HoldLimit> for MaxHoldDto {
    fn from(limit: HoldLimit) -> Self {
        match limit {
            HoldLimit::Within(span) => Self::Within {
                secs: span.as_micros() as f64 / 1_000_000.0,
            },
            HoldLimit::Unlimited => Self::Unlimited,
        }
    }
}

impl StatusDto {
    /// The status with the limit of each lease that `limit_of` knows.
    pub(in crate::cli) fn with_limits(
        mut self,
        limit_of: impl Fn(&str) -> Option<HoldLimit>,
    ) -> Self {
        let Self::Status { lanes, .. } = &mut self;
        for lease in lanes.iter_mut().flat_map(|lane| lane.leases.iter_mut()) {
            lease.max_hold = limit_of(&lease.lease).map(MaxHoldDto::from);
        }
        self
    }
}

impl LeaseDto {
    /// `lease`, granted in `slot`.
    fn of(lease: &ActiveLease, slot: Slot) -> Self {
        Self {
            lease: lease.id().to_string(),
            owner: lease.holder().name().to_string(),
            class: lease.class().to_string(),
            work: lease.kind().into(),
            granted_at_micros: lease.granted_at().as_micros(),
            heartbeat_at_micros: lease.heartbeat_at().as_micros(),
            slot: match slot {
                Slot::Capacity => None,
                Slot::Burst => Some(SlotDto::Burst),
            },
            max_hold: None,
        }
    }
}

impl From<&ActiveLease> for LeaseDto {
    /// A lease whose slot is not known here (one the next command reclaims)
    /// is written as one within the capacity.
    fn from(lease: &ActiveLease) -> Self {
        Self::of(lease, Slot::Capacity)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum LaneKindDto {
    Local,
    Ssh,
    CiRunner,
    ManagedEnv,
}

impl From<LaneKind> for LaneKindDto {
    fn from(kind: LaneKind) -> Self {
        match kind {
            LaneKind::Local => Self::Local,
            LaneKind::Ssh => Self::Ssh,
            LaneKind::CiRunner => Self::CiRunner,
            LaneKind::ManagedEnv => Self::ManagedEnv,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct LaneDto {
    pub(in crate::cli) name: String,
    pub(in crate::cli) kind: LaneKindDto,
    pub(in crate::cli) capacities: BTreeMap<String, u32>,
    /// Left out when no burst is written, so a lane without one is written as
    /// it always was.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(in crate::cli) bursts: BTreeMap<String, u32>,
    pub(in crate::cli) leases: Vec<LeaseDto>,
}

impl From<&LaneStatus> for LaneDto {
    fn from(lane: &LaneStatus) -> Self {
        Self {
            name: lane.name.to_string(),
            kind: lane.kind.into(),
            capacities: lane
                .capacities
                .iter()
                .map(|(class, capacity)| (class.to_string(), capacity.get()))
                .collect(),
            bursts: lane
                .bursts
                .iter()
                .map(|(class, burst)| (class.to_string(), burst.get()))
                .collect(),
            leases: lane
                .leases
                .iter()
                .map(|lease| {
                    let slot = if lane.burst_leases.contains(&lease.id()) {
                        Slot::Burst
                    } else {
                        Slot::Capacity
                    };
                    LeaseDto::of(lease, slot)
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct ExpiringDto {
    pub(in crate::cli) lane: String,
    pub(in crate::cli) reason: LeaseExpiryDto,
    #[serde(flatten)]
    pub(in crate::cli) lease: LeaseDto,
}

impl From<&ExpiringLease> for ExpiringDto {
    fn from(expiring: &ExpiringLease) -> Self {
        Self {
            lane: expiring.lease.lane().to_string(),
            reason: expiring.reason.into(),
            lease: (&expiring.lease).into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::cli) enum PlacementDto {
    Open { lane: String },
    Burst { lane: String },
    Waiting { ahead: usize, reason: WaitReasonDto },
}

impl From<&Placement> for PlacementDto {
    fn from(placement: &Placement) -> Self {
        match placement {
            Placement::Open { lane } => Self::Open {
                lane: lane.to_string(),
            },
            Placement::Burst { lane } => Self::Burst {
                lane: lane.to_string(),
            },
            Placement::Waiting { ahead, reason } => Self::Waiting {
                ahead: *ahead,
                reason: reason.into(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct WaitingDto {
    pub(in crate::cli) job: String,
    pub(in crate::cli) owner: String,
    pub(in crate::cli) class: String,
    pub(in crate::cli) priority: i8,
    pub(in crate::cli) work: WorkDto,
    pub(in crate::cli) queued_at_micros: Option<i64>,
    pub(in crate::cli) placement: PlacementDto,
}

impl From<&WaitingEntry> for WaitingDto {
    fn from(entry: &WaitingEntry) -> Self {
        let job = &entry.job;
        let queued_at_micros = match job.state() {
            JobState::Queued { queued_at, .. } => Some(queued_at.as_micros()),
            _ => None,
        };
        Self {
            job: job.id().to_string(),
            owner: job.owner().name().to_string(),
            class: job.class().to_string(),
            priority: job.priority().get(),
            work: job.work().into(),
            queued_at_micros,
            placement: (&entry.placement).into(),
        }
    }
}

/// The JSON of `status`, and the one form its text is drawn from
/// ([`status_text`](crate::cli::text::status_text)). It is read back from the
/// JSON as well as written to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(in crate::cli) enum StatusDto {
    Status {
        lanes: Vec<LaneDto>,
        expiring: Vec<ExpiringDto>,
        waiting: Vec<WaitingDto>,
        cleaning: Vec<CleaningDto>,
        keeps: Vec<KeepDto>,
        daemon: DaemonStateDto,
        guard: GuardDto,
        health: HealthDto,
    },
}

impl From<&StatusReport> for StatusDto {
    fn from(report: &StatusReport) -> Self {
        Self::Status {
            lanes: report.lanes.iter().map(LaneDto::from).collect(),
            expiring: report.expiring.iter().map(ExpiringDto::from).collect(),
            waiting: report.waiting.iter().map(WaitingDto::from).collect(),
            cleaning: report.cleanings.iter().map(CleaningDto::from).collect(),
            keeps: report.keeps.iter().map(KeepDto::from).collect(),
            daemon: DaemonStateDto::of(&report.daemon),
            guard: (&report.guard).into(),
            health: (&report.health).into(),
        }
    }
}
