//! Taking a hold and releasing it: what the reclaim of space does for the run
//! of a claim.
//!
//! ```text
//!   take_hold(mode, ask)       reclaim ─ mode removes ─> write transaction: reaped queue ─ ask ─ put_cleaning
//!                                       └ else ────────> read transaction:  reaped queue ─ ask   (stores nothing: a preview)
//!   hold_group(mode, group, name, process)
//!                              take_hold with Queue::hold_for_cleaning as its question
//!   release_and_record(held, events, what)
//!                              one write transaction: Queue::release_held for each, delete_cleaning, append each event
//! ```
//!
//! # Invariants
//!
//! - The holds live where the queue lives: in the daemon. A reclaim of space
//!   runs in the daemon and takes its holds on its store; no command takes a
//!   hold of its own.
//! - There is one way a hold is taken and one way it ends, whatever holds. A
//!   dry run asks the same question of the same reaped queue and stores
//!   nothing, so every reason it gives is the one the mode `on` would give.
//! - [`App::release_and_record`] ends only the hold this run took
//!   ([`Queue::release_held`](crate::domain::queue::Queue::release_held)); one
//!   that ended at its time limit and was taken by another process is not
//!   this run's to end. A failure to release is a warning: the hold then ends
//!   at its time limit.
//! - The events are appended in the transaction that releases the holds, so
//!   a failure fails the whole write: the events are not recorded and the
//!   hold is not released (a warning, and the hold ends at its time limit).
//!
//! # Errors
//!
//! [`StoreError`] from [`App::take_hold`] when the store cannot be read or
//! written; nothing is held then. [`App::release_and_record`] fails with
//! nothing.

use super::context::App;
use super::ports::{Clock, ProcessTable, Store, StoreError, StoreTx};
use super::reclaim::{Scope, load_queue};
use crate::domain::cleanup::{CleanMode, WorkspaceGroup};
use crate::domain::ids::OwnerName;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{Cleaning, HoldDecision, Queue};
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K> App<S, C, I, P, R, G, W, H, L, K> {
    /// The one way a hold is taken: the processes are observed and the queue is reaped
    /// ([`Reclaim`](super::reclaim::Reclaim)), then `ask` puts its question to
    /// that queue, and the holds it answers with are stored. `ask` is given
    /// the transaction (to read what its question needs in the same one), the
    /// reaped queue, and the moment the hold is taken and the moment it ends
    /// (`cleanup.max_hold` later); it gives its answer and the holds to store.
    /// Mode On stores them in a write transaction; a dry run asks the same
    /// question of the same reaped queue in a read transaction and stores
    /// nothing, so every reason is the one mode On would give. Also gives the
    /// moment the hold was taken, where the time budget of the work counts
    /// from.
    pub(super) async fn take_hold<A>(
        &self,
        mode: CleanMode,
        ask: impl FnOnce(
            &dyn StoreTx,
            &mut Queue,
            Timestamp,
            Timestamp,
        ) -> Result<(A, Vec<Cleaning>), StoreError>
        + Send
        + 'static,
    ) -> Result<(A, Timestamp), StoreError>
    where
        A: Send + 'static,
    {
        let reclaim = self.reclaimed().await?;
        let taken = reclaim.now;
        let until = taken.saturating_add(self.settings.cleanup().max_hold());
        if mode.removes() {
            return self
                .ports
                .store
                .write(move |tx| {
                    let mut queue = reclaim.apply(tx, Scope::default())?;
                    let (answer, holds) = ask(&*tx, &mut queue, taken, until)?;
                    for cleaning in &holds {
                        tx.put_cleaning(cleaning)?;
                    }
                    Ok((answer, taken))
                })
                .await;
        }
        self.ports
            .store
            .read(move |tx| {
                let (mut queue, _) = reclaim.preview(tx)?;
                let (answer, _) = ask(tx, &mut queue, taken, until)?;
                Ok((answer, taken))
            })
            .await
    }

    /// The hold of one group for a cleaning ([`Queue::hold_for_cleaning`]):
    /// what the queue answered, and the moment it was taken.
    pub(super) async fn hold_group(
        &self,
        mode: CleanMode,
        group: WorkspaceGroup,
        name: OwnerName,
        process: ProcessIdentity,
    ) -> Result<(HoldDecision, Timestamp), StoreError> {
        self.take_hold(mode, move |_tx, queue, taken, until| {
            let decision = queue.hold_for_cleaning(group, name, process, taken, until);
            let holds = match &decision {
                HoldDecision::Held(cleaning) => vec![cleaning.clone()],
                HoldDecision::InUse(_) => Vec::new(),
            };
            Ok((decision, holds))
        })
        .await
    }

    /// The one way a hold ends: in one write transaction every hold of `held`
    /// that is still the hold of its target is ended and forgotten
    /// ([`Queue::release_held`]: one that ended at its time limit and was
    /// taken by another process is left alone), and `events` are appended.
    /// Nothing is written when there is neither. A failure is a warning, and a
    /// hold that is not released ends at its time limit. `what` names the
    /// work for that warning.
    pub(super) async fn release_and_record(
        &self,
        held: Vec<Cleaning>,
        events: Vec<WatchEvent>,
        what: &(impl std::fmt::Display + Sync),
    ) {
        if held.is_empty() && events.is_empty() {
            return;
        }
        let lanes = self.settings.lanes().to_vec();
        let written = self
            .ports
            .store
            .write(move |tx| {
                if !held.is_empty() {
                    let mut queue = load_queue(tx, lanes, Scope::default())?;
                    for cleaning in &held {
                        if queue.release_held(cleaning).is_some() {
                            tx.delete_cleaning(cleaning.target())?;
                        }
                    }
                }
                for event in &events {
                    tx.append_watch_event(event)?;
                }
                Ok(())
            })
            .await;
        if let Err(error) = written {
            tracing::warn!(
                ?error,
                %what,
                "the end of a removal could not be recorded or its holds released; they end at their time limit"
            );
        }
    }
}
