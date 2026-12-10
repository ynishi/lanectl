//! The sweeps of a `clean` (steps 8 and 9 of its module doc): what is asked for
//! a sweep, and what is done when it runs or does not (rules R-U7 to R-U12 and
//! R-U13 of the cleanup).
//!
//! ```text
//!   sweep(run, sweep, path, others)   path: SweepPath::Free (the cleanup's own list) | Holding(name) (a holding's sweep)
//!                                     others: the roots of the holdings besides the sweep's own, for the place
//!                                     run.known: the workspaces the run knows (KnownSet::of, once for the run),
//!                                     which the place is told apart from too
//!        facts = SweepFacts::at_start(mode, scope, discovery, the process lanectl runs as, the run's Urgency)
//!        loop { Sweep::decide(facts) ──>
//!             Ask(Volume(v))  Probe::same_volume(the directory it frees space on, v)      ─> facts.volume
//!             Ask(Place)      DiskLedgerProbe::root_place(the directory it frees space on, others, run.known)
//!                             (a sweep that removes only, asked before the keeps)          ─> facts.place
//!             Ask(Keeps)      keep_of_root(the directory it frees space on): the keeps in force,
//!                             DiskLedgerProbe::keep_relation, KeepAnswer::of               ─> facts.keep
//!             Ask(Hold(p, s)) take_all_hold: one transaction: reclaim, KnownSet::of(the uses read there,
//!                             the run's discovery), Queue::hold_all (HoldScope::All) or Queue::hold_idle
//!                             (HoldScope::Idle, a critical run), put_cleaning         (mode On: AllTaken::Stored(receipt))
//!                             the same on the preview queue, nothing stored            (a dry run: AllTaken::Preview)
//!                                                                                      ─> facts.hold = AllTaken::as_all_hold
//!             Ask(Builds)     builds_now(blocked_by, own holders): list ─> classify_all ─>
//!                             builds_anywhere, looked at again while Unknown (`settle`); the same
//!                             function the reactions of an alert ask with neither       ─> facts.builds
//!                             (never asked of a critical run)
//!             Skip(why)       ──> SweepResult::Skipped(why)
//!             Run(Program)    ──> budget from the hold, asked once more before the start
//!                                  a dry run: WouldRun
//!                                  mode On:   run_program in the directory it frees space on ─> Ran(end)
//!             Run(Remove)     a dry run: WouldRun
//!                             mode On:   RemovalPlan::confirm(&receipt) ──> SweepRemoval, then
//!                                  loop { next(standing, now) ─ Item ──> Cleaner::remove_item ──> record
//!                                                             ─ NeedsListing ──> Cleaner::list_contents ──> listed | unlisted
//!                                                             ─ End ──> finish }                ─> Removed(end)
//!        }
//!        one transaction: every hold of the receipt released (Queue::release_held ─> delete_cleaning),
//!                         SweepRan | SweepRemoved | SweepSkipped appended (SweepSkip::is_recorded), each saying its path
//! ```
//!
//! # Invariants
//!
//! - Nothing here decides whether a sweep runs: it asks what [`Sweep::decide`]
//!   says to ask and answers it, and matches on `Run` and `Skip`.
//! - Nothing here decides how a removal goes: when it stops, which names of a
//!   listing are removed and how it ended are the [`SweepRemoval`]'s. The use
//!   case feeds it the answer of the port to each item and each listing, and
//!   asks `finish`; the port answers in the domain's own types, so there is
//!   nothing to translate.
//! - A removal is carried out only under the receipt of a hold that was written
//!   to the store (`take_all_hold`, mode On): a dry run has none and says it
//!   would remove.
//! - What is held is released whatever came of the sweep (it ran, failed, was
//!   stopped or was not started), in the one transaction that records it. A hold
//!   that ended meanwhile and was taken by another process is left alone
//!   (`Queue::release_held`).
//! - A store that fails before a hold is taken is an error of the run; one that
//!   fails to release or to record is a warning, and the hold ends at its time
//!   limit, as for a workspace.
//! - [`SweepSkip::Unplaced`] is recorded whatever the mode that inspects: a sweep
//!   that removes is not started on a directory that is not a plain directory
//!   apart from every other root and from every workspace the run knows (it may
//!   neither hold one nor lie inside one: a workspace and its sources are never
//!   removed). The workspaces are the run's `known` set, spelt by
//!   `KnownSet::of` once; this module does not judge which are known.
//!   Residual: a workspace first used after the run began is not in `run.known`,
//!   so the place check does not see it (the all-hold, which reads the uses in
//!   its own transaction, still holds it).

use super::Run;
use crate::app::context::App;
use crate::app::error::CleanError;
use crate::app::hold::AllTaken;
use crate::app::own::Own;
use crate::app::ports::{
    CleanTools, Cleaner, Clock, DiskLedgerProbe, OutputClockReader, Probe, ProcessTable, Store,
    WorkspaceFinder, WorkspaceInspector,
};
use crate::domain::cleanup::{
    Fact, Holder, NextItem, PlaceDir, RemovalPlan, Standing, Sweep, SweepAsk, SweepFacts,
    SweepLaunch, SweepResult, SweepRun, SweepSkip, SweepStep, WorkBudget,
};
use crate::domain::holding::HoldingRoot;
use crate::domain::ids::{HoldingName, WorkspaceKey};
use crate::domain::inbox::Recorded;
use crate::domain::job::CommandLine;
use crate::domain::queue::{AllHoldReceipt, Cleaning};
use crate::domain::time::Timestamp;
use crate::domain::watch::{SkipRecord, SweepPath, WatchEvent};

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe + DiskLedgerProbe,
    L: Cleaner + OutputClockReader + CleanTools,
{
    /// One sweep: decided, held for, run or not, and recorded, as the module
    /// doc says. `others` are the name and the root of every holding besides
    /// the one the sweep is of (all of them for a free sweep), and the
    /// workspaces the run knows, which a sweep that removes is placed against.
    ///
    /// # Errors
    ///
    /// [`CleanError::Store`] when the store fails before the workspaces were
    /// held (nothing is held then).
    pub(super) async fn sweep(
        &self,
        run: &Run,
        sweep: &Sweep,
        path: &SweepPath,
        others: &[(HoldingName, HoldingRoot)],
    ) -> Result<SweepRun, CleanError> {
        // The directory it frees space on is spelt as a key for the probe and
        // for the port that starts the program, which take the text of one.
        let frees = WorkspaceKey::new(sweep.frees().as_str())?;
        let holder = match run.own {
            Own::Read(process) => Holder::Process(process),
            Own::Unreadable => Holder::Unreadable,
        };
        let mut facts =
            SweepFacts::at_start(run.mode, &run.scope, &run.discovery, holder, run.urgency);
        let mut taken: Option<AllTaken> = None;
        let mut held_at = self.ports.clock.now();
        let result = loop {
            match sweep.decide(&facts) {
                SweepStep::Ask(SweepAsk::Volume(volume)) => {
                    let answer = self.ports.probe.same_volume(&frees, &volume).await;
                    facts.volume = Fact::Known(answer);
                }
                SweepStep::Ask(SweepAsk::Keeps) => {
                    let root = HoldingRoot::new(sweep.frees().as_str())?;
                    facts.keep = Fact::Known(self.keep_of_root(&root).await?);
                }
                SweepStep::Ask(SweepAsk::Place) => {
                    let root = HoldingRoot::new(sweep.frees().as_str())?;
                    let place = self.ports.probe.root_place(&root, others, &run.known).await;
                    facts.place = Fact::Known(place);
                }
                SweepStep::Ask(SweepAsk::Hold(process, scope)) => {
                    let (hold, at) = self
                        .take_all_hold(
                            run.mode,
                            run.holder.clone(),
                            process,
                            run.discovery.clone(),
                            scope,
                        )
                        .await?;
                    facts.hold = Fact::Known(hold.as_all_hold());
                    taken = Some(hold);
                    held_at = at;
                }
                SweepStep::Ask(SweepAsk::Builds) => {
                    let builds = self
                        .builds_now(sweep.blocked_by(), &facts.own_holders())
                        .await;
                    facts.builds = Fact::Known(builds);
                }
                SweepStep::Skip(why) => break SweepResult::Skipped(why),
                SweepStep::Run(SweepLaunch::Program(command)) => {
                    break self.start_sweep(run, &command, &frees, held_at).await;
                }
                SweepStep::Run(SweepLaunch::Remove(plan)) => {
                    break self.remove_sweep(run, plan, taken.as_ref(), held_at).await;
                }
            }
        };
        let swept = SweepRun::of(sweep, result);
        let held = match taken {
            Some(AllTaken::Stored(receipt)) => receipt.into_holds(),
            Some(AllTaken::Preview(_) | AllTaken::Refused(_)) | None => Vec::new(),
        };
        self.close_sweep(held, &swept, path).await;
        Ok(swept)
    }

    /// What a sweep that runs a program comes to: the budget (counted from the
    /// hold) and the cancel are asked once more, because the look took time
    /// and a sweep that is to stop is not started; a dry run says it would run;
    /// otherwise the program is started in the directory it frees space on and
    /// awaited, as a tool is.
    async fn start_sweep(
        &self,
        run: &Run,
        command: &CommandLine,
        frees: &WorkspaceKey,
        held_at: Timestamp,
    ) -> SweepResult {
        let budget = WorkBudget::from_hold(held_at, self.settings.cleanup().sweep_budget());
        if let Standing::Stop(cause) = budget.standing(self.ports.clock.now(), run.cancel.state()) {
            return SweepResult::Skipped(SweepSkip::Stopped(cause));
        }
        if !run.mode.removes() {
            return SweepResult::WouldRun;
        }
        let end = self
            .run_program(command, (frees, &PlaceDir::root()), &budget, &run.cancel)
            .await;
        SweepResult::Ran(end)
    }

    /// What a sweep that removes comes to. A dry run has no receipt and says
    /// it would remove. Under the receipt of a stored hold the plan is
    /// confirmed, and the witness it makes is fed the answer of the port to
    /// each item it gives out, inside a [`WorkBudget`] counted from the hold,
    /// until it says it is over; how it ended is its own.
    ///
    /// A hold that is not there (the decision cannot say to run without one) is
    /// not a hold that allows anything: nothing is removed.
    async fn remove_sweep(
        &self,
        run: &Run,
        plan: RemovalPlan,
        taken: Option<&AllTaken>,
        held_at: Timestamp,
    ) -> SweepResult {
        let budget = WorkBudget::from_hold(held_at, self.settings.cleanup().sweep_budget());
        let receipt: &AllHoldReceipt = match taken {
            Some(AllTaken::Stored(receipt)) => receipt,
            // A dry run is told to stop as a program's is (`start_sweep`), and
            // otherwise says it would remove.
            Some(AllTaken::Preview(_)) => {
                return match budget.standing(self.ports.clock.now(), run.cancel.state()) {
                    Standing::Stop(cause) => SweepResult::Skipped(SweepSkip::Stopped(cause)),
                    Standing::Go => SweepResult::WouldRun,
                };
            }
            Some(AllTaken::Refused(why)) => return SweepResult::Skipped(SweepSkip::InUse(*why)),
            None => return SweepResult::Skipped(SweepSkip::OwnProcessUnreadable),
        };
        let needs = self.settings.cleanup().work_budget();
        let mut removal = match plan.confirm(receipt, self.ports.clock.now(), needs) {
            Ok(removal) => removal,
            Err(stop) => return SweepResult::Removed(stop.not_started()),
        };
        loop {
            let now = self.ports.clock.now();
            match removal.next(budget.standing(now, run.cancel.state()), now) {
                NextItem::Item(item) => {
                    let outcome = self.ports.cleaner.remove_item(item).await;
                    removal.record(outcome);
                }
                NextItem::NeedsListing(request) => {
                    match self.ports.cleaner.list_contents(&request).await {
                        Ok(names) => removal.listed(names),
                        Err(why) => removal.unlisted(why),
                    }
                }
                NextItem::End => break,
            }
        }
        SweepResult::Removed(removal.finish())
    }

    /// Releases every hold the sweep took (those of its receipt, none for a dry
    /// run), in one transaction, and records what came of it (a skip only if
    /// [`SweepSkip::is_recorded`]; a dry run starts nothing, so records nothing
    /// of a sweep that would run). A failure is a warning, and a hold that is
    /// not released ends at its time limit.
    async fn close_sweep(&self, held: Vec<Cleaning>, swept: &SweepRun, path: &SweepPath) {
        let events = sweep_event(self.ports.clock.now(), swept, path)
            .into_iter()
            .map(Recorded::nobody)
            .collect();
        self.release_and_record(held, events, &swept.name).await;
    }
}

/// The record of one sweep: how its program ended, what it removed and how that
/// ended, or why it did not run; none for a dry run that would run it, and for
/// a skip that is not recorded.
fn sweep_event(at: Timestamp, swept: &SweepRun, path: &SweepPath) -> Option<WatchEvent> {
    match &swept.result {
        SweepResult::Ran(end) => Some(WatchEvent::SweepRan {
            at,
            name: swept.name.clone(),
            path: path.clone(),
            end: *end,
        }),
        SweepResult::Removed(end) => Some(WatchEvent::SweepRemoved {
            at,
            name: swept.name.clone(),
            path: path.clone(),
            end: end.clone(),
        }),
        SweepResult::Skipped(why) if why.is_recorded() => Some(WatchEvent::SweepSkipped {
            at,
            name: swept.name.clone(),
            path: path.clone(),
            why: SkipRecord::of(why),
        }),
        SweepResult::Skipped(_) | SweepResult::WouldRun => None,
    }
}
