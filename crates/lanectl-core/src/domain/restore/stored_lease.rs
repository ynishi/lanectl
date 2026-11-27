//! Rebuilding a lease from its stored fields.

use super::{Ctx, RestoreError};
use crate::domain::ids::{JobId, LaneName, LeaseId, ResourceClass};
use crate::domain::job::WorkKind;
use crate::domain::lease::{
    ActiveLease, EndedLease, Lease, LeaseCore, LeaseEnd, LeaseExpiry, LeaseTerms,
};
use crate::domain::owner::Owner;
use crate::domain::time::{Span, Timestamp};

/// The state a stored lease claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeaseStatus {
    Active,
    Finished,
    Released,
    Expired,
}

impl LeaseStatus {
    /// The name of the stage: in the errors of `restore`, and as the tag the
    /// store keeps.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Finished => "finished",
            Self::Released => "released",
            Self::Expired => "expired",
        }
    }
}

/// The fields a store keeps for a lease. A field a state does not own is
/// `None`.
#[derive(Debug, Clone)]
pub(crate) struct LeaseRecord {
    pub(crate) id: LeaseId,
    pub(crate) job: JobId,
    pub(crate) lane: LaneName,
    pub(crate) class: ResourceClass,
    pub(crate) holder: Owner,
    pub(crate) kind: WorkKind,
    pub(crate) granted_at: Timestamp,
    pub(crate) status: LeaseStatus,
    pub(crate) heartbeat_at: Option<Timestamp>,
    pub(crate) heartbeat_within: Option<Span>,
    pub(crate) ended_at: Option<Timestamp>,
    pub(crate) expiry: Option<LeaseExpiry>,
}

impl LeaseRecord {
    fn present(&self) -> [(&'static str, bool); 4] {
        [
            ("heartbeat_at", self.heartbeat_at.is_some()),
            ("heartbeat_within", self.heartbeat_within.is_some()),
            ("ended_at", self.ended_at.is_some()),
            ("expiry", self.expiry.is_some()),
        ]
    }
}

/// Rebuilds a lease from its stored fields.
///
/// # Errors
///
/// [`RestoreError`] when the fields do not fit the state, or the way the lease
/// ended does not fit its kind of work.
pub(crate) fn lease(record: LeaseRecord) -> Result<Lease, RestoreError> {
    let ctx = Ctx {
        record: "lease",
        state: record.status.name(),
    };
    let present = record.present();
    let kind = record.kind;
    let core = LeaseCore::new(
        record.id,
        record.job,
        record.lane,
        record.class,
        record.holder,
        kind,
        record.granted_at,
    );
    match record.status {
        LeaseStatus::Active => {
            ctx.only(&present, &["heartbeat_at", "heartbeat_within"])?;
            let heartbeat_at = ctx.need(record.heartbeat_at, "heartbeat_at")?;
            let within = ctx.need(record.heartbeat_within, "heartbeat_within")?;
            let terms = LeaseTerms::new(within);
            Ok(Lease::Active(ActiveLease::from_parts(
                core,
                heartbeat_at,
                terms,
            )))
        }
        LeaseStatus::Finished => {
            ctx.only(&present, &["ended_at"])?;
            check_kind(kind, WorkKind::Command, "Finished")?;
            ended(&ctx, core, record.ended_at, LeaseEnd::Finished)
        }
        LeaseStatus::Released => {
            ctx.only(&present, &["ended_at"])?;
            check_kind(kind, WorkKind::Manual, "Released")?;
            ended(&ctx, core, record.ended_at, LeaseEnd::Released)
        }
        LeaseStatus::Expired => {
            ctx.only(&present, &["ended_at", "expiry"])?;
            let reason = ctx.need(record.expiry, "expiry")?;
            ended(&ctx, core, record.ended_at, LeaseEnd::Expired(reason))
        }
    }
}

fn check_kind(work: WorkKind, required: WorkKind, end: &'static str) -> Result<(), RestoreError> {
    if work == required {
        Ok(())
    } else {
        Err(RestoreError::WorkEndMismatch {
            record: "lease",
            work,
            end,
        })
    }
}

fn ended(
    ctx: &Ctx,
    core: LeaseCore,
    ended_at: Option<Timestamp>,
    end: LeaseEnd,
) -> Result<Lease, RestoreError> {
    let ended_at = ctx.need(ended_at, "ended_at")?;
    Ok(Lease::Ended(EndedLease::from_parts(core, ended_at, end)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, class, job_id, lane_name, lease_id, owner_named, secs};

    fn lease_record(kind: WorkKind, status: LeaseStatus) -> LeaseRecord {
        LeaseRecord {
            id: lease_id(1),
            job: job_id(1),
            lane: lane_name("local"),
            class: class("build"),
            holder: owner_named("agent"),
            kind,
            granted_at: at(2),
            status,
            heartbeat_at: None,
            heartbeat_within: None,
            ended_at: None,
            expiry: None,
        }
    }

    #[test]
    fn leases_in_each_state_with_their_own_fields_are_restored() {
        let active = LeaseRecord {
            heartbeat_at: Some(at(3)),
            heartbeat_within: Some(secs(60)),
            ..lease_record(WorkKind::Command, LeaseStatus::Active)
        };
        let Lease::Active(active) = lease(active).unwrap() else {
            panic!("an active record restores as an active lease");
        };
        assert_eq!(active.heartbeat_at(), at(3));
        assert_eq!(active.terms(), LeaseTerms::new(secs(60)));
        assert_eq!(active.lane(), &lane_name("local"));

        let cases = [
            (
                WorkKind::Command,
                LeaseStatus::Finished,
                None,
                LeaseEnd::Finished,
            ),
            (
                WorkKind::Manual,
                LeaseStatus::Released,
                None,
                LeaseEnd::Released,
            ),
            (
                WorkKind::Manual,
                LeaseStatus::Expired,
                Some(LeaseExpiry::HeartbeatOverdue),
                LeaseEnd::Expired(LeaseExpiry::HeartbeatOverdue),
            ),
        ];
        for (kind, status, expiry, end) in cases {
            let record = LeaseRecord {
                ended_at: Some(at(9)),
                expiry,
                ..lease_record(kind, status)
            };
            let Lease::Ended(ended) = lease(record).unwrap() else {
                panic!("an ended record restores as an ended lease");
            };
            assert_eq!((ended.end(), ended.ended_at()), (end, at(9)));
        }
    }

    #[test]
    fn a_lease_whose_end_does_not_fit_its_work_is_refused() {
        let released_command = LeaseRecord {
            ended_at: Some(at(9)),
            ..lease_record(WorkKind::Command, LeaseStatus::Released)
        };
        assert_eq!(
            lease(released_command).unwrap_err(),
            RestoreError::WorkEndMismatch {
                record: "lease",
                work: WorkKind::Command,
                end: "Released"
            }
        );
        let finished_manual = LeaseRecord {
            ended_at: Some(at(9)),
            ..lease_record(WorkKind::Manual, LeaseStatus::Finished)
        };
        assert_eq!(
            lease(finished_manual).unwrap_err(),
            RestoreError::WorkEndMismatch {
                record: "lease",
                work: WorkKind::Manual,
                end: "Finished"
            }
        );
    }

    #[test]
    fn a_lease_with_missing_or_foreign_fields_is_refused() {
        let active_without_window = LeaseRecord {
            heartbeat_at: Some(at(3)),
            ..lease_record(WorkKind::Command, LeaseStatus::Active)
        };
        assert_eq!(
            lease(active_without_window).unwrap_err(),
            RestoreError::MissingField {
                record: "lease",
                state: "active",
                field: "heartbeat_within"
            }
        );
        let active_with_end = LeaseRecord {
            heartbeat_at: Some(at(3)),
            heartbeat_within: Some(secs(60)),
            ended_at: Some(at(4)),
            ..lease_record(WorkKind::Command, LeaseStatus::Active)
        };
        assert_eq!(
            lease(active_with_end).unwrap_err(),
            RestoreError::UnexpectedField {
                record: "lease",
                state: "active",
                field: "ended_at"
            }
        );
        let expired_without_reason = LeaseRecord {
            ended_at: Some(at(4)),
            ..lease_record(WorkKind::Command, LeaseStatus::Expired)
        };
        assert_eq!(
            lease(expired_without_reason).unwrap_err(),
            RestoreError::MissingField {
                record: "lease",
                state: "expired",
                field: "expiry"
            }
        );
    }
}
