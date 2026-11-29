//! The JSON of the guard's part of `status`.

use lanectl::app::{GuardStatus, LoadStatus};
use lanectl::domain::guard::{Place, Sighting, SightingState, Stopping};
use serde::Serialize;

/// How far the asking of a build to stop has got.
#[derive(Debug, Serialize)]
struct StoppingDto {
    /// `pending` while it is to be asked, `asked` once the request is recorded.
    state: &'static str,
    /// How it is, was, or was to be asked: `graceful` or `forced`.
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    asked_at_micros: Option<i64>,
    /// When the refusal was recorded, for a build that may not be asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    refused_at_micros: Option<i64>,
    /// True when the stop it cannot refuse was sent and a round has seen the
    /// process there since: it does not stop, and the guard does not ask
    /// again.
    #[serde(skip_serializing_if = "is_false")]
    not_stopping: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl StoppingDto {
    fn of(sighting: &Sighting) -> Option<Self> {
        let stopping = sighting.stopping()?;
        let (asked_at_micros, refused_at_micros) = match stopping {
            Stopping::Pending(_) => (None, None),
            Stopping::Asked { at, .. } => (Some(at.as_micros()), None),
            Stopping::Refused { at, .. } => (None, Some(at.as_micros())),
        };
        Some(Self {
            state: stopping.name(),
            kind: stopping.kind().name(),
            asked_at_micros,
            refused_at_micros,
            not_stopping: sighting.not_stopping(),
        })
    }
}

/// Where a process was found when it was first seen, as the domain's `Place`
/// names it: `place` is `at`, `cwd_unreadable`, `not_resolved`, `gone` or
/// `not_recorded`; `cwd` is there for `at`, and `workspace` for `at` inside a
/// workspace. It is flattened into the object it belongs to.
#[derive(Debug, Serialize)]
pub(super) struct PlaceDto {
    place: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
}

impl From<&Place> for PlaceDto {
    fn from(place: &Place) -> Self {
        Self {
            place: place.name(),
            cwd: place.cwd().map(|cwd| cwd.as_str().to_owned()),
            workspace: place.workspace().map(|key| key.as_str().to_owned()),
        }
    }
}

/// A build that was outside a lease: flagged now, being stopped, or ended.
#[derive(Debug, Serialize)]
pub(super) struct SightingDto {
    #[serde(flatten)]
    place: PlaceDto,
    pid: u32,
    started_at_micros: i64,
    program: String,
    args: Vec<String>,
    recipe: String,
    /// `below` for a process below a stray, which also has `root_pid`; left out
    /// for a build that is a stray of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<&'static str>,
    /// The stray a process below one is below.
    #[serde(skip_serializing_if = "Option::is_none")]
    root_pid: Option<u32>,
    outside_since_micros: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    flagged_at_micros: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stopping: Option<StoppingDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at_micros: Option<i64>,
    /// Why it ended: the name the domain gives the reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    end: Option<&'static str>,
}

impl From<&Sighting> for SightingDto {
    fn from(sighting: &Sighting) -> Self {
        let (flagged_at, ended_at, end) = match sighting.state() {
            SightingState::Suspected { .. }
            | SightingState::StopPending { .. }
            | SightingState::Terminating { .. }
            | SightingState::Killing { .. }
            | SightingState::Refused { .. } => (None, None, None),
            SightingState::Flagged { at, .. } => (Some(at.as_micros()), None, None),
            SightingState::Ended { at, end } => (None, Some(at.as_micros()), Some(end.name())),
        };
        Self {
            place: sighting.place().into(),
            pid: sighting.process().pid(),
            started_at_micros: sighting.process().started_at().as_micros(),
            program: sighting.command().program.clone(),
            args: sighting.command().args.clone(),
            recipe: sighting.recipe().to_string(),
            origin: sighting.origin().root().map(|_| sighting.origin().name()),
            root_pid: sighting.origin().root().map(|root| root.pid()),
            outside_since_micros: sighting.began_at().as_micros(),
            flagged_at_micros: flagged_at,
            stopping: StoppingDto::of(sighting),
            ended_at_micros: ended_at,
            end,
        }
    }
}

/// What was counted below one lease.
#[derive(Debug, Serialize)]
pub(super) struct LoadDto {
    lease: String,
    owner: String,
    work: &'static str,
    ticks_with_entries: u64,
    ticks_shared: u64,
    max_entries: u32,
}

impl From<&LoadStatus> for LoadDto {
    fn from(status: &LoadStatus) -> Self {
        Self {
            lease: status.lease.to_string(),
            owner: status.owner.to_string(),
            work: status.kind.name(),
            ticks_with_entries: status.load.ticks_with_entries,
            ticks_shared: status.load.ticks_shared,
            max_entries: status.load.max_entries,
        }
    }
}

/// The guard's part of `status`.
#[derive(Debug, Serialize)]
pub(super) struct GuardDto {
    mode: &'static str,
    /// False when the daemon is not running (or not known to be), so the
    /// strays are from its last round.
    current: bool,
    strays: Vec<SightingDto>,
    recently_cleared: Vec<SightingDto>,
    loads: Vec<LoadDto>,
}

impl From<&GuardStatus> for GuardDto {
    fn from(guard: &GuardStatus) -> Self {
        Self {
            mode: guard.mode.name(),
            current: guard.current,
            strays: guard.strays.iter().map(SightingDto::from).collect(),
            recently_cleared: guard
                .recently_cleared
                .iter()
                .map(SightingDto::from)
                .collect(),
            loads: guard.loads.iter().map(LoadDto::from).collect(),
        }
    }
}
