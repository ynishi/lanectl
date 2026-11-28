//! The reaction loop of the daemon: runs what an alert asked for (commands, and
//! the cleaning of a disk alert), one order at a time, apart from every check.
//!
//! ```text
//!   mpsc (capacity 1) ──recv──> order
//!        running := true                       before any await, so the slow loop sees it
//!        for each reaction of the order, in turn:
//!            stop flag set? ──> record ReactionSkipped(ShuttingDown), leave the rest
//!            Command: Runner::spawn ──┬─ Err ──> ReactionRan { NotStarted }
//!                                     └─ child: wait ──> ReactionRan { Completed(exit) }
//!                                       stop flag set while it runs
//!                                          ──> pass_on(Terminate), then kill after timing.signal_grace
//!            Clean:   App::clean over the volume of the alert, with a CleanCancel
//!                     select! { clean ends ──> go on
//!                               stop flag set ──> raise the cancel (the cleaning closes: between two
//!                                  directories, or its tool is asked to end), then timing.signal_grace passed
//!                                  ──> drop the clean, record ReactionAbandoned, leave the rest }
//!        running := false
//!   the channel is closed and empty ──> the loop ends: Finished, or Abandoned if a clean was given up
//! ```
//!
//! # Invariants
//!
//! - Nothing in the slow loop or the guard loop awaits a command: the reaction
//!   loop is a future of its own, so a command that runs for minutes delays no
//!   round of the guard and no check.
//! - The "running" flag is set the moment an order is taken, with no await
//!   between taking it and setting it, and cleared only after the order is
//!   over. An order that comes while it is set is skipped by the slow loop and
//!   is never kept for later: a shortage that is over by then must not be
//!   answered.
//! - The commands of an order run in turn, each after the one before has ended.
//!   A command that fails or exits non-zero does not stop the ones after it:
//!   each is recorded with how it ended ([`WatchEvent::ReactionRan`]).
//! - A stop reaches a running command as the first signal reaches a child of
//!   `run` ([`stop_child`](super::stop_child)): it is passed on gracefully
//!   (SIGTERM, whichever signal ended the daemon), and the child is killed when
//!   `timing.signal_grace` has passed. The commands of the order that have not
//!   started are not run, and that is recorded once as
//!   [`ReactionSkipped`](WatchEvent::ReactionSkipped) with
//!   [`SkipReason::ShuttingDown`].
//! - A command runs as the user lanectl runs as, in the directory the daemon
//!   was started in (the runner's `.`), with the daemon's environment and no
//!   recipe's. It comes only from the user's own settings file, never from a
//!   repository.
//! - A command whose end cannot be learned is killed and not recorded as run:
//!   a [`RunOutcome`] says how a command ended, and here nothing is known.
//! - A cleaning is run as `lanectl clean` is, with the scope of the volume that
//!   ran short and no `--dry-run`; what it does is still limited by
//!   `cleanup.mode`, which is `dry_run` unless the user wrote otherwise. A
//!   cleaning that the daemon's stop finds running is told to cancel (the
//!   [`CleanCancel`] it was given is raised) and waited for for
//!   `timing.signal_grace`, as a command is. The cleaning closes by itself when
//!   it can: it stops between two directories, or asks the tool it runs to end
//!   and kills it after `timing.signal_grace`, ends its hold and returns. If it
//!   is still running when the grace period is over (a directory removal that
//!   hangs, or a tool that ignores the request for as long as the grace
//!   period, since the tool's own kill falls due just after the daemon's wait
//!   is over), its future is dropped (the last step of `clean`, which would
//!   end its hold, does not run; the hold ends when its holder is gone or at its
//!   time limit), [`ReactionAbandoned`](WatchEvent::ReactionAbandoned) is
//!   recorded, and the loop reports that the daemon ended
//!   [`DaemonEnd::Abandoned`]. A removal already started on its thread goes on
//!   until the process ends, and the handle of a tool that still runs KILLS its
//!   process group when it is dropped (see the clean tools port): a tool that
//!   ignored the request to end is not left running without the hold. The kill
//!   is one system call and is not waited for.
//! - A record that cannot be written is a warning; the loop goes on.

use std::collections::BTreeMap;
use std::path::PathBuf;

use tokio::sync::{mpsc, watch};

use super::clean::CleanRequest;
use super::clean_cancel::CleanCancel;
use super::context::App;
use super::daemon::DaemonEnd;
use super::ports::{
    CleanTools, Cleaner, Clock, OutputClockReader, Probe, ProcessTable, Runner, RunnerError,
    RunningChild, Store, WorkspaceFinder, WorkspaceInspector, WorkspaceLocation,
};
use super::stop_child::Grace;
use crate::domain::cleanup::CleanScope;
use crate::domain::health::{GaugeKind, Reaction, ReactionOrder, SkipReason};
use crate::domain::ids::EnvName;
use crate::domain::job::{ChildExit, CommandLine, RunOutcome, Signal};
use crate::domain::watch::WatchEvent;

impl<S, C, I, P, R, G, W, H, L, K> App<S, C, I, P, R, G, W, H, L, K>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    R: Runner,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe,
    L: Cleaner + OutputClockReader + CleanTools,
{
    /// Takes the orders as they come and runs each to its end, until the
    /// channel is closed and empty. `running` is true while an order is
    /// taken or runs; `stopped` turns true when the daemon is told to stop.
    /// It says whether a cleaning was given up on the way.
    pub(super) async fn reaction_loop(
        &self,
        mut orders: mpsc::Receiver<ReactionOrder>,
        running: watch::Sender<bool>,
        mut stopped: watch::Receiver<bool>,
    ) -> DaemonEnd {
        let mut end = DaemonEnd::Finished;
        while let Some(order) = orders.recv().await {
            running.send_replace(true);
            if self.run_order(&order, &mut stopped).await == DaemonEnd::Abandoned {
                end = DaemonEnd::Abandoned;
            }
            running.send_replace(false);
        }
        end
    }

    /// Runs the reactions of one order in turn, recording how each ended.
    /// `Abandoned` when a cleaning was given up, and then the rest of the order
    /// is not run.
    async fn run_order(
        &self,
        order: &ReactionOrder,
        stopped: &mut watch::Receiver<bool>,
    ) -> DaemonEnd {
        let kind = order.kind();
        let location = WorkspaceLocation::new(PathBuf::from("."));
        for reaction in order.reactions() {
            if *stopped.borrow() {
                self.record_watch(WatchEvent::ReactionSkipped {
                    at: self.ports.clock.now(),
                    kind,
                    reason: SkipReason::ShuttingDown,
                })
                .await;
                return DaemonEnd::Finished;
            }
            match reaction {
                Reaction::Command(line) => {
                    if let Some(outcome) = self.run_command(line, &location, stopped).await {
                        self.record_watch(WatchEvent::ReactionRan {
                            at: self.ports.clock.now(),
                            kind,
                            command: line.clone(),
                            outcome,
                        })
                        .await;
                    }
                }
                Reaction::Clean(scope) => {
                    if self.run_clean(kind, scope, stopped).await == DaemonEnd::Abandoned {
                        return DaemonEnd::Abandoned;
                    }
                }
            }
        }
        DaemonEnd::Finished
    }

    /// Runs a cleaning of `scope` and waits for it, unless the daemon is
    /// stopped and `timing.signal_grace` passes first: then the cleaning is
    /// given up.
    async fn run_clean(
        &self,
        kind: GaugeKind,
        scope: CleanScope,
        stopped: &mut watch::Receiver<bool>,
    ) -> DaemonEnd {
        let grace = self.settings.timing().signal_grace();
        let finished = {
            let (switch, cancel) = CleanCancel::new();
            let clean = self.clean(CleanRequest {
                scope,
                dry_run: false,
                cancel,
            });
            tokio::pin!(clean);
            let given_up = async {
                while !*stopped.borrow() {
                    if stopped.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
                // The stop cancels the cleaning, which then closes by itself:
                // it stops between two directories, or asks a tool to end,
                // releases its hold and returns. Only a cleaning that is still
                // running when the grace period is over is given up.
                switch.raise();
                self.ports.clock.sleep(grace).await;
            };
            tokio::select! {
                biased;
                done = &mut clean => Some(done),
                () = given_up => None,
            }
        };
        match finished {
            Some(Ok(report)) => {
                tracing::debug!(mode = ?report.mode, "a cleaning of a disk alert ended");
                DaemonEnd::Finished
            }
            Some(Err(error)) => {
                tracing::warn!(?error, "a cleaning of a disk alert failed");
                DaemonEnd::Finished
            }
            None => {
                tracing::warn!(
                    "a cleaning was still running when the daemon stopped; it was given up"
                );
                self.record_watch(WatchEvent::ReactionAbandoned {
                    at: self.ports.clock.now(),
                    kind,
                })
                .await;
                DaemonEnd::Abandoned
            }
        }
    }

    /// Starts `line` and waits for it. `None` when how it ended is not known.
    async fn run_command(
        &self,
        line: &CommandLine,
        location: &WorkspaceLocation,
        stopped: &mut watch::Receiver<bool>,
    ) -> Option<RunOutcome> {
        let no_env: BTreeMap<EnvName, String> = BTreeMap::new();
        let child = match self.ports.runner.spawn(line, location, &no_env).await {
            Ok(child) => child,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    program = line.program(),
                    "a reaction could not be started"
                );
                return Some(RunOutcome::NotStarted(error.spawn_failure()));
            }
        };
        match self.await_reaction(&child, stopped).await {
            Ok(exit) => Some(RunOutcome::Completed(exit)),
            Err(error) => {
                tracing::warn!(
                    ?error,
                    program = line.program(),
                    "the end of a reaction could not be learned; it was killed"
                );
                self.kill_quietly(&child);
                None
            }
        }
    }

    /// Waits for the child to end. A stop passes SIGTERM on at once, and the
    /// grace period that follows ends in a kill.
    async fn await_reaction(
        &self,
        child: &R::Child,
        stopped: &mut watch::Receiver<bool>,
    ) -> Result<ChildExit, RunnerError> {
        let mut grace = Grace::Idle;
        loop {
            // A stop that came before the child started is seen here; one that
            // comes while it runs is seen by the select below.
            if matches!(grace, Grace::Idle) && *stopped.borrow() {
                grace = self.pass_on(grace, child, Signal::Terminate);
            }
            grace = self.kill_when_due(grace, child);
            let may_stop = matches!(grace, Grace::Idle);
            let until_kill = self.sleep_until_due(grace.due(None));
            tokio::select! {
                biased;
                exit = child.wait() => return exit,
                _ = stopped.changed(), if may_stop => {
                    grace = self.pass_on(grace, child, Signal::Terminate);
                }
                () = until_kill => {}
            }
        }
    }

    /// Appends one event to the record of the daemon; a failure is a warning.
    pub(super) async fn record_watch(&self, event: WatchEvent) {
        let written = self
            .ports
            .store
            .write(move |tx| tx.append_watch_event(&event))
            .await;
        if let Err(error) = written {
            tracing::warn!(?error, "an event of the daemon could not be recorded");
        }
    }
}
