//! What is under no root of the ledger.

use super::snapshot::{CensusTerms, DirPath, DirState, Placement, Snapshot, Withheld, WithheldWhy};
use crate::domain::health::Bytes;
use crate::domain::holding::Ledger;
use crate::domain::ids::HoldingName;
use crate::domain::worktree::Read;

/// A directory under no root of the ledger, with what no holding accounts for
/// in it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Unaccounted {
    /// The directory.
    pub dir: DirPath,
    /// Its size less what the listed directories in it and the roots of the
    /// ledger in it take.
    pub residual: Bytes,
}

/// A directory whose sizes do not add up: what the directories in it take is
/// more than it takes. The adapter's way of counting and the domain's
/// assumption disagree, and that is recorded, not hidden.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Mismatch {
    /// The directory.
    pub dir: DirPath,
    /// What it takes.
    pub size: Bytes,
    /// What the directories in it take.
    pub explained: Bytes,
}

/// What the census made of one snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CensusFindings {
    /// Directories under no root with a residual of at least `min_size`.
    pub unaccounted: Vec<Unaccounted>,
    /// Directories under no root with a residual below `min_size` (they leave
    /// the reported ones).
    pub small: Vec<DirPath>,
    /// Listed directories the ledger accounts for (they leave the reported
    /// ones).
    pub held: Vec<DirPath>,
    /// Reported directories the adapter says no longer exist (they leave the
    /// reported ones).
    pub gone: Vec<DirPath>,
    /// Directories that could not be told: a placement the adapter could not
    /// make, a directory it could not read, a reported directory it could not
    /// look at, a directory with a root in it whose size could not be read.
    pub incomplete: Vec<DirPath>,
    /// Directories the census chose not to look at, or not at all of, each with
    /// its reason: a protected place, a listed directory with one in it, a scan
    /// root that was not walked because the home is not known. Not a read that
    /// failed, which is `incomplete`.
    pub withheld: Vec<Withheld>,
    /// Holdings that a listed directory is placed in and that the ledger does
    /// not have.
    pub stale: Vec<HoldingName>,
    /// Directories whose sizes do not add up.
    pub mismatch: Vec<Mismatch>,
}

fn push_once<T: PartialEq>(into: &mut Vec<T>, value: T) {
    if !into.contains(&value) {
        into.push(value);
    }
}

/// Whether the adapter did not look at all of `dir`: a read of it failed, or a
/// protected place is in it.
fn not_all_looked_at(now: &Snapshot, dir: &DirPath) -> bool {
    let short = Withheld {
        dir: dir.clone(),
        why: WithheldWhy::ShortOfProtected,
    };
    now.unreadable.contains(dir) || now.withheld.contains(&short)
}

/// What the ledger does not account for in a snapshot: the one place that
/// classifies a listed directory. It compares no path: where a directory lies is
/// what the adapter said in the snapshot.
///
/// - A directory under no root has what the directories listed in it and the
///   roots of the ledger in it take (`explained`), and the rest of its size is
///   its `residual`. A residual of `min_size` or more is unaccounted, a smaller
///   one is small. An `explained` above its size is a [`Mismatch`], and the
///   directory is neither.
/// - A directory the adapter could not place, one it could not read, one that has
///   a root in it whose size could not be read, and a reported one it could not
///   look at, are `incomplete`: what cannot be read is neither said to be small
///   nor to be gone. A directory that could not be read all of and whose
///   residual, as read, is `min_size` or more is unaccounted as well: what was
///   not read could only make it larger.
/// - A reported directory the adapter found gone is `gone`.
/// - What the adapter did not look at because the census must not is `withheld`
///   with its reason, and is not `incomplete`. A listed directory with a
///   protected place in it is kept from being `small` as a directory that could
///   not be read all of is, for the same reason: what was not looked at could
///   only make it larger.
pub fn classify(ledger: &Ledger, now: &Snapshot, terms: &CensusTerms) -> CensusFindings {
    let mut findings = CensusFindings::default();
    for listed in &now.top {
        match &listed.placement {
            Placement::Held(name) => {
                findings.held.push(listed.dir.clone());
                if !ledger
                    .holdings()
                    .iter()
                    .any(|holding| holding.name() == name)
                {
                    push_once(&mut findings.stale, name.clone());
                }
            }
            Placement::Unknown => push_once(&mut findings.incomplete, listed.dir.clone()),
            Placement::Outside => {
                let inside = |parent: &Option<DirPath>| parent.as_ref() == Some(&listed.dir);
                let unread_root = now
                    .held
                    .iter()
                    .any(|held| inside(&held.within) && matches!(held.size, Read::Failed));
                if unread_root {
                    push_once(&mut findings.incomplete, listed.dir.clone());
                    continue;
                }
                let from_listed: u128 = now
                    .top
                    .iter()
                    .filter(|child| inside(&child.parent) && child.placement != Placement::Unknown)
                    .map(|child| u128::from(child.size.get()))
                    .sum();
                let from_roots: u128 = now
                    .held
                    .iter()
                    .filter(|held| inside(&held.within))
                    .filter_map(|held| held.size.got())
                    .map(|size| u128::from(size.get()))
                    .sum();
                let explained = from_listed + from_roots;
                let residual = u128::from(listed.size.get())
                    .checked_sub(explained)
                    .and_then(|rest| u64::try_from(rest).ok());
                let Some(residual) = residual else {
                    findings.mismatch.push(Mismatch {
                        dir: listed.dir.clone(),
                        size: listed.size,
                        // Already a mismatch: only how far over it is shown,
                        // and that cannot be shown past a count of bytes.
                        explained: Bytes::new(u64::try_from(explained).unwrap_or(u64::MAX)),
                    });
                    continue;
                };
                if residual >= terms.min_size().get() {
                    findings.unaccounted.push(Unaccounted {
                        dir: listed.dir.clone(),
                        residual: Bytes::new(residual),
                    });
                } else if !not_all_looked_at(now, &listed.dir) {
                    findings.small.push(listed.dir.clone());
                }
            }
        }
    }
    for dir in &now.unreadable {
        push_once(&mut findings.incomplete, dir.clone());
    }
    for withheld in &now.withheld {
        push_once(&mut findings.withheld, withheld.clone());
    }
    for (dir, state) in &now.reported {
        match state {
            DirState::Present => {}
            DirState::Gone => findings.gone.push(dir.clone()),
            DirState::Unreadable => push_once(&mut findings.incomplete, dir.clone()),
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU16;

    use super::super::snapshot::{HeldSize, TopDir};
    use super::*;
    use crate::domain::holding::{HoldingKind, HoldingParts, HoldingRoot, ledger_of};
    use crate::domain::testkit::at;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn gib(count: u64) -> Bytes {
        Bytes::new(count * GIB)
    }

    fn dir(raw: &str) -> DirPath {
        DirPath::new(raw).unwrap()
    }

    fn terms() -> CensusTerms {
        CensusTerms::new(NonZeroU16::new(30).unwrap(), gib(2), gib(1)).unwrap()
    }

    fn ledger() -> Ledger {
        ledger_of(
            vec![HoldingParts {
                name: HoldingName::new("claude").unwrap(),
                kind: HoldingKind::Transcript,
                root: HoldingRoot::new("/home/.claude").unwrap(),
                owner: None,
                grace: None,
                warn_above: None,
                when: None,
                sweep: None,
                engine: None,
                volumes: None,
            }],
            Vec::new(),
        )
    }

    fn top(path: &str, size: u64, placement: Placement, parent: Option<&str>) -> TopDir {
        TopDir {
            dir: dir(path),
            size: gib(size),
            placement,
            parent: parent.map(dir),
        }
    }

    fn outside(path: &str, size: u64, parent: Option<&str>) -> TopDir {
        top(path, size, Placement::Outside, parent)
    }

    fn claude() -> Placement {
        Placement::Held(HoldingName::new("claude").unwrap())
    }

    fn snapshot(top: Vec<TopDir>) -> Snapshot {
        Snapshot {
            at: at(1),
            held: Vec::new(),
            top,
            unreadable: Vec::new(),
            withheld: Vec::new(),
            reported: Vec::new(),
        }
    }

    fn withheld(path: &str, why: WithheldWhy) -> Withheld {
        Withheld {
            dir: dir(path),
            why,
        }
    }

    #[test]
    fn what_is_left_of_a_directory_after_a_root_in_it_is_its_residual() {
        let mut now = snapshot(vec![outside("/home", 10, None)]);
        now.held = vec![HeldSize {
            holding: HoldingName::new("claude").unwrap(),
            size: Read::Got(gib(8)),
            within: Some(dir("/home")),
        }];
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(
            found.unaccounted,
            [Unaccounted {
                dir: dir("/home"),
                residual: gib(2)
            }]
        );
        assert!(found.small.is_empty() && found.mismatch.is_empty());
    }

    #[test]
    fn a_listed_directory_inside_another_is_taken_from_it() {
        let now = snapshot(vec![
            outside("/home", 10, None),
            outside("/home/big", 9, Some("/home")),
        ]);
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(found.small, [dir("/home")]);
        assert_eq!(
            found.unaccounted,
            [Unaccounted {
                dir: dir("/home/big"),
                residual: gib(9)
            }]
        );
    }

    #[test]
    fn a_listed_root_inside_a_directory_is_taken_from_it_and_the_directory_is_not_unaccounted_for_it()
     {
        let now = snapshot(vec![
            outside("/home", 10, None),
            top("/home/.claude", 8, claude(), Some("/home")),
        ]);
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(found.held, [dir("/home/.claude")]);
        assert_eq!(
            found.unaccounted,
            [Unaccounted {
                dir: dir("/home"),
                residual: gib(2)
            }]
        );
        assert!(found.stale.is_empty());
    }

    #[test]
    fn sizes_that_do_not_add_up_are_a_mismatch_and_nothing_else() {
        let now = snapshot(vec![
            outside("/home", 5, None),
            outside("/home/a", 4, Some("/home")),
            outside("/home/b", 4, Some("/home")),
        ]);
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(
            found.mismatch,
            [Mismatch {
                dir: dir("/home"),
                size: gib(5),
                explained: gib(8)
            }]
        );
        assert!(found.small.iter().all(|small| small != &dir("/home")));
        assert!(
            found
                .unaccounted
                .iter()
                .all(|unaccounted| unaccounted.dir != dir("/home"))
        );
    }

    #[test]
    fn a_placement_the_adapter_could_not_make_is_incomplete_and_is_not_counted_as_explained() {
        let now = snapshot(vec![
            outside("/home", 10, None),
            top("/home/odd", 6, Placement::Unknown, Some("/home")),
        ]);
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(found.incomplete, [dir("/home/odd")]);
        assert_eq!(
            found.unaccounted,
            [Unaccounted {
                dir: dir("/home"),
                residual: gib(10)
            }]
        );
    }

    #[test]
    fn a_holding_the_ledger_does_not_have_is_stale() {
        let now = snapshot(vec![top(
            "/old",
            3,
            Placement::Held(HoldingName::new("removed").unwrap()),
            None,
        )]);
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(found.stale, [HoldingName::new("removed").unwrap()]);
        assert_eq!(found.held, [dir("/old")]);
    }

    #[test]
    fn a_reported_directory_is_gone_when_the_adapter_says_so_and_incomplete_when_it_cannot_look() {
        let mut now = snapshot(Vec::new());
        now.reported = vec![
            (dir("/a"), DirState::Gone),
            (dir("/b"), DirState::Unreadable),
            (dir("/c"), DirState::Present),
        ];
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(found.gone, [dir("/a")]);
        assert_eq!(found.incomplete, [dir("/b")]);
    }

    #[test]
    fn a_directory_the_adapter_could_not_read_all_of_is_incomplete_and_not_small() {
        let mut now = snapshot(vec![outside("/home", 1, None)]);
        now.unreadable = vec![dir("/home")];
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(found.incomplete, [dir("/home")]);
        assert!(found.small.is_empty() && found.unaccounted.is_empty());
    }

    #[test]
    fn a_directory_with_a_protected_place_in_it_is_not_small_and_is_not_incomplete() {
        let mut now = snapshot(vec![outside("/home", 1, None)]);
        now.withheld = vec![
            withheld("/home/Documents", WithheldWhy::Protected),
            withheld("/home", WithheldWhy::ShortOfProtected),
        ];
        let found = classify(&ledger(), &now, &terms());
        assert!(found.small.is_empty() && found.unaccounted.is_empty());
        assert!(found.incomplete.is_empty(), "{:?}", found.incomplete);
        assert_eq!(found.withheld, now.withheld);
    }

    #[test]
    fn a_directory_with_a_protected_place_in_it_is_unaccounted_for_what_was_looked_at() {
        let mut now = snapshot(vec![outside("/home", 3, None)]);
        now.withheld = vec![withheld("/home", WithheldWhy::ShortOfProtected)];
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(
            found.unaccounted,
            [Unaccounted {
                dir: dir("/home"),
                residual: gib(3)
            }]
        );
    }

    #[test]
    fn a_protected_place_that_is_not_listed_does_not_keep_a_directory_from_being_small() {
        let mut now = snapshot(vec![outside("/home", 1, None)]);
        now.withheld = vec![
            withheld("/home/Documents", WithheldWhy::Protected),
            withheld("/srv", WithheldWhy::HomeUnknown),
        ];
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(found.small, [dir("/home")]);
        assert_eq!(found.withheld, now.withheld);
    }

    #[test]
    fn what_is_withheld_twice_is_said_once() {
        let mut now = snapshot(Vec::new());
        now.withheld = vec![
            withheld("/home/Documents", WithheldWhy::Protected),
            withheld("/home/Documents", WithheldWhy::Protected),
        ];
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(found.withheld.len(), 1);
    }

    #[test]
    fn a_root_in_a_directory_whose_size_could_not_be_read_makes_the_directory_incomplete() {
        let mut now = snapshot(vec![outside("/home", 10, None)]);
        now.held = vec![HeldSize {
            holding: HoldingName::new("claude").unwrap(),
            size: Read::Failed,
            within: Some(dir("/home")),
        }];
        let found = classify(&ledger(), &now, &terms());
        assert_eq!(found.incomplete, [dir("/home")]);
        assert!(found.unaccounted.is_empty() && found.small.is_empty());
    }
}
