//! `keep_round`: the part of the daemon's slow round that removes the idle
//! keeps whose place went unused for their span.
//!
//! ```text
//!   1. Store::read    keeps ──Keeps::idle──> none ──> nothing more is read, nothing is written
//!                     workspace_uses (jobs) + lease_uses (leases) ──> the newest use of each workspace
//!   2. per workspace with a use:
//!        WorkspaceInspector::keep_relation(workspace, the idle keeps) ──KeepRelation::pair_up──>
//!          Covers ──> its newest use counts for the keep
//!          Unknown ──> KeepUse::Unknown for the keep
//!          Inside | Apart ──> nothing
//!        ──> per keep: KeepUse::LastAt(newest) | Unknown | None
//!   3. Keeps::lapsed(now, uses)   none ──> nothing is written
//!   4. Store::write   the keeps and the uses read again, Keeps::lapsed again with the same relations;
//!                     for each keep that lapsed: delete_keep + WorkspaceUnkept { lapsed: its idle span }
//! ```
//!
//! # Invariants
//!
//! - Which keeps lapse is [`Keeps::lapsed`]'s decision; this module finds the
//!   use of each idle keep's place and removes what it was told. The use of a
//!   place is the newest time lanectl knows of work in a workspace the keep
//!   covers: a job queued, seen waiting, started or ended there
//!   ([`StoreTx::workspace_uses`](super::ports::StoreTx::workspace_uses)),
//!   or a lease held there, granted, beat or ended
//!   ([`StoreTx::lease_uses`](super::ports::StoreTx::lease_uses)). Whether a
//!   keep covers a workspace is the adapter's answer
//!   ([`WorkspaceInspector::keep_relation`]); a keep it could not tell about
//!   is [`KeepUse::Unknown`] and stays. File times and git are not read.
//! - The decision is made again in the write, on the keeps and uses read
//!   there, so a keep declared again (renewed) or a job queued after the read
//!   is seen before anything is removed. A workspace the adapter was not
//!   asked about in this round (its first use came after the read) counts as
//!   [`KeepRelation::Unknown`]: the keeps wait for the next round.
//! - The keeps of the settings are not read here: they never lapse.
//! - Time comes from the clock once for the round.
//! - A keep that lapsed counts until this round removes it.
//!
//! # Errors
//!
//! [`KeepRoundError::Store`]: a read or the write failed, so nothing was
//! removed. The daemon logs it and the next round reads again.

use std::collections::BTreeMap;

use super::context::App;
use super::error::KeepRoundError;
use super::ports::{Clock, Store, WorkspaceInspector};
use crate::domain::cleanup::{
    DeclaredKeep, Keep, KeepEnd, KeepRelation, KeepUse, Keeps, WorkspaceUse,
};
use crate::domain::ids::{KeepId, WorkspaceKey};
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;

/// What the adapter said of each idle keep, for each workspace it was asked
/// about.
type Relations = BTreeMap<WorkspaceKey, Vec<(KeepId, KeepRelation)>>;

/// The newest use of each workspace, from its jobs and from its leases.
fn newest_uses(
    jobs: Vec<WorkspaceUse>,
    leases: Vec<WorkspaceUse>,
) -> BTreeMap<WorkspaceKey, Timestamp> {
    let mut newest: BTreeMap<WorkspaceKey, Timestamp> = BTreeMap::new();
    for WorkspaceUse {
        workspace,
        last_used,
    } in jobs.into_iter().chain(leases)
    {
        let last = newest.entry(workspace).or_insert(last_used);
        *last = (*last).max(last_used);
    }
    newest
}

/// The use of the place of the keep `id`: the newest use of the workspaces it
/// covers, [`KeepUse::Unknown`] as soon as one relation could not be told (or
/// was not asked for), and [`KeepUse::None`] when it covers none.
fn use_of(
    id: KeepId,
    newest: &BTreeMap<WorkspaceKey, Timestamp>,
    relations: &Relations,
) -> KeepUse {
    let mut last: Option<Timestamp> = None;
    for (workspace, used) in newest {
        let relation = relations
            .get(workspace)
            .and_then(|pairs| pairs.iter().find(|(keep, _)| *keep == id))
            .map_or(KeepRelation::Unknown, |(_, relation)| *relation);
        match relation {
            KeepRelation::Covers => {
                last = Some(last.map_or(*used, |last| last.max(*used)));
            }
            KeepRelation::Unknown => return KeepUse::Unknown,
            KeepRelation::Inside | KeepRelation::Apart => {}
        }
    }
    last.map_or(KeepUse::None, KeepUse::LastAt)
}

/// The use of the place of each of `idle`, by its id.
fn uses_of(
    idle: &[DeclaredKeep],
    newest: &BTreeMap<WorkspaceKey, Timestamp>,
    relations: &Relations,
) -> Vec<(KeepId, KeepUse)> {
    idle.iter()
        .map(|keep| (keep.id, use_of(keep.id, newest, relations)))
        .collect()
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    W: WorkspaceInspector,
{
    /// Removes the idle keeps whose place has gone unused for their span, each
    /// with a `WorkspaceUnkept` event that says it lapsed, in one write, and
    /// returns them. The daemon runs it once in each slow round.
    ///
    /// # Errors
    ///
    /// [`KeepRoundError`] when the store fails; nothing was removed then.
    pub async fn keep_round(&self) -> Result<Vec<DeclaredKeep>, KeepRoundError> {
        let (idle, newest) = self
            .ports
            .store
            .read(|tx| {
                let idle = Keeps::new(tx.keeps()?, []).idle();
                if idle.is_empty() {
                    return Ok((idle, BTreeMap::new()));
                }
                Ok((idle, newest_uses(tx.workspace_uses()?, tx.lease_uses()?)))
            })
            .await?;
        if idle.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.ports.clock.now();
        let asked: Vec<Keep> = idle.iter().cloned().map(Keep::Declared).collect();
        let mut relations = Relations::new();
        for workspace in newest.keys() {
            let given = self.ports.workspaces.keep_relation(workspace, &asked).await;
            let paired = KeepRelation::pair_up(&asked, given);
            let by_id = idle
                .iter()
                .map(|keep| keep.id)
                .zip(paired.into_iter().map(|(_, relation)| relation))
                .collect();
            relations.insert(workspace.clone(), by_id);
        }
        let uses = uses_of(&idle, &newest, &relations);
        if Keeps::new(idle, []).lapsed(now, &uses).is_empty() {
            return Ok(Vec::new());
        }
        let removed = self
            .ports
            .store
            .write(move |tx| {
                let keeps = Keeps::new(tx.keeps()?, []);
                let newest = newest_uses(tx.workspace_uses()?, tx.lease_uses()?);
                let uses = uses_of(&keeps.idle(), &newest, &relations);
                let lapsed = keeps.lapsed(now, &uses);
                for keep in &lapsed {
                    tx.delete_keep(keep.id)?;
                    tx.append_watch_event(&WatchEvent::WorkspaceUnkept {
                        at: now,
                        path: keep.path.clone(),
                        by: keep.owner.clone(),
                        lapsed: match keep.end {
                            KeepEnd::Idle(idle) => Some(idle),
                            KeepEnd::Never | KeepEnd::At(_) => None,
                        },
                    })?;
                }
                Ok(lapsed)
            })
            .await?;
        Ok(removed)
    }
}
