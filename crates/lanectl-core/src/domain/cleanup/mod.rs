//! Cleaning: which build output may be removed, from which workspaces, and
//! when (rules R-C1, R-C6 to R-C8 and R-U1 to R-U3, decisions DEC-11 and
//! DEC-12).
//!
//! A cleaning looks at the workspaces lanectl has run a job in, and at the work
//! trees that lie under the directories the user named as roots
//! (`cleanup.roots`, none by default); in them it looks only at the
//! directories a recipe names as its output. The decisions of a cleaning are
//! values of this module; holding a workspace in the queue is the
//! [`Queue`](crate::domain::queue::Queue)'s, and whether a process may be
//! writing there is the guard's ([`busy`](crate::domain::guard::busy)).
//!
//! ```text
//!   job records ──> WorkspaceUse { workspace, last_used } ──┐
//!   WorkspaceFinder ──> Discovery { found, unreadable, roots } ─┴─ KnownSet::of ──> the known workspaces
//!                                  Discovery::reach(key) ──> Inside | OutsideRoots | RootUnreadable (looked into, or not)
//!   store + settings ──> Keeps::in_force(now) ──> adapter: KeepRelation of each keep ──> KeepAnswer::of
//!        │                                   KeepAnswer + WorkspaceGroup ──> Boundaries::of
//!        │ Cleaner::places(workspace, recipes, boundaries) ──> Places { found, unreadable }
//!        │ OutputClock::for_recipes(&Places) ──> ClockRead ─ Ask ─> OutputClockReader ──> OutputSeen
//!        │ Activity { job, output }  ──> CleanTarget { key, activity }
//!        │ plan(target, now, idle_after, scope, Inspection::Done(Findings { keep, volume, busy }))
//!        │                       (a mode that does not inspect: Inspection::Skipped)
//!        │                                         ──> Candidate | Keep(reason) | Nothing
//!        ▼
//!   Queue::hold_for_cleaning(WorkspaceGroup, ..)        (the queue's)
//!        │ the places and the activity again, then plan again
//!        │ means_for(TargetMatch, &Places) ──> WorkspaceMeans ──steps──> [Step], inside a WorkBudget
//!        │      (a target match that could not be told: WorkspaceMeans::Unknown, no step, Kept::MeansUnknown)
//!        │      Step::Dirs: adapter ArtifactCandidate per ArtifactRule of the recipes at the place
//!        │           ArtifactRule::select ──> Remove | Skip(reason)
//!        │      Step::Tool: Boundaries::allows (the place holds none) ──> the tool is run
//!        ▼
//!   measure, remove ──> Removed { recipe, place, dir, bytes }, ToolRun, Kept ──> the record
//!
//!   after the workspaces, for each sweep the user named (what belongs to no workspace):
//!   Sweep::decide(&SweepFacts) ─ Ask ─> the volume, the place (a sweep that removes), the hold of every known
//!                                       workspace (Queue::hold_all) or, for a critical cleaning, of the idle
//!                                       ones (Queue::hold_idle), builds_anywhere (not for a critical cleaning)
//!                                       ─> Run | Skip(why)
//!        Run(Program): the program, inside a WorkBudget of its own  ──> SweepRun { result }, the holds released
//!        Run(Remove):  RemovalPlan::confirm(&AllHoldReceipt) ──> SweepRemoval ─ next / record ─> the adapter
//!                      ──> RemovalEnd, inside the same WorkBudget, the holds released
//! ```
//!
//! Submodules, one per decision:
//!
//! - `rule`: what a recipe names as output, and what is removed of it
//!   ([`ArtifactRule::select`]).
//! - `place`: where in a workspace a recipe's output is looked for
//!   ([`PlaceDir`], [`Places`]).
//! - `boundary`: the places inside a workspace that a cleaning goes around
//!   ([`Boundaries::of`], [`Boundaries::allows`]).
//! - `keep`: the places whose output must stay, which of them count now, and
//!   what they say of one workspace ([`Keeps::in_force`], [`KeepAnswer::of`]).
//! - `target`: the workspaces a run knows and the one it is thinking of
//!   cleaning ([`KnownSet::of`], [`CleanTarget`]).
//! - `activity`: when a workspace was last used, from its jobs and from when
//!   its output was written ([`OutputClock::for_recipes`], [`Activity::last`]).
//! - `plan`: whether a workspace is a candidate now ([`plan`]).
//! - `means`: how the output is taken away, by the rules of the recipes or by a
//!   tool ([`CleanMeans`], [`means_for`], [`WorkspaceMeans::steps`]).
//! - `tool_run`: what became of a run of a tool ([`ToolEnd`], [`ToolRun`]).
//! - `sweep`: a program, or entries to remove, for what belongs to no
//!   workspace, and whether it runs now ([`Sweep::decide`]).
//! - `sweep_removal`: how a sweep that removes goes, item by item, under a hold
//!   that was taken ([`RemovalPlan::confirm`], [`SweepRemoval`]).
//! - `budget`: how long the work of a workspace may take and when it is told to
//!   stop ([`WorkBudget::standing`], [`Standing::of_run`]).
//! - `mode`: how far a cleaning goes and over which workspaces
//!   ([`CleanMode::effective`], [`CleanScope`]).
//! - `urgency`: how pressing a cleaning is and which workspaces its sweeps hold
//!   ([`Urgency`], [`HoldScope`]).
//! - `group`: the workspaces held together ([`WorkspaceGroup`]).
//! - `outcome`: what a cleaning leaves in the record ([`Removed`], [`Kept`]).
//!
//! # Invariants
//!
//! - Nothing here touches the file system. What a directory is, whether a
//!   marker stands beside it, which volume a workspace is on, where a work
//!   tree is, whether a boundary is in a directory and when an output was
//!   written are values an adapter reports.
//! - Each decision has one entry point and a caller matches on its result:
//!   [`KnownSet::of`] for which workspaces are known, [`plan`] for the
//!   workspace, [`OutputClock::for_recipes`] for whether the time of the output
//!   is read, [`Activity::last`] for the last use (only [`plan`] calls it),
//!   [`Boundaries::allows`] for whether a directory may be gone into,
//!   [`ArtifactRule::select`] for each directory, [`CleanMode::effective`] for
//!   the mode, [`Keeps::in_force`] for which keeps count, [`KeepAnswer::of`] for
//!   what they say together, [`Sweep::decide`] for whether a sweep runs.
//! - Only the output a recipe names is ever removed by lanectl, directly in a
//!   workspace or beside the recipe's marker file in a directory below it, and
//!   the workspace itself never is. A directory that holds a boundary is not
//!   removed, and the search for places stops at a boundary (see [`Boundaries`]
//!   for why these are two questions). What a tool removes is the tool's: lanectl
//!   gives it only a workspace or a place that holds no boundary
//!   ([`Boundaries::allows`]), and runs it only under the hold of the workspace.
//!   That the tool stays inside what it was given is its own promise, which
//!   lanectl does not check. A sweep is given nothing: what it removes belongs to
//!   no workspace, and lanectl guarantees only when it runs (when no build runs
//!   anywhere and every known workspace is held, see [`Sweep::decide`]; for the
//!   reaction to a critical shortage of disk, when the workspaces nothing uses
//!   are held, builds or not) and that it is started with the arguments
//!   written.
//! - The work of a workspace after its hold is taken ends when its
//!   [`WorkBudget`] is over or the caller cancels ([`WorkBudget::standing`]). A
//!   directory whose removal has started is awaited, and the hold is not
//!   released before it returns; a tool is asked to end and is killed after
//!   `timing.signal_grace`.
//! - A workspace that a keep covers is not cleaned. A keep inside a workspace
//!   is a boundary: the rest of the workspace is cleaned and the kept
//!   directory, and what is in it, stays; so does a work tree that lies inside
//!   this one, one lanectl knows and one it does not (a directory that holds
//!   its own `.git`), which is cleaned only as a workspace of its own.
//! - A work tree under a root that could not be read is not a workspace the run
//!   knows, and a workspace in which a directory could not be read is kept: what
//!   is not known to be unused is not removed.

mod activity;
mod boundary;
mod budget;
mod group;
mod keep;
mod means;
mod mode;
mod outcome;
mod place;
mod plan;
mod rule;
mod sweep;
mod sweep_removal;
mod target;
mod tool_run;
mod urgency;

pub use activity::{Activity, ClockRead, LastUse, OutputClock, OutputSeen, UnknownOutputClock};
pub use boundary::{Boundaries, BoundaryAnswer, Passage};
pub use budget::{CancelState, Standing, StopCause, WorkBudget};
pub use group::WorkspaceGroup;
pub use keep::{
    Declaration, DeclaredKeep, Keep, KeepAnswer, KeepEnd, KeepLookup, KeepPath, KeepRef, KeepRefs,
    KeepRelation, KeepUse, Keeps, KeptWhole, NotDeclared, Unkept,
};
pub use means::{
    CleanMeans, CleanTool, InvalidCleanTool, Step, TargetDir, TargetMatch, TargetRule, ToolBy,
    ToolProgram, ToolScope, ToolStep, WorkspaceMeans, means_for,
};
pub use mode::{CleanMode, CleanScope, DiskScope};
pub use outcome::{Kept, Removed};
pub use place::{FoundPlace, InvalidPlaceDir, PlaceDir, PlaceRecipe, Places};
pub use plan::{Findings, Inspection, KeepReason, Plan, VolumeAnswer, VolumeFinding, plan};
pub use rule::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, DirState, Form, InvalidArtifactRule, MarkerState,
    PlainDir, Selection, SkipReason, TagState,
};
pub use sweep::{
    Entries, Fact, Holder, InvalidSweep, InvalidSweepEntry, ParsedSweep, RemovalSpec, Sweep,
    SweepAction, SweepAsk, SweepDir, SweepEntry, SweepFacts, SweepLaunch, SweepResult, SweepRun,
    SweepSkip, SweepSkipKind, SweepStep, VolumeSweep,
};
pub use sweep_removal::{
    EntryRefusal, ItemOutcome, LEFT_SHOWN, LeftBehind, LeftTally, LeftWhy, ListRequest, ListedKind,
    ListedName, NextItem, RemovalEnd, RemovalFailure, RemovalItem, RemovalPlan, RemovalStop,
    SweepRemoval,
};
pub use target::{
    CleanTarget, Discovery, KnownSet, KnownWorkspace, Reach, RootWalk, ScanDir, WalkedRoots,
    WorkspaceUse,
};
pub use tool_run::{ToolEnd, ToolResult, ToolRun};
pub use urgency::{HoldScope, Urgency};
