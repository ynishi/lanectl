//! `heartbeat`: tell lanectl that the holder of a lease is still alive.
//!
//! ```text
//!   heartbeat --lease ID ─ reclaim ─> Queue::heartbeat ──> HeartbeatDecision
//!                                     └─ the lease it returns is stored; the decision is returned as it is
//! ```
//!
//! # Invariants
//!
//! - It calls the queue's transition and returns its decision without adding a
//!   judgement of its own.
//! - It reclaims first, so a lease that was already due to expire is reported as
//!   ended rather than renewed: a heartbeat that arrives late does not bring a
//!   lease back.
//! - A command's lease may be renewed from outside too; the domain allows it and
//!   it does no harm.

use super::context::App;
use super::error::HeartbeatError;
use super::ports::{Clock, ProcessTable, Store};
use super::reclaim::Scope;
use crate::domain::ids::LeaseId;
use crate::domain::lease::Lease;
use crate::domain::queue::HeartbeatDecision;

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Records that the holder of `lease` is still alive.
    ///
    /// # Errors
    ///
    /// [`HeartbeatError`] when the store fails.
    pub async fn heartbeat(&self, lease: LeaseId) -> Result<HeartbeatDecision, HeartbeatError> {
        let reclaim = self.reclaimed().await?;
        let decision = self
            .ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                let mut queue = reclaim.apply(tx, Scope::lease(lease))?;
                let decision = queue.heartbeat(lease, now);
                if let HeartbeatDecision::Renewed(renewed) = &decision {
                    tx.put_lease(&Lease::Active(renewed.clone()))?;
                }
                Ok(decision)
            })
            .await?;
        Ok(decision)
    }
}
