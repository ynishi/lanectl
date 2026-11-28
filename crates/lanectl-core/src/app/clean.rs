//! `clean`: removes the build output of the workspaces lanectl has run jobs in,
//! when nobody uses them, holding each workspace in the queue while it works
//! (decision DEC-11).
//!
//! For each workspace, in seven steps, with no process looked at inside a
//! transaction:
//!
//! ```text
//!   once   Store::read         WorkspaceUse of every workspace, the known workspaces
//!          ProcessTable        list ─> classify_all (once) ─> locate        (the first look)
//!
//!   each   Store::read         the known workspaces and the declared keeps again (one first used
//!                              meanwhile is in the group, a keep declared meanwhile counts)
//!          WorkspaceInspector::overlapping ─> WorkspaceGroup;  Probe::same_volume (scope over a volume only)
//!          Keeps::in_force(now) ─> WorkspaceInspector::keep_relation ─> KeepAnswer::of   (mode that inspects only)
//!   3      plan(use, now, idle_after, scope, Inspection)
//!             Inspection::Done(Findings { keep, volume, busy(the first look) })   (mode that inspects)
//!             Inspection::Skipped                                                 (mode that does not)
//!             a look that could not tell ─> looked at again (see below)
//!             Keep(reason) ───────────────────────────────────────────────────────────> 7 (record, no hold)
//!   4      mode On:      reclaim ─> Queue::hold_for_cleaning ─> put_cleaning   (write)
//!          mode DryRun:  reclaim, in memory ─> Queue::hold_for_cleaning        (read; nothing stored)
//!             the same transaction reads the last use and the declared keeps again
//!             InUse(why) ─────────────────────────────────────────────────────────────> 7 (record, no hold)
//!   5      ProcessTable: list ─> classify_all ─> locate ─> busy      (a fresh look, the same functions,
//!                                                                    made again while it cannot tell)
//!          Store::read the declared keeps once more (the hold's read if it fails, with a warning),
//!          and the keeps asked again (Keeps::in_force ─> keep_relation ─> KeepAnswer::of)
//!          plan again ─ Keep(reason) ──────────────────────────────────────────────────> 7
//!          Cleaner::inspect ─> ArtifactRule::select ─> Cleaner::measure
//!   6      mode On only: Cleaner::remove for each directory selected
//!   7      write: Queue::release_held ─> delete_cleaning (mode On, a hold was taken)
//!                 ArtifactsPurged / ArtifactKept appended (a Kept that is_recorded only)
//! ```
//!
//! # Invariants
//!
//! - Every decision is one function that the use case only matches on:
//!   [`CleanMode::effective`] (the mode), [`plan`] (the workspace, twice),
//!   [`Queue::hold_for_cleaning`](crate::domain::queue::Queue::hold_for_cleaning)
//!   (whether the workspace may be held, in memory in a dry run, with the same
//!   reaped queue), [`busy`] (whether a process may write), the keeps
//!   ([`Keeps::in_force`] for which count, the adapter's
//!   [`keep_relation`](WorkspaceInspector::keep_relation) for how each stands
//!   to the workspace, [`KeepAnswer::of`] for what they say together) and
//!   [`ArtifactRule::select`] (which directories). Nothing here looks at a
//!   path, a keep, a lease, a time limit or a process itself.
//! - Nothing here compares the mode with a variant: it only asks
//!   [`CleanMode::inspects`] (whether a process, a volume or a keep is looked
//!   at at all), once, when the run begins, and carries the answer as the first
//!   look itself (`FirstLook::Taken` or `NotTaken`, then `Inquiry::Asked` or
//!   `NotAsked` for each workspace), and [`CleanMode::removes`] (whether the hold is stored, the
//!   directories are removed and what is recorded is not a dry run). What
//!   was looked at is one value, [`Inspection`], and the mode off is kept by
//!   [`plan`] alone from [`Inspection::Skipped`]: neither the volume nor the
//!   keeps are asked for it.
//! - A dry run goes through the same steps and the same functions. It differs
//!   in three things only: its hold is made on a queue that is not stored, it
//!   removes nothing, and it records what it would remove with `dry_run` set.
//!   So `InUse` and every other reason are reported exactly as they are with
//!   the mode on.
//! - Once a hold is stored (step 4), step 7 runs whatever happened in steps 5
//!   and 6, errors included: steps 5 and 6 are one function that returns what
//!   it did and cannot fail, and step 7 is called on its result. Step 7 is only
//!   reached after the removal calls have returned. If step 7 itself fails, it
//!   is a warning and the hold ends at its time limit. The one exception is a
//!   caller that drops this future (the daemon, when it gives up a cleaning
//!   that outlasts its stop): step 7 does not run then, and the hold ends when
//!   its holder is gone or at its time limit, by the same reap as any hold.
//! - Step 7 releases only the hold this run took
//!   ([`Queue::release_held`](crate::domain::queue::Queue::release_held)): a
//!   hold that ended at its time limit while the removal ran, and that another
//!   process took after it, is not this run's to end.
//! - The holder is the process lanectl runs as. When it cannot be read, a
//!   workspace that would be a candidate is kept ([`Kept::OwnProcessUnreadable`]),
//!   in a dry run as well: what it would do cannot be said without one.
//! - What the first look says is only a reason to leave a workspace alone
//!   early. Whether a workspace is cleaned is decided by the second look, after
//!   the hold, so a process that started in between is seen.
//! - A look that answers [`Busy::Unknown`] is made again, up to
//!   [`UNKNOWN_LOOKS_AGAIN`] more times with [`UNKNOWN_LOOK_WAIT`] between them
//!   (the first look as well as the second, and not with the mode off), because
//!   a process between `fork` and `exec` is unreadable for a moment only. Only
//!   an answer that is still unknown after the last look keeps the workspace.
//! - The known workspaces are read again for each workspace, so the group of
//!   a hold, and the places the looks after it find processes in, include a
//!   workspace first used while the run went on.
//! - A workspace kept for the mode, a keep or a recent use is in the report and
//!   is not written to the record ([`Kept::is_recorded`]): a disk alert repeats
//!   the cleaning, and one event per workspace per run would grow the record
//!   without bound.
//! - A keep inside a workspace protects the whole workspace for now ([`plan`]
//!   says why), so a keep a person declared is never quietly ignored.
//! - The keeps are read in the transactions the run makes anyway (the known
//!   workspaces of each workspace, and the hold), and once more right before
//!   the second plan, so a keep declared or taken back while the run goes on,
//!   even while a look waits, is seen by the second plan as well. If that last
//!   read fails, the keeps the hold read are used and it is a warning, not an
//!   error. The report of a workspace carries the keeps it was judged against
//!   ([`Keeps`]), which is how a reason that names a keep is told who asked
//!   for it.
//! - A directory is removed once however many recipes name it, and one that
//!   fails to be measured or removed is kept ([`Kept::Failed`]) and does not
//!   stop the others.
//! - Workspaces are cleaned one after the other, never at once, so at most one
//!   hold of this run exists at a time.
//!
//! # Errors
//!
//! [`CleanError::Store`]: the store failed before anything was done, when the
//! known workspaces were read for a workspace, or when a hold was to be taken
//! (nothing is held then). What earlier workspaces of the
//! run did stays done and recorded. A failure of the file system, of one
//! directory or of the process table is not an error of the run: it is a
//! warning, and the report says what was kept.

use std::collections::{BTreeSet, HashMap};

use super::context::App;
use super::error::CleanError;
use super::own::Own;
use super::ports::{
    Cleaner, Clock, Probe, ProcessTable, Store, StoreError, StoreTx, WorkspaceInspector,
};
use super::reclaim::{Scope, load_queue};
use crate::domain::cleanup::{
    ArtifactRule, CleanMode, CleanScope, DeclaredKeep, Findings, Inspection, KeepAnswer,
    KeepRelation, Keeps, Kept, Plan, Removed, Selection, VolumeFinding, WorkspaceGroup,
    WorkspaceUse, plan,
};
use crate::domain::guard::{Busy, Classified, Location, ProcessSeen, busy, classify_all};
use crate::domain::health::Bytes;
use crate::domain::ids::{OwnerName, RecipeName, WorkspaceKey};
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{Cleaning, HoldDecision};
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::WatchEvent;

/// The name a cleaning holds a workspace under.
const HOLDER_NAME: &str = "lanectl-clean";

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
const UNKNOWN_LOOKS_AGAIN: u32 = 2;

/// How long to wait before each look that [`UNKNOWN_LOOKS_AGAIN`] allows: long
/// enough for a process between `fork` and `exec` to have become what it will
/// be, short enough that a workspace that stays unknown costs a fraction of a
/// second. Waited on the [`Clock`] port, as every wait of the use cases is.
const UNKNOWN_LOOK_WAIT: Span = Span::from_micros(250_000);

/// What `clean` is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanRequest {
    /// The workspaces to look at.
    pub scope: CleanScope,
    /// Whether the command line asked for a dry run, which narrows the mode of
    /// the settings and never widens it.
    pub dry_run: bool,
}

/// What `clean` did to one workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceReport {
    /// The workspace.
    pub workspace: WorkspaceKey,
    /// The directories removed, or, when the report's mode is a dry run, the
    /// ones that would be.
    pub removed: Vec<Removed>,
    /// What was left alone: the whole workspace and why, or directories of it.
    pub kept: Vec<Kept>,
    /// The keeps in force that the workspace was judged against, which is
    /// where a reason that names a keep
    /// ([`KeepRef`](crate::domain::cleanup::KeepRef)) is told who asked for it
    /// and until when ([`Keeps::find`]). Empty when the mode does not inspect:
    /// no keep was asked about.
    pub keeps: Keeps,
}

/// What `clean` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanReport {
    /// The mode the run went by: the one in the settings, narrowed by the
    /// command line. With `DryRun`, nothing was removed and `removed` lists
    /// what would be; with `Off`, nothing was looked at.
    pub mode: CleanMode,
    /// One entry for each workspace lanectl knows, in workspace order.
    pub workspaces: Vec<WorkspaceReport>,
}

/// What one look at the process table gave.
#[expect(
    clippy::large_enum_variant,
    reason = "a look is made once per workspace and matched at once; boxing it would add an allocation for no gain"
)]
enum Looked {
    /// The listing, classified, and where its processes work.
    Listed(Classified, HashMap<ProcessIdentity, Location>),
    /// The table could not be listed.
    Unlisted,
}

impl Looked {
    /// Whether `group` is busy by this look; a look that found nothing to go
    /// by is [`Busy::unlisted`].
    fn busy_in(&self, group: &WorkspaceGroup) -> Busy {
        match self {
            Self::Listed(classified, locations) => busy(classified, locations, group),
            Self::Unlisted => Busy::unlisted(),
        }
    }
}

/// What steps 5 and 6 did to one workspace.
#[derive(Debug, Default)]
struct Worked {
    removed: Vec<Removed>,
    kept: Vec<Kept>,
    keeps: Keeps,
}

/// What a mode that inspects found out about one workspace.
struct Asked {
    /// What the keeps in force say of it.
    keep: KeepAnswer,
    /// The keeps it was judged against.
    keeps: Keeps,
    /// Whether it is on the volume the scope is about.
    volume: VolumeFinding,
    /// Whether a process may be writing there.
    busy: Busy,
}

/// What was asked of one workspace: the findings of a mode that inspects, or
/// that the mode does not inspect and nothing was asked.
enum Inquiry {
    /// The mode inspects; this is what it found.
    Asked(Asked),
    /// The mode does not inspect: no process, volume or keep was asked about.
    NotAsked,
}

/// What one look at one workspace found out, and when: what [`plan`] decides
/// on.
struct Found {
    at: Timestamp,
    inquiry: Inquiry,
}

impl Found {
    /// What [`plan`] is given: the findings, or that none was asked for.
    fn inspection(&self) -> Inspection<'_> {
        match &self.inquiry {
            Inquiry::Asked(asked) => Inspection::Done(Findings {
                keep: &asked.keep,
                volume: asked.volume,
                busy: &asked.busy,
            }),
            Inquiry::NotAsked => Inspection::Skipped,
        }
    }

    /// The keeps the workspace was judged against.
    fn into_keeps(self) -> Keeps {
        match self.inquiry {
            Inquiry::Asked(asked) => asked.keeps,
            Inquiry::NotAsked => Keeps::default(),
        }
    }
}

/// The first look of a run, which is taken once for all the workspaces, or not
/// taken at all.
#[expect(
    clippy::large_enum_variant,
    reason = "taken once per run and matched at once, like the look it holds"
)]
enum FirstLook {
    /// The mode inspects; the look at the process table.
    Taken(Looked),
    /// The mode does not inspect: the process table was not listed.
    NotTaken,
}

/// What the transaction of the hold read again: the last use of the
/// workspace and the keeps that were declared.
struct Fresh {
    last_use: Option<WorkspaceUse>,
    declared: Vec<DeclaredKeep>,
}

/// What is the same for every workspace of one run.
struct Run {
    mode: CleanMode,
    scope: CleanScope,
    known: Vec<WorkspaceKey>,
    own: Own,
    holder: OwnerName,
    rules: Vec<(RecipeName, ArtifactRule)>,
}

impl<S, C, I, P, R, G, W, H, L, K> App<S, C, I, P, R, G, W, H, L, K>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    W: WorkspaceInspector,
    H: Probe,
    L: Cleaner,
{
    /// Cleans the workspaces `request` names, as the module doc says.
    ///
    /// # Errors
    ///
    /// [`CleanError`] when the store fails before the run, or when a hold
    /// cannot be written.
    pub async fn clean(&self, request: CleanRequest) -> Result<CleanReport, CleanError> {
        let mode = CleanMode::effective(self.settings.cleanup().mode(), request.dry_run);
        let (uses, known) = self
            .ports
            .store
            .read(|tx| Ok((tx.workspace_uses()?, tx.known_workspaces()?)))
            .await?;
        let run = Run {
            mode,
            scope: request.scope,
            known,
            own: self.own_process().await,
            holder: OwnerName::new(HOLDER_NAME)?,
            rules: self.rules(),
        };
        // A mode that does not inspect is kept by `plan` before it reads the
        // look, so the process table is not listed at all.
        // This is the one place the use case asks `CleanMode::inspects`; what
        // comes after goes by the value it gives.
        let first = if mode.inspects() {
            FirstLook::Taken(self.look(&run.known).await)
        } else {
            FirstLook::NotTaken
        };
        let mut workspaces = Vec::with_capacity(uses.len());
        for used in &uses {
            workspaces.push(self.clean_workspace(&run, used, &first).await?);
        }
        Ok(CleanReport { mode, workspaces })
    }

    /// The output rules of every recipe, each with its recipe.
    fn rules(&self) -> Vec<(RecipeName, ArtifactRule)> {
        self.settings
            .recipes()
            .iter()
            .flat_map(|recipe| {
                recipe
                    .artifacts()
                    .iter()
                    .map(|rule| (recipe.name().clone(), rule.clone()))
            })
            .collect()
    }

    /// Lists the process table, classifies it once and finds where its
    /// processes work among the known workspaces.
    async fn look(&self, known: &[WorkspaceKey]) -> Looked {
        let listing: Vec<ProcessSeen> = match self.ports.processes.list().await {
            Ok(listing) => listing,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "the process table could not be listed; no workspace can be cleaned"
                );
                return Looked::Unlisted;
            }
        };
        let classified = classify_all(
            &listing,
            self.settings.recipes(),
            self.settings.guard().exempt_ancestors(),
        );
        let located = self
            .ports
            .processes
            .locate(&classified.to_locate(), known)
            .await;
        Looked::Listed(classified, located)
    }

    /// Steps 3 to 7 for one workspace.
    async fn clean_workspace(
        &self,
        run: &Run,
        used: &WorkspaceUse,
        first: &FirstLook,
    ) -> Result<WorkspaceReport, CleanError> {
        let workspace = &used.workspace;
        // The known workspaces, and the keeps declared, are read again for
        // each workspace: one that was first used while this run went on is in
        // the group of the next hold, and a keep declared meanwhile counts.
        let (known, declared) = self.known_workspaces_and_keeps().await?;
        let group = self.ports.workspaces.overlapping(workspace, &known).await;
        let found = self
            .first_found(run, workspace, first, &known, &group, declared)
            .await;
        let verdict = plan(
            used,
            found.at,
            self.settings.cleanup().idle_after(),
            &run.scope,
            found.inspection(),
        );
        if let Plan::Keep(reason) = verdict {
            let kept = Kept::Workspace(reason);
            let keeps = found.into_keeps();
            return Ok(self.record_kept(run, workspace, kept, keeps).await);
        }
        let Own::Read(process) = run.own else {
            let kept = Kept::OwnProcessUnreadable;
            let keeps = found.into_keeps();
            return Ok(self.record_kept(run, workspace, kept, keeps).await);
        };
        let (decision, fresh) = self.hold(run, &group, process).await?;
        let held = match decision {
            HoldDecision::Held(cleaning) => cleaning,
            HoldDecision::InUse(why) => {
                let keeps = found.into_keeps();
                return Ok(self
                    .record_kept(run, workspace, Kept::InUse(why), keeps)
                    .await);
            }
        };
        // The last use as the hold's transaction read it: a job that ran and
        // ended in the workspace since the run began is seen by the second plan.
        let used = fresh
            .last_use
            .filter(|fresh| fresh.last_used > used.last_used)
            .unwrap_or_else(|| used.clone());
        // From here the hold of mode On is stored, and `close` is reached
        // whatever `work` found: `work` returns what it did and cannot fail.
        let worked = self
            .work(run, &used, &group, &known, found, fresh.declared)
            .await;
        let stored = run.mode.removes().then_some(held);
        Ok(self.close(run, workspace, stored, worked).await)
    }

    /// The workspaces lanectl knows right now, and the keeps that were
    /// declared, in one read.
    async fn known_workspaces_and_keeps(
        &self,
    ) -> Result<(Vec<WorkspaceKey>, Vec<DeclaredKeep>), StoreError> {
        self.ports
            .store
            .read(|tx| Ok((tx.known_workspaces()?, tx.keeps()?)))
            .await
    }

    /// What the first look at `workspace` found, for the first plan. A mode
    /// that does not inspect asks nothing: `plan` keeps the workspace for the
    /// mode, and the process table is not listed at all.
    async fn first_found(
        &self,
        run: &Run,
        workspace: &WorkspaceKey,
        first: &FirstLook,
        known: &[WorkspaceKey],
        group: &WorkspaceGroup,
        declared: Vec<DeclaredKeep>,
    ) -> Found {
        let FirstLook::Taken(first) = first else {
            let at = self.ports.clock.now();
            return Found {
                at,
                inquiry: Inquiry::NotAsked,
            };
        };
        let volume = self.volume_of(workspace, &run.scope).await;
        // A look that could not tell is made again (see
        // [`UNKNOWN_LOOKS_AGAIN`]).
        let busy = self.settled(known, group, first.busy_in(group)).await;
        let at = self.ports.clock.now();
        let (keep, keeps) = self.keep_answer(workspace, declared, at).await;
        let asked = Asked {
            keep,
            keeps,
            volume,
            busy,
        };
        Found {
            at,
            inquiry: Inquiry::Asked(asked),
        }
    }

    /// What the keeps in force at `now` say of `workspace`, and those keeps.
    async fn keep_answer(
        &self,
        workspace: &WorkspaceKey,
        declared: Vec<DeclaredKeep>,
        now: Timestamp,
    ) -> (KeepAnswer, Keeps) {
        let settings = self.settings.cleanup().keep().iter().cloned();
        let keeps = Keeps::new(declared, settings).in_force(now);
        let relations = self
            .ports
            .workspaces
            .keep_relation(workspace, keeps.all())
            .await;
        let answer = KeepAnswer::of(KeepRelation::pair_up(keeps.all(), relations));
        (answer, keeps)
    }

    /// Looks again, up to [`UNKNOWN_LOOKS_AGAIN`] times and with
    /// [`UNKNOWN_LOOK_WAIT`] between the looks, while the answer `busy` is that
    /// it could not be told. Gives the last answer.
    async fn settled(&self, known: &[WorkspaceKey], group: &WorkspaceGroup, busy: Busy) -> Busy {
        let mut busy = busy;
        for _ in 0..UNKNOWN_LOOKS_AGAIN {
            if !busy.is_unknown() {
                break;
            }
            self.ports.clock.sleep(UNKNOWN_LOOK_WAIT).await;
            busy = self.look(known).await.busy_in(group);
        }
        busy
    }

    /// Whether the workspace is on the volume the scope is about; not asked
    /// when the scope has no volume.
    async fn volume_of(&self, workspace: &WorkspaceKey, scope: &CleanScope) -> VolumeFinding {
        match scope.volume() {
            Some(volume) => {
                VolumeFinding::Asked(self.ports.probe.same_volume(workspace, volume).await)
            }
            None => VolumeFinding::NotNeeded,
        }
    }

    /// Step 4: holds the group. Mode On stores the hold; a dry run asks the
    /// same function of the same reaped queue and stores nothing. Also gives
    /// what the same transaction reads again: the target's last use, and the
    /// keeps that were declared, so a keep declared after the first plan is
    /// seen by the second.
    async fn hold(
        &self,
        run: &Run,
        group: &WorkspaceGroup,
        process: ProcessIdentity,
    ) -> Result<(HoldDecision, Fresh), StoreError> {
        let reclaim = self.reclaimed().await?;
        let until = reclaim
            .now
            .saturating_add(self.settings.cleanup().max_hold());
        let (group, name) = (group.clone(), run.holder.clone());
        let target = group.target().clone();
        let fresh = move |tx: &dyn StoreTx| -> Result<Fresh, StoreError> {
            let last_use = tx
                .workspace_uses()?
                .into_iter()
                .find(|use_| use_.workspace == target);
            Ok(Fresh {
                last_use,
                declared: tx.keeps()?,
            })
        };
        if run.mode.removes() {
            return self
                .ports
                .store
                .write(move |tx| {
                    let now = reclaim.now;
                    let mut queue = reclaim.apply(tx, Scope::default())?;
                    let decision = queue.hold_for_cleaning(group, name, process, now, until);
                    if let HoldDecision::Held(cleaning) = &decision {
                        tx.put_cleaning(cleaning)?;
                    }
                    Ok((decision, fresh(&*tx)?))
                })
                .await;
        }
        self.ports
            .store
            .read(move |tx| {
                let now = reclaim.now;
                let (mut queue, _) = reclaim.preview(tx)?;
                let decision = queue.hold_for_cleaning(group, name, process, now, until);
                Ok((decision, fresh(tx)?))
            })
            .await
    }

    /// What the second look at `workspace` found, for the second plan: the
    /// processes looked at afresh, the keeps read once more and the volume as
    /// the first look answered it. A first look that asked nothing (a mode that
    /// does not inspect) is not made again.
    async fn second_found(
        &self,
        workspace: &WorkspaceKey,
        group: &WorkspaceGroup,
        known: &[WorkspaceKey],
        first: Found,
        declared: Vec<DeclaredKeep>,
    ) -> Found {
        let Inquiry::Asked(before) = first.inquiry else {
            let at = self.ports.clock.now();
            return Found {
                at,
                inquiry: Inquiry::NotAsked,
            };
        };
        let second = self.look(known).await.busy_in(group);
        let busy = self.settled(known, group, second).await;
        // The keeps are read once more right before the second plan: the
        // looks above may have waited, and a keep declared meanwhile counts.
        // If the read fails, the hold's own read of them stands.
        let declared = match self.ports.store.read(|tx| tx.keeps()).await {
            Ok(again) => again,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    %workspace,
                    "the keeps could not be read again; the ones read with the hold are used"
                );
                declared
            }
        };
        let at = self.ports.clock.now();
        let (keep, keeps) = self.keep_answer(workspace, declared, at).await;
        let asked = Asked {
            keep,
            keeps: before.keeps.superseded_by(keeps),
            volume: before.volume,
            busy,
        };
        Found {
            at,
            inquiry: Inquiry::Asked(asked),
        }
    }

    /// Steps 5 and 6: looks again, and removes what is selected. It cannot
    /// fail: what goes wrong is in what it returns.
    async fn work(
        &self,
        run: &Run,
        used: &WorkspaceUse,
        group: &WorkspaceGroup,
        known: &[WorkspaceKey],
        first: Found,
        declared: Vec<DeclaredKeep>,
    ) -> Worked {
        let workspace = &used.workspace;
        let again = self
            .second_found(workspace, group, known, first, declared)
            .await;
        let verdict = plan(
            used,
            again.at,
            self.settings.cleanup().idle_after(),
            &run.scope,
            again.inspection(),
        );
        let mut worked = Worked {
            keeps: again.into_keeps(),
            ..Worked::default()
        };
        if let Plan::Keep(reason) = verdict {
            worked.kept.push(Kept::Workspace(reason));
            return worked;
        }
        let candidates = self.ports.cleaner.inspect(workspace, &run.rules).await;
        let mut seen = BTreeSet::new();
        for candidate in candidates {
            let (recipe, dir) = candidate.rule.clone();
            match ArtifactRule::select(&candidate) {
                Selection::Skip(why) => {
                    worked.kept.extend(Kept::of_skip(recipe, dir, why));
                }
                Selection::Remove => {
                    if !seen.insert(dir.clone()) {
                        continue;
                    }
                    let measured = self.ports.cleaner.measure(workspace, &dir).await;
                    let outcome = match measured {
                        Ok(bytes) if run.mode.removes() => self
                            .ports
                            .cleaner
                            .remove(workspace, &dir)
                            .await
                            .map(|()| bytes),
                        other => other,
                    };
                    match outcome {
                        Ok(bytes) => worked.removed.push(Removed {
                            recipe,
                            dir,
                            bytes: Bytes::new(bytes),
                        }),
                        Err(error) => {
                            tracing::warn!(
                                ?error,
                                %workspace,
                                %dir,
                                "a directory could not be measured or removed; it is kept"
                            );
                            worked.kept.push(Kept::Failed { recipe, dir });
                        }
                    }
                }
            }
        }
        // A directory that one recipe's rule removed is not also reported as
        // kept because another recipe's rule skipped it.
        let removed: BTreeSet<_> = worked.removed.iter().map(|r| r.dir.clone()).collect();
        worked.kept.retain(|kept| !kept.is_skip_of_any(&removed));
        worked
    }

    /// Step 7 for a workspace that was held or looked at: ends the hold this
    /// run stored (if any) and records what was removed and what was kept. A
    /// failure is a warning; the hold then ends at its time limit.
    async fn close(
        &self,
        run: &Run,
        workspace: &WorkspaceKey,
        held: Option<Cleaning>,
        worked: Worked,
    ) -> WorkspaceReport {
        let at = self.ports.clock.now();
        let events = events_of(at, workspace, run.mode, &worked);
        let written = self
            .ports
            .store
            .write({
                let lanes = self.settings.lanes().to_vec();
                move |tx| {
                    if let Some(cleaning) = &held {
                        let mut queue = load_queue(tx, lanes, Scope::default())?;
                        if queue.release_held(cleaning).is_some() {
                            tx.delete_cleaning(cleaning.target())?;
                        }
                    }
                    events
                        .iter()
                        .try_for_each(|event| tx.append_watch_event(event))
                }
            })
            .await;
        if let Err(error) = written {
            tracing::warn!(
                ?error,
                %workspace,
                "the end of a cleaning could not be recorded; its hold ends at its time limit"
            );
        }
        WorkspaceReport {
            workspace: workspace.clone(),
            removed: worked.removed,
            kept: worked.kept,
            keeps: worked.keeps,
        }
    }

    /// Records that the whole workspace was left alone, without a hold.
    /// `keeps` are the ones it was judged against.
    async fn record_kept(
        &self,
        run: &Run,
        workspace: &WorkspaceKey,
        because: Kept,
        keeps: Keeps,
    ) -> WorkspaceReport {
        let worked = Worked {
            removed: Vec::new(),
            kept: vec![because],
            keeps,
        };
        let at = self.ports.clock.now();
        let events = events_of(at, workspace, run.mode, &worked);
        // Nothing to record (a workspace kept for the mode or a recent use):
        // no transaction is made for it.
        if !events.is_empty() {
            let written = self
                .ports
                .store
                .write(move |tx| {
                    events
                        .iter()
                        .try_for_each(|event| tx.append_watch_event(event))
                })
                .await;
            if let Err(error) = written {
                tracing::warn!(?error, %workspace, "what a cleaning kept could not be recorded");
            }
        }
        WorkspaceReport {
            workspace: workspace.clone(),
            removed: Vec::new(),
            kept: worked.kept,
            keeps: worked.keeps,
        }
    }
}

/// The records of one workspace: what was removed (or would be) in one event,
/// and each thing left alone, if [`Kept::is_recorded`], in its own.
fn events_of(
    at: Timestamp,
    workspace: &WorkspaceKey,
    mode: CleanMode,
    worked: &Worked,
) -> Vec<WatchEvent> {
    let purged = (!worked.removed.is_empty()).then(|| WatchEvent::ArtifactsPurged {
        at,
        workspace: workspace.clone(),
        removed: worked.removed.clone(),
        dry_run: !mode.removes(),
    });
    let kept = worked
        .kept
        .iter()
        .filter(|reason| reason.is_recorded())
        .map(|reason| WatchEvent::ArtifactKept {
            at,
            workspace: workspace.clone(),
            reason: reason.clone(),
        });
    purged.into_iter().chain(kept).collect()
}
