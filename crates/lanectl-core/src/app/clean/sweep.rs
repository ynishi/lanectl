//! The sweeps of a `clean` (steps 8 and 9 of its module doc): what is asked for
//! a sweep, and what is done when it runs or does not (rules R-U7 to R-U12 and
//! R-U13 of the cleanup).
//!
//! ```text
//!   sweep(run, sweep)
//!        facts = SweepFacts::at_start(mode, scope, discovery, the process lanectl runs as)
//!        loop { Sweep::decide(facts) ──>
//!             Ask(Volume(v))  Probe::same_volume(the directory it frees space on, v)      ─> facts.volume
//!             Ask(Hold(p))    one transaction: reclaim, KnownSet::of(the uses read there, the run's
//!                             discovery), Queue::hold_all, put_cleaning       (mode On)
//!                             the same on the preview queue, nothing stored    (a dry run)   ─> facts.hold
//!             Ask(Builds)     list ─> classify_all ─> builds_anywhere(blocked_by, own holders);
//!                             looked at again while Unknown (`settle`)                       ─> facts.builds
//!             Skip(why)       ──> SweepResult::Skipped(why)
//!             Run             ──> budget from the hold, asked once more before the start
//!                                  a dry run: WouldRun
//!                                  mode On:   run_program in the directory it frees space on ─> Ran(end)
//!        }
//!        one transaction: every hold of the facts released (Queue::release_held ─> delete_cleaning),
//!                         SweepRan | SweepSkipped appended (SweepSkip::is_recorded)
//! ```
//!
//! # Invariants
//!
//! - Nothing here decides whether a sweep runs: it asks what [`Sweep::decide`]
//!   says to ask and answers it, and matches on `Run` and `Skip`.
//! - What is held is released whatever came of the sweep (it ran, failed, was
//!   stopped or was not started), in the one transaction that records it. A hold
//!   that ended meanwhile and was taken by another process is left alone
//!   (`Queue::release_held`).
//! - A store that fails before a hold is taken is an error of the run; one that
//!   fails to release or to record is a warning, and the hold ends at its time
//!   limit, as for a workspace.

use super::Run;
use crate::app::context::App;
use crate::app::error::CleanError;
use crate::app::own::Own;
use crate::app::ports::{
    CleanTools, Cleaner, Clock, OutputClockReader, Probe, ProcessTable, Store, StoreError,
    WorkspaceFinder, WorkspaceInspector,
};
use crate::domain::cleanup::{
    Fact, Holder, KnownSet, PlaceDir, Standing, Sweep, SweepAsk, SweepFacts, SweepResult, SweepRun,
    SweepSkip, SweepStep, WorkBudget,
};
use crate::domain::guard::{BuildsAnywhere, builds_anywhere};
use crate::domain::ids::WorkspaceKey;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{AllHold, Cleaning};
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;

impl<S, C, I, P, R, G, W, H, L, K> App<S, C, I, P, R, G, W, H, L, K>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe,
    L: Cleaner + OutputClockReader + CleanTools,
{
    /// One sweep: decided, held for, run or not, and recorded, as the module
    /// doc says.
    ///
    /// # Errors
    ///
    /// [`CleanError::Store`] when the store fails before the workspaces were
    /// held (nothing is held then).
    pub(super) async fn sweep(&self, run: &Run, sweep: &Sweep) -> Result<SweepRun, CleanError> {
        // The directory it frees space on is spelt as a key for the probe and
        // for the port that starts the program, which take the text of one.
        let frees = WorkspaceKey::new(sweep.frees().as_str())?;
        let holder = match run.own {
            Own::Read(process) => Holder::Process(process),
            Own::Unreadable => Holder::Unreadable,
        };
        let mut facts = SweepFacts::at_start(run.mode, &run.scope, &run.discovery, holder);
        let mut held_at = self.ports.clock.now();
        let result = loop {
            match sweep.decide(&facts) {
                SweepStep::Ask(SweepAsk::Volume(volume)) => {
                    let answer = self.ports.probe.same_volume(&frees, &volume).await;
                    facts.volume = Fact::Known(answer);
                }
                SweepStep::Ask(SweepAsk::Hold(process)) => {
                    let (hold, taken) = self.hold_everything(run, process).await?;
                    facts.hold = Fact::Known(hold);
                    held_at = taken;
                }
                SweepStep::Ask(SweepAsk::Builds) => {
                    let builds = self.builds_now(sweep, &facts.own_holders()).await;
                    facts.builds = Fact::Known(builds);
                }
                SweepStep::Skip(why) => break SweepResult::Skipped(why),
                SweepStep::Run => break self.start_sweep(run, sweep, &frees, held_at).await,
            }
        };
        let swept = SweepRun::of(sweep, result);
        self.close_sweep(run, facts.holds().to_vec(), &swept).await;
        Ok(swept)
    }

    /// Holds every known workspace as one hold (`Queue::hold_all`). Mode On
    /// stores the hold; a dry run asks the same function of the same reaped
    /// queue and stores nothing. The workspaces are the uses read in this very
    /// transaction put together with what the run found under the roots, so one
    /// first used since the run began is held too. Also gives the moment the
    /// hold was taken, where the budget counts from.
    async fn hold_everything(
        &self,
        run: &Run,
        process: ProcessIdentity,
    ) -> Result<(AllHold, Timestamp), StoreError> {
        let (name, discovery) = (run.holder.clone(), run.discovery.clone());
        self.take_hold(run.mode, move |tx, queue, taken, until| {
            let known = KnownSet::of(&tx.workspace_uses()?, &discovery).keys();
            let hold = queue.hold_all(&known, name, process, taken, until);
            let holds = hold.holds().to_vec();
            Ok((hold, holds))
        })
        .await
    }

    /// Whether a build runs anywhere, by one listing of the process table,
    /// looked at again while it cannot be told (the same bounded look as a
    /// workspace's, [`settle`](Self::settle)).
    async fn builds_now(&self, sweep: &Sweep, own: &[ProcessIdentity]) -> BuildsAnywhere {
        let first = self.builds_look(sweep, own).await;
        self.settle(first, BuildsAnywhere::is_unknown, move || {
            self.builds_look(sweep, own)
        })
        .await
    }

    /// One look: the listing, classified, asked whether a build of a recipe the
    /// sweep waits for runs anywhere. A table that cannot be listed is not
    /// known, and so is not "no build".
    async fn builds_look(&self, sweep: &Sweep, own: &[ProcessIdentity]) -> BuildsAnywhere {
        match self.classified().await {
            Some(classified) => builds_anywhere(&classified, sweep.blocked_by(), own),
            None => BuildsAnywhere::unlisted(),
        }
    }

    /// What a sweep that was decided to run comes to: the budget (counted from
    /// the hold) and the cancel are asked once more, because the look took time
    /// and a sweep that is to stop is not started; a dry run says it would run;
    /// otherwise the program is started in the directory it frees space on and
    /// awaited, as a tool is.
    async fn start_sweep(
        &self,
        run: &Run,
        sweep: &Sweep,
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
            .run_program(
                &sweep.command(),
                (frees, &PlaceDir::root()),
                &budget,
                &run.cancel,
            )
            .await;
        SweepResult::Ran(end)
    }

    /// Releases every hold the sweep took, in one transaction, and records what
    /// came of it (a skip only if [`SweepSkip::is_recorded`]; a dry run starts
    /// nothing, so records nothing of a sweep that would run). A failure is a
    /// warning, and a hold that is not released ends at its time limit.
    async fn close_sweep(&self, run: &Run, held: Vec<Cleaning>, swept: &SweepRun) {
        let release = if run.mode.removes() { held } else { Vec::new() };
        let events = sweep_event(self.ports.clock.now(), swept)
            .into_iter()
            .collect();
        self.release_and_record(release, events, &swept.name).await;
    }
}

/// The record of one sweep: how its program ended, or why it did not run; none
/// for a dry run that would run it, and for a skip that is not recorded.
fn sweep_event(at: Timestamp, swept: &SweepRun) -> Option<WatchEvent> {
    match swept.result {
        SweepResult::Ran(end) => Some(WatchEvent::SweepRan {
            at,
            name: swept.name.clone(),
            end,
        }),
        SweepResult::Skipped(why) if why.is_recorded() => Some(WatchEvent::SweepSkipped {
            at,
            name: swept.name.clone(),
            why,
        }),
        SweepResult::Skipped(_) | SweepResult::WouldRun => None,
    }
}
