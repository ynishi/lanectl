//! The JSON of the guard's part of `status`.

use lanectl::app::{GuardStatus, LoadStatus};
use lanectl::domain::guard::{Sighting, SightingEnd, SightingState};
use serde::Serialize;

/// How a sighting ended, as a tag.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SightingEndDto {
    CoveredLater,
    NoLongerJudged,
    ExitedItself,
    GuardOff,
}

impl From<SightingEnd> for SightingEndDto {
    fn from(end: SightingEnd) -> Self {
        match end {
            SightingEnd::CoveredLater => Self::CoveredLater,
            SightingEnd::NoLongerJudged => Self::NoLongerJudged,
            SightingEnd::ExitedItself => Self::ExitedItself,
            SightingEnd::GuardOff => Self::GuardOff,
        }
    }
}

/// A build that was outside a lease: flagged now, or ended.
#[derive(Debug, Serialize)]
pub(super) struct SightingDto {
    pid: u32,
    started_at_micros: i64,
    program: String,
    args: Vec<String>,
    recipe: String,
    outside_since_micros: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    flagged_at_micros: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at_micros: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end: Option<SightingEndDto>,
}

impl From<&Sighting> for SightingDto {
    fn from(sighting: &Sighting) -> Self {
        let (flagged_at, ended_at, end) = match sighting.state() {
            SightingState::Suspected { .. } => (None, None, None),
            SightingState::Flagged { at } => (Some(at.as_micros()), None, None),
            SightingState::Ended { at, end } => (None, Some(at.as_micros()), Some(end.into())),
        };
        Self {
            pid: sighting.process().pid(),
            started_at_micros: sighting.process().started_at().as_micros(),
            program: sighting.command().program.clone(),
            args: sighting.command().args.clone(),
            recipe: sighting.recipe().to_string(),
            outside_since_micros: sighting.began_at().as_micros(),
            flagged_at_micros: flagged_at,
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
