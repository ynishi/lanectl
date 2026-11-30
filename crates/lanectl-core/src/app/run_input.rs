//! What a daemon's settings were built from, and the record that keeps it beside
//! the daemon's [`DaemonRun`].
//!
//! ```text
//!   RunRecord { run: DaemonRun, input: Input }      what the store port reads and writes (one row)
//!   Input::Recorded(RunInput { file: Option<FileInput { shown, text }>, env })
//!        | Withheld(Withheld)                       why nothing was recorded
//! ```
//!
//! # Invariants
//!
//! - These are values of the use cases, not of the domain: the text of a
//!   settings file and the variables of the environment are what the settings
//!   layers are read from, which the domain does not know. The domain keeps what
//!   it can say in its own words: which daemon wrote the record, its program and
//!   why an input was withheld.
//! - An [`Input`] is only the input of the layers: it is never parsed here.
//!   Building settings from it is the reader of the settings layers' job, the
//!   same one that built them the first time.

use crate::domain::watch::{DaemonRun, Withheld};

/// The text of the settings file the daemon read, and the path it was shown by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInput {
    /// The path of the file, as text.
    pub shown: String,
    /// What the file held, byte for byte.
    pub text: String,
}

/// What the daemon's settings were built from: the settings file (when there
/// was one) and the variables that start with `LANECTL_`, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunInput {
    /// The settings file, or `None` when there was none.
    pub file: Option<FileInput>,
    /// The variables, in name order.
    pub env: Vec<(String, String)>,
}

/// What a daemon recorded of its settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// What the settings were built from.
    Recorded(RunInput),
    /// Nothing was recorded, for this reason.
    Withheld(Withheld),
}

/// What a daemon records when it starts: who it is and what it runs
/// ([`DaemonRun`]), and what its settings were built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    /// The daemon, its version and its program.
    pub run: DaemonRun,
    /// What its settings were built from, or why that is not recorded.
    pub input: Input,
}
