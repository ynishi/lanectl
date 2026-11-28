//! The reaction loop of the daemon: runs the commands an alert asked for, one
//! order at a time, apart from every check.
//!
//! ```text
//!   mpsc (capacity 1) ──recv──> order
//!        running := true                       before any await, so the slow loop sees it
//!        for each command of the order, in turn:
//!            stop flag set? ──> record ReactionSkipped(ShuttingDown), leave the rest
//!            Runner::spawn ──┬─ Err ──> ReactionRan { NotStarted }
//!                            └─ child: wait ──> ReactionRan { Completed(exit) }
//!                                       stop flag set while it runs
//!                                          ──> pass_on(Terminate), then kill after timing.signal_grace
//!        running := false
//!   the channel is closed and empty ──> the loop ends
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
//! - A record that cannot be written is a warning; the loop goes on.

use std::collections::BTreeMap;
use std::path::PathBuf;

use tokio::sync::{mpsc, watch};

use super::context::App;
use super::ports::{Clock, Runner, RunnerError, RunningChild, Store, WorkspaceLocation};
use super::stop_child::Grace;
use crate::domain::health::{ReactionOrder, SkipReason};
use crate::domain::ids::EnvName;
use crate::domain::job::{ChildExit, CommandLine, RunOutcome, Signal};
use crate::domain::watch::WatchEvent;

impl<S: Store, C: Clock, I, P, R: Runner, G, W, H> App<S, C, I, P, R, G, W, H> {
    /// Takes the orders as they come and runs each to its end, until the
    /// channel is closed and empty. `running` is true while an order is
    /// taken or runs; `stopped` turns true when the daemon is told to stop.
    pub(super) async fn reaction_loop(
        &self,
        mut orders: mpsc::Receiver<ReactionOrder>,
        running: watch::Sender<bool>,
        mut stopped: watch::Receiver<bool>,
    ) {
        while let Some(order) = orders.recv().await {
            running.send_replace(true);
            self.run_order(&order, &mut stopped).await;
            running.send_replace(false);
        }
    }

    /// Runs the commands of one order in turn, recording how each ended.
    async fn run_order(&self, order: &ReactionOrder, stopped: &mut watch::Receiver<bool>) {
        let kind = order.kind();
        let location = WorkspaceLocation::new(PathBuf::from("."));
        for line in order.commands() {
            if *stopped.borrow() {
                self.record_watch(WatchEvent::ReactionSkipped {
                    at: self.ports.clock.now(),
                    kind,
                    reason: SkipReason::ShuttingDown,
                })
                .await;
                return;
            }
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
            let kill_at = grace.kill_at();
            let may_stop = matches!(grace, Grace::Idle);
            let until_kill = async {
                match kill_at {
                    Some(at) => {
                        let nap = at.since(self.ports.clock.now());
                        self.ports.clock.sleep(nap).await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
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
