//! `guard_tick`: one round of the guard, which reads the process table, finds
//! the build entries that no lease covers, follows each as a sighting, counts
//! the builds that run below each lease and, in the mode `enforce`, asks the
//! builds that stay outside a lease to stop.
//!
//! ```text
//!   1. Store::read     owners to observe, known workspaces, live sightings, and the last
//!                      sighting of each root that a live sighting below a stray remembers
//!   2. no transaction  observe the owners   ProcessTable::list ── classify_all (once)
//!                                           ProcessTable::locate(Classified::to_locate(), known workspaces) ── Whereabouts
//!                                           (the judging's Location is Whereabouts::location(), derived once)
//!   3. Store::write    reap ─> judge (on the reaped Queue and the holders of its holds) ─> lease_loads + LeaseLoad::observe
//!                      ─> Descent::of (the scope, the queue's owners, the sightings of stage 1): the processes
//!                         below a stray that are strays too
//!                      ─> Sighting::step for every process with a live sighting, a Stray verdict or
//!                         that is one of the processes below a stray
//!                      ─> store the sightings (a StopPending among them), the loads and the events
//!                      ─> forget the ended sightings beyond the newest KEPT_CLEARED_SIGHTINGS
//!                         and the loads of leases that are no longer active
//!                      ─> carry out of the transaction the Stop(kind) that each step returned
//!   4. no transaction  ProcessStopper::stop(process, kind) for each Stop that THIS round's step returned
//!                      (a stored StopPending is never looked at to decide what to send)
//!   5. Store::write    Sighting::stop_answered(outcome) for each answer ─> store the sighting and the event
//!
//!   the listing could not be read:  Sighting::step(.., TableUnreadable) for every live sighting
//!   mode off:                       no listing; Sighting::switch_off for every live sighting, once
//! ```
//!
//! # Invariants
//!
//! - A process is never looked at inside a transaction: the listing and the
//!   working directories are read between the read and the write, as the owners
//!   are (see the `reclaim` module).
//! - The listing is classified once. [`judge`], the loads and the choice of
//!   the processes to locate take that one result.
//! - The judgement is made against the queue reaped in the write transaction,
//!   not the one of the read: a lease that was granted between the two is
//!   honoured, and one that has just expired covers nothing. A lease returned
//!   between the two is not in the queue, so a build below it is a stray, which
//!   is right. The decision to stop is made in that same transaction (R-G7), on
//!   that same queue.
//! - What a cleaning runs is covered like what a lease's holder runs (rule
//!   R-U13): [`judge`] is given the holders of the holds of that same reaped
//!   queue ([`Queue::cleaning_holders`](crate::domain::queue::Queue::cleaning_holders)),
//!   and a heavy process below one is covered by the cleaning, in every mode.
//!   It makes no sighting and is never asked to stop (a sighting it already
//!   had ends as covered later, as for a lease), and a hold whose holder is
//!   gone or whose time is up was ended by the reap of the same transaction, so
//!   it covers nothing. This use case does not look at what covers a process:
//!   it passes the holders and stores what the steps return.
//! - What is below a stray is decided by [`Descent::of`] and nowhere else, on
//!   the reaped queue of the round and the sightings as they stood at the read:
//!   this use case hands it what it was given (the scope of the settings
//!   included) and passes each [`BelowTarget`] on as a subject made by
//!   [`Subject::below`] and the observation the target carries. It chooses no
//!   verdict and does not look at the class of a process to tell it. A process
//!   below a stray has one sighting, like any other, and the stopper is asked
//!   about one process at a time, as for any stray. With the scope `process`
//!   there is no target, and a sighting made below a stray ends, as no longer
//!   judged, at the next round.
//! - The working directory is read once per process and round: the answer of
//!   `locate` is what [`judge`] reads (as a [`Location`], derived by
//!   [`Whereabouts::location`]) and what a new sighting records as its
//!   [`Place`]. A sighting keeps the place of the round that first saw it and
//!   no later round replaces it, so the record says where the process was when
//!   it was found, not where it has moved to.
//! - A build that runs in a workspace first used between the read and the
//!   write is not located inside it, so one round can see it as a stray. It is
//!   a suspected sighting at most: a sighting is dropped by any round that does
//!   not find a stray, and `guard.confirm_after` is at least two rounds, so the
//!   next round, which knows the workspace, clears it before it is flagged.
//! - Only what changed is written: a sighting that a step leaves as it was
//!   is not stored again, and a round that found nothing writes no sighting.
//! - What is kept is bounded. A round that reads the listing ends its write
//!   transaction by deleting the sightings that ended beyond the newest
//!   [`KEPT_CLEARED_SIGHTINGS`], and the loads of the leases that are no longer
//!   active (`status` shows a load only for an active lease). A sighting that
//!   is still followed is never deleted this way, and neither is the load of
//!   an active lease. Rounds that do not read the listing (mode `off`, an
//!   unreadable table) delete nothing.
//! - Whether a process is asked to stop is decided by [`Sighting::step`] and
//!   nowhere else, and what an answer means by [`Sighting::stop_answered`]
//!   alone. Stage 4 sends only what stage 3 of the same round returned; with
//!   the mode `shadow` or `off` no step returns a stop, so the stopper is never
//!   called. A `StopPending` that a round left behind (the daemon ended, or the
//!   stopper failed) is not sent from the store: a later round's step returns
//!   its `Stop` again, in the mode `enforce` only.
//! - The decision is stored before anything is sent. A request that was sent
//!   and whose answer was not stored (the daemon ended in between) leaves the
//!   sighting `StopPending`; the next round asks again, or, if the process is
//!   gone by then, ends the sighting as gone while stopping.
//! - A window is left between the decision (stage 3) and the sending (stage 4):
//!   a lease granted in between, by `acquire` or by the reclaim of another
//!   command, is not looked at again, so a process it now covers can still be
//!   sent the signal that stage 3 decided on. The queue is not read a second
//!   time to close it: the window is at most the time between the two stages
//!   of one round, and what the stopper re-reads right before it signals is the
//!   process id and the start time (a process that is not the one flagged is
//!   left alone), not the queue. The next round sees the lease and ends the
//!   sighting as covered.
//! - A process that was decided on under `enforce` and is read as a stray in
//!   another mode is suspected again (R-G9), so a later `enforce` confirms it
//!   for the whole `guard.confirm_after` before anything is sent; the use case
//!   only stores what [`Sighting::step`] returns. A process that the stopper
//!   refused is followed as a finding that could not be stopped and is not
//!   asked again.
//! - A stopper that fails (the start time of the process could not be read) is
//!   a warning, never an error of the round: nothing is recorded as asked, and
//!   the next round decides again.
//! - If the listing cannot be read, no judgement is made: a flagged sighting
//!   stays as it was, a suspected one is dropped (its time counts again), and
//!   the warning says why. The round is not an error.
//!
//! # Errors
//!
//! [`GuardError::Store`]: the store failed in the read or in a write. The
//! daemon logs it and tries again at the next tick; the store holds what the
//! round before wrote.

use std::collections::HashMap;

use super::context::App;
use super::error::GuardError;
use super::ports::{Clock, ProcessStopper, ProcessTable, Store, StoreError, StoreTx};
use super::reclaim::Scope;
use super::settings::Settings;
use crate::domain::guard::{
    Answered, BelowTarget, Class, Classified, CommandSummary, Covers, Descent, GuardPolicy,
    LeaseLoad, Location, NoPlace, Observation, Origin, Place, Prior, ProcessSeen, Sighting,
    Standing, Step, StopKind, StopOutcome, Subject, Verdict, Whereabouts, classify_all, judge,
    lease_loads,
};
use crate::domain::ids::WorkspaceKey;
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Timestamp;

/// Classifies one listing of the process table the way the settings say: the
/// one place the recipes and the exempt ancestors are given to
/// [`classify_all`], whoever reads the listing (the guard, `clean`, the
/// nesting of `run`).
pub(super) fn classify_listing(settings: &Settings, processes: &[ProcessSeen]) -> Classified {
    classify_all(
        processes,
        settings.recipes(),
        settings.guard().exempt_ancestors(),
    )
}

/// What round 1 reads for the guard.
struct Known {
    workspaces: Vec<WorkspaceKey>,
    live: Vec<Sighting>,
    /// The last sighting of each root that a followed process below a stray
    /// remembers, ended or not: [`Prior::roots_to_read`] says which.
    roots: Vec<Sighting>,
}

fn read_known(tx: &dyn StoreTx) -> Result<Known, StoreError> {
    let live = tx.live_sightings()?;
    let mut roots = Vec::new();
    for root in Prior::roots_to_read(&live) {
        roots.extend(tx.latest_sighting_of(&root)?);
    }
    Ok(Known {
        workspaces: tx.known_workspaces()?,
        live,
        roots,
    })
}

/// What the guard knows about a process that is a heavy build, to start a
/// sighting of it.
fn subject_of(
    process: &ProcessSeen,
    class: &Class,
    found: Option<&Whereabouts>,
) -> Option<Subject> {
    let Class::Heavy { recipe, .. } = class else {
        return None;
    };
    let (program, args) = process.read_command()?;
    Some(Subject {
        process: process.identity,
        recipe: recipe.clone(),
        command: CommandSummary {
            program: program.to_owned(),
            args: args.to_vec(),
        },
        // A port that gave no answer for a process it was asked about could not
        // read where it works. That is not `NotRecorded`, which is a record
        // older than the places.
        place: Place::Recorded(
            found
                .cloned()
                .unwrap_or(Whereabouts::Unknown(NoPlace::CwdUnreadable)),
        ),
        origin: Origin::Itself,
    })
}

/// The [`Location`] each judging reads, derived from what `locate` found with
/// [`Whereabouts::location`]: the one derivation, so the directory is read once
/// and the record and the judging come from the same answer.
pub(super) fn locations_of(
    whereabouts: &HashMap<ProcessIdentity, Whereabouts>,
) -> HashMap<ProcessIdentity, Location> {
    whereabouts
        .iter()
        .map(|(process, found)| (*process, found.location()))
        .collect()
}

/// The processes that a round's steps decided to ask to stop, in the order
/// they were decided, and how.
type Stops = Vec<(ProcessIdentity, StopKind)>;

/// The sightings a round follows, by process, and what it did to them.
struct Following {
    live: HashMap<ProcessIdentity, Sighting>,
    stops: Stops,
    now: Timestamp,
    policy: GuardPolicy,
}

impl Following {
    fn new(live: Vec<Sighting>, now: Timestamp, policy: GuardPolicy) -> Self {
        Self {
            live: live
                .into_iter()
                .map(|sighting| (sighting.process(), sighting))
                .collect(),
            stops: Vec::new(),
            now,
            policy,
        }
    }

    /// Steps the sighting of `process`, if it has one or `subject` starts one,
    /// stores what changed and notes the stop the step returned, if any.
    fn follow(
        &mut self,
        tx: &mut dyn StoreTx,
        process: ProcessIdentity,
        subject: Option<Subject>,
        observation: Observation,
    ) -> Result<(), StoreError> {
        let current = self.live.remove(&process);
        let Some(subject) = current
            .as_ref()
            .map(|sighting| sighting.subject().clone())
            .or(subject)
        else {
            return Ok(());
        };
        let step = Sighting::step(
            current.clone(),
            &subject,
            observation,
            self.now,
            &self.policy,
        );
        let stop = step.stop;
        store_step(tx, process, current.as_ref(), step)?;
        self.stops.extend(stop.map(|kind| (process, kind)));
        Ok(())
    }

    /// Ends what is left of the live sightings with `observation`: those whose
    /// process the listing did not show.
    fn follow_the_rest(
        &mut self,
        tx: &mut dyn StoreTx,
        observation: Observation,
    ) -> Result<(), StoreError> {
        let mut rest: Vec<ProcessIdentity> = self.live.keys().copied().collect();
        rest.sort();
        for process in rest {
            self.follow(tx, process, None, observation)?;
        }
        Ok(())
    }
}

/// Stores what a step decided, and only what changed.
fn store_step(
    tx: &mut dyn StoreTx,
    process: ProcessIdentity,
    before: Option<&Sighting>,
    step: Step,
) -> Result<(), StoreError> {
    match (&step.next, before) {
        (Some(next), Some(was)) if next == was => {}
        (Some(next), _) => tx.put_sighting(next)?,
        (None, Some(_)) => tx.delete_sighting(&process)?,
        (None, None) => {}
    }
    if let Some(event) = &step.event {
        tx.append_watch_event(event)?;
    }
    Ok(())
}

/// Stores what the answer to a stop made of a sighting.
fn store_answer(tx: &mut dyn StoreTx, answered: Answered) -> Result<(), StoreError> {
    tx.put_sighting(&answered.next)?;
    if let Some(event) = &answered.event {
        tx.append_watch_event(event)?;
    }
    Ok(())
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K: ProcessStopper, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Runs one round of the guard: finds the builds that no lease covers,
    /// follows them, counts the builds below each lease and, in the mode
    /// `enforce`, asks the builds that stay outside a lease to stop.
    ///
    /// With the mode `off` it reads no listing and ends what is still followed.
    /// With the mode `shadow` it records only: the stopper is not called.
    ///
    /// # Errors
    ///
    /// [`GuardError`] when the store fails.
    pub async fn guard_tick(&self) -> Result<(), GuardError> {
        let policy = self.settings.guard().policy();
        let round = match policy.mode.active() {
            None => self.guard_off().await,
            Some(_) => self.guard_round(policy).await,
        };
        Ok(round?)
    }

    /// Drops the suspected sightings a previous run of the daemon left. They
    /// were read as strays at rounds that do not run on into this run, so the
    /// confirming time counts again from this run's first stray reading
    /// instead of flagging a build on that reading alone. A sighting that is
    /// further on is kept: it is a finding, and this run's rounds end it.
    ///
    /// # Errors
    ///
    /// [`GuardError`] when the store fails.
    pub(super) async fn guard_forget_suspected(&self) -> Result<(), GuardError> {
        let suspected: Vec<ProcessIdentity> = self
            .ports
            .store
            .read(|tx| tx.live_sightings())
            .await?
            .into_iter()
            .filter(|sighting| sighting.standing() == Standing::Suspected)
            .map(|sighting| sighting.process())
            .collect();
        if suspected.is_empty() {
            return Ok(());
        }
        self.ports
            .store
            .write(move |tx| {
                for process in &suspected {
                    tx.delete_sighting(process)?;
                }
                Ok(())
            })
            .await?;
        Ok(())
    }

    /// The mode `off`: everything that is still followed ends, once.
    async fn guard_off(&self) -> Result<(), StoreError> {
        let live = self.ports.store.read(|tx| tx.live_sightings()).await?;
        if live.is_empty() {
            return Ok(());
        }
        let now = self.ports.clock.now();
        self.ports
            .store
            .write(move |tx| {
                for sighting in live {
                    let process = sighting.process();
                    let was = sighting.clone();
                    store_step(tx, process, Some(&was), sighting.switch_off(now))?;
                }
                Ok(())
            })
            .await
    }

    /// A round in a mode that follows processes: stages 1 to 5 of the module
    /// doc.
    async fn guard_round(&self, policy: GuardPolicy) -> Result<(), StoreError> {
        let (reclaim, known) = self.reclaimed_reading(read_known).await?;
        let Known {
            workspaces,
            live,
            roots,
        } = known;
        let scope = self.settings.guard().stop_scope();
        let listing = self.ports.processes.list().await;
        let processes = match listing {
            Ok(processes) => processes,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "the process table could not be listed; the guard judges nothing this round"
                );
                return self.table_unreadable(live, reclaim.now, policy).await;
            }
        };
        let classified = classify_listing(&self.settings, &processes);
        let whereabouts = self
            .ports
            .processes
            .locate(&classified.to_locate(), &workspaces)
            .await;
        let locations = locations_of(&whereabouts);
        let stops = self
            .ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                let queue = reclaim.apply(tx, Scope::default())?;
                let verdicts = judge(&classified, &queue, queue.cleaning_holders(), &locations);
                count_loads(tx, &classified, &verdicts)?;
                let below = Descent::of(
                    &classified,
                    &verdicts,
                    &Covers::of(&queue, queue.cleaning_holders()),
                    &queue.known_owners(),
                    &Prior::new(&live, roots),
                    &policy,
                    scope,
                    now,
                );
                let listing = Listing {
                    classified: &classified,
                    verdicts: &verdicts,
                    whereabouts: &whereabouts,
                    below: &below,
                };
                let stops = follow_strays(tx, &listing, live, now, policy)?;
                forget_old_records(tx)?;
                Ok(stops)
            })
            .await?;
        self.ask_to_stop(stops).await
    }

    /// The listing could not be read: what is followed learns nothing, and
    /// that is written down as such.
    async fn table_unreadable(
        &self,
        live: Vec<Sighting>,
        now: Timestamp,
        policy: GuardPolicy,
    ) -> Result<(), StoreError> {
        if live.is_empty() {
            return Ok(());
        }
        let stops = self
            .ports
            .store
            .write(move |tx| {
                let mut following = Following::new(live, now, policy);
                following.follow_the_rest(tx, Observation::TableUnreadable)?;
                Ok(following.stops)
            })
            .await?;
        self.ask_to_stop(stops).await
    }

    /// Stages 4 and 5: asks each process the round's steps decided on, outside
    /// any transaction, and then stores what each answer made of its
    /// sighting. Nothing is asked of a process that no step returned a stop
    /// for.
    async fn ask_to_stop(&self, stops: Stops) -> Result<(), StoreError> {
        let mut answers: Vec<(ProcessIdentity, StopOutcome)> = Vec::new();
        for (process, kind) in stops {
            match self.ports.stopper.stop(process, kind).await {
                Ok(outcome) => answers.push((process, outcome)),
                Err(error) => tracing::warn!(
                    ?error,
                    pid = process.pid(),
                    kind = kind.name(),
                    "the process could not be asked to stop; the guard decides again at its next round"
                ),
            }
        }
        if answers.is_empty() {
            return Ok(());
        }
        let now = self.ports.clock.now();
        self.ports
            .store
            .write(move |tx| {
                let mut live: HashMap<ProcessIdentity, Sighting> = tx
                    .live_sightings()?
                    .into_iter()
                    .map(|sighting| (sighting.process(), sighting))
                    .collect();
                for (process, outcome) in answers {
                    let Some(sighting) = live.remove(&process) else {
                        continue;
                    };
                    let answered = sighting.clone().stop_answered(outcome, now);
                    if answered.next != sighting || answered.event.is_some() {
                        store_answer(tx, answered)?;
                    }
                }
                Ok(())
            })
            .await
    }
}

/// How many sightings that ended are kept. `status` shows
/// [`RECENTLY_CLEARED`](super::RECENTLY_CLEARED) of them; the rest is
/// kept so that what was judged can still be read back, and bounded so that
/// the table does not grow with every build that was ever seen.
pub const KEPT_CLEARED_SIGHTINGS: usize = 200;

/// Ends the record of what no longer matters, in the transaction that stored
/// the round: the sightings that ended beyond [`KEPT_CLEARED_SIGHTINGS`], and
/// the loads of the leases that are no longer active.
fn forget_old_records(tx: &mut dyn StoreTx) -> Result<(), StoreError> {
    tx.forget_cleared_sightings_beyond(KEPT_CLEARED_SIGHTINGS)?;
    tx.forget_loads_of_inactive_leases()
}

/// Counts, for each lease, the build entries that ran below it in this round.
fn count_loads(
    tx: &mut dyn StoreTx,
    classified: &Classified,
    verdicts: &HashMap<ProcessIdentity, Verdict>,
) -> Result<(), StoreError> {
    let mut entries: Vec<_> = lease_loads(classified, verdicts).into_iter().collect();
    entries.sort();
    for (lease, count) in entries {
        let load = tx
            .lease_load(lease)?
            .unwrap_or_else(|| LeaseLoad::new(lease));
        tx.put_lease_load(&load.observe(count))?;
    }
    Ok(())
}

/// What a round has made of one listing, for following the strays in it.
struct Listing<'a> {
    classified: &'a Classified,
    verdicts: &'a HashMap<ProcessIdentity, Verdict>,
    whereabouts: &'a HashMap<ProcessIdentity, Whereabouts>,
    /// The processes below a stray that [`Descent::of`] says are strays too.
    below: &'a [BelowTarget],
}

/// Steps the sighting of every process that has a live one, is a stray now or
/// is below one (as [`Descent::of`] says), and ends those whose process is
/// gone. The stops the steps returned are what the round asks for.
fn follow_strays(
    tx: &mut dyn StoreTx,
    listing: &Listing<'_>,
    live: Vec<Sighting>,
    now: Timestamp,
    policy: GuardPolicy,
) -> Result<Stops, StoreError> {
    let below: HashMap<ProcessIdentity, &BelowTarget> = listing
        .below
        .iter()
        .map(|target| (target.process, target))
        .collect();
    let mut following = Following::new(live, now, policy);
    for (process, class) in listing.classified.iter() {
        let Some(verdict) = listing.verdicts.get(&process.identity) else {
            continue;
        };
        let (subject, observation) = match below.get(&process.identity) {
            Some(target) => (
                Subject::below(listing.classified, target),
                target.observation(),
            ),
            None => (
                subject_of(process, class, listing.whereabouts.get(&process.identity)),
                Observation::Seen(*verdict),
            ),
        };
        let has_live = following.live.contains_key(&process.identity);
        if !has_live && observation != Observation::Seen(Verdict::Stray) {
            continue;
        }
        following.follow(tx, process.identity, subject, observation)?;
    }
    following.follow_the_rest(tx, Observation::Missing)?;
    Ok(following.stops)
}
