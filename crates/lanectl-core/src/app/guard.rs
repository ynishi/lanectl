//! `guard_tick`: one round of the guard, which reads the process table, finds
//! the build entries that no lease covers, follows each as a sighting and
//! counts the builds that run below each lease.
//!
//! ```text
//!   1. Store::read     owners to observe, known workspaces, live sightings
//!   2. no transaction  observe the owners   ProcessTable::list ── classify_all (once)
//!                                           ProcessTable::locate(Classified::to_locate(), known workspaces)
//!   3. Store::write    reap ─> judge (on the reaped Queue) ─> lease_loads + LeaseLoad::observe
//!                      ─> Sighting::step for every process with a live sighting or a Stray verdict
//!                      ─> store the sightings, the loads and the events
//!                      ─> forget the ended sightings beyond the newest KEPT_CLEARED_SIGHTINGS
//!                         and the loads of leases that are no longer active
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
//!   is right.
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
//! - Nothing is signalled or stopped. The mode `shadow` records, and the mode
//!   `off` records nothing and reads no listing.
//! - If the listing cannot be read, no judgement is made: a flagged sighting
//!   stays as it was, a suspected one is dropped (its time counts again), and
//!   the warning says why. The round is not an error.
//!
//! # Errors
//!
//! [`GuardError::Store`]: the store failed in the read or in the write. The
//! daemon logs it and tries again at the next tick; the store holds what the
//! round before wrote.

use std::collections::HashMap;

use super::context::App;
use super::error::GuardError;
use super::ports::{Clock, ProcessTable, Store, StoreError, StoreTx};
use super::reclaim::Scope;
use crate::domain::guard::{
    Class, Classified, CommandSummary, GuardMode, GuardPolicy, LeaseLoad, Observation, ProcessSeen,
    Sighting, Standing, Step, Subject, Verdict, classify_all, judge, lease_loads,
};
use crate::domain::ids::WorkspaceKey;
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Timestamp;

/// What round 1 reads for the guard.
struct Known {
    workspaces: Vec<WorkspaceKey>,
    live: Vec<Sighting>,
}

fn read_known(tx: &dyn StoreTx) -> Result<Known, StoreError> {
    Ok(Known {
        workspaces: tx.known_workspaces()?,
        live: tx.live_sightings()?,
    })
}

/// What the guard knows about a process that is a heavy build, to start a
/// sighting of it.
fn subject_of(process: &ProcessSeen, class: &Class) -> Option<Subject> {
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
    })
}

/// The sightings a round follows, by process, and what it did to them.
struct Following {
    live: HashMap<ProcessIdentity, Sighting>,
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
            now,
            policy,
        }
    }

    /// Steps the sighting of `process`, if it has one or `subject` starts one,
    /// and stores what changed.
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
        store_step(tx, process, current.as_ref(), step)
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

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L> App<S, C, I, P, R, G, W, H, L> {
    /// Runs one round of the guard: finds the builds that no lease covers,
    /// follows them and counts the builds below each lease. Records only; no
    /// process is stopped.
    ///
    /// With the mode `off` it reads no listing and ends what is still followed.
    ///
    /// # Errors
    ///
    /// [`GuardError`] when the store fails.
    pub async fn guard_tick(&self) -> Result<(), GuardError> {
        let policy = self.settings.guard().policy();
        let round = match policy.mode {
            GuardMode::Off => self.guard_off().await,
            GuardMode::Shadow => self.guard_shadow(policy).await,
        };
        Ok(round?)
    }

    /// Drops the suspected sightings a previous run of the daemon left. They
    /// were read as strays at rounds that do not run on into this run, so the
    /// confirming time counts again from this run's first stray reading
    /// instead of flagging a build on that reading alone. A flagged sighting is
    /// kept: it is a finding, and this run's rounds end it.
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

    async fn guard_shadow(&self, policy: GuardPolicy) -> Result<(), StoreError> {
        let (reclaim, known) = self.reclaimed_reading(read_known).await?;
        let Known { workspaces, live } = known;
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
        let classified = classify_all(
            &processes,
            self.settings.recipes(),
            self.settings.guard().exempt_ancestors(),
        );
        let locations = self
            .ports
            .processes
            .locate(&classified.to_locate(), &workspaces)
            .await;
        self.ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                let queue = reclaim.apply(tx, Scope::default())?;
                let verdicts = judge(&classified, &queue, &locations);
                count_loads(tx, &classified, &verdicts)?;
                follow_strays(tx, &classified, &verdicts, live, now, policy)?;
                forget_old_records(tx)
            })
            .await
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
        self.ports
            .store
            .write(move |tx| {
                let mut following = Following::new(live, now, policy);
                following.follow_the_rest(tx, Observation::TableUnreadable)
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

/// Steps the sighting of every process that has a live one or is a stray now,
/// and ends those whose process is gone.
fn follow_strays(
    tx: &mut dyn StoreTx,
    classified: &Classified,
    verdicts: &HashMap<ProcessIdentity, Verdict>,
    live: Vec<Sighting>,
    now: Timestamp,
    policy: GuardPolicy,
) -> Result<(), StoreError> {
    let mut following = Following::new(live, now, policy);
    for (process, class) in classified.iter() {
        let Some(verdict) = verdicts.get(&process.identity) else {
            continue;
        };
        let has_live = following.live.contains_key(&process.identity);
        if !has_live && *verdict != Verdict::Stray {
            continue;
        }
        following.follow(
            tx,
            process.identity,
            subject_of(process, class),
            Observation::Seen(*verdict),
        )?;
    }
    following.follow_the_rest(tx, Observation::Missing)
}
