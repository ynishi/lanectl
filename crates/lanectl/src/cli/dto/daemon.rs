//! The JSON of `daemon`, and of the daemon's part of `status`.
//!
//! A running daemon's object has `program` (its version and path, whether the file
//! is `same`, `replaced`, `gone` or `unknown`, and whether the lanectl that asks is
//! the same file; left out when the daemon left no record) and `settings`: which
//! settings the guard and health parts of `status` are built with (`from`:
//! `daemon` or `this_call`), and for the daemon's own all the settings that differ
//! from this call's, in the value form of `config show --json`.

use lanectl::app::{DaemonEnd, DaemonStatus, Record, RecordedSettings, SettingsFrom, Why};
use lanectl::domain::watch::{Caller, DaemonBeat, ProgramMatch, Withheld};
use serde::Serialize;

use super::report::ChangeDto;
use crate::cli::error::causes;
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

/// The program a daemon runs, and how it compares with the files there are now.
#[derive(Debug, Serialize)]
pub(super) struct ProgramDto {
    version: String,
    path: String,
    /// `same`, `replaced`, `gone` or `unknown`.
    #[serde(rename = "match")]
    matched: &'static str,
    /// `same_file` or `another`: whether the lanectl that asks is the daemon's
    /// file.
    caller: &'static str,
}

fn match_name(matched: ProgramMatch) -> &'static str {
    match matched {
        ProgramMatch::Same => "same",
        ProgramMatch::Replaced => "replaced",
        ProgramMatch::Gone => "gone",
        ProgramMatch::Unknown => "unknown",
    }
}

fn caller_name(caller: Caller) -> &'static str {
    match caller {
        Caller::SameFile => "same_file",
        Caller::Another => "another",
        Caller::Unknown => "unknown",
    }
}

/// Why a daemon did not record its settings, as JSON names it: the one place
/// the names are written.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum WithheldDto {
    NotOwner,
    CouldNotTighten,
}

impl From<Withheld> for WithheldDto {
    fn from(reason: Withheld) -> Self {
        match reason {
            Withheld::NotOwner => Self::NotOwner,
            Withheld::CouldNotTighten => Self::CouldNotTighten,
        }
    }
}

/// Why settings are not the daemon's, as JSON names it (`why`, with what each
/// kind carries): the one place the names are written, for `status` and for
/// `config show --daemon`.
#[derive(Debug, Serialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub(super) enum WhyDto {
    /// The daemon is not running, or not known to be.
    NotRunning,
    /// The daemon left no record that is its own.
    NoRecord,
    /// The daemon did not record its input.
    Withheld { reason: WithheldDto },
    /// The record could not be built into settings: the error and its causes,
    /// from the outermost.
    Unreadable { error: Vec<String> },
}

impl From<&Why> for WhyDto {
    fn from(why: &Why) -> Self {
        match why {
            Why::NotRunning => Self::NotRunning,
            Why::NoRecord => Self::NoRecord,
            Why::Withheld(reason) => Self::Withheld {
                reason: (*reason).into(),
            },
            Why::Unreadable(error) => Self::Unreadable {
                error: causes(error.as_ref()),
            },
        }
    }
}

/// Which settings the daemon's part of `status` is built with, and why.
#[derive(Debug, Serialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub(super) enum SettingsDto {
    /// The daemon's own.
    Daemon {
        rebuilt_by: &'static str,
        /// Whether this lanectl's defaults can have changed the settings built
        /// again from the record.
        defaults_may_differ: bool,
        /// The settings that differ from this call's, all of them.
        differs: Vec<ChangeDto>,
    },
    /// This call's, for this reason.
    ThisCall {
        #[serde(flatten)]
        why: WhyDto,
    },
}

impl SettingsDto {
    fn of(from: &SettingsFrom, record: &Record) -> Self {
        match from {
            SettingsFrom::Daemon { rebuilt_by } => {
                let (differs, defaults_may_differ) = match record {
                    Record::Found {
                        settings: RecordedSettings::Read { drift, .. },
                        program,
                        ..
                    } => (
                        drift.changes.iter().map(ChangeDto::from).collect(),
                        program.defaults_may_differ(),
                    ),
                    _ => (Vec::new(), false),
                };
                Self::Daemon {
                    rebuilt_by: caller_name(*rebuilt_by),
                    defaults_may_differ,
                    differs,
                }
            }
            SettingsFrom::ThisCall(why) => Self::ThisCall { why: why.into() },
        }
    }
}

/// Whether the daemon runs, as `status` shows it in JSON. A running daemon
/// also says which program it runs and which settings its part of the report is
/// built with.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum DaemonStateDto {
    NeverRan,
    Running {
        #[serde(flatten)]
        beat: BeatDto,
        #[serde(skip_serializing_if = "Option::is_none")]
        program: Option<ProgramDto>,
        settings: SettingsDto,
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

impl DaemonStateDto {
    /// The daemon's state, with the settings its part of the report was built
    /// with (`from`).
    pub(super) fn of(status: &DaemonStatus, from: &SettingsFrom) -> Self {
        match status {
            DaemonStatus::NeverRan => Self::NeverRan,
            DaemonStatus::Running { beat, record } => Self::Running {
                beat: beat.into(),
                program: match record {
                    Record::None => None,
                    Record::Found { run, program, .. } => Some(ProgramDto {
                        version: run.version.clone(),
                        path: run.program.shown.clone(),
                        matched: match_name(program.matched),
                        caller: caller_name(program.caller),
                    }),
                },
                settings: SettingsDto::of(from, record),
            },
            DaemonStatus::NotRunning { beat } => Self::NotRunning { beat: beat.into() },
            DaemonStatus::Unknown { beat } => Self::Unknown { beat: beat.into() },
        }
    }
}
