//! The words of the work copies in `clean`: one line for each copy of the
//! ledger, with the reason in plain words.
//!
//! ```text
//!   work copy agent-1 (/work/copies/agent-1): removed, 3 GiB
//!   work copy agent-2 (/work/copies/agent-2): would remove, 1.2 GiB
//!   work copy agent-3: kept: its owner has not ended
//!   work copy agent-4 (/work/copies/agent-4): kept: not held: a lease runs a job in it or in a workspace that overlaps it
//!   work copy agent-5 (/work/copies/agent-5): kept under the hold: 1 process has its working directory inside it
//! ```
//!
//! # Invariants
//!
//! - Every reason is one sentence, and every time is UTC with a `Z`, as the
//!   other commands write it.
//! - A copy that stays names no root: it is the holding that is named, and
//!   the root is in the settings. A candidate names its root.
//! - A copy that was removed says how many processes could not be placed, only
//!   when it is not zero.
//! - What was decided is [`plan_remove`](lanectl::domain::holding::plan_remove)
//!   and [`RemoveCandidate::confirm`](lanectl::domain::holding::RemoveCandidate::confirm)'s;
//!   this module words it.

use lanectl::app::{RemoveOutcome, RemovePlanView, WorkCopyRun};
use lanectl::domain::cleanup::KeepRef;
use lanectl::domain::guard::InsideDoubt;
use lanectl::domain::holding::{HolderDoubt, OverlapWith, StayWhy};
use lanectl::domain::worktree::Inner;

use super::{in_use_text, utc};

/// How many processes, in words.
fn processes(count: u64) -> String {
    if count == 1 {
        "1 process".to_owned()
    } else {
        format!("{count} processes")
    }
}

/// A keep, in words: where it is written, or its id when it was declared.
fn keep_text(keep: &KeepRef) -> String {
    match keep {
        KeepRef::Settings(path) => path.to_string(),
        KeepRef::Declared(id) => format!("declared keep {id}"),
    }
}

/// Why a work copy stays, in words.
pub(super) fn stay_why_text(why: &StayWhy) -> String {
    match why {
        StayWhy::Missing => "nothing is at its root".to_owned(),
        StayWhy::NotPlainDir => "its root is a link, or not a directory".to_owned(),
        StayWhy::Overlaps(OverlapWith::Holding(other)) => {
            format!("its root overlaps the root of the holding {other}")
        }
        StayWhy::Overlaps(OverlapWith::Workspace(key)) => {
            format!("its root overlaps the workspace {key}")
        }
        StayWhy::Overlaps(OverlapWith::Guarded(dir)) => format!(
            "its root overlaps the {} directory, which is never removed",
            dir.name()
        ),
        StayWhy::PlaceUnknown => "where its root stands could not be told".to_owned(),
        StayWhy::Kept(keep) => format!("a keep covers its root ({})", keep_text(keep)),
        StayWhy::KeepInside(keeps) => format!(
            "a keep is inside it ({})",
            keeps.iter().map(keep_text).collect::<Vec<_>>().join(", ")
        ),
        StayWhy::KeepUnknown(keep) => format!(
            "whether a keep covers its root could not be told ({})",
            keep_text(keep)
        ),
        StayWhy::OtherVolume => "it is on another volume than the one that ran short".to_owned(),
        StayWhy::VolumeUnknown => "which volume it is on could not be told".to_owned(),
        StayWhy::Unreadable => "it could not be read all through".to_owned(),
        StayWhy::InnerWorkTree(Inner::Some { count: 1 }) => {
            "another work tree is inside it".to_owned()
        }
        StayWhy::InnerWorkTree(Inner::Some { count }) => {
            format!("{count} other work trees are inside it")
        }
        StayWhy::InnerWorkTree(Inner::Unknown) => {
            "not every directory in it could be looked into for another work tree".to_owned()
        }
        StayWhy::InnerWorkTree(Inner::TimedOut) => {
            "the look for another work tree in it ran out of time".to_owned()
        }
        StayWhy::InnerWorkTree(Inner::Cancelled) => {
            "the look for another work tree in it was cancelled".to_owned()
        }
        StayWhy::InnerWorkTree(Inner::None) => "another work tree may be inside it".to_owned(),
        StayWhy::ProcessesInside(count) => format!(
            "{} {} their working directory inside it",
            processes(u64::from(*count)),
            if *count == 1 { "has" } else { "have" }
        ),
        StayWhy::InsideUnknown(InsideDoubt::Listing) => {
            "the process table could not be listed".to_owned()
        }
        StayWhy::InsideUnknown(InsideDoubt::Owners) => {
            "whose processes are whose could not be told".to_owned()
        }
        StayWhy::InsideUnknown(InsideDoubt::Unplaced(own)) => format!(
            "{} of yours could not be placed",
            processes(own.len() as u64)
        ),
        StayWhy::HolderActive => "its owner has not ended".to_owned(),
        StayWhy::HolderUnknown(HolderDoubt::NoJob) => {
            "no job of its owner was ever recorded, so when it ended cannot be told".to_owned()
        }
        StayWhy::HolderUnread => "the store could not be read for its owner".to_owned(),
        StayWhy::InGrace { ended, until } => format!(
            "its owner ended at {}, and it is left alone until {}",
            utc(*ended),
            utc(*until)
        ),
        StayWhy::KeyUnread => "its root could not be made a key".to_owned(),
        StayWhy::NotHeld => "the hold taken is not the hold of its root".to_owned(),
        StayWhy::RootMoved => "its root is not where it was when it was held".to_owned(),
        StayWhy::NoRoom => "the hold would run out before the removal could finish".to_owned(),
    }
}

/// How the removal of a candidate came out, in words.
fn outcome_text(outcome: &RemoveOutcome, size: impl std::fmt::Display) -> String {
    match outcome {
        RemoveOutcome::Removed { unplaced: 0 } => format!("removed, {size}"),
        RemoveOutcome::Removed { unplaced } => format!(
            "removed, {size}; {} could not be placed",
            processes(u64::from(*unplaced))
        ),
        RemoveOutcome::WouldRemove => format!("would remove, {size}"),
        RemoveOutcome::Refused(why) => format!("kept: not held: {}", in_use_text(*why)),
        RemoveOutcome::Replanned(why) => format!("kept under the hold: {}", stay_why_text(why)),
        RemoveOutcome::OwnProcessUnreadable => {
            "kept: the process lanectl runs as could not be read, so it could not be held"
                .to_owned()
        }
        RemoveOutcome::StoreUnread => {
            "kept: the store could not be read again under the hold".to_owned()
        }
        RemoveOutcome::Failed(words) => {
            format!("could not be removed, or not all of it: {words}")
        }
    }
}

/// What came of one work copy of the ledger, as a line.
pub(super) fn work_copy_line(run: &WorkCopyRun) -> String {
    let name = &run.holding;
    match (&run.plan, &run.outcome) {
        (RemovePlanView::Keep(why), _) => {
            format!("work copy {name}: kept: {}", stay_why_text(why))
        }
        (RemovePlanView::Candidate { root, size }, Some(outcome)) => {
            format!("work copy {name} ({root}): {}", outcome_text(outcome, size))
        }
        (RemovePlanView::Candidate { root, size }, None) => {
            format!("work copy {name} ({root}): a candidate, {size}")
        }
    }
}

/// Whether the copy was removed (or would be, in a dry run), and what it took.
pub(super) fn removed_size(run: &WorkCopyRun) -> Option<u64> {
    match (&run.plan, &run.outcome) {
        (
            RemovePlanView::Candidate { size, .. },
            Some(RemoveOutcome::Removed { .. } | RemoveOutcome::WouldRemove),
        ) => Some(size.get()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanectl::domain::health::Bytes;
    use lanectl::domain::holding::{GuardedDir, HoldingRoot};
    use lanectl::domain::ids::{HoldingName, WorkspaceKey};
    use lanectl::domain::queue::InUse;
    use lanectl::domain::time::Timestamp;

    fn run(plan: RemovePlanView, outcome: Option<RemoveOutcome>) -> WorkCopyRun {
        WorkCopyRun {
            holding: HoldingName::new("agent-1").unwrap(),
            plan,
            outcome,
        }
    }

    fn candidate() -> RemovePlanView {
        RemovePlanView::Candidate {
            root: HoldingRoot::new("/work/copies/agent-1").unwrap(),
            size: Bytes::new(3 << 30),
        }
    }

    #[test]
    fn a_candidate_says_what_came_of_it_with_its_root_and_size() {
        let line = |outcome| work_copy_line(&run(candidate(), Some(outcome)));
        assert_eq!(
            line(RemoveOutcome::Removed { unplaced: 0 }),
            "work copy agent-1 (/work/copies/agent-1): removed, 3 GiB"
        );
        assert_eq!(
            line(RemoveOutcome::Removed { unplaced: 2 }),
            "work copy agent-1 (/work/copies/agent-1): removed, 3 GiB; 2 processes could not be placed"
        );
        assert_eq!(
            line(RemoveOutcome::WouldRemove),
            "work copy agent-1 (/work/copies/agent-1): would remove, 3 GiB"
        );
        assert_eq!(
            line(RemoveOutcome::Refused(InUse::Leased)),
            "work copy agent-1 (/work/copies/agent-1): kept: not held: a lease runs a job in it or in a workspace that overlaps it"
        );
        assert_eq!(
            line(RemoveOutcome::Replanned(StayWhy::HolderActive)),
            "work copy agent-1 (/work/copies/agent-1): kept under the hold: its owner has not ended"
        );
        assert_eq!(
            line(RemoveOutcome::Failed(
                "the directory could not be removed".to_owned()
            )),
            "work copy agent-1 (/work/copies/agent-1): could not be removed, or not all of it: the directory could not be removed"
        );
    }

    #[test]
    fn a_copy_that_stays_names_the_holding_and_the_reason_and_no_root() {
        assert_eq!(
            work_copy_line(&run(RemovePlanView::Keep(StayWhy::Missing), None)),
            "work copy agent-1: kept: nothing is at its root"
        );
        assert_eq!(
            work_copy_line(&run(
                RemovePlanView::Keep(StayWhy::InGrace {
                    ended: Timestamp::from_micros(0),
                    until: Timestamp::from_micros(600_000_000),
                }),
                None
            )),
            "work copy agent-1: kept: its owner ended at 1970-01-01T00:00:00Z, and it is left alone until 1970-01-01T00:10:00Z"
        );
    }

    #[test]
    fn a_reason_about_the_processes_and_the_trees_inside_agrees_with_its_number() {
        assert_eq!(
            stay_why_text(&StayWhy::ProcessesInside(1)),
            "1 process has their working directory inside it"
        );
        assert_eq!(
            stay_why_text(&StayWhy::ProcessesInside(3)),
            "3 processes have their working directory inside it"
        );
        assert_eq!(
            stay_why_text(&StayWhy::InnerWorkTree(Inner::Some { count: 1 })),
            "another work tree is inside it"
        );
        assert_eq!(
            stay_why_text(&StayWhy::InnerWorkTree(Inner::Some { count: 2 })),
            "2 other work trees are inside it"
        );
    }

    #[test]
    fn a_root_that_overlaps_names_what_it_overlaps() {
        assert_eq!(
            stay_why_text(&StayWhy::Overlaps(OverlapWith::Holding(
                HoldingName::new("cache").unwrap()
            ))),
            "its root overlaps the root of the holding cache"
        );
        assert_eq!(
            stay_why_text(&StayWhy::Overlaps(OverlapWith::Workspace(
                WorkspaceKey::new("/work/a").unwrap()
            ))),
            "its root overlaps the workspace /work/a"
        );
        assert_eq!(
            stay_why_text(&StayWhy::Overlaps(OverlapWith::Guarded(GuardedDir::Home))),
            "its root overlaps the home directory, which is never removed"
        );
    }

    #[test]
    fn only_a_copy_removed_or_that_would_be_has_a_size_to_count() {
        let size = |outcome| removed_size(&run(candidate(), outcome));
        assert_eq!(
            size(Some(RemoveOutcome::Removed { unplaced: 0 })),
            Some(3 << 30)
        );
        assert_eq!(size(Some(RemoveOutcome::WouldRemove)), Some(3 << 30));
        assert_eq!(size(Some(RemoveOutcome::Refused(InUse::Waiting))), None);
        assert_eq!(size(None), None);
        assert_eq!(
            removed_size(&run(RemovePlanView::Keep(StayWhy::Missing), None)),
            None
        );
    }
}
