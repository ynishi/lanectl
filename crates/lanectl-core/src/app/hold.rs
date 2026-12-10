//! Taking a hold, releasing it, and looking again: what the reclaim of space
//! (for the run of a claim) and the removal of a worktree do the same way.
//!
//! ```text
//!   take_hold(mode, ask)       reclaim ─ mode removes ─> write transaction: reaped queue ─ ask ─ put_cleaning
//!                                       └ else ────────> read transaction:  reaped queue ─ ask   (stores nothing: a preview)
//!   hold_group(mode, group, name, process)
//!                              take_hold with Queue::hold_for_cleaning as its question
//!   release_and_record(held, events, what)
//!                              one write transaction: Queue::release_held for each, delete_cleaning, append each
//!                              Recorded event; for one About::Group, the owners who used the group
//!                              (owners_who_used) ─ Addressees::of ─> put_letters, in the same transaction
//!   settle(first, unknown, look_again)
//!                              look again, a few times, with a short wait, while the answer could not be told
//! ```
//!
//! # Invariants
//!
//! - The holds live where the queue lives: in the daemon. A reclaim of space
//!   and a removal of a worktree run in the daemon and take their holds on its
//!   store; no command takes a hold of its own.
//! - There is one way a hold is taken and one way it ends, whatever holds. A
//!   dry run asks the same question of the same reaped queue and stores
//!   nothing, so every reason it gives is the one the mode `on` would give.
//! - [`App::release_and_record`] ends only the hold this run took
//!   ([`Queue::release_held`](crate::domain::queue::Queue::release_held)); one
//!   that ended at its time limit and was taken by another process is not
//!   this run's to end. A failure to release is a warning: the hold then ends
//!   at its time limit.
//! - Whether an event has addressees is the [`About`] its use case gave it; who
//!   they are is [`Addressees::of`], asked in the transaction that appends the
//!   event, so a failure to read them fails the whole write like any other
//!   failure of it: the event is not recorded and the hold is not released
//!   (a warning, and the hold ends at its time limit). A reclaim of space
//!   gives [`About::Nobody`]: only the removal of a worktree is about the
//!   owners who worked there. With no addressee no note is written.
//! - [`App::settle`] makes a look again up to [`UNKNOWN_LOOKS_AGAIN`] more
//!   times with [`UNKNOWN_LOOK_WAIT`] between them, waited on the
//!   [`Clock`] port, and gives the last answer.
//!
//! # Errors
//!
//! [`StoreError`] from [`App::take_hold`] when the store cannot be read or
//! written; nothing is held then. [`App::release_and_record`] and
//! [`App::settle`] fail with nothing.

use std::future::Future;

use super::context::App;
use super::guard::classify_listing;
use super::ports::{Clock, ProcessTable, Store, StoreError, StoreTx};
use super::reclaim::{Scope, load_queue};
use crate::domain::cleanup::{CleanMode, WorkspaceGroup};
use crate::domain::guard::{BuildsAnywhere, ProcessSeen, builds_anywhere};
use crate::domain::ids::{OwnerName, RecipeName};
use crate::domain::inbox::{About, Addressees, Recorded};
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{Cleaning, HoldDecision, Queue};
use crate::domain::time::{Span, Timestamp};

/// How many more times a look at the process table is made when it answered
/// that whether a build runs in the workspace could not be told.
///
/// On a real process table a process caught between `fork` and `exec` has a
/// command that cannot be read, and one that exits between the listing and the
/// reading of its working directory has no place; each makes the answer
/// "not known" for a moment, and a workspace that is kept for it is kept
/// because of a process that is already gone. A process whose command or place
/// stays unreadable is still there at every look, so the workspace is kept
/// after the last one.
pub(super) const UNKNOWN_LOOKS_AGAIN: u32 = 2;

/// How long to wait before each look that [`UNKNOWN_LOOKS_AGAIN`] allows: long
/// enough for a process between `fork` and `exec` to have become what it will
/// be, short enough that a workspace that stays unknown costs a fraction of a
/// second. Waited on the [`Clock`] port, as every wait of the use cases is.
pub(super) const UNKNOWN_LOOK_WAIT: Span = Span::from_micros(250_000);

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// The one place a look that could not tell is made again: up to
    /// [`UNKNOWN_LOOKS_AGAIN`] times, with [`UNKNOWN_LOOK_WAIT`] between the
    /// looks, while `unknown` says the answer is one that could not be told.
    /// The last answer. A workspace's look, a sweep's and a worktree's all go
    /// through here.
    pub(super) async fn settle<A, F>(
        &self,
        first: A,
        unknown: fn(&A) -> bool,
        mut look_again: impl FnMut() -> F,
    ) -> A
    where
        F: Future<Output = A>,
    {
        let mut answer = first;
        for _ in 0..UNKNOWN_LOOKS_AGAIN {
            if !unknown(&answer) {
                break;
            }
            self.ports.clock.sleep(UNKNOWN_LOOK_WAIT).await;
            answer = look_again().await;
        }
        answer
    }

    /// The one way a hold is taken, for a workspace, for a sweep and for a
    /// worktree: the processes are observed and the queue is reaped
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
    /// what the queue answered, and the moment it was taken. A cleaning of a
    /// workspace, the removal of a work copy and of a worktree all hold a
    /// group this way.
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

    /// The one way a hold ends, for a workspace, for a sweep and for a
    /// worktree: in one write transaction every hold of `held` that is still
    /// the hold of its target is ended and forgotten
    /// ([`Queue::release_held`]: one that ended at its time limit and was
    /// taken by another process is left alone), and `events` are appended.
    /// Nothing is written when there is neither. A failure is a warning, and a
    /// hold that is not released ends at its time limit. `what` names the
    /// workspace, the sweep or the worktree for that warning.
    pub(super) async fn release_and_record(
        &self,
        held: Vec<Cleaning>,
        events: Vec<Recorded>,
        what: &(impl std::fmt::Display + Sync),
    ) {
        if held.is_empty() && events.is_empty() {
            return;
        }
        let lanes = self.settings.lanes().to_vec();
        let lookback = self.settings.notify().lookback();
        let now = self.ports.clock.now();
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
                for recorded in &events {
                    let seq = tx.append_watch_event(&recorded.event)?;
                    if let About::Group(group) = &recorded.about {
                        // The owners are asked for in this write, so the event
                        // and the notes are of one moment: a job that came in
                        // between would not be missed.
                        let keys: Vec<_> = group.members().cloned().collect();
                        let used = tx.owners_who_used(&keys)?;
                        let addressees = Addressees::of(&used, now, lookback);
                        if !addressees.is_empty() {
                            tx.put_letters(seq, &addressees, now)?;
                        }
                    }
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

    /// Whether a build runs anywhere on the machine, by one listing of the
    /// process table, looked at again while it cannot be told
    /// ([`settle`](Self::settle)). The recipes in `blocked_by` are the ones
    /// whose heavy processes count (all recipes when it is empty), and what is
    /// or is below a process of `own` is not counted.
    pub(super) async fn builds_now(
        &self,
        blocked_by: &[RecipeName],
        own: &[ProcessIdentity],
    ) -> BuildsAnywhere {
        let first = self.builds_look(blocked_by, own).await;
        self.settle(first, BuildsAnywhere::is_unknown, move || {
            self.builds_look(blocked_by, own)
        })
        .await
    }

    /// One look: the listing, classified, asked whether a build of a recipe in
    /// `blocked_by` runs anywhere. A table that cannot be listed is not known,
    /// and so is not "no build".
    async fn builds_look(
        &self,
        blocked_by: &[RecipeName],
        own: &[ProcessIdentity],
    ) -> BuildsAnywhere {
        let listing: Vec<ProcessSeen> = match self.ports.processes.list().await {
            Ok(listing) => listing,
            Err(error) => {
                tracing::warn!(?error, "the process table could not be listed");
                return BuildsAnywhere::unlisted();
            }
        };
        let classified = classify_listing(&self.settings, &listing);
        builds_anywhere(&classified, blocked_by, own)
    }
}
