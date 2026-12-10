//! The ports of the reclaim of space answered by what the application already
//! has: the probe for the free space, the store for the claims, and the queue
//! for the hold of a claimed run.
//!
//! ```text
//!   ProbeDisk(&probe)              DiskFree  ── Probe::disk_free (one statfs) ──> Reading::DiskFree { free }
//!   QueueHold { app, holder, process }
//!                                  RunHold   ── App::hold_group(On, WorkspaceGroup::alone(claim.run)) ──> Cleaning
//!                                            ── App::release_and_record([cleaning])
//!   LeaseClaims { store, space }   ClaimSource ── Store::read(active leases, the job of each) ──>
//!                                            Claim::of_run(id of the lease, its holder, its job's workspace,
//!                                                          SpaceSettings::claimed_by(its class), granted_at)
//!   Borrowed(&port)                the port of the App, lent: Walker, FoundCache, GitFacts, Remove, SpaceIds, Clock
//! ```
//!
//! # Invariants
//!
//! - Each bridge only carries a value from one port to the other; whether a
//!   group may be held stays the decision of the queue.
//! - A claim is not stored: it is made again from the live leases each time it
//!   is asked for, so it begins with a lease's grant and ends with its end,
//!   whatever ends it (a release, a failure, a cancel, an expiry), and there is
//!   no second record of it to fall out of step. No `Claimed` or `Released`
//!   event is recorded: the job's own events say when its lease began and
//!   ended.

use thiserror::Error;

use super::ports::{
    ClaimSource, Discovery, DiskFree, DiskFreeError, FoundCache, GitFacts, MarksError, Remove,
    RunHold, SpaceIds, Walked, Walker,
};
use crate::app::context::App;
use crate::app::ports::{Clock, Probe, ProcessTable, Store};
use crate::app::settings::SpaceSettings;
use crate::domain::cleanup::{CleanMode, WorkspaceGroup};
use crate::domain::health::{Bytes, Reading};
use crate::domain::ids::OwnerName;
use crate::domain::lease::Lease;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{Cleaning, HoldDecision};
use crate::domain::space::{
    Claim, ClaimId, Deletable, Location, Read, RemovalId, RemovalOutcome, Scope, SelectionId,
};
use crate::domain::time::{Span, Timestamp};

/// A port of the [`App`], lent to the reclaim of space for one call.
#[derive(Debug)]
pub struct Borrowed<'a, T>(pub &'a T);

impl<T: Walker> Walker for Borrowed<'_, T> {
    async fn walk(&self, scope: &Scope) -> Walked {
        self.0.walk(scope).await
    }

    async fn present(&self, places: Vec<Location>) -> Vec<bool> {
        self.0.present(places).await
    }

    async fn work_tree_below(&self, at: &Location) -> Read<bool> {
        self.0.work_tree_below(at).await
    }

    async fn measure(&self, scope: &Scope, places: Vec<Location>) -> Vec<Read<Bytes>> {
        self.0.measure(scope, places).await
    }
}

impl<T: FoundCache> FoundCache for Borrowed<'_, T> {
    async fn load(&self) -> Option<Discovery> {
        self.0.load().await
    }

    async fn save(&self, discovery: &Discovery) {
        self.0.save(discovery).await;
    }
}

impl<T: GitFacts> GitFacts for Borrowed<'_, T> {
    async fn tracked(&self, at: &Location) -> Read<u32> {
        self.0.tracked(at).await
    }
}

impl<T: Remove> Remove for Borrowed<'_, T> {
    async fn remove(&self, target: &Deletable) -> RemovalOutcome {
        self.0.remove(target).await
    }
}

impl<T: SpaceIds> SpaceIds for Borrowed<'_, T> {
    fn selection_id(&self) -> SelectionId {
        self.0.selection_id()
    }

    fn removal_id(&self) -> RemovalId {
        self.0.removal_id()
    }

    fn claim_id(&self) -> ClaimId {
        self.0.claim_id()
    }
}

impl<T: Clock> Clock for Borrowed<'_, T> {
    fn now(&self) -> Timestamp {
        self.0.now()
    }

    fn steady_now(&self) -> Timestamp {
        self.0.steady_now()
    }

    async fn sleep(&self, span: Span) {
        self.0.sleep(span).await;
    }
}

/// The claims of the live leases: each claims its own workspace and the fixed
/// places of the resources `[space.claims]` names for its class.
#[derive(Debug)]
pub struct LeaseClaims<'a, S> {
    store: &'a S,
    space: &'a SpaceSettings,
}

impl<'a, S> LeaseClaims<'a, S> {
    /// The claims of the leases of `store`, by the resources of `space`.
    pub const fn new(store: &'a S, space: &'a SpaceSettings) -> Self {
        Self { store, space }
    }
}

impl<S: Store> ClaimSource for LeaseClaims<'_, S> {
    async fn claims(&self) -> Result<Vec<Claim>, MarksError> {
        let runs = self
            .store
            .read(|tx| {
                let mut runs = Vec::new();
                for lease in tx.active_leases()? {
                    let Lease::Active(active) = lease else {
                        continue;
                    };
                    let Some(job) = tx.job(active.job())? else {
                        continue;
                    };
                    runs.push((active, job));
                }
                Ok(runs)
            })
            .await
            .map_err(|error| MarksError {
                what: "claims",
                source: Box::new(error),
            })?;
        Ok(runs
            .into_iter()
            .map(|(lease, job)| {
                Claim::of_run(
                    ClaimId::new(lease.id().as_uuid()),
                    lease.holder().name().clone(),
                    job.workspace().clone(),
                    &self.space.claimed_by(lease.class()),
                    lease.granted_at(),
                )
            })
            .collect())
    }
}

/// The probe gave a reading of another resource than the disk.
#[derive(Debug, Error)]
#[error("the probe gave a reading that is not of free disk space")]
struct NotADiskReading;

/// The free space, read by the probe.
#[derive(Debug)]
pub struct ProbeDisk<'a, P>(pub &'a P);

impl<P: Probe> DiskFree for ProbeDisk<'_, P> {
    async fn free(&self, at: &Location) -> Result<Bytes, DiskFreeError> {
        match self.0.disk_free(at.as_path()).await {
            Ok(Reading::DiskFree { free, .. }) => Ok(free),
            Ok(_) => Err(DiskFreeError {
                at: at.clone(),
                source: Box::new(NotADiskReading),
            }),
            Err(error) => Err(DiskFreeError {
                at: at.clone(),
                source: Box::new(error),
            }),
        }
    }
}

/// The hold of a claimed run in the queue, taken in the name of `holder` by
/// the process lanectl runs as.
pub struct QueueHold<'a, S, C, I, P, R, G, W, H, L, K> {
    app: &'a App<S, C, I, P, R, G, W, H, L, K>,
    holder: OwnerName,
    /// The process lanectl runs as; none when it could not be read, and then
    /// no hold is taken.
    process: Option<ProcessIdentity>,
}

impl<'a, S, C, I, P: ProcessTable, R, G, W, H, L, K> QueueHold<'a, S, C, I, P, R, G, W, H, L, K> {
    /// The hold of `app`'s queue in the name of `holder`. When the process
    /// lanectl runs as cannot be read, no hold can be taken in its name, and
    /// every hold is refused.
    pub async fn of(app: &'a App<S, C, I, P, R, G, W, H, L, K>, holder: OwnerName) -> Self {
        let process = app.own_process().await.identity();
        if process.is_none() {
            tracing::warn!("the own process could not be read: no claimed run can be held");
        }
        Self {
            app,
            holder,
            process,
        }
    }
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K> RunHold
    for QueueHold<'_, S, C, I, P, R, G, W, H, L, K>
{
    type Held = Cleaning;

    async fn hold(&self, claim: &Claim) -> Option<Cleaning> {
        let process = self.process?;
        let group = WorkspaceGroup::alone(claim.run().clone());
        match self
            .app
            .hold_group(CleanMode::On, group, self.holder.clone(), process)
            .await
        {
            Ok((HoldDecision::Held(cleaning), _)) => Some(cleaning),
            Ok((HoldDecision::InUse(_), _)) => None,
            Err(error) => {
                tracing::warn!(?error, "the run of a claim could not be held");
                None
            }
        }
    }

    async fn release(&self, held: Cleaning) {
        self.app
            .release_and_record(vec![held], Vec::new(), &"a reclaim of space")
            .await;
    }
}
