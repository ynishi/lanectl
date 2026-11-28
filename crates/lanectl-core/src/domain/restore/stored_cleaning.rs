//! Rebuilding a hold for a cleaning from its stored fields.

use super::{Ctx, RestoreError};
use crate::domain::cleanup::WorkspaceGroup;
use crate::domain::owner::Owner;
use crate::domain::queue::Cleaning;
use crate::domain::time::Timestamp;

/// The fields a store keeps for a hold.
#[derive(Debug, Clone)]
pub(crate) struct CleaningRecord {
    pub(crate) group: WorkspaceGroup,
    pub(crate) holder: Owner,
    pub(crate) began_at: Timestamp,
    pub(crate) until: Timestamp,
}

/// Rebuilds the hold from its stored fields.
///
/// # Errors
///
/// [`RestoreError::MissingField`] when the holder has no process to look at: a
/// hold is made from a process, so one that names none was not made by a
/// cleaning.
pub(crate) fn cleaning(record: CleaningRecord) -> Result<Cleaning, RestoreError> {
    let ctx = Ctx {
        record: "cleaning",
        state: "stored",
    };
    ctx.need(
        record.holder.evidence().identities().next(),
        "holder process",
    )?;
    Ok(Cleaning::from_parts(
        record.group,
        record.holder,
        record.began_at,
        record.until,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::WorkspaceKey;
    use crate::domain::owner::Evidence;
    use crate::domain::testkit::{at, name, owner_named, pid};

    fn group() -> WorkspaceGroup {
        WorkspaceGroup::alone(WorkspaceKey::new("/w/a").unwrap())
    }

    #[test]
    fn a_holder_with_a_process_is_restored_as_stored() {
        let holder = Owner::new(name("lanectl-daemon"), Evidence::process(pid(7, 10)));
        let record = CleaningRecord {
            group: group(),
            holder: holder.clone(),
            began_at: at(1),
            until: at(9),
        };
        let restored = cleaning(record).unwrap();
        assert_eq!(restored.group(), &group());
        assert_eq!(restored.holder(), &holder);
        assert_eq!((restored.began_at(), restored.until()), (at(1), at(9)));
    }

    #[test]
    fn a_holder_with_no_process_is_refused() {
        let record = CleaningRecord {
            group: group(),
            holder: owner_named("lanectl-daemon"),
            began_at: at(1),
            until: at(9),
        };
        assert_eq!(
            cleaning(record),
            Err(RestoreError::MissingField {
                record: "cleaning",
                state: "stored",
                field: "holder process",
            })
        );
    }
}
