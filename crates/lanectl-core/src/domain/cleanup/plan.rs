//! Whether a workspace is a candidate for cleaning now (rules R-C1, R-C5 and
//! R-C8).
//!
//! ```text
//!   plan(use, now, mode, idle_after, scope, volume, busy)
//!        mode Off                                  ──> Keep(ModeOff)
//!        used less than idle_after ago             ──> Keep(RecentlyUsed)
//!        scope over a volume, workspace elsewhere  ──> Keep(OtherVolume)
//!        scope over a volume, answer not known     ──> Keep(VolumeUnknown)
//!        a process may be writing there            ──> Keep(Busy)
//!        whether one is cannot be told             ──> Keep(BusyUnknown)
//!        otherwise                                 ──> Candidate
//! ```
//!
//! # Invariants
//!
//! - [`plan`] is the one place that decides it. The use case calls it before it
//!   holds a workspace and again, with a fresh [`Busy`], right before it removes
//!   anything, and matches on what it returns both times; it does not look at
//!   the mode, the time, the volume or the processes itself.
//! - The first reason that applies is the one given, in the order above, so
//!   nothing is looked at for a workspace the mode or the time already rules
//!   out.
//! - The volume answer matters only for a scope over a volume; for
//!   [`CleanScope::All`] it is not read. `None` means it was not asked: the
//!   mode does not inspect ([`CleanMode::inspects`]) or the scope has no
//!   volume. Where a volume is needed and there is no answer, the workspace is
//!   kept as [`KeepReason::VolumeUnknown`].
//! - The mode decides through [`CleanMode::inspects`] only; this is the one
//!   place that turns a mode that does not inspect into
//!   [`KeepReason::ModeOff`].
//! - A workspace used exactly `idle_after` ago is idle: the limit is the first
//!   moment it is long enough.

use super::{CleanMode, CleanScope};
use crate::domain::guard::Busy;
use crate::domain::ids::WorkspaceKey;
use crate::domain::time::{Span, Timestamp};

/// When a workspace was last used: the newest time of any job recorded in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceUse {
    /// The workspace.
    pub workspace: WorkspaceKey,
    /// The newest time any job in it was queued, seen waiting, started or
    /// ended.
    pub last_used: Timestamp,
}

/// Whether a workspace is on the volume a disk shortage is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeAnswer {
    /// It is on that volume.
    Same,
    /// It is on another volume.
    Other,
    /// The adapter could not say.
    Unknown,
}

/// Why a workspace is left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepReason {
    /// Cleaning is turned off.
    ModeOff,
    /// It was used less than `cleanup.idle_after` ago.
    RecentlyUsed,
    /// A disk shortage on a volume asked, and the workspace is on another.
    OtherVolume,
    /// A disk shortage on a volume asked, and which volume the workspace is on
    /// could not be told.
    VolumeUnknown,
    /// A process that may write there is inside it or an overlapping workspace.
    Busy,
    /// Whether such a process is there could not be told.
    BusyUnknown,
}

/// What to do with one workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// It may be cleaned: hold it, look again, and remove what is selected.
    Candidate,
    /// It is left alone, for this reason.
    Keep(KeepReason),
}

/// Decides whether `use_` is a candidate for cleaning at `now`.
pub fn plan(
    use_: &WorkspaceUse,
    now: Timestamp,
    mode: CleanMode,
    idle_after: Span,
    scope: &CleanScope,
    volume: Option<VolumeAnswer>,
    busy: &Busy,
) -> Plan {
    if !mode.inspects() {
        return Plan::Keep(KeepReason::ModeOff);
    }
    if now.since(use_.last_used) < idle_after {
        return Plan::Keep(KeepReason::RecentlyUsed);
    }
    if scope.volume().is_some() {
        match volume {
            Some(VolumeAnswer::Same) => {}
            Some(VolumeAnswer::Other) => return Plan::Keep(KeepReason::OtherVolume),
            Some(VolumeAnswer::Unknown) | None => {
                return Plan::Keep(KeepReason::VolumeUnknown);
            }
        }
    }
    match busy {
        Busy::Busy(_) => Plan::Keep(KeepReason::Busy),
        Busy::Unknown(_) => Plan::Keep(KeepReason::BusyUnknown),
        Busy::Idle => Plan::Candidate,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::{Doubt, Writer};
    use crate::domain::health::{Reaction, ReactionOrder, VolumeName};
    use crate::domain::testkit::{at, secs};

    const IDLE: Span = Span::from_secs(1800);

    fn used_at(last: i64) -> WorkspaceUse {
        WorkspaceUse {
            workspace: WorkspaceKey::new("/work/ws").unwrap(),
            last_used: at(last),
        }
    }

    fn run(
        last: i64,
        now: i64,
        mode: CleanMode,
        scope: &CleanScope,
        volume: VolumeAnswer,
        busy: &Busy,
    ) -> Plan {
        plan(
            &used_at(last),
            at(now),
            mode,
            IDLE,
            scope,
            Some(volume),
            busy,
        )
    }

    fn disk_scope() -> CleanScope {
        let order = ReactionOrder::Disk {
            volume: VolumeName::new("/").unwrap(),
            reactions: vec![crate::domain::health::DiskReaction::Clean],
        };
        match order.reactions().into_iter().next() {
            Some(Reaction::Clean(scope)) => scope,
            other => panic!("no clean reaction: {other:?}"),
        }
    }

    #[test]
    fn a_workspace_idle_long_enough_that_nobody_uses_is_a_candidate_in_both_modes() {
        for mode in [CleanMode::DryRun, CleanMode::On] {
            let found = run(
                0,
                5000,
                mode,
                &CleanScope::All,
                VolumeAnswer::Same,
                &Busy::Idle,
            );
            assert_eq!(found, Plan::Candidate, "{mode:?}");
        }
    }

    #[test]
    fn the_mode_off_keeps_everything_and_is_the_first_reason() {
        let busy = Busy::Unknown(vec![Doubt::Listing]);
        let found = run(
            4999,
            5000,
            CleanMode::Off,
            &disk_scope(),
            VolumeAnswer::Other,
            &busy,
        );
        assert_eq!(found, Plan::Keep(KeepReason::ModeOff));
    }

    #[test]
    fn a_workspace_used_less_than_idle_after_ago_is_kept_and_exactly_that_long_is_idle() {
        let all = CleanScope::All;
        let just_short = run(
            3201,
            5000,
            CleanMode::On,
            &all,
            VolumeAnswer::Same,
            &Busy::Idle,
        );
        assert_eq!(just_short, Plan::Keep(KeepReason::RecentlyUsed));
        let at_limit = run(
            3200,
            5000,
            CleanMode::On,
            &all,
            VolumeAnswer::Same,
            &Busy::Idle,
        );
        assert_eq!(at_limit, Plan::Candidate);
        let clock_back = run(
            6000,
            5000,
            CleanMode::On,
            &all,
            VolumeAnswer::Same,
            &Busy::Idle,
        );
        assert_eq!(clock_back, Plan::Keep(KeepReason::RecentlyUsed));
        let zero = plan(
            &used_at(100),
            at(100),
            CleanMode::On,
            secs(0),
            &CleanScope::All,
            Some(VolumeAnswer::Same),
            &Busy::Idle,
        );
        assert_eq!(zero, Plan::Candidate);
    }

    #[test]
    fn a_mode_that_does_not_inspect_keeps_the_workspace_without_any_answer() {
        let busy = Busy::Unknown(vec![Doubt::Listing]);
        for scope in [CleanScope::All, disk_scope()] {
            for mode in CleanMode::ALL {
                let found = plan(&used_at(0), at(5000), mode, IDLE, &scope, None, &busy);
                if mode.inspects() {
                    let expected = if scope.volume().is_some() {
                        KeepReason::VolumeUnknown
                    } else {
                        KeepReason::BusyUnknown
                    };
                    assert_eq!(found, Plan::Keep(expected), "{mode:?}");
                } else {
                    assert_eq!(found, Plan::Keep(KeepReason::ModeOff), "{mode:?}");
                }
            }
        }
    }

    #[test]
    fn a_scope_over_a_volume_keeps_a_workspace_that_is_elsewhere_or_whose_volume_is_unknown() {
        let scope = disk_scope();
        let other = run(
            0,
            5000,
            CleanMode::On,
            &scope,
            VolumeAnswer::Other,
            &Busy::Idle,
        );
        assert_eq!(other, Plan::Keep(KeepReason::OtherVolume));
        let unknown = run(
            0,
            5000,
            CleanMode::On,
            &scope,
            VolumeAnswer::Unknown,
            &Busy::Idle,
        );
        assert_eq!(unknown, Plan::Keep(KeepReason::VolumeUnknown));
        let same = run(
            0,
            5000,
            CleanMode::On,
            &scope,
            VolumeAnswer::Same,
            &Busy::Idle,
        );
        assert_eq!(same, Plan::Candidate);
    }

    #[test]
    fn the_volume_answer_is_not_read_for_a_scope_over_all() {
        for answer in [
            VolumeAnswer::Same,
            VolumeAnswer::Other,
            VolumeAnswer::Unknown,
        ] {
            let found = run(
                0,
                5000,
                CleanMode::On,
                &CleanScope::All,
                answer,
                &Busy::Idle,
            );
            assert_eq!(found, Plan::Candidate, "{answer:?}");
        }
    }

    #[test]
    fn a_writer_keeps_the_workspace_and_a_doubt_about_one_keeps_it_with_its_own_reason() {
        let writer = Writer {
            process: crate::domain::testkit::pid(7, 1),
            class: crate::domain::guard::Class::NotHeavy,
        };
        let busy = Busy::Busy(vec![writer]);
        let kept = run(
            0,
            5000,
            CleanMode::On,
            &CleanScope::All,
            VolumeAnswer::Same,
            &busy,
        );
        assert_eq!(kept, Plan::Keep(KeepReason::Busy));
        let unsure = Busy::Unknown(vec![Doubt::Listing]);
        let doubtful = run(
            0,
            5000,
            CleanMode::On,
            &CleanScope::All,
            VolumeAnswer::Same,
            &unsure,
        );
        assert_eq!(doubtful, Plan::Keep(KeepReason::BusyUnknown));
    }

    #[test]
    fn the_reasons_come_in_the_order_the_module_doc_gives() {
        let busy = Busy::Unknown(vec![Doubt::Listing]);
        let scope = disk_scope();
        let recent = run(
            4999,
            5000,
            CleanMode::On,
            &scope,
            VolumeAnswer::Other,
            &busy,
        );
        assert_eq!(recent, Plan::Keep(KeepReason::RecentlyUsed));
        let volume = run(0, 5000, CleanMode::On, &scope, VolumeAnswer::Other, &busy);
        assert_eq!(volume, Plan::Keep(KeepReason::OtherVolume));
        let last = run(0, 5000, CleanMode::On, &scope, VolumeAnswer::Same, &busy);
        assert_eq!(last, Plan::Keep(KeepReason::BusyUnknown));
    }
}
