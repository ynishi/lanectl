//! Running one tool of a cleaning and waiting for it, under the budget of the
//! workspace and the cancel of the cleaning (rules R-U5, R-U7, R-U9 and R-U13
//! of the cleanup).
//!
//! ```text
//!   run_tool(workspace, step, budget, cancel) ──> run_program(command, (workspace, place), budget, cancel)
//!   a sweep ───────────────────────────────────> run_program(command, (the directory it frees space on,
//!                                                                      the empty place), budget, cancel)
//!   run_program
//!        CleanTools::start(command, workspace, place) ── Err ──> RunnerError::tool_end: NotStarted(why),
//!                                                               or DirectoryGone for a directory that is not there
//!                                                     └─ child ──> await_tool
//!   await_tool   loop {
//!                    WorkBudget::standing(now, cancel) ──> Stop(cause)   (while nothing was asked yet)
//!                         ──> pass_on(Terminate), asked := cause, kill at now + timing.signal_grace
//!                    kill_when_due
//!                    select! { biased;
//!                        child.wait() ──> ToolEnd::ended(exit, asked)            (a wait that fails: kill, EndUnknown)
//!                        the cancel is raised | the deadline of the budget comes | the kill is due }
//!                }
//! ```
//!
//! # Invariants
//!
//! - Whether the work goes on is the domain's
//!   ([`WorkBudget::standing`](crate::domain::cleanup::WorkBudget::standing));
//!   this module only waits for the moment that answer could change, and
//!   matches on it.
//! - A tool is stopped as the child of `run` and the command of a reaction are
//!   ([`stop_child`](super::stop_child), one copy): it is asked to end, and
//!   killed when `timing.signal_grace` has passed. The cause it was asked for
//!   is the end that is recorded, whatever status it then ended with.
//! - The tool is awaited to its end. The hold of the workspace is not released
//!   before it has ended, because a tool that is left running removes what a
//!   job may then be building.
//! - A tool that cannot be started, or whose end cannot be learned, is an end
//!   to report and not an error: the cleaning of the other workspaces goes on.
//!   A workspace or a place that disappeared since the places were searched is
//!   told as such ([`ToolEnd::DirectoryGone`]), not as a program that was not
//!   found.
//! - A tool that is still running when this future is dropped is killed by the
//!   drop of its handle (see the clean tools port), so a cleaning that is given
//!   up never leaves a tool running without the hold of its workspace.

use super::clean_cancel::CleanCancel;
use super::context::App;
use super::ports::{CleanTools, Clock, RunningChild};
use super::stop_child::Grace;
use crate::domain::cleanup::{PlaceDir, Standing, StopCause, ToolEnd, ToolStep, WorkBudget};
use crate::domain::ids::WorkspaceKey;
use crate::domain::job::{CommandLine, Signal};

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    C: Clock,
    L: CleanTools,
{
    /// Starts `step` for `workspace` and waits for it. How it ended, or that it
    /// could not be started.
    pub(super) async fn run_tool(
        &self,
        workspace: &WorkspaceKey,
        step: &ToolStep,
        budget: &WorkBudget,
        cancel: &CleanCancel,
    ) -> ToolEnd {
        self.run_program(&step.command(), (workspace, &step.place), budget, cancel)
            .await
    }

    /// Starts `command` in `directory` (a workspace and a place of it; for a
    /// sweep, the directory it frees space on and the empty place) and waits
    /// for it. This is the one function that starts what a cleaning runs and
    /// waits for it, for a tool and for a sweep: the same port, the same
    /// process group, the same stop at the budget or a cancel.
    pub(super) async fn run_program(
        &self,
        command: &CommandLine,
        directory: (&WorkspaceKey, &PlaceDir),
        budget: &WorkBudget,
        cancel: &CleanCancel,
    ) -> ToolEnd {
        let (workspace, place) = directory;
        let child = match self.ports.cleaner.start(command, workspace, place).await {
            Ok(child) => child,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    program = command.program(),
                    %workspace,
                    "a cleaning tool could not be started"
                );
                return error.tool_end();
            }
        };
        self.await_tool(&child, budget, cancel).await
    }

    /// Waits for the tool to end. When the budget is over or the cleaning is
    /// cancelled, the tool is asked to end, and killed after the grace period.
    async fn await_tool(
        &self,
        child: &impl RunningChild,
        budget: &WorkBudget,
        cancel: &CleanCancel,
    ) -> ToolEnd {
        let mut grace = Grace::Idle;
        let mut asked: Option<StopCause> = None;
        loop {
            if matches!(grace, Grace::Idle)
                && let Standing::Stop(cause) =
                    budget.standing(self.ports.clock.now(), cancel.state())
            {
                asked = Some(cause);
                grace = self.pass_on(grace, child, Signal::Terminate);
            }
            grace = self.kill_when_due(grace, child);
            let may_stop = matches!(grace, Grace::Idle);
            let until_deadline = self.sleep_until_due(Some(budget.deadline()));
            let until_kill = self.sleep_until_due(grace.due(None));
            tokio::select! {
                biased;
                exit = child.wait() => {
                    return match exit {
                        Ok(exit) => ToolEnd::ended(exit, asked),
                        Err(error) => {
                            tracing::warn!(
                                ?error,
                                "the end of a cleaning tool could not be learned; it was killed"
                            );
                            self.kill_quietly(child);
                            ToolEnd::EndUnknown
                        }
                    };
                }
                () = cancel.raised(), if may_stop => {}
                () = until_deadline, if may_stop => {}
                () = until_kill => {}
            }
        }
    }
}
