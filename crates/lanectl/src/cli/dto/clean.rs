//! The JSON of `clean`, and of the holds in `status`.

use lanectl::domain::cleanup::{
    RemovalSpec, SweepAction,
};
use lanectl::domain::queue::Cleaning;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};


/// What a sweep does, tagged by its kind. A program sweep also keeps `program`
/// and `args` at the top of the sweep, as before `remove` and `empty` were
/// there; a future version will have them in the action only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::cli) enum SweepActionDto {
    Program { program: String, args: Vec<String> },
    Remove { entries: Vec<String> },
    Empty,
}

impl From<&SweepAction> for SweepActionDto {
    fn from(action: &SweepAction) -> Self {
        match action {
            SweepAction::Program { program, args } => Self::Program {
                program: program.to_string(),
                args: args.clone(),
            },
            SweepAction::Remove(RemovalSpec::Entries(entries)) => Self::Remove {
                entries: entries.as_slice().iter().map(ToString::to_string).collect(),
            },
            SweepAction::Remove(RemovalSpec::Contents) => Self::Empty,
        }
    }
}

/// The `program` and `args` a program sweep keeps at the top of its JSON; none
/// for a sweep that removes.
pub(super) fn top_level_program(action: &SweepAction) -> (Option<String>, Option<Vec<String>>) {
    match action {
        SweepAction::Program { program, args } => (Some(program.to_string()), Some(args.clone())),
        SweepAction::Remove(_) => (None, None),
    }
}

/// A workspace held for a cleaning, as `status` shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct CleaningDto {
    pub(in crate::cli) workspace: String,
    pub(in crate::cli) overlapping: Vec<String>,
    pub(in crate::cli) holder: String,
    pub(in crate::cli) pid: Option<u32>,
    pub(in crate::cli) began_at_micros: i64,
    pub(in crate::cli) until_micros: i64,
}

impl From<&Cleaning> for CleaningDto {
    fn from(cleaning: &Cleaning) -> Self {
        Self {
            workspace: cleaning.target().to_string(),
            overlapping: cleaning
                .group()
                .overlapping()
                .iter()
                .map(ToString::to_string)
                .collect(),
            holder: cleaning.holder().name().to_string(),
            pid: cleaning
                .holder()
                .evidence()
                .identities()
                .next()
                .map(|process| process.pid()),
            began_at_micros: cleaning.began_at().as_micros(),
            until_micros: cleaning.until().as_micros(),
        }
    }
}
