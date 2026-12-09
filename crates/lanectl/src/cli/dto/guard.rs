//! The JSON of the guard's part of `status`.
//!
//! ```text
//!   GuardStatus ──> { "mode", "current", "strays": [Sighting..], "recently_cleared": [Sighting..], "loads": [..] }
//!   Sighting    ──> { "place", ["cwd"], ["workspace"] ──Place──, "pid", "started_at_micros", "program", "args",
//!                     "recipe", ["origin", "root_pid", "root_started_at_micros"] ──Origin──,
//!                     "outside_since_micros", ["flagged_at_micros"], ["stopping"], ["ended_at_micros", "end"] }
//! ```
//!
//! The part is read back as well as written: the text of `status` is drawn from
//! it. So a process below a stray also has `root_started_at_micros`, the start
//! time of its stray: a stray is the same process as the root of another only
//! when both its pid and its start time are the root's, and a pid alone may
//! have been taken by a later process. It is there exactly when `root_pid` is.
//!
//! # Invariants
//!
//! - Every name is one the domain gives: the guard's mode (`off` is the mode in
//!   which the guard follows nothing, as [`GuardMode::active`] says), the state
//!   and kind of a stop, the place, the origin, and why a sighting ended
//!   (`stopped_graceful`, `stopped_forced` for a stop of that kind).
//!
//! [`GuardMode::active`]: lanectl::domain::guard::GuardMode::active

use lanectl::app::{GuardStatus, LoadStatus};
use lanectl::domain::guard::{
    ActiveMode, GuardMode, Place, PlaceKind, Sighting, SightingEnd, StopKind, Stopping,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::report::WorkKindDto;

/// How a stop is, was, or was to be asked: `graceful` or `forced`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum StopKindDto {
    Graceful,
    Forced,
}

impl From<StopKind> for StopKindDto {
    fn from(kind: StopKind) -> Self {
        match kind {
            StopKind::Graceful => Self::Graceful,
            StopKind::Forced => Self::Forced,
        }
    }
}

/// How far the asking of a build to stop has got, by `state`: `pending` while
/// it is to be asked, `asked` once the request is recorded (with
/// `asked_at_micros`), `refused` for a build that may not be asked (with
/// `refused_at_micros`, when the refusal was recorded). `kind` is how it is,
/// was, or was to be asked. `not_stopping` is true when the stop it cannot
/// refuse was sent and a round has seen the process there since: it does not
/// stop, and the guard does not ask again; it is left out when false.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(in crate::cli) enum StoppingDto {
    Pending {
        kind: StopKindDto,
        #[serde(default, skip_serializing_if = "is_false")]
        not_stopping: bool,
    },
    Asked {
        kind: StopKindDto,
        asked_at_micros: i64,
        #[serde(default, skip_serializing_if = "is_false")]
        not_stopping: bool,
    },
    Refused {
        kind: StopKindDto,
        refused_at_micros: i64,
        #[serde(default, skip_serializing_if = "is_false")]
        not_stopping: bool,
    },
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl StoppingDto {
    fn of(sighting: &Sighting) -> Option<Self> {
        let not_stopping = sighting.not_stopping();
        Some(match sighting.stopping()? {
            Stopping::Pending(kind) => Self::Pending {
                kind: kind.into(),
                not_stopping,
            },
            Stopping::Asked { kind, at } => Self::Asked {
                kind: kind.into(),
                asked_at_micros: at.as_micros(),
                not_stopping,
            },
            Stopping::Refused { kind, at } => Self::Refused {
                kind: kind.into(),
                refused_at_micros: at.as_micros(),
                not_stopping,
            },
        })
    }
}

/// The kind of a place, as the domain's `PlaceKind` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum PlaceKindDto {
    At,
    CwdUnreadable,
    NotResolved,
    Gone,
    NotRead,
    NotRecorded,
}

impl From<PlaceKind> for PlaceKindDto {
    fn from(kind: PlaceKind) -> Self {
        match kind {
            PlaceKind::At => Self::At,
            PlaceKind::CwdUnreadable => Self::CwdUnreadable,
            PlaceKind::NotResolved => Self::NotResolved,
            PlaceKind::Gone => Self::Gone,
            PlaceKind::NotRead => Self::NotRead,
            PlaceKind::NotRecorded => Self::NotRecorded,
        }
    }
}

/// Where a process was found when it was first seen, as the domain's `Place`
/// names it: `place` is `at`, `cwd_unreadable`, `not_resolved`, `gone`,
/// `not_read` or `not_recorded`; `cwd` is there for `at`, and `workspace` for
/// `at` inside a workspace. It is flattened into the object it belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct PlaceDto {
    pub(in crate::cli) place: PlaceKindDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) workspace: Option<String>,
}

impl From<&Place> for PlaceDto {
    fn from(place: &Place) -> Self {
        Self {
            place: place.kind().into(),
            cwd: place.cwd().map(|cwd| cwd.as_str().to_owned()),
            workspace: place.workspace().map(|key| key.as_str().to_owned()),
        }
    }
}

/// The origin of a process below a stray: `below`. A stray of its own has no
/// origin written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum OriginDto {
    Below,
}

/// Why a sighting ended: the name the domain gives the reason, with the kind
/// of stop after `stopped_`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum SightingEndDto {
    CoveredLater,
    NoLongerJudged,
    ExitedItself,
    GuardOff,
    StoppedGraceful,
    StoppedForced,
    GoneWhileStopping,
}

impl From<SightingEnd> for SightingEndDto {
    fn from(end: SightingEnd) -> Self {
        match end {
            SightingEnd::CoveredLater => Self::CoveredLater,
            SightingEnd::NoLongerJudged => Self::NoLongerJudged,
            SightingEnd::ExitedItself => Self::ExitedItself,
            SightingEnd::GuardOff => Self::GuardOff,
            SightingEnd::Stopped {
                by: StopKind::Graceful,
            } => Self::StoppedGraceful,
            SightingEnd::Stopped {
                by: StopKind::Forced,
            } => Self::StoppedForced,
            SightingEnd::GoneWhileStopping => Self::GoneWhileStopping,
        }
    }
}

/// A build that was outside a lease: flagged now, being stopped, or ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct SightingDto {
    #[serde(flatten)]
    pub(in crate::cli) place: PlaceDto,
    pub(in crate::cli) pid: u32,
    pub(in crate::cli) started_at_micros: i64,
    pub(in crate::cli) program: String,
    pub(in crate::cli) args: Vec<String>,
    pub(in crate::cli) recipe: String,
    /// `below` for a process below a stray, which also has `root_pid` and
    /// `root_started_at_micros`; left out for a build that is a stray of its
    /// own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) origin: Option<OriginDto>,
    /// The stray a process below one is below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) root_pid: Option<u32>,
    /// When the stray a process below one is below started: with `root_pid`,
    /// the process the stray is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) root_started_at_micros: Option<i64>,
    pub(in crate::cli) outside_since_micros: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) flagged_at_micros: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) stopping: Option<StoppingDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) ended_at_micros: Option<i64>,
    /// Why it ended: the name the domain gives the reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) end: Option<SightingEndDto>,
}

impl SightingDto {
    /// Whether this is the process the stray `child` is below: the same pid
    /// and the same start time as its root.
    pub(in crate::cli) fn is_root_of(&self, child: &Self) -> bool {
        child.root_pid == Some(self.pid)
            && child.root_started_at_micros == Some(self.started_at_micros)
    }
}

impl From<&Sighting> for SightingDto {
    fn from(sighting: &Sighting) -> Self {
        let finish = sighting.finish();
        let root = sighting.origin().root();
        Self {
            place: sighting.place().into(),
            pid: sighting.process().pid(),
            started_at_micros: sighting.process().started_at().as_micros(),
            program: sighting.command().program.clone(),
            args: sighting.command().args.clone(),
            recipe: sighting.recipe().to_string(),
            origin: root.map(|_| OriginDto::Below),
            root_pid: root.map(|root| root.pid()),
            root_started_at_micros: root.map(|root| root.started_at().as_micros()),
            outside_since_micros: sighting.began_at().as_micros(),
            flagged_at_micros: sighting.flagged_at().map(|at| at.as_micros()),
            stopping: StoppingDto::of(sighting),
            ended_at_micros: finish.map(|finish| finish.at.as_micros()),
            end: finish.map(|finish| finish.end.into()),
        }
    }
}

/// What was counted below one lease.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct LoadDto {
    pub(in crate::cli) lease: String,
    pub(in crate::cli) owner: String,
    pub(in crate::cli) work: WorkKindDto,
    pub(in crate::cli) ticks_with_entries: u64,
    pub(in crate::cli) ticks_shared: u64,
    pub(in crate::cli) max_entries: u32,
}

impl From<&LoadStatus> for LoadDto {
    fn from(status: &LoadStatus) -> Self {
        Self {
            lease: status.lease.to_string(),
            owner: status.owner.to_string(),
            work: status.kind.into(),
            ticks_with_entries: status.load.ticks_with_entries,
            ticks_shared: status.load.ticks_shared,
            max_entries: status.load.max_entries,
        }
    }
}

/// The guard's mode, as the settings write it. `off` is the mode the domain
/// says follows no process ([`GuardMode::active`] is `None`); the mapping asks
/// it, so the text need not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum GuardModeDto {
    Off,
    Shadow,
    Enforce,
}

impl From<GuardMode> for GuardModeDto {
    fn from(mode: GuardMode) -> Self {
        match mode.active() {
            None => Self::Off,
            Some(ActiveMode::Shadow) => Self::Shadow,
            Some(ActiveMode::Enforce) => Self::Enforce,
        }
    }
}

/// The guard's part of `status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct GuardDto {
    pub(in crate::cli) mode: GuardModeDto,
    /// Always true: the daemon that answers `status` runs, so the strays are
    /// what it found at its latest round. Kept so the JSON stays as it was.
    pub(in crate::cli) current: bool,
    pub(in crate::cli) strays: Vec<SightingDto>,
    pub(in crate::cli) recently_cleared: Vec<SightingDto>,
    pub(in crate::cli) loads: Vec<LoadDto>,
}

impl From<&GuardStatus> for GuardDto {
    fn from(guard: &GuardStatus) -> Self {
        Self {
            mode: guard.mode.into(),
            current: true,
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
