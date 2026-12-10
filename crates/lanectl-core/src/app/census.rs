//! `census`: the largest directories under the scan roots, and the one among
//! them that is new or has grown (requirement REQ-33, decision DEC-42).
//!
//! ```text
//!   [census] not written ──> an empty report; no port is asked
//!
//!   1  now = Clock::now()
//!   2  Store::read          census_state ──> Reported (and the last snapshot, which only `status` reads)
//!   3  DiskLedgerProbe::survey(scan roots, protection, top, the reported directories, now)
//!                           ──> Snapshot     (the adapter compares the paths and answers with values;
//!                                             a protected place is not entered and is in `withheld`)
//!   4  classify(snapshot, terms) ──> CensusFindings ──to_report(Reported, terms, now)──> events, Reported'
//!   5  Store::write (one transaction)   put_census(snapshot, Reported')
//!                                       DiskUnaccounted appended
//!   6  a Mismatch is a warning in the log as well (and in `status`)
//! ```
//!
//! # Invariants
//!
//! - The census only reads. This impl binds only the store, the clock and the
//!   probe of the disk, so no port that removes is reachable from it.
//! - What is recorded is [`CensusFindings::to_report`], and what is classified
//!   is [`classify`]: this use case passes values from one to the next and
//!   compares no path, size or time itself.
//! - The census does not decide what it must keep out of. The settings hold the
//!   [`Protection`](crate::domain::census::Protection) that the scan roots were
//!   checked against, this use case passes the same value to the walk, and the
//!   walk asks [`entrance`](crate::domain::census::entrance) for each directory:
//!   a protected place is not entered (it is neither read nor counted), and what
//!   was not looked at is in the findings with its reason, apart from what could
//!   not be read.
//! - What the census learned and what it records are written in one
//!   transaction, so the directories reported and the events agree after a
//!   failure. If the walk or the write fails, nothing of it is kept and the next
//!   census starts from what was stored.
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
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;

/// What a census found and recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CensusReport {
    /// When the census was made.
    pub at: Timestamp,
    /// What the snapshot showed: what is unaccounted, small, gone, incomplete,
    /// withheld and mismatched. Empty when `[census]` is not written.
    pub findings: CensusFindings,
    /// How many events were recorded: the directories unaccounted that are new
    /// or have grown.
    pub recorded: usize,
}

impl CensusReport {
    /// The report of a census that was not made, because `[census]` is not
    /// written: nothing was asked, found or recorded.
    fn not_made(at: Timestamp) -> Self {
        Self {
            at,
            findings: CensusFindings::default(),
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
        let terms = settings.terms();
        let state = self.ports.store.read(|tx| tx.census_state()).await?;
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
                terms.top(),
                &reported_dirs,
                now,
            )
            .await;

        let findings = classify(&snapshot, terms);
        let step = findings.to_report(&state.reported, terms, now);

        for mismatch in &findings.mismatch {
            tracing::warn!(
                dir = %mismatch.dir,
                size = %mismatch.size,
                explained = %mismatch.explained,
                "the sizes of a directory do not add up: the directories in it take more than it does"
            );
        }

        let events: Vec<WatchEvent> = step.events;
        let recorded = events.len();
        let reported = step.reported;
        self.ports
            .store
            .write(move |tx| {
                tx.put_census(&snapshot, &reported)?;
                for event in &events {
                    tx.append_watch_event(event)?;
                }
                Ok(())
            })
            .await?;
        Ok(CensusReport {
            at: now,
            findings,
            recorded,
        })
    }
}
