//! Running the child of a `run` once its slot is held: starting it, recording it
//! as part of the lease holder, and watching it until it ends.
//!
//! ```text
//!   Runner::spawn ──┬─ Err ──> record_end(NotStarted)                   ──> RunReport::NotStarted
//!                   └─ child
//!   identify(child) ─── the table below ───> attach_child / go on / stop the child
//!   supervise: loop ──┬─ due: kill after the grace period, heartbeat
//!                     └─ select { child.wait, Signals::next, Clock::sleep(until next due) }
//!                           child ended ──> record_end(Completed)       ──> RunReport::Ran
//!                           1st signal ──> forward it, start the grace period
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
//! - A failing heartbeat write is a warning and is tried again at the next
//!   interval; the child goes on, and its end is still recorded. A lease that
//!   has already ended stops the heartbeats, because there is nothing left to
//!   renew.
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
use crate::domain::queue::HeartbeatDecision;
use crate::domain::time::{Span, Timestamp};

/// The state of the loop that watches the child.
#[derive(Debug)]
struct Supervision {
    lease: LeaseId,
    beat_at: Timestamp,
    renewing: bool,
    grace: Grace,
}

impl Supervision {
    /// The time left until something is due, from `now`.
    fn nap(&self, now: Timestamp) -> Span {
        // The heartbeat is always due, so there is always a moment to wake at;
        // the kill, while the grace period runs, may come first.
        self.grace
            .due(Some(self.beat_at))
            .unwrap_or(self.beat_at)
            .since(now)
    }
}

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
            Ok(exit) => {
                self.record_end(lease, RunOutcome::Completed(exit)).await;
                Ok(RunReport::Ran(exit))
            }
            Err(error) => {
                self.kill_quietly(&child);
                Err(super::RunError::Wait(error))
            }
        }
    }

    async fn record_failed_start(&self, lease: LeaseId, source: RunnerError) -> RunReport {
        let failure = source.spawn_failure();
        self.record_end(lease, RunOutcome::NotStarted(failure))
            .await;
        RunReport::NotStarted { failure, source }
    }

    /// Adds the child to the lease holder's evidence as the table in the module
    /// doc says. `None` when the run goes on; otherwise why the child must stop.
    async fn track_child(&self, child: &R::Child, lease: LeaseId, own: Own) -> Option<Untracked> {
        match self.ports.processes.identify(child.pid()).await {
            Ok(identity) => self.attach_child(lease, identity).await,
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
            Ok(exit) => self.record_end(lease, RunOutcome::Completed(exit)).await,
            Err(error) => tracing::warn!(?error, "the end of the stopped child is not known"),
        }
        RunReport::ChildUntracked(why)
    }

    /// Watches the child until it ends, renewing the lease and passing signals
    /// on.
    async fn supervise(&self, child: &R::Child, lease: LeaseId) -> Result<ChildExit, RunnerError> {
        let interval = self.settings.timing().heartbeat_interval();
        let mut state = Supervision {
            lease,
            beat_at: self.ports.clock.now().saturating_add(interval),
            renewing: true,
            grace: Grace::Idle,
        };
        loop {
            self.act_on_due(&mut state, child).await;
            let nap = state.nap(self.ports.clock.now());
            tokio::select! {
                biased;
                exit = child.wait() => return exit,
                signal = self.ports.signals.next() => self.forward(&mut state, child, signal),
                () = self.ports.clock.sleep(nap) => {}
            }
        }
    }

    /// Kills the child when its grace period is over, and renews the lease when
    /// the interval is.
    async fn act_on_due(&self, state: &mut Supervision, child: &R::Child) {
        state.grace = self.kill_when_due(state.grace, child);
        if self.ports.clock.now() >= state.beat_at {
            if state.renewing {
                state.renewing = self.heartbeat_while_running(state.lease).await;
            }
            let interval = self.settings.timing().heartbeat_interval();
            state.beat_at = self.ports.clock.now().saturating_add(interval);
        }
    }

    /// One heartbeat of a running lease. Returns whether to keep renewing.
    async fn heartbeat_while_running(&self, lease: LeaseId) -> bool {
        match self.renew(lease).await {
            Ok(HeartbeatDecision::Renewed(_)) => true,
            Ok(HeartbeatDecision::Ended(end)) => {
                tracing::warn!(%lease, ?end, "the lease ended while its command runs; the command goes on");
                false
            }
            Ok(HeartbeatDecision::NotFound) => {
                tracing::warn!(%lease, "the lease is not in the store; the command goes on");
                false
            }
            Err(error) => {
                tracing::warn!(%lease, ?error, "a heartbeat was not recorded; trying again at the next interval");
                true
            }
        }
    }

    /// The first signal is passed on and starts the grace period; the second
    /// kills the child.
    fn forward(&self, state: &mut Supervision, child: &R::Child, signal: Signal) {
        state.grace = self.pass_on(state.grace, child, signal);
    }
}
