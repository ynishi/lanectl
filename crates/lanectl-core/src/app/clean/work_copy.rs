//! The work copies of a `clean` (after its holdings, before its free sweeps): a
//! copy of a work tree whose owner has ended and whose grace has passed is
//! removed whole, under a hold, and only then (requirement REQ-35, decision
//! DEC-33).
//!
//! ```text
//!   work_copies(run)    mode that does not inspect ──> nothing is asked, nothing is listed
//!     for each Ledger::removable(), in the order written (the cancel is asked only between two copies):
//!        facts    key      WorkspaceInspector::resolve_dir(root)   the one spelling of the root as a key
//!                 inner    WorkspaceInspector::holds_work_tree(key, work_budget, cancel)
//!                 size     DiskLedgerProbe::measure(root)           the walk of all of it
//!                 volume   Probe::same_volume (a run over a volume only)
//!                 the fast facts (RecheckFacts), read again under the hold:
//!                          place   DiskLedgerProbe::root_place(root, the other roots, no workspaces)
//!                          keep    keep_of_root (shared with the holdings)
//!                          inside  processes_inside(key)            (shared with the removal of a worktree)
//!                          holder  WorkOwner::holder_ask ─> Session(query): the live jobs of the name and the
//!                                  job that ended last, Workspaces: the live jobs in the root or inside it and
//!                                  their uses ─> HolderSeen ─> HolderEnd::of          (jobs_read: the reap first)
//!        plan_remove(&Removable, &RemoveFacts, now) ──> Keep(StayWhy)  ──> reported
//!                                                   └─> Candidate(RemoveCandidate)
//!            the hold   WorkspaceInspector::overlapping(root key, known workspaces) ─> take_hold_for_removal
//!                  Refused(InUse)       ──> reported, kept
//!                  Preview (dry run)    ──> WouldRemove: nothing was stored, and nothing is removed
//!                  Stored(HoldReceipt)  ──> the fast facts again ─> RemoveCandidate::confirm(&receipt, ..)
//!                        Err(StayWhy)   ──> Replanned(why), the hold is released
//!                        Ok(WholeRemoval) ─> Cleaner::remove_whole (consumes it) ─> WatchEvent::WorkCopyRemoved
//!                  release_receipt: the hold ends, and the owners who used the group are told (About::Group)
//! ```
//!
//! # Invariants
//!
//! - **One entry for each judgment.** Whether a copy is a candidate is
//!   [`plan_remove`]; whether a candidate may be removed now is
//!   [`RemoveCandidate::confirm`]; what is read to tell whether the owner has
//!   ended is [`WorkOwner::holder_ask`](crate::domain::holding::WorkOwner::holder_ask)
//!   and whether and when it did is [`HolderEnd::of`]; which processes are
//!   inside is [`Inside::of`](crate::domain::guard::Inside::of) (through the
//!   shared reading); whether another work tree is inside is
//!   [`WorkspaceInspector::holds_work_tree`]; where the root stands is
//!   [`DiskLedgerProbe::root_place`]; the key of the root is
//!   [`WorkspaceInspector::resolve_dir`] alone; whether the group may be held is
//!   [`Queue::hold_for_cleaning`](crate::domain::queue::Queue::hold_for_cleaning)
//!   through [`App::take_hold_for_removal`]. Nothing here matches a mode, a
//!   path, a count or a time to decide any of them again.
//! - **A copy is removed only on an allowance.** The one thing the cleaner takes
//!   is the [`WholeRemoval`](crate::domain::holding::WholeRemoval) that `confirm`
//!   gives under a hold that was written to the store, and it is consumed. A dry
//!   run has no receipt, so it cannot confirm and cannot remove.
//! - **Nothing that could not be read is a "no".** A key that could not be spelt,
//!   a place that could not be told, a keep, a walk, a process, an owner or a
//!   volume that could not be read each keep the copy, and the report says what.
//!   The store is never taken for empty when it fails.
//! - The hold is released on every path after it was stored: replanned, removed,
//!   refused by the cleaner, and a failed read. A hold that is not released
//!   because the store fails ends at its time limit (`cleanup.max_hold`). A
//!   removal that has started is awaited to its end and is not cut off by the
//!   cancel or by a time limit.
//! - The cancel is asked only between two copies, and by the walk for another
//!   work tree (which answers `Cancelled`, and keeps the copy). A cancel that is
//!   raised closes the run: no copy after it is looked at.
//! - Only a removal that happened is an event
//!   ([`WatchEvent::WorkCopyRemoved`]). A removal is about the group it held, so
//!   the owners who used any workspace of it within `notify.lookback` find a note
//!   in their inbox, written in the same transaction as the event.
//! - The walks of the whole root (its size, another work tree inside) are made
//!   once, before the hold; under the hold only the fast facts are read again.
//! - A session is taken to have ended when no job of its name is open: lanectl
//!   holds no process of a session, so this is an approximation, and the gap is
//!   covered by the grace and by a copy that any process works inside being
//!   kept ([`HolderEnd`]).
//!
//! # Errors
//!
//! [`CleanError::Store`] when the keeps could not be read before a hold, when
//! the workspaces lanectl knows could not be read for the group of the hold, or
//! when a hold was to be taken (nothing is held then). What earlier copies did
//! stays done and recorded. Anything else that goes wrong is in the report of
//! the copy: a copy that stays says why ([`StayWhy`]), a removal the cleaner
//! refused or failed is [`RemoveOutcome::Failed`], and a hold whose facts could
//! not be read again is [`RemoveOutcome::StoreUnread`] with the hold released.

use std::error::Error;
use std::path::Path;

use super::Run;
use crate::app::context::App;
use crate::app::error::CleanError;
use crate::app::hold::Taken;
use crate::app::own::Own;
use crate::app::ports::{
    CleanTools, Cleaner, CleanerError, Clock, ContainerEngine, DiskLedgerProbe, OutputClockReader,
    Probe, ProcessTable, Store, StoreError, WorkspaceFinder, WorkspaceInspector,
};
use crate::domain::cleanup::{KnownSet, Standing, WorkspaceUse};
use crate::domain::guard::Inside;
use crate::domain::health::Bytes;
use crate::domain::holding::{
    HolderAsk, HolderEnd, HolderSeen, HoldingRoot, RecheckFacts, Removable, RemoveCandidate,
    RemoveFacts, RemovePlan, StayWhy, plan_remove,
};
use crate::domain::ids::{HoldingName, OwnerQuery, WorkspaceKey};
use crate::domain::inbox::Recorded;
use crate::domain::job::Job;
use crate::domain::queue::{HoldReceipt, InUse};
use crate::domain::watch::WatchEvent;
use crate::domain::worktree::{Inner, Read};

/// What `clean` found of one work copy of the ledger as a candidate: the size
/// and the root of one that is, and why one that is not stays.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum RemovePlanView {
    /// A candidate for removal.
    Candidate {
        /// The root, the copy itself, as the holding writes it.
        root: HoldingRoot,
        /// What it took when it was walked.
        size: Bytes,
    },
    /// It stays, for this reason.
    Keep(StayWhy),
}

/// How the removal of a candidate came out.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum RemoveOutcome {
    /// It was removed whole. This many processes that are not the user's own
    /// (or whose owner could not be read) could not be placed when it was
    /// looked at last, and were not counted inside it.
    Removed {
        /// How many.
        unplaced: u32,
    },
    /// It would be removed (the mode is a dry run); nothing was held or
    /// removed.
    WouldRemove,
    /// It was not held, because something in the queue uses it.
    Refused(InUse),
    /// It was held, and under the hold something kept it: what was read again
    /// said so. The hold was released.
    Replanned(StayWhy),
    /// The process lanectl runs as could not be read, so no hold could be
    /// taken for it.
    OwnProcessUnreadable,
    /// It was held, and the store could not be read again for the keeps. The
    /// hold was released and nothing was removed.
    StoreUnread,
    /// It was allowed, and the cleaner did not remove it, or not all of it:
    /// this is what it said, with its causes. The hold was released.
    Failed(String),
}

/// What `clean` did to one work copy of the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct WorkCopyRun {
    /// The holding.
    pub holding: HoldingName,
    /// Whether it was a candidate, or why it stays.
    pub plan: RemovePlanView,
    /// What came of a candidate; `None` for a copy that stays.
    pub outcome: Option<RemoveOutcome>,
}

/// An error and its causes, in words.
fn words_of(error: &CleanerError) -> String {
    let mut words = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        words.push_str(": ");
        words.push_str(&next.to_string());
        cause = next.source();
    }
    words
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe + DiskLedgerProbe,
    L: Cleaner + OutputClockReader + CleanTools + ContainerEngine,
{
    /// The work copies of the ledger, one after the other, as the module doc
    /// says.
    ///
    /// # Errors
    ///
    /// [`CleanError`] when the store could not be read for the facts of a copy
    /// that is read before a hold, or for the group of a hold, or when a hold
    /// could not be taken (nothing is held then). What earlier copies did stays
    /// done and recorded.
    pub(super) async fn work_copies(&self, run: &Run) -> Result<Vec<WorkCopyRun>, CleanError> {
        // A mode that does not inspect reads nothing: no key, no walk, no
        // process, no store.
        if !run.mode.inspects() {
            return Ok(Vec::new());
        }
        let mut runs = Vec::new();
        for removable in self.settings.ledger().removable() {
            if let Standing::Stop(_) = Standing::of_run(run.cancel.state()) {
                break;
            }
            runs.push(self.work_copy(run, &removable).await?);
        }
        Ok(runs)
    }

    /// One copy: its facts, the plan, and, for a candidate, the hold and the
    /// removal.
    async fn work_copy(
        &self,
        run: &Run,
        removable: &Removable<'_>,
    ) -> Result<WorkCopyRun, CleanError> {
        let holding = removable.name().clone();
        let facts = self.remove_facts(run, removable).await?;
        let candidate = match plan_remove(removable, &facts, self.ports.clock.now()) {
            RemovePlan::Candidate(candidate) => candidate,
            RemovePlan::Keep(why) => {
                return Ok(WorkCopyRun {
                    holding,
                    plan: RemovePlanView::Keep(why),
                    outcome: None,
                });
            }
        };
        let plan = RemovePlanView::Candidate {
            root: removable.root().clone(),
            size: candidate.size(),
        };
        let outcome = self.remove_candidate(run, removable, candidate).await?;
        Ok(WorkCopyRun {
            holding,
            plan,
            outcome: Some(outcome),
        })
    }

    /// What `plan_remove` goes by: every fact, read now. The walks of the whole
    /// root come first, so that what is read after them is as fresh as can be.
    async fn remove_facts(
        &self,
        run: &Run,
        removable: &Removable<'_>,
    ) -> Result<RemoveFacts, CleanError> {
        let root = removable.root();
        let key = self.root_key(root).await;
        // Another work tree inside: the walk, which is given the budget of the
        // work and the cancel of the run. Without a key there is nothing to
        // walk; `plan_remove` keeps the copy for the key first.
        let inner = match &key {
            Read::Got(key) => {
                self.ports
                    .workspaces
                    .holds_work_tree(key, self.settings.cleanup().work_budget(), &run.cancel)
                    .await
            }
            Read::Failed => Inner::Unknown,
        };
        let size = self.ports.probe.measure(root).await;
        // The probe takes the text of a directory as a key, as for a sweep.
        let spelled = WorkspaceKey::new(root.as_str())?;
        let volume = self.volume_of(&spelled, &run.scope).await;
        let recheck = self.recheck_facts(removable, key).await?;
        Ok(RemoveFacts {
            recheck,
            size,
            inner,
            volume,
        })
    }

    /// What changes fast, with `key` as the root was spelt: where the root
    /// stands, the keeps, the processes inside and the owner, the one that can
    /// change fastest last. No walk of the tree: this is read again under the
    /// hold.
    async fn recheck_facts(
        &self,
        removable: &Removable<'_>,
        key: Read<WorkspaceKey>,
    ) -> Result<RecheckFacts, StoreError> {
        let root = removable.root();
        let place = self
            .ports
            .probe
            .root_place(root, &removable.other_roots(), &[])
            .await;
        let keep = self.keep_of_root(root).await?;
        // Without a key there is no place to look for processes in; the copy is
        // kept for the key before this is looked at.
        let inside = match &key {
            Read::Got(key) => self.processes_inside(key).await,
            Read::Failed => Inside::unlisted(),
        };
        let holder = self.holder_end(removable, &key).await;
        Ok(RecheckFacts {
            key,
            place,
            keep,
            inside,
            holder,
        })
    }

    /// The root spelt as a workspace key is spelt, by the one reader of that
    /// spelling; `Failed` when it could not be read or is not text.
    async fn root_key(&self, root: &HoldingRoot) -> Read<WorkspaceKey> {
        let spelled = match self
            .ports
            .workspaces
            .resolve_dir(Path::new(root.as_str()))
            .await
        {
            Ok(spelled) => spelled,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    %root,
                    "the root of a work copy could not be spelt as a key; it is kept"
                );
                return Read::Failed;
            }
        };
        match spelled.to_str().map(WorkspaceKey::new) {
            Some(Ok(key)) => Read::Got(key),
            Some(Err(_)) | None => Read::Failed,
        }
    }

    /// Whether the owner of the copy has ended, and when, from what the owner's
    /// kind says to read; `Failed` when the store could not be read or there is
    /// no key to read a job owner's workspaces by.
    async fn holder_end(
        &self,
        removable: &Removable<'_>,
        key: &Read<WorkspaceKey>,
    ) -> Read<HolderEnd> {
        let seen = match removable.holder_ask() {
            HolderAsk::Session(query) => self.session_seen(query).await,
            HolderAsk::Workspaces => match key {
                Read::Got(key) => self.workspaces_seen(key).await,
                Read::Failed => return Read::Failed,
            },
        };
        match seen {
            Ok(seen) => Read::Got(HolderEnd::of(&seen)),
            Err(error) => {
                tracing::warn!(
                    ?error,
                    holding = %removable.name(),
                    "the store could not be read for the owner of a work copy; it is kept"
                );
                Read::Failed
            }
        }
    }

    /// The jobs of the session's name that have not ended and the one that
    /// ended last, as the next writing command would find them.
    async fn session_seen(&self, query: OwnerQuery) -> Result<HolderSeen, StoreError> {
        let found = self
            .found(move |tx| {
                let mut jobs: Vec<Job> = tx
                    .live_jobs()?
                    .into_iter()
                    .filter(|job| query.matches(job.owner().name()))
                    .collect();
                jobs.extend(tx.last_ended_job_of_owner(&query)?);
                Ok(jobs)
            })
            .await?;
        Ok(HolderSeen::session(found.jobs))
    }

    /// The jobs in the root or in a workspace lanectl knows that is inside it
    /// that have not ended, as the next writing command would find them, and
    /// the uses of those workspaces.
    async fn workspaces_seen(&self, key: &WorkspaceKey) -> Result<HolderSeen, StoreError> {
        let uses = self.ports.store.read(|tx| tx.workspace_uses()).await?;
        let known: Vec<WorkspaceKey> = uses.iter().map(|used| used.workspace.clone()).collect();
        let mut here = self.ports.workspaces.inside(key, &known).await;
        here.push(key.clone());
        let uses: Vec<WorkspaceUse> = uses
            .into_iter()
            .filter(|used| here.contains(&used.workspace))
            .collect();
        let found = self
            .found(move |tx| {
                Ok(tx
                    .live_jobs()?
                    .into_iter()
                    .filter(|job| here.contains(job.workspace()))
                    .collect())
            })
            .await?;
        Ok(HolderSeen::workspaces(found.jobs, uses))
    }

    /// The hold of a candidate, and, under a stored one, the removal. The hold
    /// is released whatever came of it.
    ///
    /// # Errors
    ///
    /// [`CleanError::Store`] when the workspaces lanectl knows could not be
    /// read, or when the hold could not be taken (nothing is held then).
    async fn remove_candidate(
        &self,
        run: &Run,
        removable: &Removable<'_>,
        candidate: RemoveCandidate,
    ) -> Result<RemoveOutcome, CleanError> {
        let Own::Read(process) = run.own else {
            return Ok(RemoveOutcome::OwnProcessUnreadable);
        };
        let uses = self.ports.store.read(|tx| tx.workspace_uses()).await?;
        let known = KnownSet::of(&uses, &run.discovery).keys();
        let group = self
            .ports
            .workspaces
            .overlapping(candidate.root_key(), &known)
            .await;
        let taken = self
            .take_hold_for_removal(run.mode, group, run.holder.clone(), process)
            .await?;
        let receipt = match taken {
            Taken::Refused(why) => return Ok(RemoveOutcome::Refused(why)),
            Taken::Preview(held) => {
                tracing::debug!(
                    root = %held.target(),
                    "a dry run: the work copy would be held and removed"
                );
                return Ok(RemoveOutcome::WouldRemove);
            }
            Taken::Stored(receipt) => receipt,
        };
        let (outcome, events) = self.remove_under(removable, candidate, &receipt).await;
        self.release_receipt(receipt, events, removable.name())
            .await;
        Ok(outcome)
    }

    /// The steps under a stored hold: the fast facts read again, the
    /// confirmation, and the removal at once. It cannot fail: what goes wrong is
    /// in what it returns, so the caller always releases the hold. What is
    /// recorded is a removal, which is about the group that was held while it
    /// was removed.
    async fn remove_under(
        &self,
        removable: &Removable<'_>,
        candidate: RemoveCandidate,
        receipt: &HoldReceipt,
    ) -> (RemoveOutcome, Vec<Recorded>) {
        let key = self.root_key(removable.root()).await;
        let recheck = match self.recheck_facts(removable, key).await {
            Ok(recheck) => recheck,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    holding = %removable.name(),
                    "the keeps could not be read under the hold of a work copy; it is kept"
                );
                return (RemoveOutcome::StoreUnread, Vec::new());
            }
        };
        let removal = match candidate.confirm(
            receipt,
            &recheck,
            self.settings.cleanup().work_budget(),
            self.ports.clock.now(),
        ) {
            Ok(removal) => removal,
            Err(why) => return (RemoveOutcome::Replanned(why), Vec::new()),
        };
        let holding = removal.holding().clone();
        let (size, unplaced) = (removal.size(), removal.unplaced());
        match self.ports.cleaner.remove_whole(removal).await {
            Ok(()) => {
                let event = WatchEvent::WorkCopyRemoved {
                    at: self.ports.clock.now(),
                    holding,
                    root: removable.root().clone(),
                    size,
                };
                let group = receipt.cleaning().group().clone();
                (
                    RemoveOutcome::Removed { unplaced },
                    vec![Recorded::about_group(event, group)],
                )
            }
            Err(error) => {
                tracing::warn!(
                    ?error,
                    %holding,
                    "a work copy that was allowed to be removed was not removed (or not all of it)"
                );
                (RemoveOutcome::Failed(words_of(&error)), Vec::new())
            }
        }
    }
}
