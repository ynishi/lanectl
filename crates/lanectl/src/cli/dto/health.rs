//! The JSON of the health check's part of `status`.
//!
//! ```text
//!   WatchedStatus ──> { "kind", ["name"], ["path"] ──Subject──, "state", ["since_micros", "level"] ──GaugeView──, "probe" }
//!   WaitingReaction ──> { "resource", "do", ["argv"], "why", "since_micros" }   (listed under "waiting", only when some wait)
//!   ScheduleStatus  ──> { "name", "state", ... ──ScheduleView── }               (listed under "schedules", only when some is written)
//!                       not_seen | scheduled + "next_micros" | due + "since_micros", ["why", "why_since_micros"]
//!   HealthStatus    ──> { "current", ["stale"], "watched", ["waiting"], ["schedules"], ["census"] }
//! ```
//!
//! Each field that only some resources have is a field of a variant, so it is
//! present exactly when the variant has it: `path` for the disk,
//! `since_micros` for a resource that is short. `name` is the name of a disk
//! that was added (`disk:data`) or of a group of processes (`processes:java`,
//! whose `kind` is `processes`) and `level` the name of a level after the
//! first (`critical`); both are left out otherwise, so the output for what was
//! watched before disks could be added and levels existed has no new field.
//! `resource` of a waiting reaction is the name of the resource, and of its
//! level when that is not the first.
//!
//! The part is read back as well as written: the text of `status` is drawn
//! from it. So it also carries `stale`, true when the states are from the
//! daemon's last round and not current
//! ([`HealthStatus::is_stale`](lanectl::app::HealthStatus::is_stale) decides
//! it); it is left out when false, so a report that is not stale is written as
//! it was before.

use lanectl::app::{
    CensusView, HealthStatus, ScheduleStatus, ScheduleView, WaitingReaction, WatchedStatus,
};
use lanectl::domain::census::WithheldWhy;
use lanectl::domain::health::{
    DiskSlot, DoKind, GaugeKind, GaugeView, Level, ProbeView, ReactionWhat, SkipKind, Subject,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Whether a resource can be read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(in crate::cli) enum ProbeDto {
    Readable,
    Failing { since_micros: i64 },
}

impl From<ProbeView> for ProbeDto {
    fn from(view: ProbeView) -> Self {
        match view {
            ProbeView::Readable => Self::Readable,
            ProbeView::Failing { since } => Self::Failing {
                since_micros: since.as_micros(),
            },
        }
    }
}

/// A level of a rule, as the settings name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum LevelDto {
    Warning,
    Critical,
}

impl From<Level> for LevelDto {
    fn from(level: Level) -> Self {
        match level {
            Level::Warning => Self::Warning,
            Level::Critical => Self::Critical,
        }
    }
}

/// The level a shortage is shown at, left out for the first level, so what
/// was shown before levels existed is shown as it was.
fn level_of(level: Level) -> Option<LevelDto> {
    (!level.is_first()).then(|| level.into())
}

/// Where a resource stands: `not_read`, `ok`, `pending` (short, not yet
/// reported) or `alerting` (short, reported), with the level when it is not
/// the first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(in crate::cli) enum GaugeDto {
    NotRead,
    Ok,
    Pending {
        since_micros: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<LevelDto>,
    },
    Alerting {
        since_micros: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<LevelDto>,
    },
}

impl From<GaugeView> for GaugeDto {
    fn from(view: GaugeView) -> Self {
        match view {
            GaugeView::NotRead => Self::NotRead,
            GaugeView::Ok => Self::Ok,
            GaugeView::Short {
                level,
                since,
                reported: false,
            } => Self::Pending {
                since_micros: since.as_micros(),
                level: level_of(level),
            },
            GaugeView::Short {
                level,
                since,
                reported: true,
            } => Self::Alerting {
                since_micros: since.as_micros(),
                level: level_of(level),
            },
        }
    }
}

/// What is watched, beyond its kind: the disk's path, and its name when it
/// was added, the name of a group, and nothing for the others. `name` is the
/// whole name of the resource (`disk:data`, `processes:java`); a resource
/// without one is named by its kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub(in crate::cli) enum SubjectDto {
    Disk {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        path: String,
    },
    Group {
        name: String,
    },
    Machine {},
}

impl From<&Subject> for SubjectDto {
    fn from(subject: &Subject) -> Self {
        match subject {
            Subject::Disk { slot, path } => Self::Disk {
                name: match slot {
                    DiskSlot::Main => None,
                    DiskSlot::Named(_) => Some(subject.id().name()),
                },
                path: path.clone(),
            },
            Subject::Processes { .. } => Self::Group {
                name: subject.id().name(),
            },
            Subject::Memory | Subject::Swap => Self::Machine {},
        }
    }
}

/// The kind of a watched resource, as the settings name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum GaugeKindDto {
    Disk,
    Memory,
    Swap,
    Processes,
}

impl From<GaugeKind> for GaugeKindDto {
    fn from(kind: GaugeKind) -> Self {
        match kind {
            GaugeKind::DiskFree => Self::Disk,
            GaugeKind::MemoryAvailable => Self::Memory,
            GaugeKind::SwapUsed => Self::Swap,
            GaugeKind::ProcessMemory => Self::Processes,
        }
    }
}

/// One watched resource.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct WatchedDto {
    pub(in crate::cli) kind: GaugeKindDto,
    #[serde(flatten)]
    pub(in crate::cli) subject: SubjectDto,
    #[serde(flatten)]
    pub(in crate::cli) gauge: GaugeDto,
    pub(in crate::cli) probe: ProbeDto,
}

impl From<&WatchedStatus> for WatchedDto {
    fn from(watched: &WatchedStatus) -> Self {
        Self {
            kind: watched.subject.id().kind().into(),
            subject: (&watched.subject).into(),
            gauge: watched.gauge.into(),
            probe: watched.probe.into(),
        }
    }
}

/// What a reaction does, as the settings name it: `command`, `clean`,
/// `worktrees` or `census`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum DoKindDto {
    Command,
    Clean,
    Worktrees,
    Census,
}

impl From<DoKind> for DoKindDto {
    fn from(kind: DoKind) -> Self {
        match kind {
            DoKind::Command => Self::Command,
            DoKind::Clean => Self::Clean,
            DoKind::Worktrees => Self::Worktrees,
            DoKind::Census => Self::Census,
        }
    }
}

/// The kind of reason that keeps a reaction from running (`SkipKind`'s name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum SkipKindDto {
    TooSoon,
    Leases,
    Waiting,
    Cleaning,
    BuildsRunning,
    BuildsUnknown,
}

impl From<SkipKind> for SkipKindDto {
    fn from(kind: SkipKind) -> Self {
        match kind {
            SkipKind::TooSoon => Self::TooSoon,
            SkipKind::Leases => Self::Leases,
            SkipKind::Waiting => Self::Waiting,
            SkipKind::Cleaning => Self::Cleaning,
            SkipKind::BuildsRunning => Self::BuildsRunning,
            SkipKind::BuildsUnknown => Self::BuildsUnknown,
        }
    }
}

/// A reaction of an alert that waits: the resource, what it does (`do` is
/// `command` with its `argv`, or `clean` without one), the kind of reason that
/// keeps it (`SkipKind`'s name) and since when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct WaitingDto {
    pub(in crate::cli) resource: String,
    #[serde(rename = "do")]
    pub(in crate::cli) action: DoKindDto,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::cli) argv: Vec<String>,
    pub(in crate::cli) why: SkipKindDto,
    pub(in crate::cli) since_micros: i64,
}

impl From<&WaitingReaction> for WaitingDto {
    fn from(waiting: &WaitingReaction) -> Self {
        let argv = match &waiting.what {
            ReactionWhat::Command(line) => line.words(),
            ReactionWhat::Clean | ReactionWhat::Census | ReactionWhat::Worktrees(_) => Vec::new(),
        };
        Self {
            resource: waiting.alarm.name(),
            action: waiting.what.kind().into(),
            argv,
            why: waiting.why.into(),
            since_micros: waiting.since.as_micros(),
        }
    }
}

/// Where a schedule stands: `not_seen` (no daemon has found it yet),
/// `scheduled` (not due before `next_micros`) or `due` (due since
/// `since_micros` and not started; `why` is the kind of reason that keeps it,
/// `SkipKind`'s name, and `why_since_micros` since when, when its record says
/// so).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(in crate::cli) enum ScheduleStateDto {
    NotSeen,
    Scheduled {
        next_micros: i64,
    },
    Due {
        since_micros: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<SkipKindDto>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why_since_micros: Option<i64>,
    },
}

impl From<ScheduleView> for ScheduleStateDto {
    fn from(view: ScheduleView) -> Self {
        match view {
            ScheduleView::NotSeen => Self::NotSeen,
            ScheduleView::Next(at) => Self::Scheduled {
                next_micros: at.as_micros(),
            },
            ScheduleView::Overdue { since, waiting } => Self::Due {
                since_micros: since.as_micros(),
                why: waiting.map(|waiting| waiting.kind.into()),
                why_since_micros: waiting.map(|waiting| waiting.since.as_micros()),
            },
        }
    }
}

/// One schedule of the settings and where it stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct ScheduleDto {
    pub(in crate::cli) name: String,
    #[serde(flatten)]
    pub(in crate::cli) state: ScheduleStateDto,
}

impl From<&ScheduleStatus> for ScheduleDto {
    fn from(schedule: &ScheduleStatus) -> Self {
        Self {
            name: schedule.name.as_str().to_owned(),
            state: schedule.view.into(),
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The health check's part of `status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct HealthDto {
    /// False when the daemon is not running (or not known to be), so the
    /// states are from its last round.
    pub(in crate::cli) current: bool,
    /// True when the states shown are from the daemon's last round: it is not
    /// running and something was read. Left out when false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(in crate::cli) stale: bool,
    pub(in crate::cli) watched: Vec<WatchedDto>,
    /// The reactions of an alert that wait; left out when none does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::cli) waiting: Vec<WaitingDto>,
    /// The schedules of the settings; left out when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::cli) schedules: Vec<ScheduleDto>,
    /// What the last census found; left out when `[census]` is not written or
    /// no census has run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) census: Option<CensusDto>,
}

/// What the last census found, as `status` shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct CensusDto {
    pub(in crate::cli) at_micros: i64,
    /// Directories under no root of the ledger, the largest first.
    pub(in crate::cli) unaccounted: Vec<UnaccountedDto>,
    /// Holdings a listed directory is placed in that the ledger does not have.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::cli) stale: Vec<String>,
    /// Directories the census could not tell.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::cli) incomplete: Vec<String>,
    /// Directories the census did not look at, or not at all of, because it
    /// must not; not a read that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::cli) withheld: Vec<WithheldDto>,
    /// Directories whose sizes did not add up.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::cli) mismatch: Vec<MismatchDto>,
    /// The holdings warned about now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::cli) warned: Vec<WarnedDto>,
}

/// A directory under no root of the ledger.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct UnaccountedDto {
    pub(in crate::cli) dir: String,
    pub(in crate::cli) residual_bytes: u64,
}

/// A directory the census did not look at, or not at all of, and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct WithheldDto {
    pub(in crate::cli) dir: String,
    pub(in crate::cli) why: WithheldWhyDto,
}

/// Why the census did not look: `protected` (a place the operating system
/// protects, not entered), `short_of_protected` (a protected place is in it, so
/// its size leaves that out) or `home_unknown` (a scan root not walked, as the
/// home directory is not known).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum WithheldWhyDto {
    Protected,
    ShortOfProtected,
    HomeUnknown,
}

impl From<WithheldWhy> for WithheldWhyDto {
    fn from(why: WithheldWhy) -> Self {
        match why {
            WithheldWhy::Protected => Self::Protected,
            WithheldWhy::ShortOfProtected => Self::ShortOfProtected,
            WithheldWhy::HomeUnknown => Self::HomeUnknown,
        }
    }
}

/// A directory whose sizes did not add up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct MismatchDto {
    pub(in crate::cli) dir: String,
    pub(in crate::cli) size_bytes: u64,
    pub(in crate::cli) explained_bytes: u64,
}

/// A holding warned about, and since when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct WarnedDto {
    pub(in crate::cli) holding: String,
    pub(in crate::cli) since_micros: i64,
}

impl From<&CensusView> for CensusDto {
    fn from(census: &CensusView) -> Self {
        Self {
            at_micros: census.at.as_micros(),
            unaccounted: census
                .unaccounted
                .iter()
                .map(|found| UnaccountedDto {
                    dir: found.dir.to_string(),
                    residual_bytes: found.residual.get(),
                })
                .collect(),
            stale: census.stale.iter().map(ToString::to_string).collect(),
            incomplete: census.incomplete.iter().map(ToString::to_string).collect(),
            withheld: census
                .withheld
                .iter()
                .map(|found| WithheldDto {
                    dir: found.dir.to_string(),
                    why: found.why.into(),
                })
                .collect(),
            mismatch: census
                .mismatch
                .iter()
                .map(|found| MismatchDto {
                    dir: found.dir.to_string(),
                    size_bytes: found.size.get(),
                    explained_bytes: found.explained.get(),
                })
                .collect(),
            warned: census
                .warned
                .iter()
                .map(|(holding, since)| WarnedDto {
                    holding: holding.to_string(),
                    since_micros: since.as_micros(),
                })
                .collect(),
        }
    }
}

impl From<&HealthStatus> for HealthDto {
    fn from(health: &HealthStatus) -> Self {
        Self {
            current: health.current,
            stale: health.is_stale(),
            watched: health.watched.iter().map(WatchedDto::from).collect(),
            waiting: health.waiting.iter().map(WaitingDto::from).collect(),
            schedules: health.schedules.iter().map(ScheduleDto::from).collect(),
            census: health.census.as_ref().map(CensusDto::from),
        }
    }
}
