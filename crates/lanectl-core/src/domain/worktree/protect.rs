//! The facts that protect a worktree and that are not read from git: which
//! processes are inside, whether another work tree is inside, what the keeps
//! say, and the last job (rules R-W11, R-W12 and R-W13).
//!
//! ```text
//!   ProcessTable::list ─ locate(identities, [worktree key]) ─> Inside::of ─> Inside::{Clear{unplaced} | Some{count} | Unknown(InsideDoubt)}
//!   WorkspaceInspector::holds_work_tree ────────────────────> Inner::{None | Some{count} | Unknown}
//!   keeps in force ─ keep_relation ─ KeepAnswer::of ─┐
//!   Inside ──────────────────────────────────────────┼─> Protection { keep, processes, job } ─> Protected::Facts
//!   the store's job times ───────────────────────────┘                                          (Protected::Unread(Doubt) when the store could not be read)
//! ```
//!
//! # Invariants
//!
//! - Processes are told apart by where they are, not by whose they are
//!   ([`Inside::of`]): a process whose working directory was read and is inside
//!   counts whoever owns it, and whatever it is. Not knowing keeps: when no
//!   process of the listing is read as the user's own (so not even lanectl's
//!   own owner can be told), when a process of the user's own could not be
//!   placed, or when the listing could not be made. A process that is not the
//!   user's, or whose owner could not be read, and whose directory could not
//!   be read, does not stop the decision; it is counted in `unplaced`, so the
//!   report says that something could not be looked at. A process that ended
//!   after the listing ([`Absence::Ended`]) is not inside and not unplaced.
//! - A process of the listing that the answer of the table says nothing of is
//!   treated as one that could not be placed, never as one that is elsewhere.
//! - Another work tree inside is a question of its own ([`Inner`]), because
//!   the walk it needs is long: it is asked only of a worktree that is already
//!   a candidate.
//! - Nothing here reads anything: it puts values together.
//!
//! # Errors
//!
//! None: what could not be read is a value.

use std::collections::HashMap;

use super::facts::Read;
use super::shield::Doubt;
use crate::domain::cleanup::KeepAnswer;
use crate::domain::guard::{Absence, ProcessOwner, ProcessSeen, Whereabouts};
use crate::domain::ids::WorkspaceKey;
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Timestamp;

/// Why which processes are inside could not be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsideDoubt {
    /// The process table could not be listed.
    Listing,
    /// No process of the listing is read as the user's own, so whose a
    /// process is cannot be relied on.
    Owners,
    /// These processes of the user's own could not be placed, also after
    /// looking again.
    Unplaced(Vec<ProcessIdentity>),
}

/// How many processes work inside a worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inside {
    /// None was found.
    Clear {
        /// How many processes that are not the user's own (or whose owner
        /// could not be read) could not be placed, and so were not counted.
        unplaced: u32,
    },
    /// This many were found.
    Some {
        /// How many.
        count: u32,
    },
    /// It could not be told.
    Unknown(InsideDoubt),
}

impl Inside {
    /// The answer for a process table that could not be listed.
    pub const fn unlisted() -> Self {
        Self::Unknown(InsideDoubt::Listing)
    }

    /// Whether the answer is that a process of the user's own could not be
    /// placed: the one answer that is looked for again, because a process
    /// between `fork` and `exec` cannot be read for a moment.
    pub const fn is_unplaced(&self) -> bool {
        matches!(self, Self::Unknown(InsideDoubt::Unplaced(_)))
    }

    /// The processes of the user's own in `listing` whose working directory
    /// could not be read, by where `found` placed them: what the first
    /// listing of a call gives, and the only processes a look again waits
    /// for (a process that ended, or that is not placed because it is not in
    /// the answer, is told apart from one that is there and unreadable only
    /// by the later looks).
    pub fn unplaced_own(
        listing: &[ProcessSeen],
        found: &HashMap<ProcessIdentity, Whereabouts>,
    ) -> Vec<ProcessIdentity> {
        listing
            .iter()
            .filter(|process| process.owner == ProcessOwner::Mine)
            .filter(|process| match found.get(&process.identity) {
                Some(Whereabouts::Unknown(why)) => match why.absence() {
                    Absence::Ended => false,
                    Absence::NotKnown => true,
                },
                Some(Whereabouts::At { .. } | Whereabouts::Lost { .. }) => false,
                None => true,
            })
            .map(|process| process.identity)
            .collect()
    }

    /// Counts the processes of `listing` (the last look) that work inside
    /// `target`, by where `found` placed them (asked with `target` as the only
    /// workspace).
    ///
    /// `watched` is [`Inside::unplaced_own`] of the first listing. The answer
    /// is [`InsideDoubt::Unplaced`] only for a process of `watched` that is
    /// still in `listing` (the same pid and start time) and still not placed;
    /// one that ended (or whose pid another process took) is not inside, one
    /// that can be placed is judged by where it is, and a process of the
    /// user's own that was not in the first listing and is unplaced now is not
    /// waited for. A process that is placed inside counts whenever it began.
    pub fn of(
        listing: &[ProcessSeen],
        found: &HashMap<ProcessIdentity, Whereabouts>,
        target: &WorkspaceKey,
        watched: &[ProcessIdentity],
    ) -> Self {
        if !listing
            .iter()
            .any(|process| process.owner == ProcessOwner::Mine)
        {
            return Self::Unknown(InsideDoubt::Owners);
        }
        let mut count: u32 = 0;
        let mut unplaced: u32 = 0;
        let mut own_unplaced = Vec::new();
        for process in listing {
            match found.get(&process.identity) {
                Some(Whereabouts::At {
                    workspace: Some(key),
                    ..
                }) if key == target => count = count.saturating_add(1),
                // A process in a directory that is gone: this is the one
                // reader that tells it from "could not be read". It is inside
                // when the nearest directory that exists is (decided by the
                // workspace the adapter gave for the keys it was asked
                // about); otherwise it is not inside. Never unplaced.
                Some(Whereabouts::Lost {
                    workspace: Some(key),
                    ..
                }) if key == target => count = count.saturating_add(1),
                Some(Whereabouts::Lost { .. }) => {}
                Some(Whereabouts::At { .. }) => {}
                // A process that ended is nowhere: not inside, not unplaced.
                Some(Whereabouts::Unknown(why)) if why.absence() == Absence::Ended => {}
                Some(Whereabouts::Unknown(_)) | None => {
                    // Only `Mine` is watched (b). An elevated process (real
                    // user mine, effective another) falls here with the other
                    // owners (d): it does not stop the judgment, and is counted.
                    if process.owner == ProcessOwner::Mine {
                        if watched.contains(&process.identity) {
                            own_unplaced.push(process.identity);
                        } else {
                            // New since the first listing: not waited for, and
                            // not unknown, but not lost either: it is counted.
                            unplaced = unplaced.saturating_add(1);
                        }
                    } else {
                        unplaced = unplaced.saturating_add(1);
                    }
                }
            }
        }
        if count > 0 {
            Self::Some { count }
        } else if !own_unplaced.is_empty() {
            Self::Unknown(InsideDoubt::Unplaced(own_unplaced))
        } else {
            Self::Clear { unplaced }
        }
    }
}

/// Whether another work tree is inside a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inner {
    /// None, and every directory was looked into.
    None,
    /// This many directories hold a `.git`.
    Some {
        /// How many.
        count: u32,
    },
    /// A directory could not be looked into, so none can be ruled out.
    Unknown,
    /// The look ran out of its time before it was through, so none can be
    /// ruled out.
    TimedOut,
    /// The look was cancelled before it was through, so none can be ruled out.
    Cancelled,
}

/// The facts that protect a worktree and that git does not give.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Protection {
    /// What the keeps in force say.
    pub keep: KeepAnswer,
    /// Which processes are inside.
    pub processes: Inside,
    /// When the last job ran in the worktree or in a workspace inside it
    /// (`Got(None)` when none did), as the store says.
    pub job: Read<Option<Timestamp>>,
}

/// What collecting the protection gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protected {
    /// The facts were collected.
    Facts(Protection),
    /// They could not be (the store could not be read): the worktree is kept
    /// for this.
    Unread(Doubt),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::{Command, Cwd, NoPlace, TableName};

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_micros(secs * 1_000_000)
    }

    fn key(raw: &str) -> WorkspaceKey {
        WorkspaceKey::new(raw).unwrap()
    }

    fn process(pid: u32, owner: ProcessOwner) -> ProcessSeen {
        ProcessSeen {
            identity: ProcessIdentity::new(pid, at(1)),
            parent: None,
            command: Command::Unreadable(TableName::of("")),
            owner,
        }
    }

    fn inside(pid: u32) -> (ProcessIdentity, Whereabouts) {
        (
            ProcessIdentity::new(pid, at(1)),
            Whereabouts::At {
                cwd: Cwd::new("/w/a/src").unwrap(),
                workspace: Some(key("/w/a")),
            },
        )
    }

    fn elsewhere(pid: u32) -> (ProcessIdentity, Whereabouts) {
        (
            ProcessIdentity::new(pid, at(1)),
            Whereabouts::At {
                cwd: Cwd::new("/x").unwrap(),
                workspace: None,
            },
        )
    }

    fn unplaced(pid: u32, why: NoPlace) -> (ProcessIdentity, Whereabouts) {
        (ProcessIdentity::new(pid, at(1)), Whereabouts::Unknown(why))
    }

    /// One look, which is also the first listing.
    fn count(listing: &[ProcessSeen], found: Vec<(ProcessIdentity, Whereabouts)>) -> Inside {
        let found: HashMap<_, _> = found.into_iter().collect();
        let watched = Inside::unplaced_own(listing, &found);
        Inside::of(listing, &found, &key("/w/a"), &watched)
    }

    /// The first listing, then the last.
    fn twice(
        first: (&[ProcessSeen], Vec<(ProcessIdentity, Whereabouts)>),
        last: (&[ProcessSeen], Vec<(ProcessIdentity, Whereabouts)>),
    ) -> Inside {
        let first_found: HashMap<_, _> = first.1.into_iter().collect();
        let watched = Inside::unplaced_own(first.0, &first_found);
        let last_found: HashMap<_, _> = last.1.into_iter().collect();
        Inside::of(last.0, &last_found, &key("/w/a"), &watched)
    }

    #[test]
    fn only_a_process_unplaced_in_the_first_listing_and_still_there_and_unplaced_is_not_known() {
        let me = process(1, ProcessOwner::Mine);
        let x = process(5, ProcessOwner::Mine);
        let both = [me.clone(), x.clone()];
        let first = (
            &both[..],
            vec![elsewhere(1), unplaced(5, NoPlace::CwdUnreadable)],
        );
        let x_id = ProcessIdentity::new(5, at(1));

        // Ended.
        let only_me = [me.clone()];
        assert_eq!(
            twice(first.clone(), (&only_me[..], vec![elsewhere(1)])),
            Inside::Clear { unplaced: 0 }
        );
        // Placed inside, placed outside.
        assert_eq!(
            twice(first.clone(), (&both[..], vec![elsewhere(1), inside(5)])),
            Inside::Some { count: 1 }
        );
        assert_eq!(
            twice(first.clone(), (&both[..], vec![elsewhere(1), elsewhere(5)])),
            Inside::Clear { unplaced: 0 }
        );
        // Still unplaced: named.
        assert_eq!(
            twice(
                first.clone(),
                (
                    &both[..],
                    vec![elsewhere(1), unplaced(5, NoPlace::CwdUnreadable)]
                )
            ),
            Inside::Unknown(InsideDoubt::Unplaced(vec![x_id]))
        );
        // The pid taken by another process with another start time: the one
        // watched ended, the new one is not waited for.
        let reused = ProcessSeen {
            identity: ProcessIdentity::new(5, at(99)),
            ..x.clone()
        };
        let last = [me.clone(), reused.clone()];
        assert_eq!(
            twice(
                first,
                (
                    &last[..],
                    vec![
                        elsewhere(1),
                        (
                            reused.identity,
                            Whereabouts::Unknown(NoPlace::CwdUnreadable)
                        )
                    ]
                )
            ),
            Inside::Clear { unplaced: 1 },
            "the watched one ended; the new one is not waited for, but counted"
        );
    }

    #[test]
    fn an_elevated_process_is_counted_when_inside_and_only_counted_as_unplaced_when_not_read() {
        let listing = [
            process(1, ProcessOwner::Mine),
            process(2, ProcessOwner::Elevated),
        ];
        assert_eq!(
            count(
                &listing,
                vec![elsewhere(1), unplaced(2, NoPlace::CwdUnreadable)]
            ),
            Inside::Clear { unplaced: 1 },
            "not watched, not unknown: counted in unplaced"
        );
        assert_eq!(
            count(&listing, vec![elsewhere(1), inside(2)]),
            Inside::Some { count: 1 }
        );
    }

    fn lost(pid: u32, nearest_in_a: bool) -> (ProcessIdentity, Whereabouts) {
        (
            ProcessIdentity::new(pid, at(1)),
            Whereabouts::Lost {
                nearest: Cwd::new("/w/a/src").unwrap(),
                workspace: nearest_in_a.then(|| key("/w/a")),
            },
        )
    }

    #[test]
    fn a_process_in_a_vanished_directory_counts_when_the_nearest_one_is_inside_and_is_never_unknown()
     {
        let listing = [
            process(1, ProcessOwner::Mine),
            process(2, ProcessOwner::Mine),
            process(3, ProcessOwner::Other),
        ];
        assert_eq!(
            count(&listing, vec![elsewhere(1), lost(2, true)]),
            Inside::Some { count: 1 }
        );
        // The nearest directory is outside: not inside, and not unplaced
        // (neither of my own, which would be unknown, nor another's, counted).
        assert_eq!(
            count(&listing, vec![elsewhere(1), lost(2, false), lost(3, false)]),
            Inside::Clear { unplaced: 0 }
        );
        assert_eq!(
            Inside::unplaced_own(&listing, &[lost(2, false)].into_iter().collect()),
            vec![ProcessIdentity::new(1, at(1))],
            "a lost process is not in the set to watch; process 1, of which the table said nothing, is"
        );
    }

    #[test]
    fn elevated_and_other_processes_alone_do_not_say_whose_they_are() {
        let listing = [
            process(2, ProcessOwner::Elevated),
            process(3, ProcessOwner::Other),
        ];
        assert_eq!(
            count(&listing, vec![elsewhere(2), elsewhere(3)]),
            Inside::Unknown(InsideDoubt::Owners)
        );
    }

    #[test]
    fn a_process_that_began_after_the_first_listing_is_not_waited_for_but_counts_when_placed_inside()
     {
        let me = process(1, ProcessOwner::Mine);
        let late = process(8, ProcessOwner::Mine);
        let first_list = [me.clone()];
        let last_list = [me.clone(), late];
        assert_eq!(
            twice(
                (&first_list[..], vec![elsewhere(1)]),
                (
                    &last_list[..],
                    vec![elsewhere(1), unplaced(8, NoPlace::CwdUnreadable)]
                )
            ),
            Inside::Clear { unplaced: 1 },
            "new and unplaced: not known, not waited for, but counted"
        );
        assert_eq!(
            twice(
                (&first_list[..], vec![elsewhere(1)]),
                (&last_list[..], vec![elsewhere(1), inside(8)])
            ),
            Inside::Some { count: 1 },
            "new and inside in the last look: counted"
        );
    }

    #[test]
    fn a_process_inside_counts_whoever_owns_it() {
        let listing = [
            process(1, ProcessOwner::Mine),
            process(2, ProcessOwner::Other),
            process(3, ProcessOwner::Unreadable),
            process(4, ProcessOwner::Mine),
        ];
        let found = vec![inside(2), inside(3), elsewhere(1), elsewhere(4)];
        assert_eq!(count(&listing, found), Inside::Some { count: 2 });
    }

    #[test]
    fn no_process_inside_is_clear() {
        let listing = [
            process(1, ProcessOwner::Mine),
            process(2, ProcessOwner::Other),
        ];
        let found = vec![elsewhere(1), elsewhere(2)];
        assert_eq!(count(&listing, found), Inside::Clear { unplaced: 0 });
    }

    #[test]
    fn a_process_of_my_own_that_cannot_be_placed_is_not_known() {
        let listing = [
            process(1, ProcessOwner::Mine),
            process(2, ProcessOwner::Mine),
        ];
        for why in [
            NoPlace::CwdUnreadable,
            NoPlace::NotResolved,
            NoPlace::NotRead,
        ] {
            let found = vec![unplaced(1, why), elsewhere(2)];
            let answer = count(&listing, found);
            assert_eq!(
                answer,
                Inside::Unknown(InsideDoubt::Unplaced(vec![ProcessIdentity::new(1, at(1))]))
            );
            assert!(answer.is_unplaced());
        }
    }

    #[test]
    fn a_process_the_table_said_nothing_of_is_not_taken_for_one_elsewhere() {
        let listing = [
            process(1, ProcessOwner::Mine),
            process(2, ProcessOwner::Mine),
        ];
        let answer = count(&listing, vec![elsewhere(1)]);
        assert_eq!(
            answer,
            Inside::Unknown(InsideDoubt::Unplaced(vec![ProcessIdentity::new(2, at(1))]))
        );
    }

    #[test]
    fn no_owner_read_as_mine_is_not_known() {
        let listing = [
            process(1, ProcessOwner::Other),
            process(2, ProcessOwner::Unreadable),
        ];
        let found = vec![elsewhere(1), elsewhere(2)];
        assert_eq!(count(&listing, found), Inside::Unknown(InsideDoubt::Owners));
        assert_eq!(count(&[], Vec::new()), Inside::Unknown(InsideDoubt::Owners));
    }

    #[test]
    fn a_process_of_another_owner_that_cannot_be_placed_is_counted_not_dropped() {
        let listing = [
            process(1, ProcessOwner::Mine),
            process(2, ProcessOwner::Other),
            process(3, ProcessOwner::Unreadable),
        ];
        let found = vec![
            elsewhere(1),
            unplaced(2, NoPlace::CwdUnreadable),
            unplaced(3, NoPlace::CwdUnreadable),
        ];
        assert_eq!(count(&listing, found), Inside::Clear { unplaced: 2 });
    }

    #[test]
    fn a_process_that_ended_after_the_listing_is_neither_inside_nor_unplaced() {
        let listing = [
            process(1, ProcessOwner::Mine),
            process(2, ProcessOwner::Other),
        ];
        let found = vec![elsewhere(1), unplaced(2, NoPlace::Gone)];
        assert_eq!(count(&listing, found), Inside::Clear { unplaced: 0 });
        let mine_gone = vec![unplaced(1, NoPlace::Gone), elsewhere(2)];
        assert_eq!(count(&listing, mine_gone), Inside::Clear { unplaced: 0 });
    }

    #[test]
    fn a_table_that_could_not_be_listed_is_not_known() {
        assert_eq!(Inside::unlisted(), Inside::Unknown(InsideDoubt::Listing));
        assert!(!Inside::unlisted().is_unplaced());
    }
}
