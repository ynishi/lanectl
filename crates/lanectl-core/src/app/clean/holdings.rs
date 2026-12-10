//! The holdings of a `clean` (after its workspaces, before its free sweeps): the
//! caches and the container stores of the ledger that are reclaimed, each through
//! the sweep the ledger attached to it (requirement REQ-34, decision DEC-34).
//!
//! ```text
//!   holdings(run)    mode that does not inspect ──> nothing is asked, nothing is listed
//!     for each Ledger::reclaimable(), in the order written:
//!        facts   Reclaimable::needs() ──> only these are read:
//!                  size          DiskLedgerProbe::measure(root)
//!                  last_written  DiskLedgerProbe::last_written(root)
//!                  busy          ContainerEngine::volumes_in_use(engine, volumes)   (a container store)
//!                a fact that is not needed is None; one that was asked and could not be read is Some(Read::Failed)
//!                keep    keep_of_root (shared with the work copies): Store::read(keeps) ─> Keeps::in_force(now) ─> DiskLedgerProbe::keep_relation(root, keeps)
//!                        ─> KeepRelation::pair_up ─> KeepAnswer::of
//!        plan_reclaim(&Reclaimable, &ReclaimFacts, now) ──> Reclaim(Action) | Keep(KeepWhy)
//!        Reclaim(Sweep)          App::sweep(run, the cache's sweep, Holding(name))
//!        Reclaim(SweepVolumes)   for each volume that is not in use:
//!                                App::sweep(run, VolumeSweep::for_volume(volume), Holding(name))
//!        each App::sweep goes through Sweep::decide: mode, roots, volume, the hold of every known
//!        workspace, builds anywhere ──> the program, or the reason it did not run
//! ```
//!
//! # Invariants
//!
//! - Whether a holding is reclaimed is [`plan_reclaim`] alone; this module reads
//!   the facts it says it needs ([`Reclaimable::needs`]) and does what it
//!   answers. It does not look at a size, a time or a keep itself, and it never
//!   asks for a warning ([`plan_warn`](crate::domain::holding::plan_warn) is the
//!   census's): a transcript or a log is not a [`Reclaimable`], so a cleaning
//!   cannot reach one.
//! - What is reclaimed passes the same gates as any removal: the keep (in
//!   [`plan_reclaim`]), and the mode, the volume of a disk alert, the hold of every
//!   known workspace and the builds ([`Sweep::decide`](crate::domain::cleanup::Sweep::decide),
//!   through `App::sweep`). A sweep that [`plan_reclaim`] did not ask for is not
//!   run by this module.
//! - A container store runs its sweep once for each volume that no container
//!   uses, and only for the volumes the ledger names: the sweep that runs is the
//!   one `VolumeSweep::for_volume` makes, so no `{volume}` is left in what is
//!   started. A volume in use is in the plan as `held_back` and is not run.
//! - A sweep a holding names is run here and nowhere else: the free sweeps of
//!   the cleanup are [`Ledger::free_sweeps`](crate::domain::holding::Ledger::free_sweeps),
//!   which holds none of these. What is recorded of a sweep run here says
//!   [`SweepPath::Holding`].
//! - A fact that could not be read keeps the holding ([`plan_reclaim`]); the
//!   report says so. A cancel that is raised closes the run: no holding after it
//!   is looked at, and no volume after it is run.
//! - A dry run reads the same facts and decides the same way; the sweeps it
//!   reaches say they would run and start nothing.

use super::Run;
use crate::app::context::App;
use crate::app::error::CleanError;
use crate::app::ports::{
    CleanTools, Cleaner, Clock, ContainerEngine, DiskLedgerProbe, OutputClockReader, Probe,
    ProcessTable, Store, StoreError, WorkspaceFinder, WorkspaceInspector,
};
use crate::domain::cleanup::{KeepAnswer, KeepRelation, Keeps, Standing, SweepRun};
use crate::domain::holding::{
    Action, FactKind, HoldingRoot, ReclaimDecision, ReclaimFacts, Reclaimable, ReclaimableKind,
    plan_reclaim,
};
use crate::domain::ids::HoldingName;
use crate::domain::watch::SweepPath;

/// What `clean` did to one holding: what was decided, and the sweeps that were
/// run, would be run or were refused for it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct HoldingRun {
    /// The holding.
    pub holding: HoldingName,
    /// What [`plan_reclaim`] said of it: why it was kept, or what is reclaimed
    /// (for a container store, the volumes that are run and the ones held back).
    pub decision: ReclaimDecision,
    /// What came of each sweep run for it, in order: for a cache the one, for a
    /// container store one for each volume that was not in use. Empty when it
    /// was kept.
    pub swept: Vec<SweepRun>,
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    H: DiskLedgerProbe,
{
    /// What the keeps in force say of `root`, read now: the declared keeps of
    /// the store and the lines of the settings, the ones in force, how each
    /// stands to the root, and what they add up to. The one reading the reclaim
    /// of a holding, the removal of a work copy and a sweep (of the directory it
    /// frees space on) go by.
    pub(super) async fn keep_of_root(&self, root: &HoldingRoot) -> Result<KeepAnswer, StoreError> {
        let declared = self.ports.store.read(|tx| tx.keeps()).await?;
        let lines = self.settings.cleanup().keep().iter().cloned();
        let keeps = Keeps::new(declared, lines).in_force(self.ports.clock.now());
        let relations = self.ports.probe.keep_relation(root, keeps.all()).await;
        Ok(KeepAnswer::of(KeepRelation::pair_up(
            keeps.all(),
            relations,
        )))
    }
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
    /// The holdings of the ledger that may be reclaimed, one after the other, as
    /// the module doc says.
    ///
    /// # Errors
    ///
    /// [`CleanError::Store`] when the keeps could not be read, or when a hold
    /// for a sweep could not be taken (nothing is held then). What earlier
    /// holdings did stays done and recorded.
    pub(super) async fn holdings(&self, run: &Run) -> Result<Vec<HoldingRun>, CleanError> {
        // A mode that does not inspect reads nothing: no size, no time, no
        // volume, no keep. The sweeps it would reach say so on their own.
        if !run.mode.inspects() {
            return Ok(Vec::new());
        }
        let mut runs = Vec::new();
        for reclaimable in self.settings.ledger().reclaimable() {
            if let Standing::Stop(_) = Standing::of_run(run.cancel.state()) {
                break;
            }
            let facts = self.reclaim_facts(&reclaimable).await?;
            let decision = plan_reclaim(&reclaimable, &facts, self.ports.clock.now());
            let swept = self.reclaim(run, &reclaimable, &decision).await?;
            runs.push(HoldingRun {
                holding: reclaimable.name().clone(),
                decision,
                swept,
            });
        }
        Ok(runs)
    }

    /// What `plan_reclaim` goes by: the facts `reclaimable` needs, read now, and
    /// what the keeps in force say of its root.
    async fn reclaim_facts(
        &self,
        reclaimable: &Reclaimable<'_>,
    ) -> Result<ReclaimFacts, StoreError> {
        let needs = reclaimable.needs();
        let root = reclaimable.root();
        let size = if needs.contains(FactKind::Size) {
            Some(self.ports.probe.measure(root).await)
        } else {
            None
        };
        let last_written = if needs.contains(FactKind::LastWritten) {
            Some(self.ports.probe.last_written(root).await)
        } else {
            None
        };
        let busy = match (needs.contains(FactKind::Busy), reclaimable.kind()) {
            (true, ReclaimableKind::ContainerStore { holding, .. }) => Some(
                self.ports
                    .cleaner
                    .volumes_in_use(holding.engine(), holding.volumes())
                    .await,
            ),
            (true, ReclaimableKind::Cache { .. }) | (false, _) => None,
        };
        let keep = self.keep_of_root(root).await?;
        Ok(ReclaimFacts {
            size,
            last_written,
            busy,
            keep,
        })
    }

    /// The sweeps `decision` says to run, one at a time, each through the gates
    /// of a sweep. Nothing for a holding that is kept.
    async fn reclaim(
        &self,
        run: &Run,
        reclaimable: &Reclaimable<'_>,
        decision: &ReclaimDecision,
    ) -> Result<Vec<SweepRun>, CleanError> {
        let ReclaimDecision::Reclaim(action) = decision else {
            return Ok(Vec::new());
        };
        let path = SweepPath::Holding(reclaimable.name().clone());
        let others = reclaimable.other_roots();
        match (action, reclaimable.kind()) {
            (Action::Sweep(_), ReclaimableKind::Cache { sweep, .. }) => {
                Ok(vec![self.sweep(run, sweep, &path, &others).await?])
            }
            (
                Action::SweepVolumes { volumes, .. },
                ReclaimableKind::ContainerStore { sweep, .. },
            ) => {
                let mut swept = Vec::new();
                for volume in volumes.iter() {
                    if let Standing::Stop(_) = Standing::of_run(run.cancel.state()) {
                        break;
                    }
                    swept.push(
                        self.sweep(run, &sweep.for_volume(volume), &path, &others)
                            .await?,
                    );
                }
                Ok(swept)
            }
            (Action::Sweep(_), ReclaimableKind::ContainerStore { .. })
            | (Action::SweepVolumes { .. }, ReclaimableKind::Cache { .. }) => {
                tracing::error!(
                    holding = %reclaimable.name(),
                    "the plan of a holding does not fit its kind; nothing was run for it"
                );
                Ok(Vec::new())
            }
        }
    }
}
