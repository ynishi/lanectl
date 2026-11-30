//! A lease as a row of `leases`, and back.
//!
//! ```text
//!   write: Lease ──LeaseRow::from_lease──> LeaseRow ──params──> INSERT OR REPLACE
//!   read:  SELECT ──LeaseRow::from_row──> LeaseRow ──into_lease──> LeaseRecord ──restore::lease──> Lease
//! ```
//!
//! # Invariants
//!
//! - An active lease has `heartbeat_at` and `heartbeat_within` and no end; an
//!   ended lease has `ended_at`, and `expiry` only when it expired.
//!   `restore::lease` refuses any other combination.

use rusqlite::Row;

use super::codes::{
    self, EvidenceDto, RowError, Tag, from_json, span, span_column, time, timestamp, to_json,
};
use super::job_row::optional;
use crate::domain::ids::{JobId, LaneName, LeaseId, OwnerName, ResourceClass};
use crate::domain::lease::{Lease, LeaseEnd};
use crate::domain::owner::Owner;
use crate::domain::restore::{self, LeaseRecord, LeaseStatus};

// The stored tag of a stage is the name the domain gives it, so the store and
// the errors of `restore` cannot name a stage differently.
tags!(LeaseStatus {
    LeaseStatus::Active => LeaseStatus::Active.name(),
    LeaseStatus::Finished => LeaseStatus::Finished.name(),
    LeaseStatus::Released => LeaseStatus::Released.name(),
    LeaseStatus::Expired => LeaseStatus::Expired.name(),
});

/// The columns of `leases`, in the order of [`LeaseRow`]'s fields.
pub(super) const COLUMNS: &str = "id, job_id, lane, class, holder_name, holder_evidence, \
     work_kind, granted_at, status, heartbeat_at, heartbeat_within, ended_at, expiry";

/// One row of `leases`, as the columns hold it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct LeaseRow {
    pub(super) id: String,
    pub(super) job_id: String,
    pub(super) lane: String,
    pub(super) class: String,
    pub(super) holder_name: String,
    pub(super) holder_evidence: String,
    pub(super) work_kind: String,
    pub(super) granted_at: i64,
    pub(super) status: String,
    pub(super) heartbeat_at: Option<i64>,
    pub(super) heartbeat_within: Option<i64>,
    pub(super) ended_at: Option<i64>,
    pub(super) expiry: Option<String>,
}

macro_rules! core_fields {
    ($lease:expr) => {
        LeaseRow {
            id: $lease.id().as_uuid().to_string(),
            job_id: $lease.job().as_uuid().to_string(),
            lane: $lease.lane().as_str().to_owned(),
            class: $lease.class().as_str().to_owned(),
            holder_name: $lease.holder().name().as_str().to_owned(),
            holder_evidence: to_json(
                &EvidenceDto::from_domain($lease.holder().evidence()),
                "holder_evidence",
            )?,
            work_kind: $lease.kind().tag().to_owned(),
            granted_at: time($lease.granted_at()),
            ..LeaseRow::default()
        }
    };
}

impl LeaseRow {
    /// The row a lease is stored as.
    pub(super) fn from_lease(lease: &Lease) -> Result<Self, RowError> {
        match lease {
            Lease::Active(active) => {
                let mut row = core_fields!(active);
                LeaseStatus::Active.tag().clone_into(&mut row.status);
                row.heartbeat_at = Some(time(active.heartbeat_at()));
                row.heartbeat_within = Some(span_column(
                    active.terms().heartbeat_within(),
                    "heartbeat_within",
                )?);
                Ok(row)
            }
            Lease::Ended(ended) => {
                let mut row = core_fields!(ended);
                let status = match ended.end() {
                    LeaseEnd::Finished => LeaseStatus::Finished,
                    LeaseEnd::Released => LeaseStatus::Released,
                    LeaseEnd::Expired(reason) => {
                        row.expiry = Some(reason.tag().to_owned());
                        LeaseStatus::Expired
                    }
                };
                status.tag().clone_into(&mut row.status);
                row.ended_at = Some(time(ended.ended_at()));
                Ok(row)
            }
        }
    }

    /// Reads one row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            job_id: row.get(1)?,
            lane: row.get(2)?,
            class: row.get(3)?,
            holder_name: row.get(4)?,
            holder_evidence: row.get(5)?,
            work_kind: row.get(6)?,
            granted_at: row.get(7)?,
            status: row.get(8)?,
            heartbeat_at: row.get(9)?,
            heartbeat_within: row.get(10)?,
            ended_at: row.get(11)?,
            expiry: row.get(12)?,
        })
    }

    /// The lease this row holds.
    pub(super) fn into_lease(self) -> Result<Lease, RowError> {
        let evidence = from_json::<EvidenceDto>(&self.holder_evidence, "holder_evidence")?
            .into_domain("holder_evidence")?;
        let holder = Owner::new(
            codes::name(self.holder_name, "holder_name", OwnerName::restore)?,
            evidence,
        );
        let record = LeaseRecord {
            id: LeaseId::new(codes::uuid(&self.id, "id")?),
            job: JobId::new(codes::uuid(&self.job_id, "job_id")?),
            lane: codes::name(self.lane, "lane", LaneName::new)?,
            class: codes::name(self.class, "class", ResourceClass::new)?,
            holder,
            kind: Tag::from_tag("work_kind", &self.work_kind)?,
            granted_at: timestamp(self.granted_at),
            status: LeaseStatus::from_tag("status", &self.status)?,
            heartbeat_at: self.heartbeat_at.map(timestamp),
            heartbeat_within: self
                .heartbeat_within
                .map(|micros| span(micros, "heartbeat_within"))
                .transpose()?,
            ended_at: self.ended_at.map(timestamp),
            expiry: optional(self.expiry.as_deref(), |text| Tag::from_tag("expiry", text))?,
        };
        restore::lease(record).map_err(RowError::Restore)
    }
}
