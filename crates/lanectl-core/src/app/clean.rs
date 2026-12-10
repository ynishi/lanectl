//! `clean`: removes the build output of the workspaces lanectl has run jobs in
//! and of the work trees under the directories the user named, when nobody uses
//! them, holding each workspace in the queue while it works (decisions DEC-11
//! and DEC-12). When the user named directories (`cleanup.roots`), only the
//! workspaces at or under them are looked into.
//!
//! For each workspace, in seven steps, with no process looked at inside a
//! transaction:
//!
//! ```text
//!   once   Store::read         WorkspaceUse of every workspace with a job
//!          WorkspaceFinder     the work trees under cleanup.roots ─> Discovery   (mode that inspects only)
//!          Discovery::accounting_for(cleanup.roots)            a root the walk was silent about is unreadable
//!          KnownSet::of(uses, discovery)                          the known workspaces and their job times
//!          ProcessTable        list ─> classify_all (once) ─> locate        (the first look)
//!
//!   each   Discovery::reach(workspace) ─ OutsideRoots | RootUnreadable ─> Kept::Workspace(that reason):
//!                              reported, not recorded, and nothing below is asked of it (no store, process
//!                              or port of a file)
//!          Store::read         the uses and the declared keeps again (one first used
//!                              meanwhile is in the group, a keep declared meanwhile counts)
//!          KnownSet::of(uses, the discovery of this run) ─> WorkspaceInspector::overlapping ─> WorkspaceGroup;
//!          Probe::same_volume (scope over a volume only)
//!          Keeps::in_force(now) ─> WorkspaceInspector::keep_relation ─> KeepAnswer::of ─> Boundaries::of
//!                                                                (mode that inspects only)
//!          Cleaner::places(boundaries) ─> OutputClock::for_recipes ─ Ask ─> OutputClockReader::written
//!   3      plan(CleanTarget { key, Activity { job, output } }, now, idle_after, scope, Inspection)
//!             Inspection::Done(Findings { keep, volume, busy(the first look) })   (mode that inspects)
//!             Inspection::Skipped                                                 (mode that does not)
//!             a look that could not tell ─> looked at again (see below)
//!             Keep(reason) ───────────────────────────────────────────────────────────> 7 (record, no hold)
//!             Nothing ────────────────────────────────────────────────────────────────> (not in the report)
//!   4      mode On:      reclaim ─> Queue::hold_for_cleaning ─> put_cleaning   (write)
//!          mode DryRun:  reclaim, in memory ─> Queue::hold_for_cleaning        (read; nothing stored)
//!             the same transaction reads the job time and the declared keeps again
//!             InUse(why) ─────────────────────────────────────────────────────────────> 7 (record, no hold)
//!   5      ProcessTable: list ─> classify_all ─> locate ─> busy      (a fresh look, the same functions,
//!                                                                    made again while it cannot tell)
//!          Store::read the declared keeps once more (the hold's read if it fails, with a warning),
//!          and the keeps asked again (Keeps::in_force ─> keep_relation ─> KeepAnswer::of ─> Boundaries::of)
//!          the places searched again and the output time read again
//!          plan again ─ Keep(reason) ──────────────────────────────────────────────────> 7
//!          WorkspaceInspector::target_match ─> means_for(target, places) ─> WorkspaceMeans ─steps─> [Step]
//!             WorkspaceMeans::Unknown (the adapter could not tell) ─> Kept::MeansUnknown (reported and
//!             recorded), no step, the hold released
//!          WorkBudget (counted from the hold) and the CleanCancel are asked before each Step, each directory, each tool
//!          Step::Dirs: Cleaner::inspect(place, rules, boundaries) ─> ArtifactRule::select ─> Cleaner::measure
//!          Step::Tool: Cleaner::holds_boundary(place, boundaries, output directories found) ─ Boundaries::allows
//!                      ─ HoldsBoundary ─> Kept::ToolWouldReach; the budget and the cancel asked once more
//!                      after it, before the tool is started
//!   6      mode On only: Cleaner::remove for each directory selected
//!          mode On only: CleanTools::start for each tool, awaited (asked to end at the budget or a cancel,
//!                        killed after timing.signal_grace); a dry run reports the tool and starts nothing
//!   7      write: Queue::release_held ─> delete_cleaning (mode On, a hold was taken)
//!                 ArtifactsPurged / ArtifactKept appended (a Kept that is_recorded only)
//!
//!   then, when the run was not cancelled, each holding of the ledger that may be reclaimed (a cache, a
//!   container store), one at a time (the `holdings` module):
//!          the facts plan_reclaim needs ─> plan_reclaim ─ Reclaim ─> the sweep the ledger attached to it,
//!          for a container store once for each volume that is not in use: steps 8 and 9 below,
//!          recorded as the sweep of the holding (SweepPath::Holding)
//!
//!   then, when the run was not cancelled, each work copy of the ledger, one at a time (the `work_copy`
//!   module; its own doc has the steps): the facts plan_remove needs ─> plan_remove ─ Candidate ─> the hold of
//!          the copy (Queue::hold_for_cleaning through take_hold_for_removal; a dry run's is a preview) ─> the
//!          fast facts again ─> RemoveCandidate::confirm ─> Cleaner::remove_whole ─> WorkCopyRemoved
//!
//!   then, when the run was not cancelled, each sweep that no holding names, in order, one at a time:
//!   8      Sweep::decide(SweepFacts) ─ Ask ─> the volume of the directory it frees space on (Probe::same_volume;
//!                                              a scope over a volume only)
//!                                          ─> where that directory stands (DiskLedgerProbe::root_place against the
//!                                              other holdings' roots and the known workspaces of the run; a sweep
//!                                              that removes only)
//!                                          ─> Queue::hold_all of every known workspace (one transaction, the
//!                                              preview queue in a dry run; the uses read in that transaction;
//!                                              take_all_hold: mode On gives an AllHoldReceipt); for a request
//!                                              of Urgency::Critical, Queue::hold_idle instead: only the
//!                                              workspaces nothing uses
//!                                          ─> the process table once more: list ─> classify_all ─> builds_anywhere
//!                                              (looked at again while Unknown, as a workspace's look is; not
//!                                              asked of a request of Urgency::Critical)
//!             Skip(why) ──────────────────────────────────────────────────────────────> 9
//!             Run(Program): a dry run says it would run; mode On starts the program (run_program, in the
//!                  directory it frees space on) inside a WorkBudget of cleanup.sweep_budget counted from the hold
//!             Run(Remove): a dry run says it would remove; mode On: RemovalPlan::confirm(&receipt) ─> SweepRemoval,
//!                  then Cleaner::remove_item / list_contents item by item, each answer fed back to the witness,
//!                  inside the same WorkBudget ─> RemovalEnd
//!   9      write: every hold released in one transaction (mode On), SweepRan / SweepRemoved / SweepSkipped appended
//! ```
//!
//! # Invariants
//!
//! - Every decision is one function that the use case only matches on:
//!   [`CleanMode::effective`] (the mode), [`KnownSet::of`] (which workspaces are
//!   known), [`Discovery::reach`] (which of them are looked into), [`plan`]
//!   (the workspace, twice),
//!   [`Queue::hold_for_cleaning`](crate::domain::queue::Queue::hold_for_cleaning)
//!   (whether the workspace may be held, in memory in a dry run, with the same
//!   reaped queue), [`busy`] (whether a process may write), the keeps
//!   ([`Keeps::in_force`] for which count, the adapter's
//!   [`keep_relation`](WorkspaceInspector::keep_relation) for how each stands
//!   to the workspace, [`KeepAnswer::of`] for what they say together),
//!   [`Boundaries::of`] (what is gone around inside the workspace),
//!   [`OutputClock::for_recipes`] (whether the time of the output is read),
//!   [`means_for`] and [`WorkspaceMeans::steps`](crate::domain::cleanup::WorkspaceMeans::steps)
//!   (how the workspace is cleaned and the tools' final arguments),
//!   [`WorkBudget::standing`] (whether the work goes on) and
//!   [`ArtifactRule::select`] (which directories). Nothing here looks at a
//!   path, a keep, a lease, a time limit, a recipe's clock or a process itself.
//! - A tool runs only under the hold, after the second [`plan`] said candidate,
//!   one at a time, and never for a directory that holds a boundary
//!   ([`Boundaries::allows`], asked of the adapter's answer for the workspace
//!   or the place). A tool takes no slot of a lane: it is not a build, and the
//!   workspace it works in is already held, so a job for it waits; a slot as
//!   well would hold the workspace, and its jobs, for as long as the slots are
//!   taken, and that alternative was refused. A tool that fails (non-zero), is
//!   stopped, or cannot be started is in the report and the record, and does
//!   not stop the cleaning of the other workspaces.
//! - What the target rules say of the workspace is asked after the hold. An
//!   answer that could not be told gives [`WorkspaceMeans::Unknown`]
//!   ([`means_for`] decides that): the workspace is cleaned by no means in this
//!   run, not by the recipes' directory rules, which would remove what the user
//!   may have given to a tool. It is reported and recorded
//!   ([`Kept::MeansUnknown`]) and its hold is released like any other.
//! - The work of a workspace after its hold is taken runs inside one time
//!   budget counted from the hold, and the caller's [`CleanCancel`] can end it:
//!   both are asked between two directories, never in the middle of one (a
//!   removal that has started is awaited, and the hold is not released before it
//!   returns), before a tool is started, and while a tool runs (it is asked to
//!   end and killed after `timing.signal_grace`, one copy of that logic shared
//!   with `run` and the reaction commands). A workspace whose work was cut short
//!   says so ([`Kept::Stopped`]). A cancel that is raised closes the run: no
//!   workspace after it is started, and [`CleanReport::end`] says so.
//! - Nothing here compares the mode with a variant: it only asks
//!   [`CleanMode::inspects`] (whether a process, a volume, a keep, a root or a
//!   place is looked at at all), once, when the run begins, and carries the
//!   answer as the first look itself (`FirstLook::Taken` or `NotTaken`, then
//!   `Inquiry::Asked` or `NotAsked` for each workspace), and
//!   [`CleanMode::removes`] (whether the hold is stored, the directories are
//!   removed and what is recorded is not a dry run). What was looked at is one
//!   value, [`Inspection`], and the mode off is kept by [`plan`] alone from
//!   [`Inspection::Skipped`]: neither the roots, the volume, the keeps nor the
//!   places are asked for it.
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
//!   the hold, so a process that started in between is seen, and so is a build
//!   that wrote its output, a job that ran, a keep that was declared and a
//!   directory that could not be read in between: the job time, the places, the
//!   time the output was written and the keeps are all read again.
//! - A look that answers [`Busy::Unknown`] is made again, up to
//!   [`UNKNOWN_LOOKS_AGAIN`](super::hold::UNKNOWN_LOOKS_AGAIN) more times with
//!   [`UNKNOWN_LOOK_WAIT`](super::hold::UNKNOWN_LOOK_WAIT) between them
//!   (the first look as well as the second, and not with the mode off), because
//!   a process between `fork` and `exec` is unreadable for a moment only. Only
//!   an answer that is still unknown after the last look keeps the workspace.
//! - The workspaces with a job are read again for each workspace, and put
//!   together once more with the work trees this run found at its start, so the
//!   group of a hold, and the places the looks after it find processes in,
//!   include a workspace first used while the run went on. The roots are
//!   walked once for a run, not for each workspace: a work tree made after the
//!   walk is not known until the next run.
//! - A workspace kept for the mode, a keep, a recent use or because nothing
//!   says whether it is in use, or because it is on another volume, is in the
//!   report and is not written to the record ([`Kept::is_recorded`]): a disk
//!   alert repeats the cleaning, and one event per workspace per run would grow
//!   the record without bound. A workspace with nothing to clean and no job
//!   ([`Plan::Nothing`]) is neither in the report nor in the record.
//! - A keep that covers a workspace keeps all of it ([`plan`] says why). A keep
//!   inside a workspace, another known workspace inside it, and a work tree
//!   inside it that is not known (a directory that holds its own `.git`) are
//!   boundaries: the rest of the workspace is cleaned, the search for places
//!   stops at a boundary, and an output directory that holds one is not removed
//!   ([`Boundaries::allows`](crate::domain::cleanup::Boundaries::allows)).
//!   A work tree nested in another is cleaned only as a workspace of its own:
//!   when a job ran in it, or it is under a root.
//! - The keeps are read in the transactions the run makes anyway (the uses of
//!   each workspace, and the hold), and once more right before the second plan,
//!   so a keep declared or taken back while the run goes on, even while a look
//!   waits, is seen by the second plan as well. If that last read fails, the
//!   keeps the hold read are used and it is a warning, not an error. The report
//!   of a workspace carries the keeps it was judged against ([`Keeps`]), which
//!   is how a reason that names a keep is told who asked for it.
//! - The directories under the roots that could not be read are in the report
//!   ([`CleanReport::unreadable`]) and not an error. They are not searched for
//!   work trees, so a work tree in or below one is not a workspace of the run;
//!   a workspace a job was run in is known from its record and is judged on its
//!   own when it lies under a root.
//! - When roots were walked, a workspace a job was run in that lies at or
//!   under none of them is not looked into
//!   ([`KeepReason::OutsideRoots`], from [`Discovery::reach`]): a job run in
//!   the home directory makes the home a known workspace, and the cleaning
//!   must not walk the home for it. It is reported, not recorded, and stays
//!   known: a sweep still holds it, and a process in it is still a build the
//!   sweep waits for. With no root set, every known workspace is looked into.
//!   A workspace under a root the walk could not go through is not looked
//!   into either, and is reported as such ([`KeepReason::RootUnreadable`]),
//!   never as outside the roots: whether it is outside them is not known. The
//!   roots asked are made to account for every root of the settings
//!   ([`Discovery::accounting_for`]), so a root the finder said nothing about
//!   is one it could not go through.
//!   A place the operating system protects is kept out of by the walks
//!   themselves, whichever workspace is searched; it is excluded by rule and is
//!   not an unreadable directory, so it does not stop a sweep.
//! - A directory is removed once however many recipes name it at a place, and
//!   one that fails to be measured or removed is kept ([`Kept::Failed`]) and
//!   does not stop the others.
//! - Workspaces are cleaned one after the other, never at once, so at most one
//!   hold of this run exists at a time.
//! - A sweep is the most disruptive thing a cleaning runs, and whether it runs
//!   is [`Sweep::decide`] alone: the use case asks what it says to ask, puts the
//!   answers in the facts, asks again, and matches on `Run` or `Skip`; it
//!   compares no mode, volume, hold or count of builds itself. So nothing is
//!   held, and no process table is listed, for a sweep that the mode, an
//!   unreadable root or the volume already rules out. Every known workspace is
//!   held for it as one hold ([`Queue::hold_all`](crate::domain::queue::Queue::hold_all);
//!   the workspaces are read in the transaction that takes the hold, so one first
//!   used meanwhile is in it), and the builds are looked at after the hold, once
//!   more while the answer is unknown, with the same function that repeats a
//!   workspace's look. What runs below the process lanectl runs as is not a build
//!   the sweep waits for. A keep on, above or inside the directory a sweep frees
//!   space on stops it, before anything is held.
//! - A request of [`Urgency::Critical`] (the reaction to a critical shortage of
//!   disk, which says so in [`CleanRequest::urgency`]) is carried to every sweep
//!   of the run unread: it is [`Sweep::decide`] that holds only the workspaces
//!   nothing uses ([`Queue::hold_idle`](crate::domain::queue::Queue::hold_idle))
//!   and does not look at the builds, so the sweeps run while builds run, and a
//!   workspace in use keeps what it has. The cleaning of the workspaces
//!   themselves is the same for both urgencies: a workspace in use is kept by
//!   its own look.
//! - A sweep's program is started by the function that starts a tool
//!   (`run_program`), so with the same port, in a process group of its own, and
//!   stopped as a tool is: asked to end when its budget (`cleanup.sweep_budget`,
//!   counted from the hold) is over or the cleaning is cancelled, and killed after
//!   `timing.signal_grace`. It starts in the directory it frees space on. Every
//!   hold it took is released afterwards in one transaction, whatever came of the
//!   program: it failed, could not be started or was stopped. A budget that is over, or a
//!   cancel that is raised, before the program is started is a skip
//!   ([`SweepSkip::Stopped`](crate::domain::cleanup::SweepSkip::Stopped)), also with every hold
//!   released. A sweep that fails does not stop the next, and a cancel that is
//!   raised closes the run: no sweep after it is started.
//! - A sweep that removes (`remove` or `empty`) is carried out by lanectl, not by
//!   a program: only under the stored hold ([`AllHoldReceipt`](crate::domain::queue::AllHoldReceipt))
//!   that `take_all_hold` gives, through the `SweepRemoval` that
//!   `RemovalPlan::confirm` makes of it, one item at a time. When it goes on,
//!   how it ended and what it counts are the witness's; the use case only feeds
//!   it what the port answered. It is the same budget and the same cancel as a
//!   program's, looked at between two items, and the hold is released after it
//!   whatever came of it.
//! - A dry run decides a sweep on the same facts by the same function and starts
//!   nothing: the hold is made on the queue that is not stored, and the report
//!   says the sweep would run (or would remove).
//! - A sweep runs by one path. The holdings of the ledger are cleaned through
//!   the sweeps they name, by `plan_reclaim` and the gates of the sweep; the
//!   sweeps that no holding names are the ledger's free sweeps. A sweep a
//!   holding names is not run again by the free ones, and the record of a sweep
//!   says which path ran it ([`SweepPath`]). A cleaning never warns: the size of
//!   a transcript or a log is the census's.
//! - A work copy of the ledger is removed whole only through
//!   [`plan_remove`](crate::domain::holding::plan_remove), a hold that was
//!   written to the store, and
//!   [`RemoveCandidate::confirm`](crate::domain::holding::RemoveCandidate::confirm),
//!   which are the `work_copy` module's, and only by a mode that removes; a dry
//!   run says it would. Its owner, a job or a session, has ended and its grace
//!   has passed, and nothing that could not be read says otherwise.
//!
//! # Errors
//!
//! [`CleanError::Store`]: the store failed before anything was done, when the
//! uses of the workspaces were read for a workspace, or when a hold was to be
//! taken (nothing is held then). What earlier workspaces of the
//! run did stays done and recorded. A failure of the file system, of one
//! directory, of a root or of the process table is not an error of the run: it
//! is a warning, and the report says what was kept.

use std::collections::{BTreeSet, HashMap};

mod holdings;
mod sweep;
mod work_copy;

pub use holdings::HoldingRun;
pub use work_copy::{RemoveOutcome, RemovePlanView, WorkCopyRun};

use super::clean_cancel::CleanCancel;
use super::context::App;
use super::error::CleanError;
use super::guard::{classify_listing, locations_of};
use super::own::Own;
use super::ports::{
    CleanTools, Cleaner, Clock, ContainerEngine, DiskLedgerProbe, OutputClockReader, Probe,
    ProcessTable, Store, StoreError, WorkspaceFinder, WorkspaceInspector,
};
use crate::domain::cleanup::{
    Activity, ArtifactDir, ArtifactRule, Boundaries, CleanMode, CleanScope, CleanTarget, ClockRead,
    DeclaredKeep, Discovery, Findings, Inspection, KeepAnswer, KeepReason, KeepRelation, Keeps,
    Kept, KnownSet, KnownWorkspace, OutputClock, OutputSeen, Passage, PlaceDir, PlaceRecipe,
    Places, Plan, Reach, Removed, ScanDir, Selection, Standing, Step, StopCause, SweepRun,
    ToolResult, ToolRun, ToolStep, Urgency, VolumeFinding, WorkBudget, WorkspaceGroup,
    WorkspaceMeans, WorkspaceUse, means_for, plan,
};
use crate::domain::guard::{
    BuildsAnywhere, Busy, Classified, Location, ProcessSeen, builds_anywhere, busy,
};
use crate::domain::health::Bytes;
use crate::domain::ids::RecipeName;
use crate::domain::ids::{OwnerName, WorkspaceKey};
use crate::domain::inbox::Recorded;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{Cleaning, HoldDecision};
use crate::domain::time::Timestamp;
use crate::domain::watch::{SweepPath, WatchEvent};

/// The name a cleaning holds a workspace under.
const HOLDER_NAME: &str = "lanectl-clean";

/// What `clean` is asked to do.
#[derive(Debug, Clone)]
pub struct CleanRequest {
    /// The workspaces to look at.
    pub scope: CleanScope,
    /// Whether the command line asked for a dry run, which narrows the mode of
    /// the settings and never widens it.
    pub dry_run: bool,
    /// What the caller raises to cancel the cleaning: the current workspace's
    /// work ends as the module doc says, and no workspace after it is started.
    pub cancel: CleanCancel,
    /// How pressing the cleaning is, which only the sweeps of it read
    /// ([`Sweep::decide`](crate::domain::cleanup::Sweep::decide)). A person's
    /// `clean` is [`Urgency::Routine`].
    pub urgency: Urgency,
}

/// What `clean` did to one workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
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
    /// The tools run for the workspace, in order, or, when the report's mode is
    /// a dry run, the ones that would be run, with their program, final
    /// arguments and place. A tool that failed, was stopped or could not be
    /// started is here with how it ended.
    pub tools: Vec<ToolRun>,
}

/// How a cleaning ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum CleanEnd {
    /// It went through every workspace it knew.
    Finished,
    /// The caller cancelled it: the workspace it was working on was stopped (or
    /// finished, if its work was done) and no workspace after it was started.
    Cancelled,
}

/// What `clean` did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct CleanReport {
    /// The mode the run went by: the one in the settings, narrowed by the
    /// command line. With `DryRun`, nothing was removed and `removed` lists
    /// what would be; with `Off`, nothing was looked at.
    pub mode: CleanMode,
    /// One entry for each workspace lanectl knows that has something to say, in
    /// workspace order: those lanectl has run a job in, and the work trees
    /// found under the roots. A work tree with no job and nothing to clean is
    /// not in it.
    pub workspaces: Vec<WorkspaceReport>,
    /// The directories under the roots that could not be read (or a root that
    /// is not there), in the order found. They were not searched for work
    /// trees, so a work tree in or below one is not a workspace of this run. A
    /// workspace a job was run in is known from its record and was judged on
    /// its own, also when it lies in one of them.
    pub unreadable: Vec<ScanDir>,
    /// What came of each holding of the ledger that may be reclaimed (a cache,
    /// a container store), in the order written: why it was kept, or the sweeps
    /// that ran for it. Empty when no such holding is written, for a mode that
    /// does not inspect, and for a holding that came after a cancel, which is
    /// not looked at and not listed.
    pub holdings: Vec<HoldingRun>,
    /// What came of each work copy of the ledger, in the order written: why it
    /// stays, or that it was removed whole (or would be, in a dry run, or was
    /// not, and why). Empty when no work copy is written, for a mode that does
    /// not inspect, and for a copy that came after a cancel, which is not
    /// looked at and not listed.
    pub work_copies: Vec<WorkCopyRun>,
    /// What came of each sweep that no holding names (`cleanup.sweeps`), in the
    /// order written: that it ran and how it ended, that it would run in a dry
    /// run, or why it did not. Empty when none is named, and for a sweep that
    /// came after a cancel, which is not started and not listed.
    pub sweeps: Vec<SweepRun>,
    /// Whether it went through every workspace, or the caller cancelled it.
    pub end: CleanEnd,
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
    tools: Vec<ToolRun>,
}

/// What a mode that inspects found out about one workspace.
struct Asked {
    /// What the keeps in force say of it.
    keep: KeepAnswer,
    /// The keeps it was judged against.
    keeps: Keeps,
    /// Where inside it is gone around.
    boundaries: Boundaries,
    /// Whether it is on the volume the scope is about.
    volume: VolumeFinding,
    /// Whether a process may be writing there.
    busy: Busy,
    /// Where its recipes were found.
    places: Places,
    /// When its output was last written, as far as it was asked for.
    output: OutputSeen,
}

/// What was asked of one workspace: the findings of a mode that inspects, or
/// that the mode does not inspect and nothing was asked.
enum Inquiry {
    /// The mode inspects; this is what it found.
    Asked(Box<Asked>),
    /// The mode does not inspect: no process, volume, keep or place was asked
    /// about.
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

    /// The workspace and what is known of its use: the job time it was given,
    /// and the output time this look read (none when nothing was asked).
    fn target(&self, workspace: &WorkspaceKey, job: Option<Timestamp>) -> CleanTarget {
        let output = match &self.inquiry {
            Inquiry::Asked(asked) => asked.output,
            Inquiry::NotAsked => OutputSeen::NotAsked,
        };
        CleanTarget {
            key: workspace.clone(),
            activity: Activity { job, output },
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

/// What the work of one held workspace goes by, in one place.
struct Doing<'a> {
    run: &'a Run,
    workspace: &'a WorkspaceKey,
    /// Where inside the workspace is gone around.
    boundaries: &'a Boundaries,
    /// The names of the output directories of the recipes found, which the
    /// look for a work tree of its own below a place a tool is given does not
    /// go into.
    outputs: &'a [ArtifactDir],
    /// How long the work may take.
    budget: &'a WorkBudget,
}

/// What the transaction of the hold read again: the last job time of the
/// workspace and the keeps that were declared.
struct Fresh {
    job: Option<Timestamp>,
    declared: Vec<DeclaredKeep>,
    /// When the hold was taken: where the time budget of the work counts from.
    taken: Timestamp,
}

/// What is the same for every workspace of one run.
struct Run {
    mode: CleanMode,
    scope: CleanScope,
    /// What the caller raises to cancel the cleaning.
    cancel: CleanCancel,
    /// How pressing the run is, which its sweeps are decided by.
    urgency: Urgency,
    /// What the walk of the roots found, once for the run.
    discovery: Discovery,
    /// The workspaces known at the start of the run.
    known: Vec<WorkspaceKey>,
    own: Own,
    holder: OwnerName,
    /// The recipes that name output, as the search for places takes them.
    recipes: Vec<PlaceRecipe>,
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
    /// Cleans the workspaces `request` names, then the holdings of the ledger,
    /// then the free sweeps, as the module doc says.
    ///
    /// # Errors
    ///
    /// [`CleanError`] when the store fails before the run, or when a hold
    /// cannot be written.
    pub async fn clean(&self, request: CleanRequest) -> Result<CleanReport, CleanError> {
        let mode = CleanMode::effective(self.settings.cleanup().mode(), request.dry_run);
        let uses = self.ports.store.read(|tx| tx.workspace_uses()).await?;
        let recipes = self.place_recipes();
        // A mode that does not inspect looks at nothing: the roots are not
        // walked for it. This is the one place the use case asks
        // `CleanMode::inspects`; what comes after goes by the value it gives.
        let inspects = mode.inspects();
        let discovery = if inspects {
            self.discover(&recipes).await
        } else {
            Discovery::default()
        };
        let known = KnownSet::of(&uses, &discovery);
        let run = Run {
            mode,
            scope: request.scope,
            cancel: request.cancel,
            urgency: request.urgency,
            known: known.keys(),
            discovery,
            own: self.own_process().await,
            holder: OwnerName::new(HOLDER_NAME)?,
            recipes,
        };
        // A mode that does not inspect is kept by `plan` before it reads the
        // look, so the process table is not listed at all.
        let first = if inspects {
            FirstLook::Taken(self.look(&run.known).await)
        } else {
            FirstLook::NotTaken
        };
        let mut workspaces = Vec::new();
        for entry in &known.entries() {
            // A cancelled cleaning is closed: no workspace after it is started.
            if let Standing::Stop(_) = Standing::of_run(run.cancel.state()) {
                break;
            }
            workspaces.extend(self.clean_workspace(&run, entry, &first).await?);
        }
        // The holdings of the ledger come after the workspaces, one at a time,
        // each through the sweep the ledger attached to it.
        let holdings = self.holdings(&run).await?;
        // The work copies of the ledger come after them, one at a time, each
        // removed whole under a hold of its own when its owner has ended.
        let work_copies = self.work_copies(&run).await?;
        // The sweeps no holding names come after them, one at a time, and only
        // while the run is not cancelled: one that was cancelled is closed.
        // A sweep that removes is asked where its directory stands against the
        // root of every holding (`Ledger::all_roots`), which no holding's own
        // sweep is.
        let mut sweeps = Vec::new();
        let others = self.settings.ledger().all_roots();
        for sweep in self.settings.ledger().free_sweeps() {
            if let Standing::Stop(_) = Standing::of_run(run.cancel.state()) {
                break;
            }
            sweeps.push(self.sweep(&run, sweep, &SweepPath::Free, &others).await?);
        }
        let end = match Standing::of_run(run.cancel.state()) {
            Standing::Go => CleanEnd::Finished,
            Standing::Stop(_) => CleanEnd::Cancelled,
        };
        Ok(CleanReport {
            mode,
            workspaces,
            unreadable: run.discovery.unreadable,
            holdings,
            work_copies,
            sweeps,
            end,
        })
    }
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe,
    L: Cleaner + OutputClockReader + CleanTools,
{
    /// The recipes that say how their output is taken away, each with its
    /// marker file patterns and its means. A recipe with no directory rule and
    /// no tool has nothing to remove and no output to read the time of.
    fn place_recipes(&self) -> Vec<PlaceRecipe> {
        self.settings
            .recipes()
            .iter()
            .filter(|recipe| {
                recipe.clean().tool().is_some() || !recipe.clean().dir_rules().is_empty()
            })
            .map(|recipe| {
                PlaceRecipe::new(
                    recipe.name().clone(),
                    recipe.detect().to_vec(),
                    recipe.clean().clone(),
                )
            })
            .collect()
    }

    /// Walks the roots for work trees. Nothing is asked when no root is set.
    async fn discover(&self, recipes: &[PlaceRecipe]) -> Discovery {
        let roots = self.settings.cleanup().roots();
        if roots.is_empty() {
            return Discovery::default();
        }
        let mut skip: Vec<ArtifactDir> = Vec::new();
        for rule in recipes.iter().flat_map(|recipe| recipe.rules()) {
            if !skip.contains(rule.dir()) {
                skip.push(rule.dir().clone());
            }
        }
        let protection = self.settings.protection();
        self.ports
            .workspaces
            .find(roots, &skip, protection)
            .await
            .accounting_for(roots)
    }

    /// Lists the process table and classifies it once: the first two steps of
    /// every look, for a workspace and for a sweep. `None` when the table could
    /// not be listed.
    async fn classified(&self) -> Option<Classified> {
        let listing: Vec<ProcessSeen> = match self.ports.processes.list().await {
            Ok(listing) => listing,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "the process table could not be listed; nothing is cleaned that needs to know what runs"
                );
                return None;
            }
        };
        Some(classify_listing(&self.settings, &listing))
    }

    /// Lists the process table, classifies it once and finds where its
    /// processes work among the known workspaces.
    async fn look(&self, known: &[WorkspaceKey]) -> Looked {
        let Some(classified) = self.classified().await else {
            return Looked::Unlisted;
        };
        let found = self
            .ports
            .processes
            .locate(&classified.to_locate(), known)
            .await;
        Looked::Listed(classified, locations_of(&found))
    }

    /// Steps 3 to 7 for one workspace. `None` for a workspace there is nothing
    /// to say of ([`Plan::Nothing`]).
    async fn clean_workspace(
        &self,
        run: &Run,
        entry: &KnownWorkspace,
        first: &FirstLook,
    ) -> Result<Option<WorkspaceReport>, CleanError> {
        let workspace = &entry.key;
        // A workspace outside the roots that were walked, or under a root the
        // walk could not go through, is not looked into at all: no process,
        // keep, place or volume is asked about it.
        let outside = match run.discovery.reach(workspace) {
            Reach::Inside => None,
            Reach::OutsideRoots => Some(KeepReason::OutsideRoots),
            Reach::RootUnreadable => Some(KeepReason::RootUnreadable),
        };
        if let Some(reason) = outside {
            let kept = Kept::Workspace(reason);
            let keeps = Keeps::default();
            return Ok(Some(self.record_kept(run, workspace, kept, keeps).await));
        }
        // The uses of the workspaces, and the keeps declared, are read again
        // for each workspace: one that was first used while this run went on
        // is in the group of the next hold, and a keep declared meanwhile
        // counts.
        let (uses, declared) = self.uses_and_keeps().await?;
        let known = KnownSet::of(&uses, &run.discovery).keys();
        let group = self.ports.workspaces.overlapping(workspace, &known).await;
        let found = self
            .first_found(run, workspace, first, &known, &group, declared)
            .await;
        let target = found.target(workspace, entry.job);
        let verdict = plan(
            &target,
            found.at,
            self.settings.cleanup().idle_after(),
            &run.scope,
            found.inspection(),
        );
        match verdict {
            Plan::Nothing => return Ok(None),
            Plan::Keep(reason) => {
                let kept = Kept::Workspace(reason);
                let keeps = found.into_keeps();
                return Ok(Some(self.record_kept(run, workspace, kept, keeps).await));
            }
            Plan::Candidate => {}
        }
        let Own::Read(process) = run.own else {
            let kept = Kept::OwnProcessUnreadable;
            let keeps = found.into_keeps();
            return Ok(Some(self.record_kept(run, workspace, kept, keeps).await));
        };
        let (decision, fresh) = self.hold(run, &group, process).await?;
        let held = match decision {
            HoldDecision::Held(cleaning) => cleaning,
            HoldDecision::InUse(why) => {
                let keeps = found.into_keeps();
                return Ok(Some(
                    self.record_kept(run, workspace, Kept::InUse(why), keeps)
                        .await,
                ));
            }
        };
        // The job time as the hold's transaction read it: a job that ran and
        // ended in the workspace since the run began is seen by the second plan.
        let job = entry.job.max(fresh.job);
        // From here the hold of mode On is stored, and `close` is reached
        // whatever `work` found: `work` returns what it did and cannot fail.
        let worked = self
            .work(
                run,
                workspace,
                (job, fresh.taken),
                (&group, &known),
                found,
                fresh.declared,
            )
            .await;
        let stored = run.mode.removes().then_some(held);
        Ok(Some(self.close(run, workspace, stored, worked).await))
    }

    /// The workspaces with a job right now, and the keeps that were declared,
    /// in one read.
    async fn uses_and_keeps(&self) -> Result<(Vec<WorkspaceUse>, Vec<DeclaredKeep>), StoreError> {
        self.ports
            .store
            .read(|tx| Ok((tx.workspace_uses()?, tx.keeps()?)))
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
        // `UNKNOWN_LOOKS_AGAIN` of the hold module).
        let busy = self.settled(known, group, first.busy_in(group)).await;
        let at = self.ports.clock.now();
        let (keep, keeps) = self.keep_answer(workspace, declared, at).await;
        let boundaries = Boundaries::of(&keep, group);
        let (places, output) = self.output_of(run, workspace, &boundaries).await;
        let asked = Asked {
            keep,
            keeps,
            boundaries,
            volume,
            busy,
            places,
            output,
        };
        Found {
            at,
            inquiry: Inquiry::Asked(Box::new(asked)),
        }
    }

    /// Where the recipes are found in `workspace`, and, when all of them are
    /// trusted, when the output they name was last written.
    async fn output_of(
        &self,
        run: &Run,
        workspace: &WorkspaceKey,
        boundaries: &Boundaries,
    ) -> (Places, OutputSeen) {
        let protection = self.settings.protection();
        let places = self
            .ports
            .cleaner
            .places(workspace, &run.recipes, boundaries, protection)
            .await;
        let output = match OutputClock::for_recipes(&places) {
            ClockRead::Ask => {
                self.ports
                    .cleaner
                    .written(workspace, &places.outputs())
                    .await
            }
            ClockRead::NotAsked => OutputSeen::NotAsked,
            ClockRead::Unreadable => OutputSeen::Unreadable,
        };
        (places, output)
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

    /// Looks again ([`settle`](Self::settle)) while the answer `busy` is that
    /// it could not be told. Gives the last answer.
    async fn settled(&self, known: &[WorkspaceKey], group: &WorkspaceGroup, busy: Busy) -> Busy {
        self.settle(busy, Busy::is_unknown, move || async move {
            self.look(known).await.busy_in(group)
        })
        .await
    }

    /// Whether a build runs anywhere on the machine, by one listing of the
    /// process table, looked at again while it cannot be told
    /// ([`settle`](Self::settle)). The recipes in `blocked_by` are the ones
    /// whose heavy processes count (all recipes when it is empty), and what is
    /// or is below a process of `own` is not counted. It is the one way the
    /// use cases ask the question: a sweep asks it with its own recipes and the
    /// holders of its holds, and the reactions of an alert with neither.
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
        match self.classified().await {
            Some(classified) => builds_anywhere(&classified, blocked_by, own),
            None => BuildsAnywhere::unlisted(),
        }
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
    /// what is read again once the hold is taken: the target's job time, and
    /// the keeps that were declared, so a keep declared after the first plan
    /// is seen by the second. A hold that the read fails after is given back.
    async fn hold(
        &self,
        run: &Run,
        group: &WorkspaceGroup,
        process: ProcessIdentity,
    ) -> Result<(HoldDecision, Fresh), CleanError> {
        let target = group.target().clone();
        let (decision, taken) = self
            .hold_group(run.mode, group.clone(), run.holder.clone(), process)
            .await?;
        let read = self
            .ports
            .store
            .read(move |tx| {
                let job = tx
                    .workspace_uses()?
                    .into_iter()
                    .find(|use_| use_.workspace == target)
                    .map(|use_| use_.last_used);
                Ok((job, tx.keeps()?))
            })
            .await;
        match read {
            Ok((job, declared)) => Ok((
                decision,
                Fresh {
                    job,
                    declared,
                    taken,
                },
            )),
            Err(error) => {
                if let HoldDecision::Held(cleaning) = decision {
                    self.release_and_record(vec![cleaning], Vec::new(), group.target())
                        .await;
                }
                Err(CleanError::Store(error))
            }
        }
    }

    /// What the second look at `workspace` found, for the second plan: the
    /// processes looked at afresh, the keeps read once more, the places
    /// searched and the time of the output read again, and the volume as the
    /// first look answered it. A first look that asked nothing (a mode that
    /// does not inspect) is not made again.
    async fn second_found(
        &self,
        run: &Run,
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
        let boundaries = Boundaries::of(&keep, group);
        let (places, output) = self.output_of(run, workspace, &boundaries).await;
        let asked = Asked {
            keep,
            keeps: before.keeps.superseded_by(keeps),
            boundaries,
            volume: before.volume,
            busy,
            places,
            output,
        };
        Found {
            at,
            inquiry: Inquiry::Asked(Box::new(asked)),
        }
    }

    /// Steps 5 and 6: looks again, and removes what is selected. It cannot
    /// fail: what goes wrong is in what it returns.
    ///
    /// `at_hold` is the job time as the hold read it and when the hold was
    /// taken, where the time budget of the work counts from; `together` is the
    /// group of the hold and the workspaces known.
    async fn work(
        &self,
        run: &Run,
        workspace: &WorkspaceKey,
        at_hold: (Option<Timestamp>, Timestamp),
        together: (&WorkspaceGroup, &[WorkspaceKey]),
        first: Found,
        declared: Vec<DeclaredKeep>,
    ) -> Worked {
        let (job, taken) = at_hold;
        let (group, known) = together;
        let again = self
            .second_found(run, workspace, group, known, first, declared)
            .await;
        let target = again.target(workspace, job);
        let verdict = plan(
            &target,
            again.at,
            self.settings.cleanup().idle_after(),
            &run.scope,
            again.inspection(),
        );
        let Inquiry::Asked(asked) = again.inquiry else {
            // The mode inspects (the first plan was a candidate), so the second
            // look asked, and `plan` keeps a look that did not ask for the
            // mode before it gets here.
            return Worked::default();
        };
        let mut worked = Worked {
            keeps: asked.keeps.clone(),
            ..Worked::default()
        };
        match verdict {
            Plan::Keep(reason) => {
                worked.kept.push(Kept::Workspace(reason));
                return worked;
            }
            Plan::Nothing => return worked,
            Plan::Candidate => {}
        }
        // How the workspace is cleaned is decided from the places searched
        // after the hold, and the work of all of it is inside one budget.
        let budget = WorkBudget::from_hold(taken, self.settings.cleanup().work_budget());
        let target = self
            .ports
            .workspaces
            .target_match(workspace, self.settings.cleanup().targets())
            .await;
        let means = means_for(target, &asked.places);
        match &means {
            WorkspaceMeans::Unknown => {
                // Whether a tool of `cleanup.targets` holds the workspace could
                // not be told, and `means_for` says it is then cleaned by no
                // means: it is reported and recorded, and `close` releases the
                // hold as for every workspace.
                worked.kept.push(Kept::MeansUnknown);
                return worked;
            }
            WorkspaceMeans::Override(_) | WorkspaceMeans::PerRecipe(_) => {}
        }
        let steps = means.steps(workspace, &asked.places);
        let outputs = asked.places.output_dirs();
        let doing = Doing {
            run,
            workspace,
            boundaries: &asked.boundaries,
            outputs: &outputs,
            budget: &budget,
        };
        let mut removed_dirs: BTreeSet<(PlaceDir, ArtifactDir)> = BTreeSet::new();
        for step in steps {
            let stopped = match step {
                Step::Dirs { place, rules } => {
                    self.clean_dirs(&doing, &place, &rules, &mut removed_dirs, &mut worked)
                        .await
                }
                Step::Tool(tool) => self.clean_tool(&doing, &tool, &mut worked).await,
            };
            if let Some(cause) = stopped {
                worked.kept.push(Kept::Stopped(cause));
                break;
            }
        }
        // A directory that one recipe's rule removed is not also reported as
        // kept because another recipe's rule skipped it.
        let removed: BTreeSet<_> = worked
            .removed
            .iter()
            .map(|r| (r.place.clone(), r.dir.clone()))
            .collect();
        worked.kept.retain(|kept| !kept.is_skip_of_any(&removed));
        worked
    }

    /// Whether the work of the workspace goes on now: the domain's answer for
    /// the budget and the cancel. The cause when it does not.
    fn must_stop(&self, doing: &Doing<'_>) -> Option<StopCause> {
        match doing
            .budget
            .standing(self.ports.clock.now(), doing.run.cancel.state())
        {
            Standing::Go => None,
            Standing::Stop(cause) => Some(cause),
        }
    }

    /// The directories the rules of the recipes at `place` name: each one that
    /// is selected is measured and removed. The budget and the cancel are
    /// asked between two directories, never in the middle of one: a removal
    /// that has started is awaited, and the hold is not released before it
    /// returns. `Some` when the work is to stop, and why.
    async fn clean_dirs(
        &self,
        doing: &Doing<'_>,
        place: &PlaceDir,
        rules: &[(RecipeName, ArtifactRule)],
        removed_dirs: &mut BTreeSet<(PlaceDir, ArtifactDir)>,
        worked: &mut Worked,
    ) -> Option<StopCause> {
        let (run, workspace) = (doing.run, doing.workspace);
        let candidates = self
            .ports
            .cleaner
            .inspect(workspace, place, rules, doing.boundaries)
            .await;
        for candidate in candidates {
            if let Some(cause) = self.must_stop(doing) {
                return Some(cause);
            }
            let (recipe, dir) = candidate.rule.clone();
            match ArtifactRule::select(&candidate) {
                Selection::Skip(why) => {
                    worked
                        .kept
                        .extend(Kept::of_skip(recipe, place.clone(), dir, why));
                }
                Selection::Remove => {
                    if !removed_dirs.insert((place.clone(), dir.clone())) {
                        continue;
                    }
                    let outcome = self.remove_one(run, workspace, place, &dir).await;
                    match outcome {
                        Ok(bytes) => worked.removed.push(Removed {
                            recipe,
                            place: place.clone(),
                            dir,
                            bytes: Bytes::new(bytes),
                        }),
                        Err(error) => {
                            tracing::warn!(
                                ?error,
                                %workspace,
                                %place,
                                %dir,
                                "a directory could not be measured or removed; it is kept"
                            );
                            worked.kept.push(Kept::Failed {
                                recipe,
                                place: place.clone(),
                                dir,
                            });
                        }
                    }
                }
            }
        }
        None
    }

    /// One run of a tool: not given a place that holds a boundary
    /// ([`Boundaries::allows`]), reported and not started in a dry run, and
    /// else started and awaited under the hold, inside the budget. `Some` when
    /// the work is to stop before the tool was started, or when the tool was
    /// stopped, and why.
    async fn clean_tool(
        &self,
        doing: &Doing<'_>,
        step: &ToolStep,
        worked: &mut Worked,
    ) -> Option<StopCause> {
        if let Some(cause) = self.must_stop(doing) {
            return Some(cause);
        }
        let (run, workspace) = (doing.run, doing.workspace);
        let answer = self
            .ports
            .cleaner
            .holds_boundary(workspace, &step.place, doing.boundaries, doing.outputs)
            .await;
        if let Passage::HoldsBoundary = Boundaries::allows(answer) {
            worked.kept.push(Kept::ToolWouldReach {
                place: step.place.clone(),
            });
            return None;
        }
        // The look for a boundary walks the place and can take long: the
        // budget and the cancel are asked again, so no tool is started after
        // either said stop.
        if let Some(cause) = self.must_stop(doing) {
            return Some(cause);
        }
        let (result, stopped) = if run.mode.removes() {
            let end = self
                .run_tool(workspace, step, doing.budget, &run.cancel)
                .await;
            (ToolResult::Ran(end), end.stop_cause())
        } else {
            (ToolResult::WouldRun, None)
        };
        worked.tools.push(ToolRun {
            by: step.by.clone(),
            place: step.place.clone(),
            program: step.program.clone(),
            args: step.args.clone(),
            result,
        });
        stopped
    }

    /// Measures one selected directory and, when the mode removes, removes it.
    /// The bytes it held, as measured.
    async fn remove_one(
        &self,
        run: &Run,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        dir: &ArtifactDir,
    ) -> Result<u64, super::ports::CleanerError> {
        let bytes = self.ports.cleaner.measure(workspace, place, dir).await?;
        if run.mode.removes() {
            self.ports.cleaner.remove(workspace, place, dir).await?;
        }
        Ok(bytes)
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
        self.release_and_record(
            held.into_iter().collect(),
            events.into_iter().map(Recorded::nobody).collect(),
            workspace,
        )
        .await;
        WorkspaceReport {
            workspace: workspace.clone(),
            removed: worked.removed,
            kept: worked.kept,
            keeps: worked.keeps,
            tools: worked.tools,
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
            tools: Vec::new(),
        };
        let at = self.ports.clock.now();
        let events = events_of(at, workspace, run.mode, &worked);
        // No hold was taken, so there is only the record to write; with nothing
        // to record (a workspace kept for the mode, a keep, a recent use or a
        // volume) no transaction is made.
        self.release_and_record(
            Vec::new(),
            events.into_iter().map(Recorded::nobody).collect(),
            workspace,
        )
        .await;
        WorkspaceReport {
            workspace: workspace.clone(),
            removed: Vec::new(),
            kept: worked.kept,
            keeps: worked.keeps,
            tools: Vec::new(),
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
    let ran = worked.tools.iter().filter_map(|run| match run.result {
        ToolResult::Ran(end) => Some(WatchEvent::CleanToolRan {
            at,
            workspace: workspace.clone(),
            place: run.place.clone(),
            program: run.program.clone(),
            end,
        }),
        ToolResult::WouldRun => None,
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
    purged.into_iter().chain(ran).chain(kept).collect()
}
