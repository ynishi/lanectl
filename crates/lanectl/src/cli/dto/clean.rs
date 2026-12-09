//! The JSON of `clean`, and of the holds in `status`.

use lanectl::domain::queue::Cleaning;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
