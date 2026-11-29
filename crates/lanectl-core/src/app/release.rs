//! `release`: give back the slot of a manual lease.
//!
//! ```text
//!   release --lease ID ─ reclaim ─> Queue::release ──> ReleaseDecision
//!                                   └─ the values it returns are stored; the decision is returned as it is
//! ```
//!
//! # Invariants
//!
//! - It calls the queue's transition and returns its decision without adding a
//!   judgement of its own: the caller reads what became of the lease from the
//!   value the domain returned.
//! - It reclaims first, so a lease whose holder is gone, or whose heartbeat ran
//!   out while nothing showed it alive, is reported as expired rather than
//!   released as if it had been fine.
//! - A command's lease is not released from outside: the domain answers
//!   `NotReleasable`, which is how the slot of a running child stays held.

use super::context::App;
use super::error::ReleaseError;
use super::ports::{Clock, ProcessTable, Store};
use super::reclaim::Scope;
use crate::domain::ids::LeaseId;
use crate::domain::lease::Lease;
use crate::domain::queue::ReleaseDecision;

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Gives a manual lease back, saying `result` about the work if given.
    ///
    /// # Errors
    ///
    /// [`ReleaseError`] when the store fails.
    pub async fn release(
        &self,
        lease: LeaseId,
        result: Option<String>,
    ) -> Result<ReleaseDecision, ReleaseError> {
        let reclaim = self.reclaimed().await?;
        let decision = self
            .ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                let mut queue = reclaim.apply(tx, Scope::lease(lease))?;
                let decision = queue.release(lease, now, result);
                if let ReleaseDecision::Released { job, lease, event } = &decision {
                    tx.put_job(job)?;
                    tx.put_lease(&Lease::Ended(lease.clone()))?;
                    tx.append_event(event)?;
                }
                Ok(decision)
            })
            .await?;
        Ok(decision)
    }
}
