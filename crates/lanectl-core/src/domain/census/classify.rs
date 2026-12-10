//! What is large among the listed directories, once the directories listed in
//! each are taken from it.

use super::snapshot::{CensusTerms, DirPath, DirState, Snapshot, Withheld, WithheldWhy};
use crate::domain::health::Bytes;

/// A large directory, with what it takes once the listed directories in it are
/// taken from it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Unaccounted {
    /// The directory.
    pub dir: DirPath,
    /// Its size less what the listed directories in it take.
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
    /// Directories with a residual of at least `min_size`.
    pub unaccounted: Vec<Unaccounted>,
    /// Directories with a residual below `min_size` (they leave the reported
    /// ones).
    pub small: Vec<DirPath>,
    /// Reported directories the adapter says no longer exist (they leave the
    /// reported ones).
    pub gone: Vec<DirPath>,
    /// Directories that could not be told: a directory the adapter could not
    /// read all of, a reported directory it could not look at.
    pub incomplete: Vec<DirPath>,
    /// Directories the census chose not to look at, or not at all of, each with
    /// its reason: a protected place, a listed directory with one in it, a scan
    /// root that was not walked because the home is not known. Not a read that
    /// failed, which is `incomplete`.
    pub withheld: Vec<Withheld>,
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

/// What is large in a snapshot: the one place that classifies a listed
/// directory. It compares no path: where a directory lies is what the adapter
/// said in the snapshot.
///
/// - A listed directory has what the directories listed in it take
///   (`explained`), and the rest of its size is its `residual`. A residual of
///   `min_size` or more is unaccounted, a smaller one is small. An `explained`
///   above its size is a [`Mismatch`], and the directory is neither.
/// - A directory the adapter could not read all of, and a reported one it could
///   not look at, are `incomplete`: what cannot be read is neither said to be
///   small nor to be gone. A directory that could not be read all of and whose
///   residual, as read, is `min_size` or more is unaccounted as well: what was
///   not read could only make it larger.
/// - A reported directory the adapter found gone is `gone`.
/// - What the adapter did not look at because the census must not is `withheld`
///   with its reason, and is not `incomplete`. A listed directory with a
///   protected place in it is kept from being `small` as a directory that could
///   not be read all of is, for the same reason: what was not looked at could
///   only make it larger.
pub fn classify(now: &Snapshot, terms: &CensusTerms) -> CensusFindings {
    let mut findings = CensusFindings::default();
    for listed in &now.top {
        let explained: u128 = now
            .top
            .iter()
            .filter(|child| child.parent.as_ref() == Some(&listed.dir))
            .map(|child| u128::from(child.size.get()))
            .sum();
        let residual = u128::from(listed.size.get())
            .checked_sub(explained)
            .and_then(|rest| u64::try_from(rest).ok());
        let Some(residual) = residual else {
            findings.mismatch.push(Mismatch {
                dir: listed.dir.clone(),
                size: listed.size,
                // Already a mismatch: only how far over it is shown, and that
                // cannot be shown past a count of bytes.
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

    use super::super::snapshot::TopDir;
    use super::*;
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

    fn listed(path: &str, size: u64, parent: Option<&str>) -> TopDir {
        TopDir {
            dir: dir(path),
            size: gib(size),
            parent: parent.map(dir),
        }
    }

    fn snapshot(top: Vec<TopDir>) -> Snapshot {
        Snapshot {
            at: at(1),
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
    fn a_directory_with_nothing_listed_in_it_is_unaccounted_at_its_size() {
        let now = snapshot(vec![listed("/home", 3, None)]);
        let found = classify(&now, &terms());
        assert_eq!(
            found.unaccounted,
            [Unaccounted {
                dir: dir("/home"),
                residual: gib(3)
            }]
        );
        assert!(found.small.is_empty() && found.mismatch.is_empty());
    }

    #[test]
    fn a_listed_directory_inside_another_is_taken_from_it() {
        let now = snapshot(vec![
            listed("/home", 10, None),
            listed("/home/big", 9, Some("/home")),
        ]);
        let found = classify(&now, &terms());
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
    fn only_the_directories_listed_right_inside_are_taken_from_a_directory() {
        let now = snapshot(vec![
            listed("/home", 10, None),
            listed("/home/a", 6, Some("/home")),
            listed("/home/a/b", 5, Some("/home/a")),
        ]);
        let found = classify(&now, &terms());
        assert_eq!(
            found.unaccounted,
            [
                Unaccounted {
                    dir: dir("/home"),
                    residual: gib(4)
                },
                Unaccounted {
                    dir: dir("/home/a/b"),
                    residual: gib(5)
                }
            ]
        );
        assert_eq!(found.small, [dir("/home/a")]);
    }

    #[test]
    fn sizes_that_do_not_add_up_are_a_mismatch_and_nothing_else() {
        let now = snapshot(vec![
            listed("/home", 5, None),
            listed("/home/a", 4, Some("/home")),
            listed("/home/b", 4, Some("/home")),
        ]);
        let found = classify(&now, &terms());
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
    fn a_reported_directory_is_gone_when_the_adapter_says_so_and_incomplete_when_it_cannot_look() {
        let mut now = snapshot(Vec::new());
        now.reported = vec![
            (dir("/a"), DirState::Gone),
            (dir("/b"), DirState::Unreadable),
            (dir("/c"), DirState::Present),
        ];
        let found = classify(&now, &terms());
        assert_eq!(found.gone, [dir("/a")]);
        assert_eq!(found.incomplete, [dir("/b")]);
    }

    #[test]
    fn a_directory_the_adapter_could_not_read_all_of_is_incomplete_and_not_small() {
        let mut now = snapshot(vec![listed("/home", 1, None)]);
        now.unreadable = vec![dir("/home")];
        let found = classify(&now, &terms());
        assert_eq!(found.incomplete, [dir("/home")]);
        assert!(found.small.is_empty() && found.unaccounted.is_empty());
    }

    #[test]
    fn a_directory_the_adapter_could_not_read_all_of_is_unaccounted_for_what_was_read() {
        let mut now = snapshot(vec![listed("/home", 3, None)]);
        now.unreadable = vec![dir("/home")];
        let found = classify(&now, &terms());
        assert_eq!(found.incomplete, [dir("/home")]);
        assert_eq!(
            found.unaccounted,
            [Unaccounted {
                dir: dir("/home"),
                residual: gib(3)
            }]
        );
    }

    #[test]
    fn a_directory_with_a_protected_place_in_it_is_not_small_and_is_not_incomplete() {
        let mut now = snapshot(vec![listed("/home", 1, None)]);
        now.withheld = vec![
            withheld("/home/Documents", WithheldWhy::Protected),
            withheld("/home", WithheldWhy::ShortOfProtected),
        ];
        let found = classify(&now, &terms());
        assert!(found.small.is_empty() && found.unaccounted.is_empty());
        assert!(found.incomplete.is_empty(), "{:?}", found.incomplete);
        assert_eq!(found.withheld, now.withheld);
    }

    #[test]
    fn a_directory_with_a_protected_place_in_it_is_unaccounted_for_what_was_looked_at() {
        let mut now = snapshot(vec![listed("/home", 3, None)]);
        now.withheld = vec![withheld("/home", WithheldWhy::ShortOfProtected)];
        let found = classify(&now, &terms());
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
        let mut now = snapshot(vec![listed("/home", 1, None)]);
        now.withheld = vec![
            withheld("/home/Documents", WithheldWhy::Protected),
            withheld("/srv", WithheldWhy::HomeUnknown),
        ];
        let found = classify(&now, &terms());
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
        let found = classify(&now, &terms());
        assert_eq!(found.withheld.len(), 1);
    }
}
