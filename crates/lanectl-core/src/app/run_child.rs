//! Running the child of a `run` once its slot is held: starting it, recording it
//! as part of the lease holder, and watching it until it ends.
//!
//! ```text
//!   Runner::spawn ──┬─ Err ──> record_end(NotStarted)                   ──> RunReport::NotStarted
//!                   └─ child
//!   identify(child) ─── the table below ───> attach_child / go on / stop the child
//!   supervise: loop ──┬─ due: kill after the grace period
//!                     └─ select { child.wait, Signals::next, Lanes::over_limit,
//!                                 Clock::sleep(until the kill, while a grace runs) }
//!                           child ended ──> record_end(Completed)       ──> RunReport::Ran
//!                                           (after an overrun)          ──> RunReport::OverLimit
//!                           1st signal ──> forward it, start the grace period
//!                           over limit ──> as a SIGTERM: to the group, start the grace period
//!                           2nd signal / grace over ──> kill
//! ```
//!
//! What to do with the child's identity, by what lanectl could read of itself
//! and of the child:
//!
//! ```text
//!   itself      child        does
//!   read        read         add the child to the evidence
//!   either      NotFound     go on: the child already ended; its result is read by wait
//!   unreadable  read         add the child (a heartbeat-only holder becomes the child)
//!   unreadable  Unreadable   go on on heartbeats alone
//!   read        Unreadable   stop the child: it runs and cannot be recorded
//! ```
//!
//! # Invariants
//!
//! - A child that cannot be recorded is not left running. It is sent SIGKILL,
//!   its end is awaited and recorded when possible, and the report says why it
//!   was stopped.
//! - A signal is forwarded to the child's process group once; a second one, or
//!   the end of the grace period, kills it. The grace deadline is a
//!   [`Timestamp`] made when the first signal arrived, so it does not move when
//!   another branch of the `select!` wins. How a child is stopped is the
//!   `stop_child` module's, which the daemon's reactions use as well.
//! - A run sends no heartbeat: the daemon keeps its slot while its connection
//!   is open, and the child is added and the end recorded through the daemon.
//! - A signal that arrives while a write is in progress is held by
//!   [`Signals`] and handled at the next pass.

use super::context::App;
use super::own::Own;
use super::ports::{
    Clock, IdSource, IdentifyError, ProcessTable, Runner, RunnerError, RunningChild, Signals,
    Store, WorkspaceInspector,
};
use super::report::{RunReport, Untracked};
use super::run::Launch;
use super::stop_child::Grace;
use crate::domain::ids::LeaseId;
use crate::domain::job::{ChildExit, RunOutcome, Signal};
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::Overrun;

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    I: IdSource,
    P: ProcessTable,
    R: Runner,
    G: Signals,
    W: WorkspaceInspector,
{
    /// Starts the command in the slot of `lease` and sees it through.
    pub(super) async fn run_in_slot(
        &self,
        lease: LeaseId,
        launch: &Launch,
        own: Own,
    ) -> Result<RunReport, super::RunError> {
        let spawned = self
            .ports
            .runner
            .spawn(&launch.command, &launch.location, &launch.env)
            .await;
        let child = match spawned {
            Ok(child) => child,
            Err(source) => return Ok(self.record_failed_start(lease, source).await),
        };
        if let Some(why) = self.track_child(&child, lease, own).await {
            return Ok(self.stop_untracked(&child, lease, why).await);
        }
        match self.supervise(&child, lease).await {
            Ok((exit, overrun)) => {
                self.end_run(lease, RunOutcome::Completed(exit)).await;
                Ok(match overrun {
                    None => RunReport::Ran(exit),
                    Some(overrun) => RunReport::OverLimit { exit, overrun },
                })
            }
            Err(error) => {
                self.kill_quietly(&child);
                Err(super::RunError::Wait(error))
            }
        }
    }

    async fn record_failed_start(&self, lease: LeaseId, source: RunnerError) -> RunReport {
        let failure = source.spawn_failure();
        self.end_run(lease, RunOutcome::NotStarted(failure)).await;
        RunReport::NotStarted { failure, source }
    }

    /// Records the end of the run: through the daemon for its client, else on
    /// this store.
    async fn end_run(&self, lease: LeaseId, outcome: RunOutcome) {
        match &self.lanes {
            Some(lanes) => lanes.finish_run(lease, outcome).await,
            None => self.record_end(lease, outcome).await,
        }
    }

    /// Adds the child to the holder of the lease: through the daemon for its
    /// client, else on this store.
    async fn attach(&self, lease: LeaseId, child: ProcessIdentity) -> Option<Untracked> {
        match &self.lanes {
            Some(lanes) => lanes.attach_child(lease, child).await,
            None => self.attach_child(lease, child).await,
        }
    }

    /// Adds the child to the lease holder's evidence as the table in the module
    /// doc says. `None` when the run goes on; otherwise why the child must stop.
    async fn track_child(&self, child: &R::Child, lease: LeaseId, own: Own) -> Option<Untracked> {
        match self.ports.processes.identify(child.pid()).await {
            Ok(identity) => self.attach(lease, identity).await,
            Err(IdentifyError::NotFound) => None,
            Err(error) => match own {
                Own::Read(_) => Some(Untracked::Unidentified(error)),
                Own::Unreadable => {
                    tracing::warn!(?error, "the child could not be read; relying on heartbeats");
                    None
                }
            },
        }
    }

    /// Kills a child that cannot be recorded and records how it ended.
    async fn stop_untracked(&self, child: &R::Child, lease: LeaseId, why: Untracked) -> RunReport {
        self.kill_quietly(child);
        match child.wait().await {
            Ok(exit) => self.end_run(lease, RunOutcome::Completed(exit)).await,
            Err(error) => tracing::warn!(?error, "the end of the stopped child is not known"),
        }
        RunReport::ChildUntracked(why)
    }

    /// Watches the child until it ends, passing signals on. The slot is kept
    /// by the daemon while the run is connected: nothing is renewed here. When
    /// the daemon says the slot was held past its limit, the child is stopped
    /// as at a SIGTERM: the signal goes to its process group, and it is killed
    /// after the grace period. The overrun is returned with its end.
    async fn supervise(
        &self,
        child: &R::Child,
        lease: LeaseId,
    ) -> Result<(ChildExit, Option<Overrun>), RunnerError> {
        let mut grace = Grace::Idle;
        let mut overrun = None;
        let over_limit = self.over_limit(lease);
        tokio::pin!(over_limit);
        loop {
            grace = self.kill_when_due(grace, child);
            tokio::select! {
                biased;
                exit = child.wait() => return exit.map(|exit| (exit, overrun)),
                signal = self.ports.signals.next() => grace = self.pass_on(grace, child, signal),
                // The overrun is the run's report (`RunReport::OverLimit`): it is
                // not logged as well.
                told = &mut over_limit, if overrun.is_none() => {
                    overrun = Some(told);
                    grace = self.pass_on(grace, child, Signal::Terminate);
                }
                () = self.sleep_until_due(grace.kill_at()) => {}
            }
        }
    }

    /// Resolves when the daemon says the slot of `lease` was held past its
    /// limit; never for an `App` that asks no daemon.
    async fn over_limit(&self, lease: LeaseId) -> Overrun {
        match &self.lanes {
            Some(lanes) => lanes.over_limit(lease).await,
            None => std::future::pending().await,
        }
    }
}
