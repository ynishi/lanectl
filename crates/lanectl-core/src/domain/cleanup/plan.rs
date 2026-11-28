//! Whether a workspace is a candidate for cleaning now (rules R-C1, R-C5 and
//! R-C8).
//!
//! ```text
//!   plan(use, now, idle_after, scope, Inspection)
//!        Inspection::Skipped (the mode does not inspect)   ──> Keep(ModeOff)
//!        Inspection::Done(Findings { keep, volume, busy }):
//!        a keep covers it, or is inside it         ──> Keep(Declared(ref))
//!        whether a keep does cannot be told        ──> Keep(KeepUnknown(ref))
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
//!   holds a workspace and again, with a fresh [`Busy`] and the keeps read
//!   again, right before it removes anything, and matches on what it returns
//!   both times; it does not look at the keeps, the time, the volume or the
//!   processes itself.
//! - The first reason that applies is the one given, in the order above, so
//!   nothing is looked at for a workspace the mode, a keep or the time already
//!   rules out.
//! - Whether the findings were asked for is one value, [`Inspection`], and not
//!   a field that may be missing. A mode that does not inspect
//!   ([`CleanMode::inspects`](super::CleanMode::inspects)) gives
//!   [`Inspection::Skipped`], and [`plan`] answers [`KeepReason::ModeOff`] and
//!   reads nothing else. A mode that does inspect gives [`Inspection::Done`]
//!   with every finding there is ([`Findings`] has no field that may be
//!   absent), so "not asked" cannot be taken for "could not be told". The mode
//!   itself is not an input of [`plan`], so a mode that inspects cannot be
//!   given with nothing found. The use case asks
//!   [`CleanMode::inspects`](super::CleanMode::inspects) once, to decide whether
//!   to look at all; this is the one place that turns that into
//!   [`KeepReason::ModeOff`].
//! - A keep that could not be told is [`KeepAnswer::Unknown`], which names the
//!   keep, and the workspace is kept as [`KeepReason::KeepUnknown`] with it.
//! - A keep inside the workspace keeps the whole workspace, the same as one
//!   that covers it ([`KeepAnswer::Inside`] gives `Declared` with the first
//!   keep). This is the rule until the output of the rest of a workspace can
//!   be cleaned around a keep that is inside it: until then a keep that a
//!   person declared is never quietly ignored, and the path of the keep is
//!   carried in the answer so that the later rule has what it needs.
//! - The volume finding ([`VolumeFinding`]) matters only for a scope over a
//!   volume; for [`CleanScope::All`] it is not read, whichever it is. Where the
//!   scope is over a volume and the finding is not an answer
//!   ([`VolumeFinding::NotNeeded`], or an [`Unknown`](VolumeAnswer::Unknown)
//!   one), the workspace is kept as [`KeepReason::VolumeUnknown`].
//! - A workspace used exactly `idle_after` ago is idle: the limit is the first
//!   moment it is long enough.

use super::{CleanScope, KeepAnswer, KeepRef};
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
///
/// It is not `Copy`: [`Declared`](Self::Declared) and
/// [`KeepUnknown`](Self::KeepUnknown) hold a [`KeepRef`], which names a line of
/// the settings by its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeepReason {
    /// Cleaning is turned off.
    ModeOff,
    /// A keep covers the workspace, or is inside it.
    Declared(KeepRef),
    /// Whether a keep covers the workspace could not be told, because the path
    /// of this keep could not be read.
    KeepUnknown(KeepRef),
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// It may be cleaned: hold it, look again, and remove what is selected.
    Candidate,
    /// It is left alone, for this reason.
    Keep(KeepReason),
}

/// What was found out about the volume of a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeFinding {
    /// The scope is not over a volume, so it was not asked.
    NotNeeded,
    /// The scope is over a volume, and this is what was answered.
    Asked(VolumeAnswer),
}

/// What the outside world answered about one workspace when the mode looked,
/// for [`plan`] to decide on. Every finding is there: one that could not be
/// told is a value of its own, never a missing one.
#[derive(Debug, Clone, Copy)]
pub struct Findings<'a> {
    /// What the keeps in force say of it.
    pub keep: &'a KeepAnswer,
    /// Whether it is on the volume a disk shortage is about.
    pub volume: VolumeFinding,
    /// Whether a process may be writing there.
    pub busy: &'a Busy,
}

/// Whether the outside world was asked about a workspace, and what it said.
#[derive(Debug, Clone, Copy)]
pub enum Inspection<'a> {
    /// The mode does not inspect (`CleanMode::inspects`), so nothing was
    /// asked, and [`plan`] keeps the workspace for the mode.
    Skipped,
    /// The mode inspects; these are the findings.
    Done(Findings<'a>),
}

/// Decides whether `use_` is a candidate for cleaning at `now`.
pub fn plan(
    use_: &WorkspaceUse,
    now: Timestamp,
    idle_after: Span,
    scope: &CleanScope,
    inspection: Inspection<'_>,
) -> Plan {
    let Inspection::Done(found) = inspection else {
        return Plan::Keep(KeepReason::ModeOff);
    };
    match found.keep {
        KeepAnswer::Covers(keep) => {
            return Plan::Keep(KeepReason::Declared(keep.clone()));
        }
        KeepAnswer::Inside(keeps) => {
            if let Some(first) = keeps.first() {
                return Plan::Keep(KeepReason::Declared(first.reference()));
            }
        }
        KeepAnswer::Unknown(keep) => return Plan::Keep(KeepReason::KeepUnknown(keep.clone())),
        KeepAnswer::NotCovered => {}
    }
    if now.since(use_.last_used) < idle_after {
        return Plan::Keep(KeepReason::RecentlyUsed);
    }
    if scope.volume().is_some() {
        match found.volume {
            VolumeFinding::Asked(VolumeAnswer::Same) => {}
            VolumeFinding::Asked(VolumeAnswer::Other) => {
                return Plan::Keep(KeepReason::OtherVolume);
            }
            VolumeFinding::Asked(VolumeAnswer::Unknown) | VolumeFinding::NotNeeded => {
                return Plan::Keep(KeepReason::VolumeUnknown);
            }
        }
    }
    match found.busy {
        Busy::Busy(_) => Plan::Keep(KeepReason::Busy),
        Busy::Unknown(_) => Plan::Keep(KeepReason::BusyUnknown),
        Busy::Idle => Plan::Candidate,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DeclaredKeep, Keep, KeepPath};
    use super::*;
    use crate::domain::guard::{Doubt, Writer};
    use crate::domain::health::{Reaction, ReactionOrder, VolumeName};
    use crate::domain::ids::KeepId;
    use crate::domain::testkit::{at, secs};

    const IDLE: Span = Span::from_secs(1800);

    fn used_at(last: i64) -> WorkspaceUse {
        WorkspaceUse {
            workspace: WorkspaceKey::new("/work/ws").unwrap(),
            last_used: at(last),
        }
    }

    /// The plan of a workspace used at `last`, judged at `now`, in a scope that
    /// no keep touches.
    fn run(last: i64, now: i64, scope: &CleanScope, volume: VolumeFinding, busy: &Busy) -> Plan {
        plan(
            &used_at(last),
            at(now),
            IDLE,
            scope,
            Inspection::Done(Findings {
                keep: &KeepAnswer::NotCovered,
                volume,
                busy,
            }),
        )
    }

    fn asked(answer: VolumeAnswer) -> VolumeFinding {
        VolumeFinding::Asked(answer)
    }

    fn keep_path(raw: &str) -> KeepPath {
        KeepPath::new(raw).unwrap()
    }

    fn declared_keep(n: u128, raw: &str) -> Keep {
        Keep::Declared(DeclaredKeep {
            id: KeepId::new(uuid::Uuid::from_u128(n)),
            path: keep_path(raw),
            owner: crate::domain::testkit::name("alpha"),
            at: at(1),
            until: None,
        })
    }

    /// The plan of a workspace that is idle, in no hurry for a volume and not
    /// busy, given only what the keeps say.
    fn with_keep(keep: &KeepAnswer) -> Plan {
        plan(
            &used_at(0),
            at(5000),
            IDLE,
            &CleanScope::All,
            Inspection::Done(Findings {
                keep,
                volume: VolumeFinding::NotNeeded,
                busy: &Busy::Idle,
            }),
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
    fn a_workspace_idle_long_enough_that_nobody_uses_is_a_candidate() {
        let found = run(
            0,
            5000,
            &CleanScope::All,
            VolumeFinding::NotNeeded,
            &Busy::Idle,
        );
        assert_eq!(found, Plan::Candidate);
    }

    #[test]
    fn a_mode_that_does_not_inspect_keeps_everything_and_is_the_first_reason() {
        // Used a moment ago, in a scope over a volume: nothing else is reached.
        for scope in [CleanScope::All, disk_scope()] {
            for last in [0, 4999] {
                let found = plan(&used_at(last), at(5000), IDLE, &scope, Inspection::Skipped);
                assert_eq!(found, Plan::Keep(KeepReason::ModeOff));
            }
        }
    }

    #[test]
    fn a_workspace_used_less_than_idle_after_ago_is_kept_and_exactly_that_long_is_idle() {
        let all = CleanScope::All;
        let none = VolumeFinding::NotNeeded;
        let just_short = run(3201, 5000, &all, none, &Busy::Idle);
        assert_eq!(just_short, Plan::Keep(KeepReason::RecentlyUsed));
        let at_limit = run(3200, 5000, &all, none, &Busy::Idle);
        assert_eq!(at_limit, Plan::Candidate);
        let clock_back = run(6000, 5000, &all, none, &Busy::Idle);
        assert_eq!(clock_back, Plan::Keep(KeepReason::RecentlyUsed));
        let zero = plan(
            &used_at(100),
            at(100),
            secs(0),
            &CleanScope::All,
            Inspection::Done(Findings {
                keep: &KeepAnswer::NotCovered,
                volume: none,
                busy: &Busy::Idle,
            }),
        );
        assert_eq!(zero, Plan::Candidate);
    }

    #[test]
    fn a_scope_over_a_volume_keeps_a_workspace_that_is_elsewhere_or_whose_volume_is_unknown() {
        let scope = disk_scope();
        let other = run(0, 5000, &scope, asked(VolumeAnswer::Other), &Busy::Idle);
        assert_eq!(other, Plan::Keep(KeepReason::OtherVolume));
        let unknown = run(0, 5000, &scope, asked(VolumeAnswer::Unknown), &Busy::Idle);
        assert_eq!(unknown, Plan::Keep(KeepReason::VolumeUnknown));
        let same = run(0, 5000, &scope, asked(VolumeAnswer::Same), &Busy::Idle);
        assert_eq!(same, Plan::Candidate);
    }

    #[test]
    fn a_scope_over_a_volume_with_no_volume_asked_keeps_the_workspace_as_unknown() {
        let found = run(
            0,
            5000,
            &disk_scope(),
            VolumeFinding::NotNeeded,
            &Busy::Idle,
        );
        assert_eq!(found, Plan::Keep(KeepReason::VolumeUnknown));
    }

    #[test]
    fn the_volume_finding_is_not_read_for_a_scope_over_all() {
        for finding in [
            VolumeFinding::NotNeeded,
            asked(VolumeAnswer::Same),
            asked(VolumeAnswer::Other),
            asked(VolumeAnswer::Unknown),
        ] {
            let found = run(0, 5000, &CleanScope::All, finding, &Busy::Idle);
            assert_eq!(found, Plan::Candidate, "{finding:?}");
        }
    }

    #[test]
    fn a_writer_keeps_the_workspace_and_a_doubt_about_one_keeps_it_with_its_own_reason() {
        let writer = Writer {
            process: crate::domain::testkit::pid(7, 1),
            class: crate::domain::guard::Class::NotHeavy,
        };
        let busy = Busy::Busy(vec![writer]);
        let all = CleanScope::All;
        let none = VolumeFinding::NotNeeded;
        let kept = run(0, 5000, &all, none, &busy);
        assert_eq!(kept, Plan::Keep(KeepReason::Busy));
        let unsure = Busy::Unknown(vec![Doubt::Listing]);
        let doubtful = run(0, 5000, &all, none, &unsure);
        assert_eq!(doubtful, Plan::Keep(KeepReason::BusyUnknown));
    }

    #[test]
    fn the_reasons_come_in_the_order_the_module_doc_gives() {
        let busy = Busy::Unknown(vec![Doubt::Listing]);
        let scope = disk_scope();
        let other = asked(VolumeAnswer::Other);
        let recent = run(4999, 5000, &scope, other, &busy);
        assert_eq!(recent, Plan::Keep(KeepReason::RecentlyUsed));
        let volume = run(0, 5000, &scope, other, &busy);
        assert_eq!(volume, Plan::Keep(KeepReason::OtherVolume));
        let last = run(0, 5000, &scope, asked(VolumeAnswer::Same), &busy);
        assert_eq!(last, Plan::Keep(KeepReason::BusyUnknown));
    }

    #[test]
    fn a_keep_that_covers_the_workspace_keeps_it_and_names_the_keep() {
        let reference = KeepRef::Declared(KeepId::new(uuid::Uuid::from_u128(4)));
        let answer = KeepAnswer::Covers(reference.clone());
        assert_eq!(
            with_keep(&answer),
            Plan::Keep(KeepReason::Declared(reference))
        );
        let line = KeepAnswer::Covers(KeepRef::Settings(keep_path("/work")));
        assert_eq!(
            with_keep(&line),
            Plan::Keep(KeepReason::Declared(KeepRef::Settings(keep_path("/work"))))
        );
    }

    #[test]
    fn a_keep_inside_the_workspace_keeps_the_whole_workspace_and_names_the_first_keep() {
        let first = declared_keep(1, "/work/ws/one");
        let second = Keep::Settings {
            path: keep_path("/work/ws/two"),
        };
        let answer = KeepAnswer::Inside(vec![first.clone(), second]);
        assert_eq!(
            with_keep(&answer),
            Plan::Keep(KeepReason::Declared(first.reference()))
        );
        // An answer that carries no keep at all has nothing to protect.
        let empty = KeepAnswer::Inside(Vec::new());
        assert_eq!(with_keep(&empty), Plan::Candidate);
    }

    #[test]
    fn a_keep_that_could_not_be_told_keeps_the_workspace_and_names_that_keep() {
        let line = KeepRef::Settings(keep_path("/work/unreadable"));
        assert_eq!(
            with_keep(&KeepAnswer::Unknown(line.clone())),
            Plan::Keep(KeepReason::KeepUnknown(line))
        );
        let declared = KeepRef::Declared(KeepId::new(uuid::Uuid::from_u128(5)));
        assert_eq!(
            with_keep(&KeepAnswer::Unknown(declared.clone())),
            Plan::Keep(KeepReason::KeepUnknown(declared))
        );
        assert_eq!(with_keep(&KeepAnswer::NotCovered), Plan::Candidate);
    }

    #[test]
    fn the_mode_off_is_given_before_a_keep_and_the_keep_before_everything_else() {
        // With nothing asked there is no keep to name: the mode is the reason.
        let skipped = plan(
            &used_at(0),
            at(5000),
            IDLE,
            &CleanScope::All,
            Inspection::Skipped,
        );
        assert_eq!(skipped, Plan::Keep(KeepReason::ModeOff));
        // Used a moment ago, on another volume, with a writer: the keep is the reason.
        let covers = KeepAnswer::Covers(KeepRef::Settings(keep_path("/work")));
        let busy = Busy::Unknown(vec![Doubt::Listing]);
        let found = plan(
            &used_at(4999),
            at(5000),
            IDLE,
            &disk_scope(),
            Inspection::Done(Findings {
                keep: &covers,
                volume: asked(VolumeAnswer::Other),
                busy: &busy,
            }),
        );
        assert_eq!(
            found,
            Plan::Keep(KeepReason::Declared(KeepRef::Settings(keep_path("/work"))))
        );
        let unknown = KeepAnswer::Unknown(KeepRef::Settings(keep_path("/work/u")));
        let found = plan(
            &used_at(4999),
            at(5000),
            IDLE,
            &disk_scope(),
            Inspection::Done(Findings {
                keep: &unknown,
                volume: asked(VolumeAnswer::Other),
                busy: &busy,
            }),
        );
        assert_eq!(
            found,
            Plan::Keep(KeepReason::KeepUnknown(KeepRef::Settings(keep_path(
                "/work/u"
            ))))
        );
    }
}
