//! The JSON of `daemon`, and of the daemon's part of `status`.

use lanectl::app::{DaemonEnd, DaemonStatus};
use lanectl::domain::watch::DaemonBeat;
use serde::Serialize;

use crate::cli::exit::DaemonOutcome;

/// The JSON of `daemon`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum DaemonDto {
    #[serde(rename = "daemon_finished")]
    Finished,
    #[serde(rename = "daemon_abandoned")]
    Abandoned,
    #[serde(rename = "daemon_already_running")]
    AlreadyRunning { state_dir: String },
}

impl From<&DaemonOutcome> for DaemonDto {
    fn from(outcome: &DaemonOutcome) -> Self {
        match outcome {
            DaemonOutcome::Ended(DaemonEnd::Finished) => Self::Finished,
            DaemonOutcome::Ended(DaemonEnd::Abandoned) => Self::Abandoned,
            DaemonOutcome::AlreadyRunning { state_dir } => Self::AlreadyRunning {
                state_dir: state_dir.display().to_string(),
            },
        }
    }
}

/// What the daemon last wrote: its process and its times.
#[derive(Debug, Serialize)]
pub(super) struct BeatDto {
    pid: Option<u32>,
    started_at_micros: i64,
    beat_at_micros: i64,
}

impl From<&DaemonBeat> for BeatDto {
    fn from(beat: &DaemonBeat) -> Self {
        Self {
            pid: beat.process().map(|process| process.pid()),
            started_at_micros: beat.started_at().as_micros(),
            beat_at_micros: beat.beat_at().as_micros(),
        }
    }
}

/// Whether the daemon runs, as `status` shows it in JSON.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum DaemonStateDto {
    NeverRan,
    Running {
        #[serde(flatten)]
        beat: BeatDto,
    },
    NotRunning {
        #[serde(flatten)]
        beat: BeatDto,
    },
    Unknown {
        #[serde(flatten)]
        beat: BeatDto,
    },
}

impl From<&DaemonStatus> for DaemonStateDto {
    fn from(status: &DaemonStatus) -> Self {
        match status {
            DaemonStatus::NeverRan => Self::NeverRan,
            DaemonStatus::Running { beat } => Self::Running { beat: beat.into() },
            DaemonStatus::NotRunning { beat } => Self::NotRunning { beat: beat.into() },
            DaemonStatus::Unknown { beat } => Self::Unknown { beat: beat.into() },
        }
    }
}
