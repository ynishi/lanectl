//! Writing an outcome: the result on stdout, the explanation on stderr.
//!
//! ```text
//!   CliOutcome ──┬─ Text ──> text::stdout_text ─────> stdout
//!                ├─ Json ──> dto::to_json (one line) ─> stdout
//!                └─ explain::stderr_text ─────────────> stderr   (both formats)
//! ```
//!
//! # Invariants
//!
//! - `--help` and `--version` print their text on stdout whatever the format.
//! - In both formats stderr carries the same explanation, so a script that
//!   reads the JSON still leaves a trace for a person reading the log.
//! - stdout and stderr are flushed before the exit code is decided, so a
//!   failure to write (a closed pipe) is a failure of the command.
//!
//! # Errors
//!
//! The `io::Error` of the write, which becomes
//! [`CliError::Output`](super::error::CliError::Output).

use std::io::{self, Write};

use super::dto::to_json;
use super::exit::CliOutcome;
use super::explain::stderr_text;
use super::text::stdout_text;

/// How the result is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Short text for a person or a script.
    Text,
    /// One JSON object on one line.
    Json,
}

impl Format {
    /// The format `--json` selects.
    pub fn from_flag(json: bool) -> Self {
        if json { Self::Json } else { Self::Text }
    }
}

/// Writes `outcome` to `stdout` and its explanation to `stderr`.
///
/// # Errors
///
/// An error of either stream, or of the JSON serializer.
pub fn emit(
    format: Format,
    outcome: &CliOutcome,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> io::Result<()> {
    match (format, to_json(outcome)?) {
        (Format::Json, Some(json)) => writeln!(stdout, "{json}")?,
        _ => stdout.write_all(stdout_text(outcome).as_bytes())?,
    }
    stderr.write_all(stderr_text(outcome).as_bytes())?;
    stdout.flush()?;
    stderr.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanectl::app::{AcquireReport, WaitEnd};
    use lanectl::domain::ids::LeaseId;
    use lanectl::domain::queue::{LinePosition, WaitReason};
    use uuid::Uuid;

    fn written(format: Format, outcome: &CliOutcome) -> (String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        emit(format, outcome, &mut out, &mut err).unwrap();
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn the_granted_lease_is_the_only_thing_on_stdout_in_text() {
        let lease = LeaseId::new(Uuid::from_u128(7));
        let outcome = CliOutcome::Acquire(AcquireReport::Granted { lease });
        let (out, err) = written(Format::Text, &outcome);
        assert_eq!(out, format!("{lease}\n"));
        assert_eq!(err, "");
    }

    #[test]
    fn json_is_one_line_and_the_explanation_still_goes_to_stderr() {
        let outcome = CliOutcome::Acquire(AcquireReport::Cancelled {
            end: WaitEnd::Timeout,
            last: LinePosition::new(0, WaitReason::BehindOthers),
        });
        let (out, err) = written(Format::Json, &outcome);
        assert_eq!(
            out,
            "{\"outcome\":\"cancelled\",\"reason\":{\"kind\":\"timeout\"},\"last\":{\"ahead\":0,\"reason\":{\"kind\":\"behind_others\"}}}\n"
        );
        assert!(err.starts_with("lanectl: gave up waiting"), "{err}");
    }

    #[test]
    fn help_is_text_on_stdout_even_with_json() {
        let outcome = CliOutcome::Help("Usage: lanectl".into());
        let (out, err) = written(Format::Json, &outcome);
        assert_eq!(out, "Usage: lanectl\n");
        assert_eq!(err, "");
    }
}
