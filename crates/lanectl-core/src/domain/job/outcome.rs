//! How a job's run, wait or lease ended, as closed sets of values.
//!
//! Each end is a type so that a caller matches on it and no caller keeps a
//! status string or an exit code to interpret. Turning these values into a
//! process exit code is the command's job; the domain only records what
//! happened.

use thiserror::Error;

/// A signal lanectl receives and passes on to a child it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum Signal {
    /// The user interrupted (Ctrl-C).
    Interrupt,
    /// A request to terminate.
    Terminate,
    /// The controlling terminal went away.
    Hangup,
}

/// A signal number outside 1 to 64 was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("signal number {0} is outside 1..=64")]
pub struct InvalidSignalNumber(pub u8);

/// The number of the signal that ended a child. Any signal can end a child
/// (SIGKILL, SIGSEGV, ...), so this is a number, not the three lanectl
/// forwards ([`Signal`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct TerminationSignal(u8);

#[cfg(feature = "infra")]
crate::domain::names::deserialize_through!(TerminationSignal, u8, TerminationSignal::new);

impl TerminationSignal {
    /// Wraps a signal number.
    ///
    /// # Errors
    ///
    /// [`InvalidSignalNumber`] when `number` is not in 1 to 64.
    pub const fn new(number: u8) -> Result<Self, InvalidSignalNumber> {
        match number {
            1..=64 => Ok(Self(number)),
            _ => Err(InvalidSignalNumber(number)),
        }
    }

    /// The signal number.
    pub const fn get(&self) -> u8 {
        self.0
    }
}

/// How a child process that lanectl started came to an end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum ChildExit {
    /// It exited with this status code.
    Exited(i32),
    /// A signal ended it.
    Signaled(TerminationSignal),
}

/// Why a child could not be started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum SpawnFailure {
    /// The program was not found.
    NotFound,
    /// The program was found but is not executable.
    NotExecutable,
    /// Any other reason; the cause is kept by the caller.
    Other,
}

/// The result of running a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum RunOutcome {
    /// The child was started and ended this way.
    Completed(ChildExit),
    /// The child was never started. Kept apart from a child that exited with a
    /// status such as 127, so the record can tell the two apart and running-time
    /// statistics can leave the failed starts out.
    NotStarted(SpawnFailure),
}

/// How a job that held a slot ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum JobEnd {
    /// A command lanectl ran reached an outcome.
    Ran(RunOutcome),
    /// A manual lease was given back by whoever held it.
    Released {
        /// What the holder said about its work, if anything.
        result: Option<String>,
    },
}

/// Why a waiting job was cancelled by its own requester.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum CancelReason {
    /// The requester did not want to wait and no slot was free.
    NoWait,
    /// The requester's waiting time ran out.
    WaitTimeout,
    /// A signal told the requester to stop.
    Signal(Signal),
    /// No slot can come by waiting (see
    /// [`WaitOutlook::Never`](crate::domain::queue::WaitOutlook::Never)), so
    /// the job was taken out of the line at once.
    Unservable,
}

/// Why a waiting job was removed from the queue by someone else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum WaiterExpiry {
    /// Its owner is gone.
    OwnerGone,
    /// Its owner's process id is held by another process.
    OwnerReplaced,
    /// Its owner did not show it was still waiting within the allowed time,
    /// even though it may be alive.
    SeenStale,
}

/// The verdict on a waiting job. See `Job::waiter_liveness`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaiterLiveness {
    /// Keep the job in the queue.
    Alive,
    /// Remove it, for this reason.
    Expired(WaiterExpiry),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signal_number_is_accepted_from_1_to_64_only() {
        assert_eq!(TerminationSignal::new(1).unwrap().get(), 1);
        assert_eq!(TerminationSignal::new(9).unwrap().get(), 9);
        assert_eq!(TerminationSignal::new(64).unwrap().get(), 64);
        assert_eq!(TerminationSignal::new(0), Err(InvalidSignalNumber(0)));
        assert_eq!(TerminationSignal::new(65), Err(InvalidSignalNumber(65)));
    }

    #[test]
    fn a_failed_start_is_not_the_same_value_as_a_child_that_exited_127() {
        let not_started = RunOutcome::NotStarted(SpawnFailure::NotFound);
        let exited = RunOutcome::Completed(ChildExit::Exited(127));
        assert_ne!(not_started, exited);
    }
}
