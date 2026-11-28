//! Rebuilding the daemon's beat from its stored fields.

use super::{Ctx, RestoreError};
use crate::domain::owner::Owner;
use crate::domain::time::Timestamp;
use crate::domain::watch::DaemonBeat;

/// The fields a store keeps for the daemon's beat.
#[derive(Debug, Clone)]
pub(crate) struct BeatRecord {
    pub(crate) holder: Owner,
    pub(crate) started_at: Timestamp,
    pub(crate) beat_at: Timestamp,
}

/// Rebuilds the beat from its stored fields.
///
/// # Errors
///
/// [`RestoreError::MissingField`] when the holder has no process to look at: a
/// beat is made from a process, so one that names none was not made by the
/// daemon.
pub(crate) fn beat(record: BeatRecord) -> Result<DaemonBeat, RestoreError> {
    let ctx = Ctx {
        record: "daemon beat",
        state: "stored",
    };
    ctx.need(
        record.holder.evidence().identities().next(),
        "holder process",
    )?;
    Ok(DaemonBeat::from_parts(
        record.holder,
        record.started_at,
        record.beat_at,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::owner::Evidence;
    use crate::domain::testkit::{at, name, owner_named, pid};

    #[test]
    fn a_holder_with_a_process_is_restored_as_stored() {
        let holder = Owner::new(name("lanectl-daemon"), Evidence::process(pid(7, 10)));
        let record = BeatRecord {
            holder: holder.clone(),
            started_at: at(1),
            beat_at: at(5),
        };
        let beat = beat(record).unwrap();
        assert_eq!(beat.holder(), &holder);
        assert_eq!(beat.started_at(), at(1));
        assert_eq!(beat.beat_at(), at(5));
    }

    #[test]
    fn a_holder_with_no_process_is_refused() {
        let record = BeatRecord {
            holder: owner_named("lanectl-daemon"),
            started_at: at(1),
            beat_at: at(5),
        };
        assert_eq!(
            beat(record),
            Err(RestoreError::MissingField {
                record: "daemon beat",
                state: "stored",
                field: "holder process",
            })
        );
    }
}
