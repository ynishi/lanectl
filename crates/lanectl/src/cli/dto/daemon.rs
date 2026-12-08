//! The JSON of `daemon`, and of the daemon's part of `status`.
//!
//! A running daemon's object has `program` (its version and path, whether the file
//! is `same`, `replaced`, `gone` or `unknown`, and whether the lanectl that asks is
//! the same file; left out when the daemon left no record) and `settings`: which
//! settings the guard and health parts of `status` are built with (`from`:
//! `daemon` or `this_call`), and for the daemon's own all the settings that differ
//! from this call's, in the value form of `config show --json`, each with the
//! text `status` shows for it.
//!
//! The daemon's part of `status` is read back as well as written: the text of
//! `status` is drawn from it, so every word that text has is in it.

use lanectl::app::{DaemonEnd, DaemonStatus, Record, RecordedSettings, SettingsFrom, Why};
use lanectl::domain::watch::{Caller, DaemonBeat, ProgramMatch, Withheld};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

/// Whether the lanectl that asks is the daemon's file, as JSON names it:
/// `same_file`, `another` or `unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum CallerDto {
    SameFile,
    Another,
    Unknown,
}

impl From<Caller> for CallerDto {
    fn from(caller: Caller) -> Self {
        match caller {
            Caller::SameFile => Self::SameFile,
            Caller::Another => Self::Another,
            Caller::Unknown => Self::Unknown,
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
    /// `same_file` or `another`: whether the lanectl that asks is the daemon's
    /// file.
    pub(in crate::cli) caller: CallerDto,
}

/// Why a daemon did not record its settings, as JSON names it: the one place
/// the names are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum WithheldDto {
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "why", rename_all = "snake_case")]
pub(in crate::cli) enum WhyDto {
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "from", rename_all = "snake_case")]
pub(in crate::cli) enum SettingsDto {
    /// The daemon's own.
    Daemon {
        rebuilt_by: CallerDto,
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
                    rebuilt_by: (*rebuilt_by).into(),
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(in crate::cli) enum DaemonStateDto {
    NeverRan,
    Running {
        #[serde(flatten)]
        beat: BeatDto,
        #[serde(default, skip_serializing_if = "Option::is_none")]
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
                        matched: program.matched.into(),
                        caller: program.caller.into(),
                    }),
                },
                settings: SettingsDto::of(from, record),
            },
            DaemonStatus::NotRunning { beat } => Self::NotRunning { beat: beat.into() },
            DaemonStatus::Unknown { beat } => Self::Unknown { beat: beat.into() },
        }
    }
}
