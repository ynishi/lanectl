//! The JSON a command prints: the serde of the domain's value of its result.
//!
//! Every command prints one line, the JSON of the value its use case returned
//! (an externally tagged enum, as serde writes it). A command the daemon
//! answers prints the JSON the daemon made of it ([`RenderedDto`]).
//!
//! # Invariants
//!
//! - The JSON describes the result only. The exit code is not part of it: it
//!   is decided by [`exit_code`](super::exit::exit_code) and given to the
//!   shell.
//!
//! [`RenderedDto`]: super::wire::RenderedDto

use super::exit::CliOutcome;

/// The JSON text of an outcome, or `None` for the text of `--help`.
///
/// # Errors
///
/// The serializer's error, which only a value that cannot be written as JSON
/// would cause.
pub fn to_json(outcome: &CliOutcome) -> Result<Option<String>, serde_json::Error> {
    let json = match outcome {
        CliOutcome::Help(_) => return Ok(None),
        CliOutcome::Shown(shown) => return Ok(shown.json.clone()),
        CliOutcome::Run(report) => serde_json::to_string(report),
        CliOutcome::Acquire(report) => serde_json::to_string(report),
        CliOutcome::Release(decision) => serde_json::to_string(decision),
        CliOutcome::Heartbeat(decision) => serde_json::to_string(decision),
        CliOutcome::Status(status) => serde_json::to_string(status),
        CliOutcome::History(report) => serde_json::to_string(report),
        CliOutcome::Disk(report) => serde_json::to_string(report),
        CliOutcome::Log(report) => serde_json::to_string(report),
        CliOutcome::NoSuchWatchEvent(seq) => serde_json::to_string(seq),
        CliOutcome::Inbox(report) => serde_json::to_string(report),
        CliOutcome::Wait { watched, report } => {
            serde_json::to_string(&serde_json::json!({ "watched": watched, "report": report }))
        }
        CliOutcome::Daemon(outcome) => serde_json::to_string(outcome),
        CliOutcome::Clean(report) | CliOutcome::CleanCancelled { report, .. } => {
            serde_json::to_string(report)
        }
        CliOutcome::Worktrees(report) | CliOutcome::WorktreesCancelled { report, .. } => {
            serde_json::to_string(report)
        }
        CliOutcome::Keep(declaration) => serde_json::to_string(declaration),
        CliOutcome::Unkeep(report) => serde_json::to_string(report),
        CliOutcome::ServiceInstall(report) => serde_json::to_string(report),
        CliOutcome::ServiceUninstall(report) => serde_json::to_string(report),
        CliOutcome::ServiceStatus(state) => serde_json::to_string(state),
        CliOutcome::ConfigShow(lines) => serde_json::to_string(lines.as_slice()),
        CliOutcome::ConfigShowDaemon(shown) => serde_json::to_string(shown),
    };
    json.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_has_no_json_form() {
        assert_eq!(to_json(&CliOutcome::Help("usage".into())).unwrap(), None);
    }
}
