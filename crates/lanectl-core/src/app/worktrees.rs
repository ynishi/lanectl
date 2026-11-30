//! `remove_worktrees`: removes the git worktrees of the projects named in the
//! settings that are no longer used, holding each worktree in the queue while
//! it is removed (rules R-W1 to R-W13).
//!
//! For each project, and for each worktree of it, one after the other:
//!
//! ```text
//!   project   mode off ─────────────────────────────────────────> nothing is read
//!             Worktrees::list ── failed ─────────────────────────> reported as unreadable
//!                             ── the repository of an earlier project ──> reported as the same repo
//!   worktree  (the cancel is asked only here, between two worktrees)
//!       Listed::Unkeyed ───────────────────────────────────────> kept (Doubt::Key); nothing is asked of it
//!       first look   Worktrees::facts ─> protection_of ─> plan
//!                       Keep(why) ───────────────────────────────> kept
//!                    WorkspaceInspector::holds_work_tree ─ Shield::of_inner ─ Some/Unknown ──> kept
//!       the hold     WorktreeGroup::of(key, known workspaces inside) ─> take_hold(mode) ─> Queue::hold_for_cleaning
//!                       InUse(why) ──────────────────────────────> kept (Shield::InUse)
//!                       the store could not be read ─────────────> kept (Doubt::Store); nothing is held
//!                       a known workspace inside that the group lacks ──> release, kept (Doubt::InsideChanged)
//!       mode dry_run ──────────────────────────────────────────> "would remove" (the hold was a preview: nothing stored)
//!       the walk again   holds_work_tree ─ Some/Unknown ─> release, kept
//!       second look  Worktrees::facts ─> protection_of (the hold's read if the store cannot be read again) ─> plan
//!                       Keep(why) ───────────────────────────────> release, kept
//!       Worktrees::remove (no force, awaited to its end)
//!                       Ok ──> WatchEvent::WorktreeRemoved        Err ──> in the report and a warning in the log
//!       release_and_record: the hold ends and the event is written, in one transaction, with a note for
//!                       each owner who used the group (About::Group; see the hold module)
//!
//!   protection_of(key)   ProcessTable::list ─ locate(all, [key]) ─ Inside::of (looked at again while a process
//!                        of my own cannot be placed: settle)
//!                        Store::read ─ the uses of the workspaces and the declared keeps (or the hold's read,
//!                        or Doubt::Store) ─ WorkspaceInspector::inside / keep_relation ─ KeepAnswer::of
//!                        ─> Protected::{Facts(Protection { keep, processes, job }) | Unread(Doubt::Store)}
//! ```
//!
//! # Invariants
//!
//! - **One entry for each judgment.** Whether a worktree is a candidate, and
//!   why it is kept, is [`plan`] (twice, with the same function and the same
//!   [`protection_of`](App::protection_of)); whether it is in use is
//!   [`Queue::hold_for_cleaning`](crate::domain::queue::Queue::hold_for_cleaning),
//!   through the hold functions a cleaning uses (a dry run takes the preview
//!   of them); whether another work tree is inside is
//!   [`WorkspaceInspector::holds_work_tree`] and [`Shield::of_inner`]; which
//!   processes are inside is [`Inside::of`]; the last movement is
//!   [`LastTouch::of`](crate::domain::worktree::LastTouch::of) (inside `plan`);
//!   the group of the hold is [`WorktreeGroup::of`]. Nothing here compares a
//!   mode, a path or a count to decide any of them again. The use case does
//!   not use `Queue::workspaces_in_use`, the finder of work trees, or the
//!   cleanup's `plan` and `busy`.
//! - **Nothing that could not be read is a "no".** A listing that failed, a key
//!   that could not be made, a process table that could not be listed, a
//!   store that could not be read, a hold that could not be taken, the holder
//!   that could not be read, a walk that could not look everywhere, and every
//!   fact of git that could not be read each keep the worktree, and the report
//!   says what. The store is never taken for empty when it fails.
//! - A worktree is removed only under the hold of mode `on`, only after the
//!   second [`plan`] said candidate, and at once after it: the walk for work
//!   trees, the facts of git, and then the keeps and the processes are read
//!   (in that order, the ones that can change fastest last) and the removal
//!   follows with nothing between. A removal that has started is awaited to its
//!   end and is not cut off by the cancel or by a time limit.
//! - The hold is released on every path after it was taken: kept, removed,
//!   refused by git, and a failed read. A hold that is not released because the
//!   store fails ends at its time limit (`cleanup.max_hold`). A caller that
//!   drops this future (the daemon, giving up) leaves the hold to end the same
//!   way, and git's removal goes on.
//! - The cancel is asked only between two worktrees: the worktree that is being
//!   removed is finished, and no worktree after it is started. A cancel that is
//!   raised closes the run ([`CleanEnd::Cancelled`]).
//! - Only a removal that happened is an event
//!   ([`WatchEvent::WorktreeRemoved`]). What a dry run would remove, what was
//!   kept and what git refused are in the report; a refusal of git is also a
//!   warning in the daemon's log. Nothing that repeats is recorded. A removal
//!   is about the group it held, so the owners who used any workspace of it
//!   within `notify.lookback` find a note in their inbox, written in the same
//!   transaction as the event (nothing is written for a dry run, which records
//!   nothing).
//! - Two projects that reach one repository: the later one is not run
//!   (reported as the same repo), whatever the spelling of its path.
//! - With the mode `off` nothing is read: not the listing, not the store, not
//!   a process.
//!
//! # Errors
//!
//! [`WorktreeError::Store`] cannot come from a worktree: a store that fails
//! there keeps the worktree. [`WorktreeError::UnknownProject`] when the request
//! names a project the settings do not have.

use std::collections::HashMap;

use super::clean::CleanEnd;
use super::clean_cancel::CleanCancel;
use super::context::App;
use super::error::WorktreeError;
use super::own::Own;
use super::ports::{
    Clock, Listing, ProcessTable, Store, StoreError, WorkspaceInspector, Worktrees, WorktreesError,
};
use crate::domain::cleanup::{
    CleanMode, DeclaredKeep, KeepAnswer, KeepRelation, Keeps, Standing, WorkspaceUse,
};
use crate::domain::guard::{ProcessSeen, Whereabouts};
use crate::domain::ids::{OwnerName, WorkspaceKey};
use crate::domain::inbox::Recorded;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{Cleaning, HoldDecision};
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;
use crate::domain::worktree::{
    BranchName, Doubt, Inner, Inside, Listed, Project, ProjectName, Protected, Protection, Read,
    RepoPath, Shield, WhyKept, WorktreeGroup, WorktreePlan, WorktreeSeen, hold_has_room, plan,
};

/// The name a removal holds a worktree under.
const HOLDER_NAME: &str = "lanectl-worktrees";

/// What `remove_worktrees` is asked to do.
#[derive(Debug, Clone)]
pub struct WorktreeRequest {
    /// The project to look at; every project of the settings when `None`.
    pub project: Option<ProjectName>,
    /// Whether the command line asked for a dry run, which narrows the mode of
    /// each project and never widens it.
    pub dry_run: bool,
    /// What the caller raises to cancel the run: the worktree being removed is
    /// finished, and no worktree after it is started.
    pub cancel: CleanCancel,
}

/// What became of one worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeVerdict {
    /// It would be removed (the mode is a dry run).
    WouldRemove,
    /// It was removed. Its branch was not.
    Removed,
    /// It was kept, for this.
    Kept(WhyKept),
    /// It was a candidate and git refused to remove it; this is what git said.
    Refused(String),
}

/// One worktree in the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    /// Where it is, as git showed it.
    pub shown: String,
    /// The branch it has checked out, when it has one and was read.
    pub branch: Option<BranchName>,
    /// What became of it.
    pub verdict: WorktreeVerdict,
    /// How many processes that are not the user's own (or whose owner could
    /// not be read) and whose working directory could not be read were not
    /// counted as inside it; zero when none, and when it was not asked.
    pub unplaced: u32,
}

/// What became of one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectOutcome {
    /// Its mode is `off`: nothing was read.
    Off,
    /// Its worktrees could not be listed.
    Unreadable(String),
    /// It names the repository of the project before it, which was run.
    SameRepo(ProjectName),
    /// Its worktrees, the main checkout first.
    Listed(Vec<WorktreeEntry>),
}

/// What one project did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectReport {
    /// The project.
    pub project: ProjectName,
    /// Its repository, as written.
    pub repo: RepoPath,
    /// The mode it went by: the project's, narrowed by the command line.
    pub mode: CleanMode,
    /// What became of it.
    pub outcome: ProjectOutcome,
    /// The keeps in force that its worktrees were judged against, which is
    /// where a reason that names a keep tells who asked for it.
    pub keeps: Keeps,
}

/// What `remove_worktrees` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeReport {
    /// One entry for each project looked at, in the order of their names.
    pub projects: Vec<ProjectReport>,
    /// Whether it went through every project, or the caller cancelled it.
    pub end: CleanEnd,
}

/// What the store says: the workspaces with a job and the declared keeps.
#[derive(Debug, Clone)]
struct Stored {
    uses: Vec<WorkspaceUse>,
    declared: Vec<DeclaredKeep>,
}

impl Stored {
    /// The keys of the workspaces lanectl knows.
    fn known(&self) -> Vec<WorkspaceKey> {
        self.uses.iter().map(|u| u.workspace.clone()).collect()
    }
}

/// What a look at one worktree found.
struct Looked {
    plan: WorktreePlan,
    keeps: Keeps,
    unplaced: u32,
}

/// What is the same for every worktree of one project.
struct Run<'a> {
    project: &'a Project,
    mode: CleanMode,
    /// The branch `merged` compares with.
    main: Option<BranchName>,
    holder: &'a OwnerName,
    /// What the caller raises to cancel the run: asked by the walk for another
    /// work tree, which can take long.
    cancel: &'a CleanCancel,
}

/// What a worktree came to, with what to record and release.
struct Done {
    entry: WorktreeEntry,
    keeps: Keeps,
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    W: WorkspaceInspector,
    T: Worktrees,
{
    /// Removes the worktrees `request` names that are no longer used, as the
    /// module doc says.
    ///
    /// # Errors
    ///
    /// [`WorktreeError::UnknownProject`] when the request names a project the
    /// settings do not have; [`WorktreeError::Name`] when the domain refuses
    /// the name of the hold.
    pub async fn remove_worktrees(
        &self,
        request: WorktreeRequest,
    ) -> Result<WorktreeReport, WorktreeError> {
        let settings = self.settings.trees();
        let projects: Vec<&Project> = match &request.project {
            Some(name) => vec![
                settings
                    .project(name)
                    .ok_or_else(|| WorktreeError::UnknownProject(name.clone()))?,
            ],
            None => settings.projects().iter().collect(),
        };
        let holder = OwnerName::new(HOLDER_NAME)?;
        let mut reports = Vec::new();
        let mut reached: Vec<(WorkspaceKey, ProjectName)> = Vec::new();
        for project in projects {
            if let Standing::Stop(_) = Standing::of_run(request.cancel.state()) {
                break;
            }
            let mode = CleanMode::effective(project.mode, request.dry_run);
            let report = self
                .run_project(project, mode, &holder, &request.cancel, &mut reached)
                .await;
            reports.push(report);
        }
        let end = match Standing::of_run(request.cancel.state()) {
            Standing::Go => CleanEnd::Finished,
            Standing::Stop(_) => CleanEnd::Cancelled,
        };
        Ok(WorktreeReport {
            projects: reports,
            end,
        })
    }

    /// One project: its listing, and each worktree of it in turn.
    async fn run_project(
        &self,
        project: &Project,
        mode: CleanMode,
        holder: &OwnerName,
        cancel: &CleanCancel,
        reached: &mut Vec<(WorkspaceKey, ProjectName)>,
    ) -> ProjectReport {
        let report = |outcome, keeps| ProjectReport {
            project: project.name.clone(),
            repo: project.repo.clone(),
            mode,
            outcome,
            keeps,
        };
        // The mode off keeps every worktree before anything is asked.
        if !mode.inspects() {
            return report(ProjectOutcome::Off, Keeps::default());
        }
        let listing = match self.ports.trees.list(&project.repo).await {
            Ok(listing) => listing,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    project = %project.name,
                    "the worktrees of a project could not be listed; it is left alone"
                );
                return report(
                    ProjectOutcome::Unreadable(unreadable_words(&error)),
                    Keeps::default(),
                );
            }
        };
        if let Some((_, earlier)) = reached.iter().find(|(repo, _)| *repo == listing.repo) {
            return report(ProjectOutcome::SameRepo(earlier.clone()), Keeps::default());
        }
        reached.push((listing.repo.clone(), project.name.clone()));
        let main = project
            .merge_target(checkout_branch(&listing).as_ref())
            .cloned();
        let run = Run {
            project,
            mode,
            main,
            holder,
            cancel,
        };
        let mut entries = Vec::new();
        let mut keeps = Keeps::default();
        for listed in listing.entries {
            // The cancel is asked only between two worktrees.
            if let Standing::Stop(_) = Standing::of_run(cancel.state()) {
                break;
            }
            let done = self.one_worktree(&run, listed).await;
            keeps = keeps.superseded_by(done.keeps);
            entries.push(done.entry);
        }
        report(ProjectOutcome::Listed(entries), keeps)
    }

    /// One worktree, through the steps of the module doc.
    async fn one_worktree(&self, run: &Run<'_>, listed: Listed) -> Done {
        let seen = match listed {
            Listed::Keyed(seen) => seen,
            // A worktree with no key is not asked about and not judged.
            Listed::Unkeyed {
                shown,
                prunable,
                locked,
            } => {
                // What git said of it is told as it is; only a worktree that
                // git said nothing of has no key as its reason.
                let shield = if prunable {
                    Shield::Prunable
                } else if locked {
                    Shield::Locked
                } else {
                    Shield::Unknown(Doubt::Key)
                };
                return Done {
                    entry: WorktreeEntry {
                        shown,
                        branch: None,
                        verdict: WorktreeVerdict::Kept(WhyKept::Shield(shield)),
                        unplaced: 0,
                    },
                    keeps: Keeps::default(),
                };
            }
        };
        let entry = |verdict, unplaced| WorktreeEntry {
            shown: seen.shown.clone(),
            branch: seen.branch.name().cloned(),
            verdict,
            unplaced,
        };
        let kept = |shield: Shield, keeps: Keeps, unplaced| Done {
            entry: entry(WorktreeVerdict::Kept(WhyKept::Shield(shield)), unplaced),
            keeps,
        };
        let first = self.look_at_worktree(run, &seen, None).await;
        if let WorktreePlan::Keep(why) = first.plan {
            return Done {
                entry: entry(WorktreeVerdict::Kept(why), first.unplaced),
                keeps: first.keeps,
            };
        }
        let (keeps, unplaced) = (first.keeps, first.unplaced);
        if let Some(shield) = self.inner_shield(run, &seen.key).await {
            return kept(shield, keeps, unplaced);
        }
        let Own::Read(process) = self.own_process().await else {
            return kept(Shield::Unknown(Doubt::Own), keeps, unplaced);
        };
        // The workspaces lanectl knows that are inside the worktree, read now,
        // are held with it.
        let Some(known) = self.read_stored().await else {
            return kept(Shield::Unknown(Doubt::Store), keeps, unplaced);
        };
        let inside = self
            .ports
            .workspaces
            .inside(&seen.key, &known.known())
            .await;
        let group = WorktreeGroup::of(&seen.key, &inside);
        let (decision, at_hold, taken) = match self.hold_worktree(run, group.clone(), process).await
        {
            Ok(held) => held,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    worktree = %seen.shown,
                    "a worktree could not be held; it is kept"
                );
                return kept(Shield::Unknown(Doubt::Store), keeps, unplaced);
            }
        };
        let held = match decision {
            HoldDecision::Held(cleaning) => cleaning,
            HoldDecision::InUse(why) => return kept(Shield::InUse(why), keeps, unplaced),
        };
        // The group was made from a read before the hold: a workspace first
        // used inside the worktree in between is not in it, so neither a lease
        // on it was asked about nor does the hold stand on it. The worktree is
        // kept (and its hold released) and looked at again next time.
        let inside_at_hold = self
            .ports
            .workspaces
            .inside(&seen.key, &at_hold.known())
            .await;
        if inside_at_hold.iter().any(|key| !group.contains(key)) {
            if run.mode.removes() {
                self.release_and_record(vec![held], Vec::new(), &seen.shown)
                    .await;
            }
            return kept(Shield::Unknown(Doubt::InsideChanged), keeps, unplaced);
        }
        if !run.mode.removes() {
            // The hold was a preview: nothing is stored, so nothing is
            // released, and nothing is removed.
            return Done {
                entry: entry(WorktreeVerdict::WouldRemove, unplaced),
                keeps,
            };
        }
        let (done, events) = self
            .under_hold(run, &seen, &at_hold, taken, keeps, unplaced)
            .await;
        // What is recorded here is a removal, which is about the owners who
        // worked in the group that was held while it was removed.
        let group = held.group().clone();
        let events = events
            .into_iter()
            .map(|event| Recorded::about_group(event, group.clone()))
            .collect();
        self.release_and_record(vec![held], events, &seen.shown)
            .await;
        done
    }

    /// The steps after a stored hold: the walk again, the second look, and the
    /// removal at once. It cannot fail: what goes wrong is in what it
    /// returns, so the caller always releases the hold. `unplaced` is what the
    /// first look counted, for a worktree kept before the second look.
    async fn under_hold(
        &self,
        run: &Run<'_>,
        seen: &WorktreeSeen,
        at_hold: &Stored,
        taken: Timestamp,
        keeps: Keeps,
        unplaced: u32,
    ) -> (Done, Vec<WatchEvent>) {
        let entry = |verdict, unplaced| WorktreeEntry {
            shown: seen.shown.clone(),
            branch: seen.branch.name().cloned(),
            verdict,
            unplaced,
        };
        // The long walk goes first, so the facts and the keeps and processes
        // that are read after it are as fresh as can be when the removal
        // starts.
        if let Some(shield) = self.inner_shield(run, &seen.key).await {
            let verdict = WorktreeVerdict::Kept(WhyKept::Shield(shield));
            let done = Done {
                entry: entry(verdict, unplaced),
                keeps,
            };
            return (done, Vec::new());
        }
        let again = self.look_at_worktree(run, seen, Some(at_hold)).await;
        let keeps = keeps.superseded_by(again.keeps);
        if let WorktreePlan::Keep(why) = again.plan {
            let done = Done {
                entry: entry(WorktreeVerdict::Kept(why), again.unplaced),
                keeps,
            };
            return (done, Vec::new());
        }
        // The hold ends at `taken + cleanup.max_hold`: a removal is started
        // only when at least `cleanup.work_budget` of it is left. (A removal
        // that then outlasts the hold is a known limit.)
        let cleanup = self.settings.cleanup();
        if !hold_has_room(
            taken,
            cleanup.max_hold(),
            self.ports.clock.now(),
            cleanup.work_budget(),
        ) {
            let verdict = WorktreeVerdict::Kept(WhyKept::Shield(Shield::Unknown(Doubt::HoldShort)));
            let done = Done {
                entry: entry(verdict, again.unplaced),
                keeps,
            };
            return (done, Vec::new());
        }
        match self.ports.trees.remove(&run.project.repo, seen).await {
            Ok(()) => {
                let event = WatchEvent::WorktreeRemoved {
                    at: self.ports.clock.now(),
                    project: run.project.name.clone(),
                    path: seen.shown.clone(),
                    branch: seen.branch.name().cloned(),
                };
                let done = Done {
                    entry: entry(WorktreeVerdict::Removed, again.unplaced),
                    keeps,
                };
                (done, vec![event])
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    project = %run.project.name,
                    worktree = %seen.shown,
                    "git refused to remove a worktree; it is kept"
                );
                let done = Done {
                    entry: entry(WorktreeVerdict::Refused(error.to_string()), again.unplaced),
                    keeps,
                };
                (done, Vec::new())
            }
        }
    }

    /// One look at one worktree: git's facts, then the protection (the keeps
    /// and the processes, which change fastest, last), then [`plan`]. The same
    /// function for the first look and the second.
    ///
    /// `fallback` is what the hold's transaction read: used when the store
    /// cannot be read again (and only then).
    async fn look_at_worktree(
        &self,
        run: &Run<'_>,
        seen: &WorktreeSeen,
        fallback: Option<&Stored>,
    ) -> Looked {
        let facts = self
            .ports
            .trees
            .facts(&run.project.repo, seen, run.main.as_ref())
            .await;
        let (protected, keeps) = self.protection_of(&seen.key, fallback).await;
        let now = self.ports.clock.now();
        match protected {
            Protected::Facts(protection) => {
                let unplaced = match &protection.processes {
                    Inside::Clear { unplaced } => *unplaced,
                    Inside::Some { .. } | Inside::Unknown(_) => 0,
                };
                Looked {
                    plan: plan(seen, &facts, &protection, &run.project.terms, now),
                    keeps,
                    unplaced,
                }
            }
            Protected::Unread(doubt) => Looked {
                plan: WorktreePlan::unread(doubt),
                keeps,
                unplaced: 0,
            },
        }
    }

    /// The keeps and the processes that protect `key`, and the keeps they were
    /// judged against: the one function both looks call.
    ///
    /// The processes are looked at first (and again while one of the user's own
    /// cannot be placed), and the store is read after, so what changes
    /// fastest is read last. A store that cannot be read is never taken for an
    /// empty one: `fallback`, the hold's own read, stands for it when there is
    /// one (a warning is logged), and without one the answer is
    /// [`Protected::Unread`].
    async fn protection_of(
        &self,
        key: &WorkspaceKey,
        fallback: Option<&Stored>,
    ) -> (Protected, Keeps) {
        let processes = self.processes_inside(key).await;
        let stored = match self.read_stored().await {
            Some(stored) => stored,
            None => match fallback {
                Some(held) => {
                    tracing::warn!(
                        worktree = %key,
                        "the store could not be read again; what the hold read is used"
                    );
                    held.clone()
                }
                None => return (Protected::Unread(Doubt::Store), Keeps::default()),
            },
        };
        let now = self.ports.clock.now();
        let keeps = Keeps::new(
            stored.declared.clone(),
            self.settings.cleanup().keep().iter().cloned(),
        )
        .in_force(now);
        let relations = self.ports.workspaces.keep_relation(key, keeps.all()).await;
        let keep = KeepAnswer::of(KeepRelation::pair_up(keeps.all(), relations));
        let inside = self.ports.workspaces.inside(key, &stored.known()).await;
        let job = Read::Got(last_job(&stored.uses, key, &inside));
        (
            Protected::Facts(Protection {
                keep,
                processes,
                job,
            }),
            keeps,
        )
    }

    /// Which processes work inside `key`, looked at again while one of the
    /// user's own could not be placed.
    ///
    /// The first listing of the call gives the processes to watch (those of
    /// the user's own that could not be placed); only one of them that is
    /// still there and still not placed at the last look is "not known".
    async fn processes_inside(&self, key: &WorkspaceKey) -> Inside {
        let Some((listing, found)) = self.place_look(key).await else {
            return Inside::unlisted();
        };
        let watched = Inside::unplaced_own(&listing, &found);
        let first = Inside::of(&listing, &found, key, &watched);
        let watched = &watched;
        self.settle(first, Inside::is_unplaced, || async move {
            match self.place_look(key).await {
                Some((listing, found)) => Inside::of(&listing, &found, key, watched),
                None => Inside::unlisted(),
            }
        })
        .await
    }

    /// One look: the whole process table, placed against `key` alone; `None`
    /// when it could not be listed.
    async fn place_look(
        &self,
        key: &WorkspaceKey,
    ) -> Option<(Vec<ProcessSeen>, HashMap<ProcessIdentity, Whereabouts>)> {
        let listing: Vec<ProcessSeen> = match self.ports.processes.list().await {
            Ok(listing) => listing,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "the process table could not be listed; no worktree is removed for now"
                );
                return None;
            }
        };
        let identities: Vec<ProcessIdentity> = listing.iter().map(|p| p.identity).collect();
        let found: HashMap<_, _> = self
            .ports
            .processes
            .locate(&identities, std::slice::from_ref(key))
            .await;
        Some((listing, found))
    }

    /// Whether another work tree inside `key` keeps it: the walk, and the one
    /// function that turns its answer into a shield.
    ///
    /// The walk is given `cleanup.work_budget` of time and the run's cancel;
    /// neither running out nor a cancel is "none".
    async fn inner_shield(&self, run: &Run<'_>, key: &WorkspaceKey) -> Option<Shield> {
        let limit = self.settings.cleanup().work_budget();
        let inner: Inner = self
            .ports
            .workspaces
            .holds_work_tree(key, limit, run.cancel)
            .await;
        Shield::of_inner(inner)
    }

    /// What the store says, or `None` when it could not be read (a warning is
    /// logged). Never an empty answer for a failure.
    async fn read_stored(&self) -> Option<Stored> {
        let read: Result<Stored, StoreError> = self
            .ports
            .store
            .read(|tx| {
                Ok(Stored {
                    uses: tx.workspace_uses()?,
                    declared: tx.keeps()?,
                })
            })
            .await;
        match read {
            Ok(stored) => Some(stored),
            Err(error) => {
                tracing::warn!(?error, "the store could not be read for a worktree");
                None
            }
        }
    }

    /// The hold of a worktree and what the same transaction read: a stored hold
    /// for the mode `on`, a preview for a dry run, taken the way a cleaning's
    /// is.
    async fn hold_worktree(
        &self,
        run: &Run<'_>,
        group: crate::domain::cleanup::WorkspaceGroup,
        process: ProcessIdentity,
    ) -> Result<(HoldDecision, Stored, Timestamp), StoreError> {
        let name = run.holder.clone();
        let (answer, taken) = self
            .take_hold(run.mode, move |tx, queue, taken, until| {
                let decision = queue.hold_for_cleaning(group, name, process, taken, until);
                let stored = Stored {
                    uses: tx.workspace_uses()?,
                    declared: tx.keeps()?,
                };
                let holds: Vec<Cleaning> = match &decision {
                    HoldDecision::Held(cleaning) => vec![cleaning.clone()],
                    HoldDecision::InUse(_) => Vec::new(),
                };
                Ok(((decision, stored), holds))
            })
            .await?;
        Ok((answer.0, answer.1, taken))
    }
}

/// The branch the main checkout is on: the first entry of the listing, when it
/// has a key and a branch.
fn checkout_branch(listing: &Listing) -> Option<BranchName> {
    listing.entries.iter().find_map(|listed| match listed {
        Listed::Keyed(seen) if seen.main => seen.branch.name().cloned(),
        Listed::Keyed(_) | Listed::Unkeyed { .. } => None,
    })
}

/// The last time a job ran in `key` or in a workspace inside it, as the
/// uses of the workspaces say.
fn last_job(
    uses: &[WorkspaceUse],
    key: &WorkspaceKey,
    inside: &[WorkspaceKey],
) -> Option<Timestamp> {
    uses.iter()
        .filter(|use_| use_.workspace == *key || inside.contains(&use_.workspace))
        .map(|use_| use_.last_used)
        .max()
}

/// What a listing that failed says, for the report.
fn unreadable_words(error: &WorktreesError) -> String {
    use std::error::Error;
    let mut words = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        words.push_str(": ");
        words.push_str(&next.to_string());
        cause = next.source();
    }
    words
}
