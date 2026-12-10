//! The id port over UUID version 7.
//!
//! ```text
//!   job_id() / lease_id() / keep_id() ──> Uuid::now_v7() ──> JobId / LeaseId / KeepId
//!   selection_id() / removal_id() / claim_id() ──> Uuid::now_v7() ──> SelectionId / RemovalId / ClaimId
//! ```
//!
//! # Invariants
//!
//! - A version 7 UUID starts with the time in milliseconds and fills the rest
//!   with random bits, so ids from processes sharing a store do not collide
//!   and sort by creation time. Within one process the `uuid` crate keeps them
//!   strictly increasing even inside one millisecond.

use uuid::Uuid;

use crate::app::ports::IdSource;
use crate::app::space::SpaceIds;
use crate::domain::ids::{JobId, KeepId, LeaseId};
use crate::domain::space::{ClaimId, RemovalId, SelectionId};

/// Fresh ids from the clock and the system's random source.
#[derive(Debug, Clone, Copy, Default)]
pub struct UuidIds;

impl IdSource for UuidIds {
    fn job_id(&self) -> JobId {
        JobId::new(Uuid::now_v7())
    }

    fn lease_id(&self) -> LeaseId {
        LeaseId::new(Uuid::now_v7())
    }

    fn keep_id(&self) -> KeepId {
        KeepId::new(Uuid::now_v7())
    }
}

impl SpaceIds for UuidIds {
    fn selection_id(&self) -> SelectionId {
        SelectionId::new(Uuid::now_v7())
    }

    fn removal_id(&self) -> RemovalId {
        RemovalId::new(Uuid::now_v7())
    }

    fn claim_id(&self) -> ClaimId {
        ClaimId::new(Uuid::now_v7())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_version_7_distinct_and_increasing() {
        let ids: Vec<Uuid> = (0..100)
            .flat_map(|_| {
                [
                    UuidIds.job_id().as_uuid(),
                    UuidIds.lease_id().as_uuid(),
                    UuidIds.keep_id().as_uuid(),
                ]
            })
            .collect();
        assert!(ids.iter().all(|id| id.get_version_num() == 7));
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
