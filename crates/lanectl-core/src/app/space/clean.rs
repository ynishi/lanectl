//! `clean`: the reclaim of space as a use case of the [`App`], the one entry
//! point of `lanectl clean`, of a disk alert's `do = "clean"` and of a
//! schedule's.
//!
//! ```text
//!   clean(CleanRequest { run, pressure, cancel })
//!        no [space] in the settings ─────────────────> NotSet       (nothing is walked or removed)
//!        Survey { sizes }: SpacePorts::survey(space, sizes)
//!                                     ───────────────> Surveyed     (every occupant in its band, and what is never taken;
//!                                                                    the space of each only when sizes are asked)
//!        otherwise: ProbeDisk::free(the root of the scope)
//!                       could not be read ───────────> FreeUnread
//!                   SpaceSettings::need(free, pressure)
//!                       no recover_above ────────────> NoMark
//!             DryRun:  SpacePorts::plan(space, need) ─> Planned   (the order it would go through, with each band)
//!             Reclaim: SpacePorts::reclaim(space, need, cancel), with
//!                        LeaseClaims (the claims of the live leases), StoreKeeps, QueueHold,
//!                        and the places the last walk found (the FoundCache of the App's space port)
//!                      ──> Reclaimed; recorded in one write (release_and_record):
//!                        SpaceRemoved for each removal, SpaceReclaimed, and NeedUnmet when
//!                        less is free at the end than it was to leave
//! ```
//!
//! # Invariants
//!
//! - This module builds the [`Need`](crate::domain::space::Need), calls the
//!   reclaim and records what it did; every decision is the domain's.
//! - Nothing is reclaimed unless `[space]` is written: there is no mode and no
//!   default scope.
//! - A dry run and a survey remove nothing and record nothing.
//! - A size is shown only by a survey that asks for it: a reclaim and a dry
//!   run measure nothing, and what a removal freed is what the disk says.
//! - A claimed occupant is taken only while the run of its claim is held, and
//!   the hold is taken in the name of [`HOLDER`] by the process lanectl runs as;
//!   when that process cannot be read no hold is taken, so nothing claimed is
//!   removed.
//!
//! # Errors
//!
//! [`CleanError::Space`] when the claims or the keeps could not be read
//! (nothing is removed then), [`CleanError::Name`] when the name of the hold is
//! refused.

use super::bridge::{Borrowed, LeaseClaims, ProbeDisk, QueueHold, StoreKeeps};
use super::ports::{DiskFree, FoundCache, GitFacts, Remove, SpaceIds, Walker};
use super::reclaim::{Plan, SpacePorts, SpaceReport, Survey};
use crate::app::clean_cancel::{CleanCancel, CleanEnd};
use crate::app::context::App;
use crate::app::error::CleanError;
use crate::app::ports::{Clock, Probe, ProcessTable, Store};
use crate::domain::health::Bytes;
use crate::domain::ids::OwnerName;
use crate::domain::inbox::Recorded;
use crate::domain::space::{
    Band, Candidate, Guarded, Irreplaceable, Kind, Location, Pressure, RemovalOutcome, Skip,
    Standing,
};
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;
use crate::domain::worktree::Read;

/// The name a reclaim of space holds the run of a claim under.
pub const HOLDER: &str = "lanectl-clean";

/// What a `clean` is to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanRun {
    /// Take space back for the need.
    Reclaim,
    /// Say what a reclaim would take, and take nothing.
    DryRun,
    /// Show every resource of the scope in its band, and take nothing.
    Survey {
        /// Measure the space each takes too: every file of each is read, so
        /// this is the slow survey.
        sizes: bool,
    },
}

/// What a caller asks of `clean`.
#[derive(Debug, Clone)]
pub struct CleanRequest {
    /// What to do.
    pub run: CleanRun,
    /// How far the reclaim may reach: a warning takes only what is stale or
    /// idle, a critical shortage every band.
    pub pressure: Pressure,
    /// Raised to stop the reclaim before its next removal.
    pub cancel: CleanCancel,
}

/// An occupant as `clean` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct SpaceItem {
    /// Where it is.
    pub location: String,
    /// What it is.
    pub kind: Kind,
    /// Its band: where it stands in the order of deletion.
    pub band: Band,
    /// The space it takes: only in a survey asked for sizes, and only when it
    /// could be read.
    pub size: Option<Bytes>,
    /// Who claims it, when a live lease does.
    pub claimed_by: Option<OwnerName>,
}

impl SpaceItem {
    fn of(candidate: &Candidate, standing: &Standing, size: Option<Bytes>) -> Self {
        Self {
            location: candidate.location().to_string(),
            kind: candidate.occupant().kind(),
            band: candidate.band(),
            size,
            claimed_by: candidate
                .claim()
                .and_then(|id| standing.claim(id))
                .map(|claim| claim.owner().clone()),
        }
    }
}

/// What is never taken, with why.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct GuardedItem {
    /// Where it is.
    pub location: String,
    /// What it is.
    pub kind: Kind,
    /// The space it takes: only in a survey asked for sizes.
    pub size: Option<Bytes>,
    /// Why it cannot be had again.
    pub why: String,
}

impl GuardedItem {
    fn of(guarded: &Guarded, size: Option<Bytes>) -> Self {
        let occupant = guarded.occupant();
        Self {
            location: occupant.location().to_string(),
            kind: occupant.kind(),
            size,
            why: why_of(guarded.why()),
        }
    }
}

/// Why a resource is never taken, in words.
fn why_of(why: Irreplaceable) -> String {
    match why {
        Irreplaceable::Tracked { files } => format!("git tracks {files} files in it"),
        Irreplaceable::TrackedUnread => "could not read which files git tracks in it".to_owned(),
        Irreplaceable::HoldsDenied => "holds a denied place".to_owned(),
        Irreplaceable::HoldsWorkTree => "holds a git work tree".to_owned(),
        Irreplaceable::WorkTreeUnread => {
            "could not read whether it holds a git work tree".to_owned()
        }
    }
}

/// An occupant of the order that was not touched, with why.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct SkippedItem {
    /// Where it is.
    pub location: String,
    /// Why it was not touched.
    pub why: String,
}

fn skipped_of(location: &Location, skip: Skip) -> SkippedItem {
    SkippedItem {
        location: location.to_string(),
        why: match skip {
            Skip::ClaimNotHeld(_) => "claimed by a run that could not be held".to_owned(),
            Skip::Cancelled => "cancelled".to_owned(),
            Skip::NotRegenerable(why) => {
                format!("not regenerable when its turn came: {}", why_of(why))
            }
        },
    }
}

/// A removal and what came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct RemovedItem {
    /// Where it was.
    pub location: String,
    /// What it was.
    pub kind: Kind,
    /// Its band when it was picked.
    pub band: Band,
    /// What the disk says the removal freed; none when that could not be
    /// read.
    pub freed: Option<Bytes>,
    /// What came of the removal.
    pub outcome: RemovalOutcome,
}

/// What a survey found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct SurveyView {
    /// What may be taken, in the order of deletion.
    pub items: Vec<SpaceItem>,
    /// What is never taken.
    pub guarded: Vec<GuardedItem>,
    /// The places that could not be read.
    pub unreadable: Vec<String>,
}

/// What a reclaim would take.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct PlanView {
    /// How far it may reach.
    pub pressure: Pressure,
    /// What is free now.
    pub free: Bytes,
    /// How much is wanted.
    pub need: Bytes,
    /// What it would take, in order: a reclaim stops in it as soon as the
    /// disk has what is wanted, so it may take only the first few.
    pub order: Vec<SpaceItem>,
    /// How many occupants are never taken.
    pub guarded: usize,
    /// The places that could not be read.
    pub unreadable: Vec<String>,
}

/// What a reclaim did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ReclaimView {
    /// How far it might reach.
    pub pressure: Pressure,
    /// What was free before.
    pub free: Bytes,
    /// How much was wanted.
    pub need: Bytes,
    /// The removals, in order.
    pub removed: Vec<RemovedItem>,
    /// The occupants of the order that were not touched.
    pub skipped: Vec<SkippedItem>,
    /// What the disk says was freed; none when it could not be read.
    pub freed: Option<Bytes>,
    /// How much is still short; none when the need is met.
    pub short: Option<Bytes>,
    /// Whether the scope was walked, rather than only the places the last
    /// walk found looked at again.
    pub walked: bool,
    /// The places that could not be read.
    pub unreadable: Vec<String>,
}

/// What `clean` came to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize),
    serde(tag = "outcome", rename_all = "snake_case")
)]
pub enum CleanOutcome {
    /// `[space]` is not written: nothing is reclaimed.
    NotSet,
    /// Neither `space.recover_above` nor a size as the leaving limit of
    /// `[health.disk]` is written: no need can be made.
    NoMark,
    /// The free space of the root could not be read.
    FreeUnread,
    /// A survey.
    Surveyed(SurveyView),
    /// A dry run.
    Planned(PlanView),
    /// A reclaim.
    Reclaimed(ReclaimView),
}

/// What `clean` did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct CleanReport {
    /// When it began.
    pub at: Timestamp,
    /// Whether it went through or was cancelled.
    pub end: CleanEnd,
    /// What it came to.
    pub outcome: CleanOutcome,
}

fn places(unreadable: &[Location]) -> Vec<String> {
    unreadable.iter().map(ToString::to_string).collect()
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    I: SpaceIds,
    P: ProcessTable,
    H: Probe,
    L: Walker + FoundCache + GitFacts + Remove,
{
    /// The reclaim of space: a survey, a dry run or a reclaim, as `request`
    /// says (see the module doc).
    ///
    /// # Errors
    ///
    /// [`CleanError`] when the claims or the keeps could not be read, or the
    /// name of the hold is refused; nothing is removed then.
    pub async fn clean(&self, request: CleanRequest) -> Result<CleanReport, CleanError> {
        let at = self.ports.clock.now();
        let report = |outcome| CleanReport {
            at,
            end: CleanEnd::Finished,
            outcome,
        };
        let Some(space) = self.settings().space() else {
            return Ok(report(CleanOutcome::NotSet));
        };
        let holder = OwnerName::new(HOLDER)?;
        let ports = SpacePorts {
            walker: Borrowed(&self.ports.space),
            git: Borrowed(&self.ports.space),
            remove: Borrowed(&self.ports.space),
            disk: ProbeDisk(&self.ports.probe),
            claims: LeaseClaims::new(&self.ports.store, space),
            keeps: StoreKeeps::new(&self.ports.store, self.settings().cleanup().keep().to_vec()),
            holds: QueueHold::of(self, holder).await,
            ids: Borrowed(&self.ports.ids),
            clock: Borrowed(&self.ports.clock),
            cache: Borrowed(&self.ports.space),
        };
        if let CleanRun::Survey { sizes } = request.run {
            let survey = ports.survey(space, sizes).await?;
            return Ok(report(CleanOutcome::Surveyed(survey_view(&survey))));
        }
        let free = match ports.disk.free(space.scope().root()).await {
            Ok(free) => free,
            Err(error) => {
                tracing::warn!(?error, "the free space could not be read for a clean");
                return Ok(report(CleanOutcome::FreeUnread));
            }
        };
        let Some(need) = space.need(free, request.pressure) else {
            return Ok(report(CleanOutcome::NoMark));
        };
        if request.run == CleanRun::DryRun {
            let plan = ports.plan(space, need).await?;
            return Ok(report(CleanOutcome::Planned(plan_view(&plan, free))));
        }
        let done = ports.reclaim(space, need, &request.cancel).await?;
        let (view, cancelled) = self.record(&done, free, at).await;
        Ok(CleanReport {
            at,
            end: if cancelled {
                CleanEnd::Cancelled
            } else {
                CleanEnd::Finished
            },
            outcome: CleanOutcome::Reclaimed(view),
        })
    }

    /// Records what a reclaim did, in one write: a `SpaceRemoved` for each
    /// removal, the `SpaceReclaimed`, and a `NeedUnmet` when less is free than
    /// it was to leave. `started` is when the clean began, for how long it
    /// took. The view of it, and whether it was cancelled.
    async fn record(
        &self,
        done: &SpaceReport,
        free: Bytes,
        started: Timestamp,
    ) -> (ReclaimView, bool) {
        let now = self.ports.clock.now();
        let need = done.need;
        let removed: Vec<RemovedItem> = done
            .removals
            .iter()
            .map(|removal| RemovedItem {
                location: removal.location().to_string(),
                kind: removal.kind(),
                band: removal.band(),
                freed: removal.freed(),
                outcome: removal.outcome(),
            })
            .collect();
        let mut events: Vec<Recorded> = removed
            .iter()
            .map(|item| {
                Recorded::nobody(WatchEvent::SpaceRemoved {
                    at: now,
                    location: item.location.clone(),
                    kind: item.kind,
                    band: item.band,
                    freed: item.freed,
                    outcome: item.outcome,
                })
            })
            .collect();
        events.push(Recorded::nobody(WatchEvent::SpaceReclaimed {
            at: now,
            pressure: need.pressure(),
            need: need.amount(),
            picked: u32::try_from(done.removals.len()).unwrap_or(u32::MAX),
            freed: done.freed,
            took: Some(now.since(started)),
        }));
        if let Some(short) = done.short {
            events.push(Recorded::nobody(WatchEvent::NeedUnmet {
                at: now,
                pressure: need.pressure(),
                need: need.amount(),
                short,
            }));
        }
        self.release_and_record(Vec::new(), events, &"a reclaim of space")
            .await;
        let cancelled = done.skipped.iter().any(|(_, why)| *why == Skip::Cancelled);
        let view = ReclaimView {
            pressure: need.pressure(),
            free,
            need: need.amount(),
            removed,
            skipped: done
                .skipped
                .iter()
                .map(|(location, why)| skipped_of(location, *why))
                .collect(),
            freed: done.freed,
            short: done.short,
            walked: done.walked,
            unreadable: places(&done.unreadable),
        };
        (view, cancelled)
    }
}

fn survey_view(survey: &Survey) -> SurveyView {
    let size_of = |location: &Location| match survey.sizes.get(location) {
        Some(Read::Got(size)) => Some(*size),
        Some(Read::Failed) | None => None,
    };
    // The order of deletion: the lowest band first, then the oldest, then the
    // place (the order `select` applies).
    let mut candidates: Vec<&Candidate> = survey.assessment.candidates().iter().collect();
    candidates.sort_by_key(|candidate| {
        (
            candidate.band(),
            candidate.occupant().touched(),
            candidate.location().clone(),
        )
    });
    let items: Vec<SpaceItem> = candidates
        .into_iter()
        .map(|candidate| SpaceItem::of(candidate, &survey.standing, size_of(candidate.location())))
        .collect();
    SurveyView {
        items,
        guarded: survey
            .assessment
            .guarded()
            .iter()
            .map(|guarded| GuardedItem::of(guarded, size_of(guarded.occupant().location())))
            .collect(),
        unreadable: places(&survey.unreadable),
    }
}

fn plan_view(plan: &Plan, free: Bytes) -> PlanView {
    let selection = &plan.selection;
    let need = selection.need();
    PlanView {
        pressure: need.pressure(),
        free,
        need: need.amount(),
        order: selection
            .order()
            .iter()
            .map(|candidate| SpaceItem::of(candidate, &plan.standing, None))
            .collect(),
        guarded: plan.guarded.len(),
        unreadable: places(&plan.unreadable),
    }
}
