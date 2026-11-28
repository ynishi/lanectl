//! The id port: fresh identifiers for new jobs, leases and keeps.
//!
//! The domain never makes an id, because a time-based or random id would make
//! it impure; the use case asks this port and passes the value in.
//!
//! # Invariants
//!
//! - Every call returns an id that no earlier call returned, across processes
//!   that share a store. Two ids that were equal would merge two records.
//! - Ids sort by creation time (UUID version 7 in production), so a store can
//!   list rows in creation order.

use crate::domain::ids::{JobId, KeepId, LeaseId};

/// A source of new identifiers.
pub trait IdSource: Send + Sync {
    /// A new job id.
    fn job_id(&self) -> JobId;

    /// A new lease id.
    fn lease_id(&self) -> LeaseId;

    /// A new keep id.
    fn keep_id(&self) -> KeepId;
}
