//! Taking a hold, releasing it, and looking again: the three things the
//! cleaning of a workspace, the sweeps of a cleaning and the removal of a
//! worktree all do the same way.
//!
//! ```text
//!   take_hold(mode, ask)       reclaim ─ mode removes ─> write transaction: reaped queue ─ ask ─ put_cleaning
//!                                       └ else ────────> read transaction:  reaped queue ─ ask   (stores nothing: a preview)
//!   hold_group(mode, group, name, process)
//!                              take_hold with Queue::hold_for_cleaning as its question
//!   take_hold_for_removal(mode, group, name, process)
//!                              hold_group, and what the hold is:
//!                              mode removes, the write has returned Ok ─> Taken::Stored(HoldReceipt)  (the one place a receipt is made)
//!                              a dry run, the preview ───────────────────> Taken::Preview(Cleaning)
//!                              the queue says it is in use ──────────────> Taken::Refused(InUse)
//!   take_all_hold(mode, name, process, discovery, scope)
//!                              take_hold with Queue::hold_all (every known workspace; HoldScope::All) or
//!                              Queue::hold_idle (those nothing uses; HoldScope::Idle) as its question:
//!                              mode removes, the write has returned Ok ─> AllTaken::Stored(AllHoldReceipt)  (the one place it is made)
//!                              a dry run, the preview ───────────────────> AllTaken::Preview(holds)
//!                              the queue says it is in use ──────────────> AllTaken::Refused(InUse)
//!   release_and_record(held, events, what)
//!                              one write transaction: Queue::release_held for each, delete_cleaning, append each
//!                              Recorded event; for one About::Group, the owners who used the group
//!                              (owners_who_used) ─ Addressees::of ─> put_letters, in the same transaction
//!   release_receipt(receipt, events, what)
//!                              release_and_record of the one hold a receipt is for; the receipt is used up
//!   settle(first, unknown, look_again)
//!                              look again, a few times, with a short wait, while the answer could not be told
//! ```
//!
//! # Invariants
//!
//! - The holds live where the queue lives: in the daemon. A cleaning, a sweep
//!   and a removal of a worktree run in the daemon and take their holds on its
//!   store; no command takes a hold of its own.
//! - There is one way a hold is taken and one way it ends, whatever holds:
//!   a cleaning, a sweep, or a removal of a worktree. A dry run asks the same
//!   question of the same reaped queue and stores nothing, so every reason it
//!   gives is the one the mode `on` would give.
//! - The removal of a work copy is the one thing that needs to know that a hold
//!   was written, and not only asked for: [`App::take_hold_for_removal`] gives a
//!   [`HoldReceipt`] for a hold that the store has committed, and a
//!   [`Cleaning`] (which says nothing of the kind) for the preview of a dry run.
//!   It asks the same question the same way ([`App::take_hold`] is what it
//!   calls), so a dry run gives the reasons mode `on` would. The receipt is made
//!   in that one place, after the write has returned, and
//!   [`App::release_receipt`] ends the hold by using it up.
//! - A sweep that removes is the other thing that needs to know that a hold was
//!   written: [`App::take_all_hold`] gives an [`AllHoldReceipt`] for the holds
//!   that the store has committed (no workspace to hold is an empty receipt),
//!   and the holds themselves, with no receipt, for a dry run. It is made in
//!   that one place, and a dry run cannot confirm a removal.
//! - [`App::release_and_record`] ends only the hold this run took
//!   ([`Queue::release_held`](crate::domain::queue::Queue::release_held)); one
//!   that ended at its time limit and was taken by another process is not
//!   this run's to end. A failure to release is a warning: the hold then ends
//!   at its time limit.
//! - Whether an event has addressees is the [`About`] its use case gave it; who
//!   they are is [`Addressees::of`], asked in the transaction that appends the
//!   event, so a failure to read them fails the whole write like any other
//!   failure of it: the event is not recorded and the hold is not released
//!   (a warning, and the hold ends at its time limit). That is on purpose: an
//!   event whose notes could not be written is not left in the record with no
//!   note for the owners it was about. A cleaning
//!   and a sweep give [`About::Nobody`]: only the removal of a worktree is about
//!   the owners who worked there. With no addressee no note is written.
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
use super::ports::{Clock, ProcessTable, Store, StoreError, StoreTx};
use super::reclaim::{Scope, load_queue};
use crate::domain::cleanup::{CleanMode, Discovery, HoldScope, KnownSet, WorkspaceGroup};
use crate::domain::ids::OwnerName;
use crate::domain::inbox::{About, Addressees, Recorded};
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{
    AllHold, AllHoldReceipt, Cleaning, HoldDecision, HoldReceipt, InUse, Queue,
};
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

/// What a hold taken for a removal came to.
#[derive(Debug)]
pub(super) enum Taken {
    /// The hold is in the queue and was written to the store (mode `on`).
    Stored(HoldReceipt),
    /// The queue would hold it, and nothing was stored (a dry run).
    Preview(Cleaning),
    /// The queue does not: something uses the group.
    Refused(InUse),
}

/// What a hold taken on every known workspace for a sweep came to.
#[derive(Debug)]
pub(super) enum AllTaken {
    /// The holds are in the queue and were written to the store (mode `on`).
    Stored(AllHoldReceipt),
    /// The queue would hold them, and nothing was stored (a dry run): these are
    /// the holds it would have taken.
    Preview(Vec<Cleaning>),
    /// The queue does not: something uses a workspace.
    Refused(InUse),
}

impl AllTaken {
    /// What [`Sweep::decide`](crate::domain::cleanup::Sweep::decide) is told:
    /// the holds, or the reason there are none. The one place a hold taken is
    /// turned into the domain's [`AllHold`].
    pub(super) fn as_all_hold(&self) -> AllHold {
        match self {
            Self::Stored(receipt) => AllHold::AllHeld(receipt.holds().to_vec()),
            Self::Preview(holds) => AllHold::AllHeld(holds.clone()),
            Self::Refused(why) => AllHold::Refused(*why),
        }
    }
}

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

    /// The hold for the removal of a work copy: the group is held for a
    /// cleaning as [`App::take_hold`] holds it, with the same question of the
    /// same reaped queue ([`Queue::hold_for_cleaning`]), and what comes back
    /// says what the hold is. Mode On stores it, and only after the write has
    /// returned `Ok` (the transaction is committed) is the receipt of it made:
    /// the one place that is. A dry run gives the preview and no receipt, so
    /// nothing can be confirmed, and nothing removed, on a hold that was not
    /// stored.
    ///
    /// # Errors
    ///
    /// [`StoreError`] when the store cannot be read or written; nothing is
    /// held then.
    pub(super) async fn take_hold_for_removal(
        &self,
        mode: CleanMode,
        group: WorkspaceGroup,
        name: OwnerName,
        process: ProcessIdentity,
    ) -> Result<Taken, StoreError> {
        let (decision, _) = self.hold_group(mode, group, name, process).await?;
        Ok(match decision {
            HoldDecision::InUse(why) => Taken::Refused(why),
            HoldDecision::Held(cleaning) if mode.removes() => {
                Taken::Stored(HoldReceipt::stored(cleaning))
            }
            HoldDecision::Held(cleaning) => Taken::Preview(cleaning),
        })
    }

    /// The hold of a sweep: every known workspace as one hold
    /// ([`Queue::hold_all`]), or, when the sweep's [`HoldScope`] says
    /// [`Idle`](HoldScope::Idle), the known workspaces nothing uses
    /// ([`Queue::hold_idle`]), as [`App::take_hold`] holds it. The workspaces are
    /// the uses read in the very transaction that holds them, put together with
    /// what the run found under the roots, so one first used since the run began
    /// is held too. Mode On stores the holds, and only after the write has
    /// returned `Ok` is the receipt of them made: the one place that is
    /// (`AllHoldReceipt::stored`). A dry run gives the holds it would take and
    /// no receipt, so a sweep that removes cannot be confirmed on it. Also
    /// gives the moment the hold was taken, where the budget counts from.
    ///
    /// # Errors
    ///
    /// [`StoreError`] when the store cannot be read or written; nothing is
    /// held then.
    pub(super) async fn take_all_hold(
        &self,
        mode: CleanMode,
        name: OwnerName,
        process: ProcessIdentity,
        discovery: Discovery,
        scope: HoldScope,
    ) -> Result<(AllTaken, Timestamp), StoreError> {
        let found = Discovery {
            found: discovery.found,
            unreadable: Vec::new(),
            roots: discovery.roots,
        };
        let ((hold, until), taken) = self
            .take_hold(mode, move |tx, queue, taken, until| {
                let known = KnownSet::of(&tx.workspace_uses()?, &found).keys();
                let hold = match scope {
                    HoldScope::All => queue.hold_all(&known, name, process, taken, until),
                    HoldScope::Idle => queue.hold_idle(&known, name, process, taken, until),
                };
                let holds = hold.holds().to_vec();
                Ok(((hold, until), holds))
            })
            .await?;
        let all = match hold {
            AllHold::Refused(why) => AllTaken::Refused(why),
            AllHold::AllHeld(holds) if mode.removes() => {
                AllTaken::Stored(AllHoldReceipt::stored(holds, taken, until))
            }
            AllHold::AllHeld(holds) => AllTaken::Preview(holds),
        };
        Ok((all, taken))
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
                "the end of a cleaning could not be recorded or its holds released; they end at their time limit"
            );
        }
    }

    /// Ends the hold `receipt` is for, as [`App::release_and_record`] ends a
    /// hold, and records `events` in the same transaction. The receipt is used
    /// up: a hold that was returned is not used again.
    pub(super) async fn release_receipt(
        &self,
        receipt: HoldReceipt,
        events: Vec<Recorded>,
        what: &(impl std::fmt::Display + Sync),
    ) {
        self.release_and_record(vec![receipt.into_cleaning()], events, what)
            .await;
    }
}
