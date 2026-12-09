//! What the daemon does for the commands that are its clients: the other end
//! of the [`Lanes`](super::ports::Lanes) port.
//!
//! The daemon's `App` runs on the store whose live part is its memory, and
//! answers each question with the use case's own code: the place in the line
//! is [`App::line_for`], a hold is [`App::hold_for`], a wait for other jobs is
//! [`App::wait_until`]. This module gives the rest a public name.
//!
//! ```text
//!   nesting_for(own, class)     nesting                   (the process table read here)
//!   attach_for(lease, child)    attach_child               Queue::attach_child
//!   finish_for(lease, outcome)  record_end                 Queue::finish_run
//!   run_granted(lease)          one read: the grant on the steady clock (now − time held)
//!   keep_run(lease, limit, g)   renew                      Queue::heartbeat    (while the run is connected)
//!                               and HoldLimit::overrun(g, steady_now) ──> KeptRun::Kept | Over | Gone
//!   lose_run(lease)             one write: Queue::lose_run (the run's connection closed)
//!   let_go_holds(held)          release_and_record         Queue::release_held
//!   run_leases()                one read: the active leases of runs
//! ```
//!
//! # Invariants
//!
//! - Every decision is the domain's, by the same function the command would
//!   call on its own store; nothing here decides on a job, a lease or a hold.
//! - A run whose connection closed is ended once, as expired with its owner
//!   gone; a lease that already ended, or is not a run's, is left alone.

use super::context::App;
use super::own::Own;
use super::ports::{Clock, ProcessTable, Runner, Signals, Store, StoreError};
use super::reclaim::{Scope, load_queue};
use super::report::Untracked;
use crate::domain::guard::Nesting;
use crate::domain::ids::{LeaseId, ResourceClass};
use crate::domain::job::RunOutcome;
use crate::domain::lease::Lease;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{Cleaning, HeartbeatDecision, HoldLimit, LoseDecision, Overrun};
use crate::domain::time::Timestamp;

/// What a round of keeping a connected run's lease found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptRun {
    /// Renewed, and within its limit.
    Kept,
    /// Renewed, and held past its limit: the run is to stop.
    Over(Overrun),
    /// The lease has ended, or is not there.
    Gone,
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    R: Runner,
    G: Signals,
{
    /// Whether the process `own` (`None`: the command could not read itself)
    /// is inside the slot of a lease of class `wanted`, read against the
    /// daemon's queue and its own read of the process table.
    ///
    /// # Errors
    ///
    /// [`StoreError`] when the queue cannot be read.
    pub async fn nesting_for(
        &self,
        own: Option<ProcessIdentity>,
        wanted: &ResourceClass,
    ) -> Result<Nesting, StoreError> {
        self.nesting(Own::of(own), wanted).await
    }

    /// Gives back holds a command took through the daemon. A failure is a
    /// warning, and the hold ends at its time limit.
    pub async fn let_go_holds(&self, held: Vec<Cleaning>) {
        self.release_and_record(held, Vec::new(), &"the holds of a command")
            .await;
    }
}

impl<S: Store, C: Clock, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T> {
    /// Adds the child of a run to the holder of its lease. `None` when it was
    /// added; otherwise why the child cannot be recorded.
    pub async fn attach_for(&self, lease: LeaseId, child: ProcessIdentity) -> Option<Untracked> {
        self.attach_child(lease, child).await
    }

    /// Ends a run's lease and job with `outcome`; a failure is a warning.
    pub async fn finish_for(&self, lease: LeaseId, outcome: RunOutcome) {
        self.record_end(lease, outcome).await;
    }

    /// The grant of the run's `lease` on the steady clock
    /// ([`Clock::steady_now`]), for [`keep_run`](Self::keep_run): the steady
    /// reading now, less the time the lease has been held by its record. The
    /// daemon reads it once, when a connection takes the run, and keeps it in
    /// its memory next to the lease. `None` when the lease is not active.
    ///
    /// # Errors
    ///
    /// [`StoreError`] when the lease cannot be read.
    pub async fn run_granted(&self, lease: LeaseId) -> Result<Option<Timestamp>, StoreError> {
        let now = self.ports.clock.now();
        let steady = self.ports.clock.steady_now();
        self.ports
            .store
            .read(move |tx| {
                Ok(match tx.lease(lease)? {
                    Some(Lease::Active(active)) => {
                        Some(steady.saturating_sub(now.since(active.granted_at())))
                    }
                    Some(Lease::Ended(_)) | None => None,
                })
            })
            .await
    }

    /// Renews the lease of a run that is still connected, and says whether it
    /// has been held past `limit` ([`HoldLimit::overrun`]), measured on the
    /// steady clock from `granted` ([`run_granted`](Self::run_granted)), so a
    /// step of the wall clock neither stops a run early nor lets it hold on.
    /// With no `granted` (it could not be read) the limit is not looked at.
    ///
    /// # Errors
    ///
    /// [`StoreError`] when the write fails.
    pub async fn keep_run(
        &self,
        lease: LeaseId,
        limit: HoldLimit,
        granted: Option<Timestamp>,
    ) -> Result<KeptRun, StoreError> {
        Ok(match self.renew(lease).await? {
            HeartbeatDecision::Renewed(_) => {
                let steady = self.ports.clock.steady_now();
                match granted.and_then(|granted| limit.overrun(granted, steady)) {
                    Some(overrun) => KeptRun::Over(overrun),
                    None => KeptRun::Kept,
                }
            }
            HeartbeatDecision::Ended(_) | HeartbeatDecision::NotFound => KeptRun::Gone,
        })
    }

    /// Ends the lease of a run whose connection closed, and its job, as
    /// expired with the owner gone. `true` when it ended them; `false` when the
    /// lease had already ended or is not a run's.
    ///
    /// # Errors
    ///
    /// [`StoreError`] when the write fails; nothing is ended then.
    pub async fn lose_run(&self, lease: LeaseId) -> Result<bool, StoreError> {
        let lanes = self.settings.lanes().to_vec();
        let now = self.ports.clock.now();
        self.ports
            .store
            .write(move |tx| {
                let mut queue = load_queue(tx, lanes, Scope::lease(lease))?;
                match queue.lose_run(lease, now) {
                    LoseDecision::Lost { job, lease, event } => {
                        tx.put_job(&job)?;
                        tx.put_lease(&Lease::Ended(lease))?;
                        tx.append_event(&event)?;
                        Ok(true)
                    }
                    LoseDecision::NotHeld => Ok(false),
                }
            })
            .await
    }

    /// The active leases of runs (the ones a connection keeps).
    ///
    /// # Errors
    ///
    /// [`StoreError`] when the leases cannot be read.
    pub async fn run_leases(&self) -> Result<Vec<LeaseId>, StoreError> {
        self.ports
            .store
            .read(|tx| {
                Ok(tx
                    .active_leases()?
                    .into_iter()
                    .filter_map(|lease| match lease {
                        Lease::Active(active) if active.kind().keeps_a_connection() => {
                            Some(active.id())
                        }
                        Lease::Active(_) | Lease::Ended(_) => None,
                    })
                    .collect())
            })
            .await
    }
}
