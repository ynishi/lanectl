//! The JSON of `daemon`, and of the daemon's part of `status`.
//!
//! The daemon that answers `status` is running: its object has `state`
//! `running`, its beat, `program` (its version and path, and whether the file
//! is `same`, `replaced`, `gone` or `unknown`; left out when the daemon left no
//! record) and `settings`: which settings the guard and health parts of
//! `status` are built with, always `{"from": "daemon"}` (the daemon answers
//! with its own).
//!
//! The daemon's part of `status` is read back as well as written: the text of
//! `status` is drawn from it, so every word that text has is in it.

use lanectl::app::{DaemonEnd, DaemonStatus, Record};
use lanectl::domain::watch::{DaemonBeat, ProgramMatch};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct BeatDto {
    pub(in crate::cli) pid: Option<u32>,
    pub(in crate::cli) started_at_micros: i64,
    pub(in crate::cli) beat_at_micros: i64,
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

/// How the daemon's program file compares with the file there is now, as
/// JSON names it: `same`, `replaced`, `gone` or `unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum MatchDto {
    Same,
    Replaced,
    Gone,
    Unknown,
}

impl From<ProgramMatch> for MatchDto {
    fn from(matched: ProgramMatch) -> Self {
        match matched {
            ProgramMatch::Same => Self::Same,
            ProgramMatch::Replaced => Self::Replaced,
            ProgramMatch::Gone => Self::Gone,
            ProgramMatch::Unknown => Self::Unknown,
        }
    }
}

/// The program a daemon runs, and how it compares with the files there are now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct ProgramDto {
    pub(in crate::cli) version: String,
    pub(in crate::cli) path: String,
    /// `same`, `replaced`, `gone` or `unknown`.
    #[serde(rename = "match")]
    pub(in crate::cli) matched: MatchDto,
}

/// Which settings the daemon's part of `status` is built with: the daemon's
/// own, which is the one kind there is (`{"from": "daemon"}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "from", rename_all = "snake_case")]
pub(in crate::cli) enum SettingsDto {
    /// The daemon's own.
    Daemon,
}

/// The daemon that answers, as `status` shows it in JSON: it runs, and says
/// which program it runs and which settings its part of the report is built
/// with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(in crate::cli) enum DaemonStateDto {
    Running {
        #[serde(flatten)]
        beat: BeatDto,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        program: Option<ProgramDto>,
        settings: SettingsDto,
    },
}

impl DaemonStateDto {
    /// The daemon that answered.
    pub(super) fn of(status: &DaemonStatus) -> Self {
        Self::Running {
            beat: (&status.beat).into(),
            program: match &status.record {
                Record::None => None,
                Record::Found { run, program } => Some(ProgramDto {
                    version: run.version.clone(),
                    path: run.program.shown.clone(),
                    matched: program.matched.into(),
                }),
            },
            settings: SettingsDto::Daemon,
        }
    }
}
