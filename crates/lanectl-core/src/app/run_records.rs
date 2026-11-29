//! The writes a `run` makes after its command has started.
//!
//! These writes touch only the run's own lease and job. They do not reclaim:
//! the run is the owner of what it writes, and reclaiming other owners' slots
//! is the job of the writes that come before a slot is held.
//!
//! ```text
//!   attach_child   Queue::attach_child   add the child to the lease holder's evidence
//!   renew          Queue::heartbeat      move the heartbeat deadline
//!   record_end     Queue::finish_run     end the lease and the job with the child's outcome
//! ```
//!
//! # Invariants
//!
//! - A store failure of a write here never hides the child's result. `renew`
//!   returns its failure for the caller to warn about, `record_end` warns itself
//!   and the caller carries on; only `attach_child` turns a failure into a
//!   report, because a child that cannot be recorded is stopped.
//! - Each write builds its queue from the store inside the same transaction and
//!   writes back only what the transition returned.

use super::context::App;
use super::ports::{Clock, Store, StoreError};
use super::reclaim::{Scope, load_queue};
use super::report::Untracked;
use crate::domain::ids::LeaseId;
use crate::domain::job::RunOutcome;
use crate::domain::lease::Lease;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{AttachDecision, FinishDecision, HeartbeatDecision};

impl<S: Store, C: Clock, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T> {
    /// Adds the child to the evidence of the lease's holder. `None` when it
    /// was added; otherwise why the child cannot be recorded.
    pub(super) async fn attach_child(
        &self,
        lease_id: LeaseId,
        child: ProcessIdentity,
    ) -> Option<Untracked> {
        let lanes = self.settings.lanes().to_vec();
        let written = self
            .ports
            .store
            .write(move |tx| {
                let mut queue = load_queue(tx, lanes, Scope::lease(lease_id))?;
                match queue.attach_child(lease_id, child) {
                    AttachDecision::Attached(lease) => {
                        tx.put_lease(&Lease::Active(lease))?;
                        Ok(None)
                    }
                    AttachDecision::Ended(end) => Ok(Some(Untracked::LeaseEnded(end))),
                    AttachDecision::NotFound => Ok(Some(Untracked::LeaseNotFound)),
                }
            })
            .await;
        written.unwrap_or_else(|error| Some(Untracked::NotWritten(error)))
    }

    /// Records a heartbeat of the lease, without reclaiming.
    pub(super) async fn renew(&self, lease_id: LeaseId) -> Result<HeartbeatDecision, StoreError> {
        let lanes = self.settings.lanes().to_vec();
        let now = self.ports.clock.now();
        self.ports
            .store
            .write(move |tx| {
                let mut queue = load_queue(tx, lanes, Scope::lease(lease_id))?;
                let decision = queue.heartbeat(lease_id, now);
                if let HeartbeatDecision::Renewed(lease) = &decision {
                    tx.put_lease(&Lease::Active(lease.clone()))?;
                }
                Ok(decision)
            })
            .await
    }

    /// Ends the run's lease and job with `outcome`. A failure, or a lease that
    /// is no longer the run's to end, is a warning: the outcome of the command
    /// stands whatever the record says.
    pub(super) async fn record_end(&self, lease_id: LeaseId, outcome: RunOutcome) {
        let lanes = self.settings.lanes().to_vec();
        let now = self.ports.clock.now();
        let written = self
            .ports
            .store
            .write(move |tx| {
                let mut queue = load_queue(tx, lanes, Scope::lease(lease_id))?;
                match queue.finish_run(lease_id, now, outcome) {
                    FinishDecision::Finished { job, lease, event } => {
                        tx.put_job(&job)?;
                        tx.put_lease(&Lease::Ended(lease))?;
                        tx.append_event(&event)?;
                        Ok(None)
                    }
                    FinishDecision::LeaseGone(_) => Ok(Some("the lease had already ended")),
                    FinishDecision::NotARun => Ok(Some("the lease is not a run's")),
                    FinishDecision::NotFound => Ok(Some("the lease is not in the store")),
                }
            })
            .await;
        match written {
            Ok(None) => {}
            Ok(Some(why)) => {
                tracing::warn!(lease = %lease_id, why, "the end of the run was not recorded")
            }
            Err(error) => {
                tracing::warn!(lease = %lease_id, ?error, "the end of the run was not recorded")
            }
        }
    }
}
