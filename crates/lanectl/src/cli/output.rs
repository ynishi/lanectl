//! Writing an outcome: its JSON on stdout, one line.
//!
//! ```text
//!   CliOutcome ── dto::to_json (one line) ──> stdout
//!   CliOutcome::Help ── the text of clap ───> stdout
//! ```
//!
//! # Invariants
//!
//! - `--help` and `--version` print their text on stdout.
//! - stdout is flushed before the exit code is decided, so a failure to write
//!   (a closed pipe) is a failure of the command.
//!
//! # Errors
//!
//! The `io::Error` of the write, which becomes
//! [`CliError::Output`](super::error::CliError::Output).

use std::io::{self, Write};

use super::dto::to_json;
use super::exit::CliOutcome;

/// Writes `outcome` to `stdout`.
///
/// # Errors
///
/// An error of the stream, or of the JSON serializer.
pub fn emit(outcome: &CliOutcome, stdout: &mut impl Write) -> io::Result<()> {
    match (outcome, to_json(outcome)?) {
        (_, Some(json)) => writeln!(stdout, "{json}")?,
        (CliOutcome::Help(help), None) => stdout.write_all(help.as_bytes())?,
        (_, None) => {}
    }
    stdout.flush()
}
