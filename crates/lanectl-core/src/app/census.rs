//! `census`: what the disk holds that no holding of the ledger accounts for, and
//! the warnings about the holdings that grew past their caps (requirements
//! REQ-33 and REQ-36, decision DEC-33).
//!
//! ```text
//!   [census] not written ──> an empty report; no port is asked
//!
//!   1  now = Clock::now()
//!   2  Store::read          census_state ──> Reported, Warnings (and the last snapshot, which only `status` reads)
//!   3  DiskLedgerProbe::survey(scan roots, protection, the (name, root) of every holding, top, the reported directories, now)
//!                           ──> Snapshot     (the adapter compares the paths and answers with values;
//!                                             a protected place is not entered and is in `withheld`)
//!   4  classify(ledger, snapshot, terms) ──> CensusFindings ──to_report(Reported, terms, now)──> events, Reported'
//!   5  Warnings::retain(ledger) ──> the warnings of holdings the ledger no longer warns about are dropped (no Left)
//!   6  for each Ledger::warnable():
//!        WarnFacts { size: the HeldSize of the snapshot, as read or as it failed; none when it has none }
//!        plan_warn ──> WarnVerdict ──Warnings::step──> Warnings', Option<WarnChange>
//!   7  Store::write (one transaction)   put_census(snapshot, Reported', Warnings')
//!                                       DiskUnaccounted and HoldingWarned appended
//!   8  a Mismatch and a stale holding are warnings in the log as well (and in `status`)
//! ```
//!
//! # Invariants
//!
//! - The census only reads. This impl has no [`Cleaner`](super::ports::Cleaner),
//!   [`CleanTools`](super::ports::CleanTools) or
//!   [`ContainerEngine`](super::ports::ContainerEngine) in its bounds, so no port
//!   that removes is reachable from it, and it never asks for a reclaim
//!   ([`plan_reclaim`](crate::domain::holding::plan_reclaim) is the cleaning's).
//! - What is recorded is [`CensusFindings::to_report`] and
//!   [`Warnings::step`](crate::domain::holding::Warnings::step), and what is
//!   classified is [`classify`]: this use case passes values from one to the
//!   next and compares no path, size or time itself.
//! - The census does not decide what it must keep out of. The settings hold the
//!   [`Protection`](crate::domain::census::Protection) that the scan roots were
//!   checked against, this use case passes the same value to the walk, and the
//!   walk asks [`entrance`](crate::domain::census::entrance) for each directory:
//!   a protected place is not entered (it is neither read nor counted), and what
//!   was not looked at is in the findings with its reason, apart from what could
//!   not be read.
//! - A warning is about a size, and the size is the one the snapshot already
//!   holds for the root: the root is not measured twice, and a keep is not asked
//!   (a keep is a word about what is removed, and a census removes nothing). A
//!   size that could not be read is [`Read::Failed`] and does not make a warning
//!   enter or leave.
//! - What the census learned and what it records are written in one
//!   transaction, so the directories reported, the warnings and the events agree
//!   after a failure. If the walk or the write fails, nothing of it is kept and
//!   the next census starts from what was stored.
//!
//! # Errors
//!
//! [`CensusError::Store`]: the store could not be read or written. The walk of
//! the disk has no error: what could not be read is in the snapshot and in the
//! findings.

use thiserror::Error;

use super::context::App;
use super::ports::{Clock, DiskLedgerProbe, Probe, Store, StoreError};
use crate::domain::census::{CensusFindings, DirPath, classify};
use crate::domain::holding::{HoldingRoot, WarnChange, WarnFacts, plan_warn};
use crate::domain::ids::HoldingName;
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;
use crate::domain::worktree::Read;

/// What a census found and recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CensusReport {
    /// When the census was made.
    pub at: Timestamp,
    /// What the snapshot made of the ledger: what is unaccounted, small, held,
    /// gone, incomplete, stale and mismatched. Empty when `[census]` is not
    /// written.
    pub findings: CensusFindings,
    /// The warnings that began or ended, in the order of the holdings, with the
    /// size and the cap of each.
    pub warnings: Vec<(HoldingName, WarnChange)>,
    /// The holdings whose warning was dropped because the ledger no longer warns
    /// about them (removed, or `warn_above` taken out); no end was recorded for
    /// them, because there is no size to record.
    pub dropped_warnings: Vec<HoldingName>,
    /// How many events were recorded: the directories unaccounted and the
    /// warnings that began or ended.
    pub recorded: usize,
}

impl CensusReport {
    /// The report of a census that was not made, because `[census]` is not
    /// written: nothing was asked, found or recorded.
    fn not_made(at: Timestamp) -> Self {
        Self {
            at,
            findings: CensusFindings::default(),
            warnings: Vec::new(),
            dropped_warnings: Vec::new(),
            recorded: 0,
        }
    }
}

/// Why `census` failed.
#[derive(Debug, Error)]
pub enum CensusError {
    /// The store could not be read or written.
    #[error("the store failed")]
    Store(#[from] StoreError),
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    H: Probe + DiskLedgerProbe,
{
    /// Takes a census, as the module doc says.
    ///
    /// # Errors
    ///
    /// [`CensusError::Store`] when what the last census kept cannot be read, or
    /// what this one found cannot be written. Nothing is recorded then.
    pub async fn census(&self) -> Result<CensusReport, CensusError> {
        let now = self.ports.clock.now();
        let Some(settings) = self.settings.census() else {
            return Ok(CensusReport::not_made(now));
        };
        let ledger = self.settings.ledger();
        let terms = settings.terms();
        let state = self.ports.store.read(|tx| tx.census_state()).await?;
        let holdings: Vec<(HoldingName, HoldingRoot)> = ledger
            .holdings()
            .iter()
            .map(|holding| (holding.name().clone(), holding.root().clone()))
            .collect();
        let reported_dirs: Vec<DirPath> = state
            .reported
            .entries()
            .map(|(dir, _)| dir.clone())
            .collect();
        let snapshot = self
            .ports
            .probe
            .survey(
                settings.scan(),
                settings.protection(),
                &holdings,
                terms.top(),
                &reported_dirs,
                now,
            )
            .await;

        let findings = classify(ledger, &snapshot, terms);
        let step = findings.to_report(&state.reported, terms, now);

        let (mut warnings, dropped_warnings) = state.warnings.retain(ledger);
        let mut changes: Vec<(HoldingName, WarnChange)> = Vec::new();
        for warnable in ledger.warnable() {
            // The size of the root as the walk read it; a root the walk has no
            // size for was not asked.
            let size: Option<Read<_>> = snapshot
                .held
                .iter()
                .find(|held| held.holding == *warnable.name())
                .map(|held| held.size);
            let verdict = plan_warn(&warnable, &WarnFacts { size });
            let (next, change) = warnings.step(&warnable, &verdict, now);
            warnings = next;
            if let Some(change) = change {
                changes.push((warnable.name().clone(), change));
            }
        }

        for mismatch in &findings.mismatch {
            tracing::warn!(
                dir = %mismatch.dir,
                size = %mismatch.size,
                explained = %mismatch.explained,
                "the sizes of a directory do not add up: the directories in it take more than it does"
            );
        }
        for stale in &findings.stale {
            tracing::warn!(
                holding = %stale,
                "a directory is placed in a holding that the ledger does not have"
            );
        }
        for dropped in &dropped_warnings {
            tracing::info!(
                holding = %dropped,
                "the warning about a holding was dropped: the ledger no longer warns about it"
            );
        }

        let mut events: Vec<WatchEvent> = step.events;
        events.extend(
            changes
                .iter()
                .map(|(holding, change)| WatchEvent::HoldingWarned {
                    at: now,
                    holding: holding.clone(),
                    change: *change,
                }),
        );
        let recorded = events.len();
        let reported = step.reported;
        self.ports
            .store
            .write(move |tx| {
                tx.put_census(&snapshot, &reported, &warnings)?;
                for event in &events {
                    tx.append_watch_event(event)?;
                }
                Ok(())
            })
            .await?;
        Ok(CensusReport {
            at: now,
            findings,
            warnings: changes,
            dropped_warnings,
            recorded,
        })
    }
}
