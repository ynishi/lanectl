//! The JSON of the health check's part of `status`.
//!
//! ```text
//!   WatchedStatus ──> { "kind", ["path"] ──Subject──, "state", ["since_micros"] ──GaugeView──, "probe" }
//!   WaitingReaction ──> { "resource", "do", ["argv"], "why", "since_micros" }   (listed under "waiting", only when some wait)
//!   ScheduleStatus  ──> { "name", "state", ... ──ScheduleView── }               (listed under "schedules", only when some is written)
//!                       not_seen | scheduled + "next_micros" | due + "since_micros", ["why", "why_since_micros"]
//! ```
//!
//! Each field that only some resources have is a field of a variant, so it is
//! present exactly when the variant has it: `path` for the disk,
//! `since_micros` for a resource that is short.

use lanectl::app::{HealthStatus, ScheduleStatus, ScheduleView, WaitingReaction, WatchedStatus};
use lanectl::domain::health::{GaugeView, ProbeView, ReactionWhat, Subject};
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

/// Where a resource stands: `not_read`, `ok`, `pending` (short, not yet
/// reported) or `alerting` (short, reported).
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum GaugeDto {
    NotRead,
    Ok,
    Pending { since_micros: i64 },
    Alerting { since_micros: i64 },
}

impl From<GaugeView> for GaugeDto {
    fn from(view: GaugeView) -> Self {
        match view {
            GaugeView::NotRead => Self::NotRead,
            GaugeView::Ok => Self::Ok,
            GaugeView::Short {
                since,
                reported: false,
            } => Self::Pending {
                since_micros: since.as_micros(),
            },
            GaugeView::Short {
                since,
                reported: true,
            } => Self::Alerting {
                since_micros: since.as_micros(),
            },
        }
    }
}

/// What is watched, beyond its kind: the disk's path, and nothing for the others.
#[derive(Debug, Serialize)]
#[serde(untagged)]
enum SubjectDto {
    Disk { path: String },
    Machine {},
}

impl From<&Subject> for SubjectDto {
    fn from(subject: &Subject) -> Self {
        match subject {
            Subject::Disk { path } => Self::Disk { path: path.clone() },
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
            kind: watched.subject.kind().name(),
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
    resource: &'static str,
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
            ReactionWhat::Command(line) => {
                let mut argv = vec![line.program().to_owned()];
                argv.extend(line.args().iter().cloned());
                argv
            }
            ReactionWhat::Clean => Vec::new(),
        };
        Self {
            resource: waiting.resource.name(),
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
}

impl From<&HealthStatus> for HealthDto {
    fn from(health: &HealthStatus) -> Self {
        Self {
            current: health.current,
            watched: health.watched.iter().map(WatchedDto::from).collect(),
            waiting: health.waiting.iter().map(WaitingDto::from).collect(),
            schedules: health.schedules.iter().map(ScheduleDto::from).collect(),
        }
    }
}
