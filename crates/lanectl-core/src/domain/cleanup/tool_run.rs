//! What became of a run of a tool, as the report and the record say it
//! (rules R-U7 and R-U13 of the cleanup).
//!
//! ```text
//!   ToolStep { by, place, command }
//!        dry run                      ──> ToolRun { result: WouldRun }     nothing was started
//!        started, and it ended        ──> ToolRun { result: Ran(ToolEnd) }
//!
//!   ToolEnd::ended(how the child ended, whether it was asked to stop)
//!        Exited(code)               it ended by itself, with this status (non-zero is a failure of the tool)
//!        Signaled(signal)           a signal ended it, and nobody here sent it
//!        Stopped(StopCause)         it was asked to end because the budget was over or the cleaning was
//!                                   cancelled, and it has ended (on its own or killed after the grace)
//!        NotStarted(SpawnFailure)   the program could not be started
//!        DirectoryGone              the workspace or the place was gone when the tool was to start in it
//!        EndUnknown                 how it ended could not be learned; it was killed
//! ```
//!
//! # Invariants
//!
//! - A tool that exits non-zero, is stopped or cannot be started is told in the
//!   report and in the record, and does not stop the cleaning of the other
//!   workspaces.
//! - [`ToolEnd::ended`] is the one place a child's end and the stop that was
//!   asked of it become a [`ToolEnd`]: a child that was asked to stop is
//!   [`ToolEnd::Stopped`] whatever status it then ended with, because the cause
//!   is what a person looks for.
//! - A directory that disappeared between the search for places and the tool is
//!   not the program that was not found: the adapter looks at the directory
//!   before it starts anything and says so ([`ToolEnd::DirectoryGone`]), so
//!   [`ToolEnd::NotStarted`] with [`SpawnFailure::NotFound`] means the program,
//!   except when the directory vanished between that look and the start, which
//!   the adapter cannot tell apart.
//! - A dry run starts nothing, so it has no end: [`ToolResult::WouldRun`] says
//!   which program with which arguments would run, and where.
//! - What a run is told of carries the program and its arguments as lanectl
//!   gave them, and the place it ran for: no more of the tool than that.

use super::{PlaceDir, StopCause, ToolBy, ToolProgram};
use crate::domain::job::{ChildExit, SpawnFailure, TerminationSignal};

/// How a run of a tool ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum ToolEnd {
    /// It ended by itself with this status.
    Exited(i32),
    /// A signal that lanectl did not send ended it.
    Signaled(TerminationSignal),
    /// It was asked to end for this cause, and it has.
    Stopped(StopCause),
    /// It could not be started.
    NotStarted(SpawnFailure),
    /// It could not be started because the directory it was to start in, the
    /// workspace or the place, was not there any more: it was removed after the
    /// places were searched. Not a failure of the program.
    DirectoryGone,
    /// How it ended could not be learned; it was killed.
    EndUnknown,
}

impl ToolEnd {
    /// How a child that ended as `exit` says, given whether it had been asked
    /// to stop and why.
    pub fn ended(exit: ChildExit, asked_to_stop: Option<StopCause>) -> Self {
        match (asked_to_stop, exit) {
            (Some(cause), _) => Self::Stopped(cause),
            (None, ChildExit::Exited(code)) => Self::Exited(code),
            (None, ChildExit::Signaled(signal)) => Self::Signaled(signal),
        }
    }

    /// Why it was asked to stop, when it was.
    pub fn stop_cause(self) -> Option<StopCause> {
        match self {
            Self::Stopped(cause) => Some(cause),
            Self::Exited(_)
            | Self::Signaled(_)
            | Self::NotStarted(_)
            | Self::DirectoryGone
            | Self::EndUnknown => None,
        }
    }
}

/// What came of one run of a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ToolResult {
    /// It would run, and was not started: a dry run.
    WouldRun,
    /// It was started, and ended this way.
    Ran(ToolEnd),
}

/// One run of a tool, for the report.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ToolRun {
    /// Who asked for it.
    pub by: ToolBy,
    /// The place it was for.
    pub place: PlaceDir,
    /// The program.
    pub program: ToolProgram,
    /// Its final arguments.
    pub args: Vec<String>,
    /// What came of it.
    pub result: ToolResult,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signaled() -> ChildExit {
        ChildExit::Signaled(TerminationSignal::new(9).unwrap())
    }

    #[test]
    fn a_child_that_was_not_asked_to_stop_ended_by_itself_or_by_a_signal_from_elsewhere() {
        assert_eq!(
            ToolEnd::ended(ChildExit::Exited(0), None),
            ToolEnd::Exited(0)
        );
        assert_eq!(
            ToolEnd::ended(ChildExit::Exited(3), None),
            ToolEnd::Exited(3)
        );
        assert_eq!(
            ToolEnd::ended(signaled(), None),
            ToolEnd::Signaled(TerminationSignal::new(9).unwrap())
        );
    }

    #[test]
    fn a_child_that_was_asked_to_stop_is_stopped_for_the_cause_whatever_its_status() {
        for cause in StopCause::ALL {
            for exit in [ChildExit::Exited(0), ChildExit::Exited(1), signaled()] {
                assert_eq!(ToolEnd::ended(exit, Some(cause)), ToolEnd::Stopped(cause));
            }
        }
    }

    #[test]
    fn a_directory_that_is_gone_is_neither_a_stop_nor_a_program_that_was_not_found() {
        assert_eq!(ToolEnd::DirectoryGone.stop_cause(), None);
        assert_ne!(
            ToolEnd::DirectoryGone,
            ToolEnd::NotStarted(SpawnFailure::NotFound)
        );
        for cause in StopCause::ALL {
            assert_eq!(ToolEnd::Stopped(cause).stop_cause(), Some(cause));
        }
    }
}
