//! The survey of what holds space, and the reclaim of it for a need.
//!
//! ```text
//!   survey(settings)
//!        clock.now ─ claims ─ keeps(now) ─ walker.walk(scope)
//!        each Found: git_state when its kind is git work ─> Recoverable::of ─> Occupant
//!        Assessment::of(occupants, Standing, resources, staleness, now) ──> Survey
//!
//!   plan(settings, need)              a dry run: survey ─ select ──> Plan, nothing removed
//!
//!   reclaim(settings, need, cancel)
//!        SpaceNeeded
//!        need is nothing ──> select(.., []) ──> Selected (nothing), and nothing is walked
//!        disk.free(root) (before) ─ survey ─ select(id, need, candidates) ──> Selected [, NeedUnmet]
//!        each picked, in order:
//!             cancel raised              ──> Skipped(Cancelled)
//!             a claim on it: holds.hold(claim)
//!                  None                  ──> Skipped(ClaimNotHeld)
//!                  Some(held)            ──> re-check ─ remove ─ holds.release(held)
//!             otherwise                  ──> re-check ─ remove
//!             re-check: git work is read and judged again right before it is removed;
//!                  now irreplaceable     ──> Skipped(NoLongerRecoverable) (the hold given back)
//!             Removal::record            ──> Removed | PartlyRemoved | RemoveFailed
//!        disk.free(root) (after) ──> Freed
//!        ──> SpaceReport { need, selection, removals, skipped, guarded, unreadable, freed, events }
//! ```
//!
//! # Invariants
//!
//! - Every decision is the domain's: this module reads through the ports,
//!   hands what it read to the domain, and does what the domain chose.
//! - Nothing a claim is on is removed unless the run of the claim is held for
//!   the removal, and the hold is given back after it.
//! - A need of zero walks nothing and removes nothing.
//! - A free space that could not be read is a warning and no `Freed` event;
//!   it does not stop the reclaim.
//!
//! # Errors
//!
//! [`SpaceError`] when the claims or the keeps could not be read: without them
//! it cannot be told what to put last, so nothing is removed.

use thiserror::Error;

use super::ports::{
    ClaimSource, DiskFree, GitFacts, KeepSource, MarksError, Remove, RunHold, SpaceIds, Walker,
};
use crate::app::CleanCancel;
use crate::app::ports::Clock;
use crate::app::settings::SpaceSettings;
use crate::domain::cleanup::CancelState;
use crate::domain::health::Bytes;
use crate::domain::space::{
    Assessment, Candidate, Guarded, Irreplaceable, Location, Need, Occupant, Origin, Recoverable,
    Removal, Selection, Skip, SpaceEvent, Standing, select,
};
use crate::domain::time::Timestamp;

/// Why a reclaim of space did not run.
#[derive(Debug, Error)]
pub enum SpaceError {
    /// The claims or the keeps could not be read.
    #[error(transparent)]
    Marks(#[from] MarksError),
}

/// The ports a reclaim of space runs on.
#[derive(Debug)]
pub struct SpacePorts<W, G, R, D, C, K, H, I, T> {
    /// Walks what the scope allows.
    pub walker: W,
    /// Reads what git says of a work tree.
    pub git: G,
    /// Removes an occupant.
    pub remove: R,
    /// Reads the free space of a volume.
    pub disk: D,
    /// The claims of lanes' runs.
    pub claims: C,
    /// The keeps in force.
    pub keeps: K,
    /// Holds the run of a claim.
    pub holds: H,
    /// Fresh ids.
    pub ids: I,
    /// The time now.
    pub clock: T,
}

/// What a survey found.
#[derive(Debug, Clone)]
pub struct Survey {
    /// What may be taken, each in its band, and what never is.
    pub assessment: Assessment,
    /// The claims and keeps it was made with.
    pub standing: Standing,
    /// The places that could not be read.
    pub unreadable: Vec<Location>,
    /// When it was made.
    pub at: Timestamp,
}

/// What a reclaim would take: the selection of a dry run.
#[derive(Debug, Clone)]
pub struct Plan {
    /// What would be taken, in order.
    pub selection: Selection,
    /// The claims and keeps it was made with.
    pub standing: Standing,
    /// What is never taken, with why.
    pub guarded: Vec<Guarded>,
    /// The places the walk could not read.
    pub unreadable: Vec<Location>,
}

/// What a reclaim of space did.
#[derive(Debug, Clone)]
pub struct SpaceReport {
    /// What was wanted.
    pub need: Need,
    /// What was chosen.
    pub selection: Selection,
    /// The removals, in order.
    pub removals: Vec<Removal>,
    /// The picked occupants that were not touched, and why.
    pub skipped: Vec<(Location, Skip)>,
    /// What is never taken, with why.
    pub guarded: Vec<Guarded>,
    /// The places the walk could not read.
    pub unreadable: Vec<Location>,
    /// What the disk says was freed, when it could be read before and after.
    pub freed: Option<Bytes>,
    /// Everything that happened, in order.
    pub events: Vec<SpaceEvent>,
}

impl<W, G, R, D, C, K, H, I, T> SpacePorts<W, G, R, D, C, K, H, I, T>
where
    W: Walker,
    G: GitFacts,
    C: ClaimSource,
    K: KeepSource,
    T: Clock,
{
    /// What holds space in the scope of `settings`, sorted into what may be
    /// taken (each in its band) and what never is. It removes nothing.
    ///
    /// # Errors
    ///
    /// [`SpaceError::Marks`] when the claims or the keeps could not be read.
    pub async fn survey(&self, settings: &SpaceSettings) -> Result<Survey, SpaceError> {
        let now = self.clock.now();
        let claims = self.claims.claims().await?;
        let keeps = self.keeps.keeps(now).await?;
        let walked = self.walker.walk(settings.scope()).await;
        let mut occupants = Vec::with_capacity(walked.found.len());
        for found in walked.found {
            let git = if found.holds_denied || found.kind.origin() != Origin::GitWork {
                None
            } else {
                Some(self.git.git_state(&found.location).await)
            };
            let recoverable = Recoverable::of(
                found.kind,
                found.allowance,
                found.holds_denied,
                git.as_ref(),
            );
            occupants.push(Occupant::new(
                found.location,
                found.kind,
                found.size,
                found.touched,
                recoverable,
            ));
        }
        let standing = Standing::new(claims, keeps);
        let assessment = Assessment::of(
            occupants,
            &standing,
            settings.resources(),
            settings.staleness(),
            now,
        );
        Ok(Survey {
            assessment,
            standing,
            unreadable: walked.unreadable,
            at: now,
        })
    }

    /// What a reclaim for `need` would take, in the order of deletion, and
    /// nothing removed: the selection a dry run shows. A need of zero walks
    /// nothing.
    ///
    /// # Errors
    ///
    /// [`SpaceError::Marks`] when the claims or the keeps could not be read.
    pub async fn plan(&self, settings: &SpaceSettings, need: Need) -> Result<Plan, SpaceError>
    where
        I: SpaceIds,
    {
        let selection_id = self.ids.selection_id();
        if need.is_nothing() {
            return Ok(Plan {
                selection: select(selection_id, need, Vec::new()),
                standing: Standing::default(),
                guarded: Vec::new(),
                unreadable: Vec::new(),
            });
        }
        let Survey {
            assessment,
            standing,
            unreadable,
            ..
        } = self.survey(settings).await?;
        let (candidates, guarded) = assessment.into_parts();
        Ok(Plan {
            selection: select(selection_id, need, candidates),
            standing,
            guarded,
            unreadable,
        })
    }
}

impl<W, G, R, D, C, K, H, I, T> SpacePorts<W, G, R, D, C, K, H, I, T>
where
    W: Walker,
    G: GitFacts,
    R: Remove,
    D: DiskFree,
    C: ClaimSource,
    K: KeepSource,
    H: RunHold,
    I: SpaceIds,
    T: Clock,
{
    /// Frees space for `need` in the scope of `settings`: survey, select in
    /// the order of deletion, remove what was picked (a claimed occupant only
    /// while the run of its claim is held), and measure what the disk freed.
    /// `cancel` stops it before the next removal.
    ///
    /// # Errors
    ///
    /// [`SpaceError::Marks`] when the claims or the keeps could not be read;
    /// nothing is removed then.
    pub async fn reclaim(
        &self,
        settings: &SpaceSettings,
        need: Need,
        cancel: &CleanCancel,
    ) -> Result<SpaceReport, SpaceError> {
        let mut events = vec![SpaceEvent::needed(need)];
        let selection_id = self.ids.selection_id();
        if need.is_nothing() {
            let selection = select(selection_id, need, Vec::new());
            events.extend(SpaceEvent::selected(&selection));
            return Ok(SpaceReport {
                need,
                selection,
                removals: Vec::new(),
                skipped: Vec::new(),
                guarded: Vec::new(),
                unreadable: Vec::new(),
                freed: None,
                events,
            });
        }
        let root = settings.scope().root().clone();
        let before = self.free_at(&root).await;
        let Survey {
            assessment,
            standing,
            unreadable,
            ..
        } = self.survey(settings).await?;
        let (candidates, guarded) = assessment.into_parts();
        let selection = select(selection_id, need, candidates);
        events.extend(SpaceEvent::selected(&selection));

        let mut removals = Vec::new();
        let mut skipped = Vec::new();
        for candidate in selection.picked() {
            let skip = |why: Skip, events: &mut Vec<SpaceEvent>| {
                events.push(SpaceEvent::Skipped {
                    selection: selection.id(),
                    location: candidate.location().clone(),
                    why,
                });
                (candidate.location().clone(), why)
            };
            if cancel.state() == CancelState::Raised {
                skipped.push(skip(Skip::Cancelled, &mut events));
                continue;
            }
            let outcome = match candidate.claim() {
                None => {
                    if let Some(why) = self.no_longer_recoverable(candidate).await {
                        skipped.push(skip(Skip::NoLongerRecoverable(why), &mut events));
                        continue;
                    }
                    self.remove.remove(candidate.occupant()).await
                }
                Some(claim_id) => {
                    let held = match standing.claim(claim_id) {
                        Some(claim) => self.holds.hold(claim).await,
                        None => None,
                    };
                    let Some(held) = held else {
                        skipped.push(skip(Skip::ClaimNotHeld(claim_id), &mut events));
                        continue;
                    };
                    if let Some(why) = self.no_longer_recoverable(candidate).await {
                        self.holds.release(held).await;
                        skipped.push(skip(Skip::NoLongerRecoverable(why), &mut events));
                        continue;
                    }
                    let outcome = self.remove.remove(candidate.occupant()).await;
                    self.holds.release(held).await;
                    outcome
                }
            };
            let (removal, event) =
                Removal::record(self.ids.removal_id(), selection.id(), candidate, outcome);
            removals.push(removal);
            events.push(event);
        }

        let after = self.free_at(&root).await;
        let freed = match (before, after) {
            (Some(before), Some(after)) => {
                let event = SpaceEvent::freed(before, after);
                let freed = match &event {
                    SpaceEvent::Freed { freed, .. } => Some(*freed),
                    _ => None,
                };
                events.push(event);
                freed
            }
            _ => None,
        };
        Ok(SpaceReport {
            need,
            selection,
            removals,
            skipped,
            guarded,
            unreadable,
            freed,
            events,
        })
    }

    /// Why git work picked by the survey can no longer be had again, judged
    /// again right before its removal (a change, a commit or a stash may have
    /// come since); `None` when it still can, or when it is not git work.
    async fn no_longer_recoverable(&self, candidate: &Candidate) -> Option<Irreplaceable> {
        if candidate.occupant().kind().origin() != Origin::GitWork {
            return None;
        }
        match self.git.git_state(candidate.location()).await.judge() {
            Recoverable::Irreplaceable(why) => Some(why),
            Recoverable::Regenerable | Recoverable::Restorable | Recoverable::Released => None,
        }
    }

    /// The free space of the volume of `at`, or `None` with a warning when it
    /// could not be read.
    async fn free_at(&self, at: &Location) -> Option<Bytes> {
        match self.disk.free(at).await {
            Ok(free) => Some(free),
            Err(error) => {
                tracing::warn!(?error, "the free space could not be read for a reclaim");
                None
            }
        }
    }
}
