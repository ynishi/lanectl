//! Ids that count up, so a test can tell which record is which.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lanectl_core::app::ports::IdSource;
use lanectl_core::app::space::SpaceIds;
use lanectl_core::domain::ids::{JobId, KeepId, LeaseId};
use lanectl_core::domain::space::{ClaimId, RemovalId, SelectionId};
use uuid::Uuid;

/// Hands out the ids 1, 2, 3, ... shared by every clone.
#[derive(Clone, Default)]
pub struct FixedIds(Arc<AtomicU64>);

impl FixedIds {
    fn next(&self) -> Uuid {
        Uuid::from_u128(u128::from(self.0.fetch_add(1, Ordering::SeqCst) + 1))
    }
}

impl IdSource for FixedIds {
    fn job_id(&self) -> JobId {
        JobId::new(self.next())
    }

    fn lease_id(&self) -> LeaseId {
        LeaseId::new(self.next())
    }

    fn keep_id(&self) -> KeepId {
        KeepId::new(self.next())
    }
}

impl SpaceIds for FixedIds {
    fn selection_id(&self) -> SelectionId {
        SelectionId::new(self.next())
    }

    fn removal_id(&self) -> RemovalId {
        RemovalId::new(self.next())
    }

    fn claim_id(&self) -> ClaimId {
        ClaimId::new(self.next())
    }
}
