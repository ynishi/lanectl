//! Every way the command itself fails, in one enum.
//!
//! A failure of lanectl (the settings, the store, the place for its files, the
//! command line) is a [`CliError`]; what became of the work (it ran, it was
//! refused a slot, it was cancelled) is a [`CliOutcome`](super::exit::CliOutcome)
//! and never an error here. The outermost layer wraps the error in `anyhow` and
//! prints it with its whole chain of causes on one line on stderr.
//!
//! # Errors
//!
//! Each variant forwards the message and the causes of the error it wraps, so
//! the line on stderr names what failed and, after each colon, why:
//!
//! - [`CliError::Usage`]: the arguments are wrong. The message is clap's, with
//!   the usage; run `lanectl --help`.
//! - [`CliError::Locations`], [`CliError::ConfigRead`] and
//!   [`CliError::Settings`]: the settings file or a `LANECTL_*` variable could
//!   not be read, or holds a value that is refused. The message names the file
//!   or the variable and the key.
//! - [`CliError::Assemble`]: the state directory or the store could not be set
//!   up.
//! - [`CliError::Run`], [`CliError::Acquire`], [`CliError::Release`],
//!   [`CliError::Heartbeat`], [`CliError::Status`], [`CliError::History`],
//!   [`CliError::Log`], [`CliError::Inbox`], [`CliError::Wait`], [`CliError::Daemon`],
//!   [`CliError::Clean`], [`CliError::Keep`] and [`CliError::Unkeep`]: the use
//!   case failed (the store, the workspace, the recipes, the process named by
//!   `--pid`, the process the daemon runs as, a path that is not an absolute
//!   path, an `--until` that is already past).
//! - [`CliError::Service`]: `service install`, `uninstall` or `status` failed:
//!   the platform has no launchd or systemd, the home directory is not known, a
//!   file could not be written or removed, or the service manager's own command
//!   (`launchctl`, `systemctl`) could not be started or failed; the message
//!   carries the command, its exit status and what it said.
//!   [`CliError::Program`]: the path of the running `lanectl`, which the
//!   service is to run, could not be read. The daemon and `status` do not fail
//!   for a program they cannot name: they say so (a warning, a mark that says the
//!   file could not be looked at, a caller that is not known).
//! - [`CliError::Lock`]: the daemon's lock file in the state directory could not
//!   be made or locked. A lock that another daemon holds is not an error: it is
//!   an outcome that exits 0.
//! - [`CliError::Serve`]: the daemon's server could not bind `daemon.listen`,
//!   or the file that says where it listens could not be written; the daemon
//!   does not start (see the `server` module).
//! - [`CliError::Client`]: a command asked the daemon, reached it, and got an
//!   error or no answer; the command does not read the store in its place (see
//!   the `client` module).
//! - [`CliError::NoDaemon`]: `run`, `acquire`, `release`, `heartbeat`, `wait`,
//!   `clean` and `worktrees` ask the daemon, and none answers for the state
//!   directory (no address file, or nothing takes a connection at it). The
//!   message says to start it with `lanectl service install`.
//! - [`CliError::HoldLost`]: `clean` or `worktrees` held places through the
//!   daemon, and the daemon stopped before the removal was done. The removal
//!   stops (the directory being removed is finished) and the message lists the
//!   places whose hold was lost.
//! - [`CliError::Name`]: a name made by the command was refused by the domain.
//! - [`CliError::Runtime`]: the async runtime could not be started.
//! - [`CliError::Output`]: the result could not be written to stdout.

use std::io;
use std::path::PathBuf;

use lanectl::app::ports::ServiceError;
use lanectl::app::settings::SettingsError;
use lanectl::app::{
    AcquireError, CleanError, DaemonError, HeartbeatError, HistoryError, InboxError, KeepError,
    LogError, ReleaseError, RunError, StatusError, UnkeepError, WatchError, WorktreeError,
};
use lanectl::domain::ids::InvalidName;
use lanectl::infra::{AssembleError, ConfigReadError, InstanceLockError, LocationError};
use thiserror::Error;

use super::client::ClientError;
use super::server::ServeError;

/// Why the command failed, as opposed to what became of the work.
#[derive(Debug, Error)]
pub enum CliError {
    /// The arguments are wrong.
    #[error(transparent)]
    Usage(#[from] clap::Error),
    /// The places of the settings file and the state directory are unknown.
    #[error(transparent)]
    Locations(#[from] LocationError),
    /// The settings file or the environment could not be read.
    #[error(transparent)]
    ConfigRead(#[from] ConfigReadError),
    /// The layers of settings were refused.
    #[error(transparent)]
    Settings(#[from] SettingsError),
    /// The adapters could not be put together.
    #[error(transparent)]
    Assemble(#[from] AssembleError),
    /// `run` failed.
    #[error(transparent)]
    Run(#[from] RunError),
    /// `acquire` failed.
    #[error(transparent)]
    Acquire(#[from] AcquireError),
    /// `release` failed.
    #[error(transparent)]
    Release(#[from] ReleaseError),
    /// `heartbeat` failed.
    #[error(transparent)]
    Heartbeat(#[from] HeartbeatError),
    /// `status` failed.
    #[error(transparent)]
    Status(#[from] StatusError),
    /// `history` failed.
    #[error(transparent)]
    History(#[from] HistoryError),
    /// `log` failed.
    #[error(transparent)]
    Log(#[from] LogError),
    /// `inbox` failed.
    #[error(transparent)]
    Inbox(#[from] InboxError),
    /// `wait` failed.
    #[error(transparent)]
    Wait(#[from] WatchError),
    /// `daemon` failed.
    #[error(transparent)]
    Daemon(#[from] DaemonError),
    /// `clean` failed.
    #[error(transparent)]
    Clean(#[from] CleanError),
    /// `worktrees` failed.
    #[error(transparent)]
    Worktrees(#[from] WorktreeError),
    /// `keep` failed.
    #[error(transparent)]
    Keep(#[from] KeepError),
    /// `unkeep` failed.
    #[error(transparent)]
    Unkeep(#[from] UnkeepError),
    /// `service` failed.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The path of the running `lanectl` could not be read.
    #[error("the path of the running lanectl could not be read")]
    Program(#[source] io::Error),
    /// The daemon's lock could not be taken for a reason other than another
    /// daemon holding it.
    #[error(transparent)]
    Lock(#[from] InstanceLockError),
    /// The daemon's server could not start.
    #[error(transparent)]
    Serve(#[from] ServeError),
    /// A daemon that was reached gave no answer.
    #[error(transparent)]
    Client(#[from] ClientError),
    /// No daemon could be reached, and the command needs one.
    #[error(
        "no daemon answers for the state directory {}: this command asks the daemon, \
         which keeps the lines, the leases and the holds; start it with \
         `lanectl service install` (it registers the daemon as a service of the user), \
         and see whether it runs with `lanectl service status`",
        .state_dir.display()
    )]
    NoDaemon {
        /// The state directory whose daemon was looked for.
        state_dir: PathBuf,
    },
    /// The daemon's hold on places that `clean` or `worktrees` was removing
    /// ended before the removal was done (the daemon stopped).
    #[error(
        "the daemon's hold was lost before the removal was done (the daemon stopped); \
         the removal stopped, and these places were left: {}",
        .left.join(", ")
    )]
    HoldLost {
        /// The places whose hold was lost, as their keys.
        left: Vec<String>,
    },
    /// A name the command made was refused by the domain.
    #[error(transparent)]
    Name(#[from] InvalidName),
    /// The async runtime could not be started.
    #[error("the async runtime could not be started")]
    Runtime(#[source] io::Error),
    /// The result could not be written.
    #[error("the result could not be written")]
    Output(#[source] io::Error),
}

/// The message of `error` followed by the message of each of its causes.
pub fn causes(error: &(dyn std::error::Error + 'static)) -> Vec<String> {
    let mut messages = vec![error.to_string()];
    let mut cause = error.source();
    while let Some(next) = cause {
        messages.push(next.to_string());
        cause = next.source();
    }
    messages
}

/// [`causes`] on one line, joined by `: `.
pub fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    causes(error).join(": ")
}

/// The text printed on stderr for a failure: the outermost layer wraps the
/// error in `anyhow`, and the alternate format prints the whole chain.
pub fn report(error: CliError) -> String {
    format!("{:#}", anyhow::Error::new(error).context("lanectl"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanectl::app::ports::{RunnerError, StoreError};

    #[test]
    fn the_report_names_the_failure_and_each_cause_on_one_line() {
        let cause = io::Error::other("disk gone");
        let error = CliError::Status(StatusError::Store(StoreError::Query(Box::new(cause))));
        assert_eq!(
            report(error),
            "lanectl: the store failed: a query failed: disk gone"
        );
    }

    #[test]
    fn a_chain_lists_the_causes_of_an_error_that_is_not_a_cli_error() {
        let error = RunnerError::NotFound(Box::new(io::Error::other("no such file")));
        assert_eq!(chain(&error), "the program was not found: no such file");
    }
}
