//! Every way the command itself fails, in one enum.
//!
//! A failure of lanectl (the settings, the store, the place for its files, the
//! command line) is a [`CliError`]; what became of the work (it ran, it was
//! refused a slot, it was cancelled) is a [`CliOutcome`](super::exit::CliOutcome)
//! and never an error here. The outermost layer writes it on stderr as one line
//! of JSON, `lanectl: {"error":[...]}`: the message of the error and then the
//! message of each of its causes, as the daemon answers a failure.
//!
//! # Errors
//!
//! Each variant forwards the message and the causes of the error it wraps, so
//! the list on stderr names what failed and, after it, why:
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
//!   [`CliError::Heartbeat`], [`CliError::Status`], [`CliError::Wait`] and
//!   [`CliError::Daemon`]: the use case failed (the store, the workspace, the
//!   recipes, the process named by `--pid`, the process the daemon runs as). A
//!   use case the daemon runs for a command and that fails there (a path that
//!   cannot be read, an `--until` that is already past) is a
//!   [`CliError::Client`] whose message is the daemon's.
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
//!   `status`, `clean`, `worktrees`, `history`, `log`, `inbox`, `keep` and
//!   `unkeep` ask the daemon, and none answers for the state directory (no address file, or
//!   nothing takes a connection at it). The message says to start it with
//!   `lanectl service install`. A `clean` or `worktrees` whose daemon stopped
//!   before the removal was done is a [`CliError::Client`] that says so.
//! - [`CliError::Name`]: a name made by the command was refused by the domain.
//! - [`CliError::Runtime`]: the async runtime could not be started.
//! - [`CliError::Output`]: the result could not be written to stdout.

use std::io;
use std::path::PathBuf;

use lanectl::app::ports::ServiceError;
use lanectl::app::settings::SettingsError;
use lanectl::app::{
    AcquireError, DaemonError, HeartbeatError, ReleaseError, RunError, StatusError, WatchError,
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
    /// `wait` failed.
    #[error(transparent)]
    Wait(#[from] WatchError),
    /// `daemon` failed.
    #[error(transparent)]
    Daemon(#[from] DaemonError),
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

/// The line written on stderr for a failure, without its newline:
/// `lanectl: {"error":[...]}`, the error and each of its causes.
pub fn report(error: &CliError) -> String {
    format!("lanectl: {}", serde_json::json!({ "error": causes(error) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanectl::app::ports::StoreError;

    #[test]
    fn the_report_is_one_line_of_json_with_the_failure_and_each_cause() {
        let cause = io::Error::other("disk \"gone\"");
        let error = CliError::Status(StatusError::Store(StoreError::Query(Box::new(cause))));
        assert_eq!(
            report(&error),
            r#"lanectl: {"error":["the store failed","a query failed","disk \"gone\""]}"#
        );
    }
}
