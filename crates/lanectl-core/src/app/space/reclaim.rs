//! The survey of what holds space, and the reclaim of it for a need.
//!
//! ```text
//!   discover(scope, now)                    what there is to take
//!        cache.load: made for this scope, found_fresh(made, now) ─ walker.present (one look each)
//!             the places still there, some  ──> used: no walk
//!        otherwise ──> walk(scope): walker.walk ─ cache.save(Discovery { made: now, .. })
//!
//!   survey(settings, sizes)                 always a new walk (and the cache made again)
//!        clock.now ─ claims ─ keeps(now) ─ walk ─ Recoverable::as_found ─> Occupant
//!        sizes asked: walker.measure(every occupant)    the slow part, and only here
//!        Assessment::of(occupants, Standing, resources, staleness, now) ──> Survey
//!
//!   plan(settings, need)                    a dry run: discover ─ select ──> Plan, nothing removed
//!
//!   reclaim(settings, need, cancel)
//!        SpaceNeeded
//!        need is nothing ──> Selected (nothing), and nothing is walked
//!        disk.free(root) (before) ─ claims ─ keeps ─ discover
//!        round: Assessment::of(found, not tried yet) ─ select ──> Selected, the order
//!             each in the order:
//!                  cancel raised                  ──> Skipped(Cancelled)
//!                  need.met_at(free now)          ──> stop
//!                  free now could not be read     ──> stop
//!                  a claim on it: holds.hold(claim)
//!                       None                      ──> Skipped(ClaimNotHeld)
//!                       Some(held)                ──> re-check ─ remove ─ holds.release(held)
//!                  otherwise                      ──> re-check ─ remove
//!                  re-check, right before the removal: walker.work_tree_below (when a work tree
//!                       counts for its kind) ─ Recoverable::of_work_tree, then git.tracked ─
//!                       Recoverable::of_tracked; not regenerable ──> Skipped(NotRegenerable)
//!                  disk.free(root) after it ─ Removal::record(.., freed: after less before)
//!             the order used up, not met, and it came from the cache ──> walk, and one more round
//!        cache.save: what was found, less what was removed
//!        disk.free(root) (after) ──> Freed, and NeedUnmet (SpaceEvent::unmet) when short
//!        ──> SpaceReport { need, removals, skipped, guarded, unreadable, freed, short, walked, events }
//! ```
//!
//! # Invariants
//!
//! - Every decision is the domain's: this module reads through the ports,
//!   hands what it read to the domain, and does what the domain chose.
//! - Nothing is measured to choose. The reclaim removes one occupant at a
//!   time in the order of the domain and reads the free space after each; it
//!   stops as soon as the need is met ([`Need::met_at`]). What a removal freed
//!   is what the disk says.
//! - A free space that could not be read stops the reclaim before its next
//!   removal: without it, it cannot be told when to stop.
//! - git is asked, and a work tree below looked for, only of the occupant
//!   about to be removed, right before its removal.
//! - A walk is made only when what the last one found is missing, kept for
//!   another scope, no longer fresh ([`found_fresh`]) or all gone, or when
//!   the places kept are used up and space is still wanted. A survey always
//!   walks.
//! - Nothing a claim is on is removed unless the run of the claim is held for
//!   the removal, and the hold is given back after it.
//! - A need of zero walks nothing and removes nothing.
//!
//! # Errors
//!
//! [`SpaceError`] when the claims or the keeps could not be read: without them
//! it cannot be told what to put last, so nothing is removed.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use super::ports::{
    ClaimSource, Discovery, DiskFree, Found, FoundCache, GitFacts, KeepSource, MarksError, Remove,
    RunHold, SpaceIds, Walker,
};
use crate::app::CleanCancel;
use crate::app::ports::Clock;
use crate::app::settings::SpaceSettings;
use crate::domain::cleanup::CancelState;
use crate::domain::health::Bytes;
use crate::domain::space::{
    Assessment, Candidate, Effect, Guarded, Irreplaceable, Location, Need, Occupant, Recoverable,
    Removal, RemovalOutcome, Scope, Selection, SelectionId, Skip, SpaceEvent, Standing,
    found_fresh, select,
};
use crate::domain::time::Timestamp;
use crate::domain::worktree::Read;

/// Why a reclaim of space did not run.
#[derive(Debug, Error)]
pub enum SpaceError {
    /// The claims or the keeps could not be read.
    #[error(transparent)]
    Marks(#[from] MarksError),
}

/// The ports a reclaim of space runs on.
#[derive(Debug)]
pub struct SpacePorts<W, G, R, D, C, K, H, I, T, F> {
    /// Walks what the scope allows, and looks at what it found.
    pub walker: W,
    /// Reads which files in a resource git tracks.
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
    /// What the last walk found.
    pub cache: F,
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
    /// The space each occupant takes, when the survey was asked for sizes;
    /// empty when it was not.
    pub sizes: BTreeMap<Location, Read<Bytes>>,
    /// When it was made.
    pub at: Timestamp,
}

/// What a reclaim would take: the order of a dry run.
#[derive(Debug, Clone)]
pub struct Plan {
    /// What would be taken, in order, until the need is met.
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
    /// The removals, in order.
    pub removals: Vec<Removal>,
    /// The occupants of the order that were not touched, and why.
    pub skipped: Vec<(Location, Skip)>,
    /// What is never taken, with why.
    pub guarded: Vec<Guarded>,
    /// The places the walk could not read.
    pub unreadable: Vec<Location>,
    /// What the disk says was freed, when it could be read before and after.
    pub freed: Option<Bytes>,
    /// How much was still short at the end; none when the need was met or
    /// the free space could not be read.
    pub short: Option<Bytes>,
    /// Whether a discovery walk was made (not only the places kept).
    pub walked: bool,
    /// Everything that happened, in order.
    pub events: Vec<SpaceEvent>,
}

/// What there is to take, and where it came from.
struct Discovered {
    /// When the walk that found it was made.
    made: Timestamp,
    /// The resources.
    found: Vec<Found>,
    /// The places the walk could not read; none when it came from the cache.
    unreadable: Vec<Location>,
    /// Whether it came from the cache, not a walk made now.
    cached: bool,
}

/// The scope as text, for telling whether what was kept was found in it.
fn scope_text(scope: &Scope) -> String {
    let mut text = scope.root().to_string();
    for rule in scope.rules() {
        let effect = match rule.effect {
            Effect::Allow => "allow",
            Effect::Deny => "deny",
        };
        text.push('\n');
        text.push_str(effect);
        text.push(' ');
        text.push_str(&rule.pattern.to_string());
    }
    text
}

/// The occupants of what a walk found, each as regenerable as the walk can
/// tell.
fn occupants_of(found: &[Found]) -> Vec<Occupant> {
    found
        .iter()
        .map(|found| {
            Occupant::new(
                found.location.clone(),
                found.kind,
                found.touched,
                Recoverable::as_found(found.kind, found.holds_denied, found.holds_work_tree),
            )
        })
        .collect()
}

/// The event of an occupant of `selection` at `location` that was not
/// touched, and the line of the report.
fn skipped(
    selection: SelectionId,
    location: &Location,
    why: Skip,
    events: &mut Vec<SpaceEvent>,
) -> (Location, Skip) {
    events.push(SpaceEvent::Skipped {
        selection,
        location: location.clone(),
        why,
    });
    (location.clone(), why)
}

impl<W, G, R, D, C, K, H, I, T, F> SpacePorts<W, G, R, D, C, K, H, I, T, F>
where
    W: Walker,
    C: ClaimSource,
    K: KeepSource,
    T: Clock,
    F: FoundCache,
{
    /// What holds space in the scope of `settings`, sorted into what may be
    /// taken (each in its band) and what never is, from a new walk; with
    /// `sizes`, the space each takes too, which reads every file of each. It
    /// removes nothing.
    ///
    /// # Errors
    ///
    /// [`SpaceError::Marks`] when the claims or the keeps could not be read.
    pub async fn survey(
        &self,
        settings: &SpaceSettings,
        sizes: bool,
    ) -> Result<Survey, SpaceError> {
        let now = self.clock.now();
        let standing = self.standing(now).await?;
        let discovered = self.walk(settings.scope(), now).await;
        let occupants = occupants_of(&discovered.found);
        let sizes = if sizes {
            let places: Vec<Location> = occupants
                .iter()
                .map(|occupant| occupant.location().clone())
                .collect();
            let measured = self.walker.measure(settings.scope(), places.clone()).await;
            places.into_iter().zip(measured).collect()
        } else {
            BTreeMap::new()
        };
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
            unreadable: discovered.unreadable,
            sizes,
            at: now,
        })
    }

    /// What a reclaim for `need` would take, in the order of deletion, and
    /// nothing removed: the order a dry run shows. The reclaim stops in it
    /// as soon as the need is met. A need of zero walks nothing.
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
        let now = self.clock.now();
        let standing = self.standing(now).await?;
        let discovered = self.discover(settings.scope(), now).await;
        let (candidates, guarded) = Assessment::of(
            occupants_of(&discovered.found),
            &standing,
            settings.resources(),
            settings.staleness(),
            now,
        )
        .into_parts();
        Ok(Plan {
            selection: select(selection_id, need, candidates),
            standing,
            guarded,
            unreadable: discovered.unreadable,
        })
    }

    /// The claims and the keeps in force at `now`.
    async fn standing(&self, now: Timestamp) -> Result<Standing, SpaceError> {
        let claims = self.claims.claims().await?;
        let keeps = self.keeps.keeps(now).await?;
        Ok(Standing::new(claims, keeps))
    }

    /// What there is to take in `scope` at `now`: what the last walk found,
    /// when it was made for this scope and is fresh, less the places no
    /// longer there (one look each); a new walk when that leaves nothing.
    async fn discover(&self, scope: &Scope, now: Timestamp) -> Discovered {
        let text = scope_text(scope);
        if let Some(kept) = self.cache.load().await
            && kept.scope == text
            && found_fresh(kept.made, now)
        {
            let places: Vec<Location> = kept
                .found
                .iter()
                .map(|found| found.location.clone())
                .collect();
            let there = self.walker.present(places).await;
            let before = kept.found.len();
            let found: Vec<Found> = kept
                .found
                .into_iter()
                .zip(there)
                .filter_map(|(found, there)| there.then_some(found))
                .collect();
            if !found.is_empty() {
                if found.len() != before {
                    self.cache
                        .save(&Discovery {
                            made: kept.made,
                            scope: text,
                            found: found.clone(),
                        })
                        .await;
                }
                return Discovered {
                    made: kept.made,
                    found,
                    unreadable: Vec::new(),
                    cached: true,
                };
            }
        }
        self.walk(scope, now).await
    }

    /// A new discovery walk of `scope`, kept for the reclaims after it.
    async fn walk(&self, scope: &Scope, now: Timestamp) -> Discovered {
        let walked = self.walker.walk(scope).await;
        self.cache
            .save(&Discovery {
                made: now,
                scope: scope_text(scope),
                found: walked.found.clone(),
            })
            .await;
        Discovered {
            made: now,
            found: walked.found,
            unreadable: walked.unreadable,
            cached: false,
        }
    }
}

impl<W, G, R, D, C, K, H, I, T, F> SpacePorts<W, G, R, D, C, K, H, I, T, F>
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
    F: FoundCache,
{
    /// Frees space for `need` in the scope of `settings`: the order of
    /// deletion of what there is to take, each removed in turn (a claimed
    /// occupant only while the run of its claim is held) until the disk says
    /// the need is met. `cancel` stops it before the next removal.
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
        if need.is_nothing() {
            let selection = select(self.ids.selection_id(), need, Vec::new());
            events.push(SpaceEvent::selected(&selection));
            return Ok(SpaceReport {
                need,
                removals: Vec::new(),
                skipped: Vec::new(),
                guarded: Vec::new(),
                unreadable: Vec::new(),
                freed: None,
                short: None,
                walked: false,
                events,
            });
        }
        let scope = settings.scope();
        let root = scope.root().clone();
        let before = self.free_at(&root).await;
        let now = self.clock.now();
        let standing = self.standing(now).await?;
        let mut discovered = self.discover(scope, now).await;
        let mut walked = !discovered.cached;

        let mut free = before;
        let mut tried: BTreeSet<Location> = BTreeSet::new();
        let mut gone: BTreeSet<Location> = BTreeSet::new();
        let mut removals = Vec::new();
        let mut skips = Vec::new();
        let mut guarded: Vec<Guarded>;
        let mut unreadable = Vec::new();
        let mut last_selection: SelectionId;
        loop {
            unreadable.extend(discovered.unreadable.iter().cloned());
            let left: Vec<Found> = discovered
                .found
                .iter()
                .filter(|found| !tried.contains(&found.location))
                .cloned()
                .collect();
            let (candidates, guarded_now) = Assessment::of(
                occupants_of(&left),
                &standing,
                settings.resources(),
                settings.staleness(),
                now,
            )
            .into_parts();
            guarded = guarded_now;
            let selection = select(self.ids.selection_id(), need, candidates);
            events.push(SpaceEvent::selected(&selection));
            last_selection = selection.id();
            let mut ended = false;
            for candidate in selection.order() {
                let location = candidate.location();
                if cancel.state() == CancelState::Raised {
                    ended = true;
                    skips.push(skipped(
                        selection.id(),
                        location,
                        Skip::Cancelled,
                        &mut events,
                    ));
                    continue;
                }
                match free {
                    Some(now_free) if need.met_at(now_free) => {
                        ended = true;
                        break;
                    }
                    Some(_) => {}
                    None => {
                        tracing::warn!("the free space could not be read: the reclaim stops");
                        ended = true;
                        break;
                    }
                }
                tried.insert(location.clone());
                let outcome = match self.take(candidate, &standing).await {
                    Ok(outcome) => outcome,
                    Err(why) => {
                        skips.push(skipped(selection.id(), location, why, &mut events));
                        continue;
                    }
                };
                let after = self.free_at(&root).await;
                let freed = match (free, after) {
                    (Some(was), Some(is)) => Some(Bytes::new(is.get().saturating_sub(was.get()))),
                    _ => None,
                };
                free = after;
                if matches!(outcome, RemovalOutcome::Removed | RemovalOutcome::Absent) {
                    gone.insert(location.clone());
                }
                let (removal, event) = Removal::record(
                    self.ids.removal_id(),
                    selection.id(),
                    candidate,
                    outcome,
                    freed,
                );
                removals.push(removal);
                events.push(event);
            }
            let enough = free.is_none_or(|free| need.met_at(free));
            if ended || walked || enough {
                break;
            }
            // The places kept are used up and space is still wanted: what
            // was made since the walk they came from is looked for.
            discovered = self.walk(scope, now).await;
            walked = true;
        }
        if !gone.is_empty() {
            let found: Vec<Found> = discovered
                .found
                .into_iter()
                .filter(|found| !gone.contains(&found.location))
                .collect();
            self.cache
                .save(&Discovery {
                    made: discovered.made,
                    scope: scope_text(scope),
                    found,
                })
                .await;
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
        let short = after.and_then(|after| need.short_after(after));
        if let Some(after) = after
            && let Some(unmet) = SpaceEvent::unmet(last_selection, &need, after)
        {
            events.push(unmet);
        }
        Ok(SpaceReport {
            need,
            removals,
            skipped: skips,
            guarded,
            unreadable,
            freed,
            short,
            walked,
            events,
        })
    }

    /// Removes `candidate`, a claimed one only while the run of its claim is
    /// held, after it is looked at again; why it was not touched when it was
    /// not.
    async fn take(
        &self,
        candidate: &Candidate,
        standing: &Standing,
    ) -> Result<RemovalOutcome, Skip> {
        let Some(claim_id) = candidate.claim() else {
            if let Some(why) = self.recheck(candidate).await {
                return Err(Skip::NotRegenerable(why));
            }
            return Ok(self.remove.remove(candidate.occupant()).await);
        };
        let held = match standing.claim(claim_id) {
            Some(claim) => self.holds.hold(claim).await,
            None => None,
        };
        let Some(held) = held else {
            return Err(Skip::ClaimNotHeld(claim_id));
        };
        if let Some(why) = self.recheck(candidate).await {
            self.holds.release(held).await;
            return Err(Skip::NotRegenerable(why));
        }
        let outcome = self.remove.remove(candidate.occupant()).await;
        self.holds.release(held).await;
        Ok(outcome)
    }

    /// Why `candidate` is not regenerable, looked at right before its
    /// removal: a git work tree below it (when that counts for its kind),
    /// then the files git tracks in it (which may have been added since the
    /// walk); `None` when it still is.
    async fn recheck(&self, candidate: &Candidate) -> Option<Irreplaceable> {
        let kind = candidate.occupant().kind();
        let location = candidate.location();
        if Recoverable::work_tree_counts(kind)
            && let Recoverable::Irreplaceable(why) =
                Recoverable::of_work_tree(kind, self.walker.work_tree_below(location).await)
        {
            return Some(why);
        }
        match Recoverable::of_tracked(self.git.tracked(location).await) {
            Recoverable::Irreplaceable(why) => Some(why),
            Recoverable::Regenerable => None,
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
