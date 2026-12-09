//! The command's own code: arguments in, a use case called, a result out.
//!
//! This module is part of the binary and not of the library: what it holds is
//! what only the `lanectl` command needs.
//!
//! ```text
//!   argv ──try_parse──> Cli ──commands::execute──> Result<(CliOutcome, Trailer), CliError>
//!    │                                                   │
//!    │ usage error / --help                              ├─ output::emit ──> stdout (result), stderr (why)
//!    └──────────────────────────────────────────────────>├─ trailer::Trailer::line ─> stderr, one line, after the result
//!                                                        ├─ error::report ─> stderr (a failure, with its causes)
//!                                                        └─ exit::exit_code ─> the process's exit code (of the outcome alone)
//!
//!   args     the clap definition: the one description of the commands
//!   commands settings layers, then the daemon asked for what it keeps (`assemble` and the store only
//!            for `daemon`), one use case, shutdown (`daemon` also takes the instance lock and runs
//!            the server)
//!   api      the endpoints of the daemon's server and the types of their answers
//!   wire     the requests and answers of the clients' endpoints, and their conversions to the domain
//!   server   the daemon's HTTP server (axum, on a loopback address; streams as server-sent events)
//!   desk     what the server asks the daemon's App, as a trait object
//!   client   a command asking that server (reqwest); the daemon as the `Lanes` port of `run` and
//!            `acquire`
//!   exit     CliOutcome and `exit_code`
//!   dto      the shape of `--json`
//!   text     the text of stdout
//!   explain  the words of stderr for a result that did not go as asked
//!   output   writes both
//!   error    CliError and its report
//!   until    the time of `keep --until`, as RFC 3339
//!   trailer  the last line about the unread notes of the owner a command named
//! ```
//!
//! # Invariants
//!
//! - The command reads its input, calls the library and writes the result. A
//!   decision about slots, leases or liveness is the library's; here a result
//!   is only worded, serialized and mapped to an exit code.
//! - The async runtime is a single thread, so the signals the library handles
//!   and the child it watches are served by the same loop.
//! - The runtime of every command but `daemon` ends the plain way, which waits
//!   for the threads of its blocking pool: a command that has its answer has
//!   nothing left on them. The `daemon` runtime is closed with
//!   [`Runtime::shutdown_timeout`](tokio::runtime::Runtime::shutdown_timeout)
//!   of [`DAEMON_SHUTDOWN_WAIT`], because the daemon reads the disk on that
//!   pool and a read of a mount that does not answer never returns: the daemon
//!   gives such a read up (`timing.probe_timeout`) and ends on its signal, and
//!   the process must end with it, not wait for a thread nobody can stop. The
//!   same holds for a removal that a cleaning left on that pool when the daemon
//!   gave it up (`DaemonEnd::Abandoned`): the process ends with exit 0 and a
//!   note on stderr, and the hold on the workspace ends by itself.
//! - Warnings the library logs (a store that was busy, a process that could not
//!   be read) go to stderr through `tracing`, one line each.
//!
//! # Errors
//!
//! See [`error::CliError`]. Whatever the failure, the exit code is 125.

mod api;
mod args;
mod client;
mod commands;
mod desk;
mod dto;
mod error;
mod exit;
mod explain;
mod help;
mod notices;
mod output;
mod server;
mod text;
mod trailer;
mod until;
mod wire;

#[cfg(test)]
mod daemon_tests;
#[cfg(test)]
mod daemon_view_tests;
#[cfg(test)]
mod guard_enforce_tests;
#[cfg(test)]
mod guard_tests;
#[cfg(test)]
mod guard_tree_tests;
#[cfg(test)]
mod health_schedule_tests;
#[cfg(test)]
mod health_terms_tests;
#[cfg(test)]
mod health_tests;
#[cfg(test)]
mod notify_tests;
#[cfg(test)]
mod server_tests;
#[cfg(test)]
mod service_tests;
#[cfg(test)]
mod testkit;

use std::io::{self, Write as _};
use std::time::Duration;

use clap::Parser as _;
use lanectl::infra::Environment;

use self::args::{Cli, Command};
use self::error::CliError;
use self::exit::{CliOutcome, exit_code};
use self::output::{Format, emit};
use self::trailer::Trailer;

/// How long the `daemon` command waits for the threads of the blocking pool
/// when it ends, before it leaves them. The plain end of a runtime waits for
/// them without limit, and a read of a disk that does not answer (a network
/// mount that is gone) never returns, so the process would never end. A thread
/// that is still there after this is abandoned and dies with the process.
const DAEMON_SHUTDOWN_WAIT: Duration = Duration::from_secs(1);

/// Runs the command line of this process and returns its exit code.
pub fn main_code() -> u8 {
    init_logging();
    let (format, result) = start();
    // The trailer is kept apart from the outcome from here on: the exit code and
    // the output are made from the outcome, and the trailer is written last.
    let (result, trailer) = match result {
        Ok((outcome, trailer)) => (Ok(outcome), trailer),
        Err(error) => (Err(error), Trailer::Nothing),
    };
    let result = result.and_then(|outcome| {
        let (mut stdout, mut stderr) = (io::stdout().lock(), io::stderr().lock());
        emit(format, &outcome, &mut stdout, &mut stderr)
            .map(|()| outcome)
            .map_err(CliError::Output)
    });
    let code = exit_code(&result);
    match result {
        Ok(_) => {
            if let Some(line) = trailer.line() {
                // A line that cannot be written to stderr cannot be reported
                // there either, and it changes no result.
                let _ = writeln!(io::stderr(), "{line}");
            }
        }
        Err(error) => eprintln!("{}", error::report(error)),
    }
    code
}

/// Parses the arguments and runs the command they ask for.
fn start() -> (Format, Result<(CliOutcome, Trailer), CliError>) {
    match Cli::try_parse() {
        Ok(cli) => (Format::from_flag(cli.json), run_blocking(cli)),
        Err(error) if error.use_stderr() => (Format::Text, Err(CliError::Usage(error))),
        Err(help) => (
            Format::Text,
            Ok((CliOutcome::Help(help.to_string()), Trailer::Nothing)),
        ),
    }
}

fn run_blocking(cli: Cli) -> Result<(CliOutcome, Trailer), CliError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(CliError::Runtime)?;
    let is_daemon = matches!(cli.command, Command::Daemon);
    let result = runtime.block_on(commands::execute(cli, Environment::from_process()));
    if is_daemon {
        runtime.shutdown_timeout(DAEMON_SHUTDOWN_WAIT);
    }
    result
}

/// Shows the library's warnings on stderr, one line each.
fn init_logging() {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_writer(io::stderr)
        .with_target(false)
        .without_time()
        .init();
}
