//! What settings are built from: the settings file and the `LANECTL_*`
//! variables, as values.
//!
//! ```text
//!   RunInput { file: Option<FileInput { shown, text }>, env }
//! ```
//!
//! # Invariants
//!
//! - These are values of the use cases, not of the domain: the text of a
//!   settings file and the variables of the environment are what the settings
//!   layers are read from, which the domain does not know.
//! - A [`RunInput`] is only the input of the layers: it is never parsed here.
//!   Building settings from it is the reader of the settings layers' job.

/// The text of the settings file that was read, and the path it was shown by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInput {
    /// The path of the file, as text.
    pub shown: String,
    /// What the file held, byte for byte.
    pub text: String,
}

/// What settings are built from: the settings file (when there was one) and
/// the variables that start with `LANECTL_`, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunInput {
    /// The settings file, or `None` when there was none.
    pub file: Option<FileInput>,
    /// The variables, in name order.
    pub env: Vec<(String, String)>,
}
