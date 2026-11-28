//! The stopper port on Unix: `nix` to signal one process, `sysinfo` to be sure
//! it is the process that was meant.
//!
//! ```text
//!   stop(process, kind)
//!       spawn_blocking ──> stop_with(os, process, kind)
//!
//!   stop_with
//!       pid is 0, 1, past i32::MAX (a negative id) or lanectl's own  ──> Denied     nothing is sent
//!       read the start time of the pid, afresh
//!           gone (or a zombie)                    ──> NotThere
//!           another start time than `process`     ──> Replaced
//!           unreadable                            ──> StopError::Unreadable
//!       kill(pid, signal of kind)                 Graceful ──> SIGTERM    Forced ──> SIGKILL
//!           ok ──> Asked        ESRCH ──> NotThere        EPERM ──> Denied        other ──> StopError::Signal
//! ```
//!
//! # Invariants
//!
//! - This is the only place that says which signal a [`StopKind`] is. The
//!   gentle request is the same number `run` passes on to its child
//!   ([`signal_number`] of `Terminate`), so the two cannot differ.
//! - One process is signalled: `kill` with a positive id. No call here takes a
//!   process group or a negative id, which the system reads as a group, and no
//!   id that is not a plain process: 0 (the caller's own group), 1 (init), an
//!   id that is negative as a signed number, or the id of lanectl itself, is
//!   [`StopOutcome::Denied`] and nothing is sent. The checks are made before
//!   the process table is read.
//! - The start time is read again right before the signal, with the same read
//!   that identifies a process, so the two compare equal for the same process.
//!   A process whose id was reused, even by one that started in the same second
//!   (which cannot be told apart, as for every process lanectl follows), is the
//!   limit of what this can promise; any other process is [`StopOutcome::Replaced`]
//!   and is not signalled.
//! - Reading the process table and sending the signal block, so both run on
//!   tokio's blocking pool. Nothing is kept between calls.
//!
//! # Errors
//!
//! [`StopError::Unreadable`]: the start time of the process could not be read,
//! so it was not signalled. [`StopError::Signal`]: the system refused the
//! signal for a reason other than the process being gone or not ours, or the
//! blocking task failed.

use nix::errno::Errno;
use nix::sys::signal::{Signal as OsSignal, kill};
use nix::unistd::Pid;

use super::process_sysinfo::{Seen, read_one};
use crate::app::ports::{ProcessStopper, StopError};
use crate::app::signal_number;
use crate::domain::guard::{StopKind, StopOutcome};
use crate::domain::job::Signal;
use crate::domain::owner::ProcessIdentity;

/// Asks processes to stop with a signal.
#[derive(Debug, Clone, Copy, Default)]
pub struct NixStopper;

/// What the stopper needs from the machine, so that the rules above can be
/// tested without sending a signal to anything.
trait Os {
    /// The process id of lanectl itself.
    fn own_pid(&self) -> u32;
    /// What a fresh read says about `pid`.
    fn read(&self, pid: u32) -> Seen;
    /// Sends `signal` to the one process `pid`.
    fn send(&self, pid: Pid, signal: OsSignal) -> Result<(), Errno>;
}

/// The machine lanectl runs on.
struct Machine;

impl Os for Machine {
    fn own_pid(&self) -> u32 {
        std::process::id()
    }

    fn read(&self, pid: u32) -> Seen {
        read_one(pid)
    }

    fn send(&self, pid: Pid, signal: OsSignal) -> Result<(), Errno> {
        kill(pid, signal)
    }
}

impl ProcessStopper for NixStopper {
    async fn stop(
        &self,
        process: ProcessIdentity,
        kind: StopKind,
    ) -> Result<StopOutcome, StopError> {
        match tokio::task::spawn_blocking(move || stop_with(&Machine, process, kind)).await {
            Ok(answer) => answer,
            Err(error) => Err(StopError::Signal(Box::new(error))),
        }
    }
}

/// The signal that asks in the way `kind` says.
fn signal_of(kind: StopKind) -> Result<OsSignal, StopError> {
    match kind {
        StopKind::Graceful => OsSignal::try_from(i32::from(signal_number(Signal::Terminate)))
            .map_err(|error| StopError::Signal(Box::new(error))),
        StopKind::Forced => Ok(OsSignal::SIGKILL),
    }
}

/// The process a signal may be sent to for `pid`, or `None` when `pid` must
/// not be a target: 0, 1, an id that is negative as a signed number, and
/// `own`.
fn target(pid: u32, own: u32) -> Option<Pid> {
    let raw = i32::try_from(pid).ok()?;
    (raw > 1 && pid != own).then(|| Pid::from_raw(raw))
}

/// Asks `process` to stop, if it is still the process that was meant.
fn stop_with(
    os: &impl Os,
    process: ProcessIdentity,
    kind: StopKind,
) -> Result<StopOutcome, StopError> {
    let Some(pid) = target(process.pid(), os.own_pid()) else {
        tracing::warn!(
            pid = process.pid(),
            "a process that must not be a target was named; nothing was sent"
        );
        return Ok(StopOutcome::Denied);
    };
    match os.read(process.pid()) {
        Seen::Gone => return Ok(StopOutcome::NotThere),
        Seen::Running(started_at) if started_at != process.started_at() => {
            return Ok(StopOutcome::Replaced);
        }
        Seen::Running(_) => {}
        Seen::Unreadable => {
            return Err(StopError::Unreadable(Box::new(NoStartTime {
                pid: process.pid(),
            })));
        }
    }
    match os.send(pid, signal_of(kind)?) {
        Ok(()) => Ok(StopOutcome::Asked),
        Err(Errno::ESRCH) => Ok(StopOutcome::NotThere),
        Err(Errno::EPERM) => Ok(StopOutcome::Denied),
        Err(error) => Err(StopError::Signal(Box::new(error))),
    }
}

/// The process exists, but its start time could not be read.
#[derive(Debug, thiserror::Error)]
#[error("process {pid} has no readable start time")]
struct NoStartTime {
    pid: u32,
}

#[cfg(test)]
mod tests;
