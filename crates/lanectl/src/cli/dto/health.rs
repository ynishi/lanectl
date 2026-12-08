//! The JSON of the health check's part of `status`.
//!
//! ```text
//!   WatchedStatus ──> { "kind", ["name"], ["path"] ──Subject──, "state", ["since_micros", "level"] ──GaugeView──, "probe" }
//!   WaitingReaction ──> { "resource", "do", ["argv"], "why", "since_micros" }   (listed under "waiting", only when some wait)
//!   ScheduleStatus  ──> { "name", "state", ... ──ScheduleView── }               (listed under "schedules", only when some is written)
//!                       not_seen | scheduled + "next_micros" | due + "since_micros", ["why", "why_since_micros"]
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

use lanectl::app::{
    CensusView, HealthStatus, ScheduleStatus, ScheduleView, WaitingReaction, WatchedStatus,
};
use lanectl::domain::census::WithheldWhy;
use lanectl::domain::health::{DiskSlot, GaugeView, Level, ProbeView, ReactionWhat, Subject};
use serde::Serialize;

/// Whether a resource can be read.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum ProbeDto {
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

/// The name of the level a shortage is shown at, left out for the first level,
/// so what was shown before levels existed is shown as it was.
fn level_name(level: Level) -> Option<&'static str> {
    (!level.is_first()).then(|| level.name())
}

/// Where a resource stands: `not_read`, `ok`, `pending` (short, not yet
/// reported) or `alerting` (short, reported), with the level when it is not
/// the first.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum GaugeDto {
    NotRead,
    Ok,
    Pending {
        since_micros: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        level: Option<&'static str>,
    },
    Alerting {
        since_micros: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        level: Option<&'static str>,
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
                level: level_name(level),
            },
            GaugeView::Short {
                level,
                since,
                reported: true,
            } => Self::Alerting {
                since_micros: since.as_micros(),
                level: level_name(level),
            },
        }
    }
}

/// What is watched, beyond its kind: the disk's path, and its name when it
/// was added, and nothing for the others.
#[derive(Debug, Serialize)]
#[serde(untagged)]
enum SubjectDto {
    Disk {
        #[serde(skip_serializing_if = "Option::is_none")]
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

/// One watched resource.
#[derive(Debug, Serialize)]
struct WatchedDto {
    kind: &'static str,
    #[serde(flatten)]
    subject: SubjectDto,
    #[serde(flatten)]
    gauge: GaugeDto,
    probe: ProbeDto,
}

impl From<&WatchedStatus> for WatchedDto {
    fn from(watched: &WatchedStatus) -> Self {
        Self {
            kind: watched.subject.id().kind().name(),
            subject: (&watched.subject).into(),
            gauge: watched.gauge.into(),
            probe: watched.probe.into(),
        }
    }
}

/// A reaction of an alert that waits: the resource, what it does (`do` is
/// `command` with its `argv`, or `clean` without one), the kind of reason that
/// keeps it (`SkipKind`'s name) and since when.
#[derive(Debug, Serialize)]
struct WaitingDto {
    resource: String,
    #[serde(rename = "do")]
    action: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    argv: Vec<String>,
    why: &'static str,
    since_micros: i64,
}

impl From<&WaitingReaction> for WaitingDto {
    fn from(waiting: &WaitingReaction) -> Self {
        let argv = match &waiting.what {
            ReactionWhat::Command(line) => line.words(),
            ReactionWhat::Clean | ReactionWhat::Census | ReactionWhat::Worktrees(_) => Vec::new(),
        };
        Self {
            resource: waiting.alarm.name(),
            action: waiting.what.name(),
            argv,
            why: waiting.why.name(),
            since_micros: waiting.since.as_micros(),
        }
    }
}

/// Where a schedule stands: `not_seen` (no daemon has found it yet),
/// `scheduled` (not due before `next_micros`) or `due` (due since
/// `since_micros` and not started; `why` is the kind of reason that keeps it,
/// `SkipKind`'s name, and `why_since_micros` since when, when its record says
/// so).
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum ScheduleStateDto {
    NotSeen,
    Scheduled {
        next_micros: i64,
    },
    Due {
        since_micros: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        why: Option<&'static str>,
        #[serde(skip_serializing_if = "Option::is_none")]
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
                why: waiting.map(|waiting| waiting.kind.name()),
                why_since_micros: waiting.map(|waiting| waiting.since.as_micros()),
            },
        }
    }
}

/// One schedule of the settings and where it stands.
#[derive(Debug, Serialize)]
struct ScheduleDto {
    name: String,
    #[serde(flatten)]
    state: ScheduleStateDto,
}

impl From<&ScheduleStatus> for ScheduleDto {
    fn from(schedule: &ScheduleStatus) -> Self {
        Self {
            name: schedule.name.as_str().to_owned(),
            state: schedule.view.into(),
        }
    }
}

/// The health check's part of `status`.
#[derive(Debug, Serialize)]
pub(super) struct HealthDto {
    /// False when the daemon is not running (or not known to be), so the
    /// states are from its last round.
    current: bool,
    watched: Vec<WatchedDto>,
    /// The reactions of an alert that wait; left out when none does.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    waiting: Vec<WaitingDto>,
    /// The schedules of the settings; left out when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    schedules: Vec<ScheduleDto>,
    /// What the last census found; left out when `[census]` is not written or
    /// no census has run.
    #[serde(skip_serializing_if = "Option::is_none")]
    census: Option<CensusDto>,
}

/// What the last census found, as `status` shows it.
#[derive(Debug, Serialize)]
struct CensusDto {
    at_micros: i64,
    /// Directories under no root of the ledger, the largest first.
    unaccounted: Vec<UnaccountedDto>,
    /// Holdings a listed directory is placed in that the ledger does not have.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stale: Vec<String>,
    /// Directories the census could not tell.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    incomplete: Vec<String>,
    /// Directories the census did not look at, or not at all of, because it
    /// must not; not a read that failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    withheld: Vec<WithheldDto>,
    /// Directories whose sizes did not add up.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mismatch: Vec<MismatchDto>,
    /// The holdings warned about now.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warned: Vec<WarnedDto>,
}

/// A directory under no root of the ledger.
#[derive(Debug, Serialize)]
struct UnaccountedDto {
    dir: String,
    residual_bytes: u64,
}

/// A directory the census did not look at, or not at all of, and why.
#[derive(Debug, Serialize)]
struct WithheldDto {
    dir: String,
    why: WithheldWhyDto,
}

/// Why the census did not look: `protected` (a place the operating system
/// protects, not entered), `short_of_protected` (a protected place is in it, so
/// its size leaves that out) or `home_unknown` (a scan root not walked, as the
/// home directory is not known).
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum WithheldWhyDto {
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
#[derive(Debug, Serialize)]
struct MismatchDto {
    dir: String,
    size_bytes: u64,
    explained_bytes: u64,
}

/// A holding warned about, and since when.
#[derive(Debug, Serialize)]
struct WarnedDto {
    holding: String,
    since_micros: i64,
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
            watched: health.watched.iter().map(WatchedDto::from).collect(),
            waiting: health.waiting.iter().map(WaitingDto::from).collect(),
            schedules: health.schedules.iter().map(ScheduleDto::from).collect(),
            census: health.census.as_ref().map(CensusDto::from),
        }
    }
}
