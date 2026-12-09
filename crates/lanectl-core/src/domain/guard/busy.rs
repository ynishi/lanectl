//! Whether a process that may write into a workspace is there (rule R-C5).
//!
//! ```text
//!   Classified + where each process works + the WorkspaceGroup
//!        │ busy
//!        ▼
//!   for each process of Classified::to_locate()  (mine or of an unreadable owner, and
//!   heavy, light, a daemon, left alone by the guard, or with an unreadable command):
//!
//!     class                          location in the group   outside / in another   unreadable   gone
//!                                                            workspace
//!     Heavy | Light | Daemon | Exempt Busy                   not counted            Unknown      not counted
//!     Unreadable (command)           Unknown                 not counted            Unknown      not counted
//!     (NotHeavy is never looked at)
//!
//!   any Busy ──> Busy(writers)     else any Unknown ──> Unknown(doubts)     else Idle
//! ```
//!
//! # Invariants
//!
//! - It takes the [`Classified`] the guard made from one listing and classifies
//!   nothing again. The processes it considers are exactly
//!   [`Classified::to_locate`], which is also the list a use case asks the
//!   process table to locate, so what is looked for and what is judged cannot
//!   drift apart.
//! - A process the guard leaves alone (a build below an editor's language
//!   server, a build daemon, a light command such as `cargo check`) still counts
//!   as a writer: that it is not stopped says nothing about whether its output
//!   may be removed.
//! - A process whose place was not asked for, or could not be read, is
//!   [`Unread::Location`], never "outside": not knowing is not an answer. A
//!   process that ended before its place was read ([`Location::Gone`]) is not
//!   one of those: it is known to be nowhere.
//! - Processes of other users are not looked at.
//! - A listing that could not be read at all is [`Busy::unlisted`]: nothing is
//!   known, so nothing may be removed.

use std::collections::HashMap;

use super::classify::{Class, Classified};
use super::judge::Location;
use crate::domain::cleanup::WorkspaceGroup;
use crate::domain::owner::ProcessIdentity;

/// A process that may write in the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writer {
    /// The process.
    pub process: ProcessIdentity,
    /// What it is.
    pub class: Class,
}

/// What could not be read about a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Unread {
    /// Where it works could not be read.
    Location,
    /// What it runs could not be read, so whether it writes is not known.
    Command,
    /// Neither could be read.
    CommandAndLocation,
}

/// Something that stops the answer from being `Idle` without being a writer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Doubt {
    /// A process of which something could not be read.
    Process {
        /// The process.
        process: ProcessIdentity,
        /// What could not be read.
        unread: Unread,
    },
    /// The process table could not be listed, so no process is known.
    Listing,
}

/// Whether a workspace and the ones that overlap it may be written to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Busy {
    /// A process that may write is inside the group.
    Busy(Vec<Writer>),
    /// No such process is there, and nothing is in doubt.
    Idle,
    /// No such process is known to be there, but something could not be read.
    Unknown(Vec<Doubt>),
}

impl Busy {
    /// The answer when the process table could not be listed.
    pub fn unlisted() -> Self {
        Self::Unknown(vec![Doubt::Listing])
    }

    /// Whether this answer is "could not be told", which a later look may
    /// replace by a real one: unlike [`Busy::Busy`] and [`Busy::Idle`], it
    /// says only what could not be read at that moment.
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown(_))
    }
}

/// Where a process is, seen from the group: the one value the columns of the
/// table in the module doc are read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seat {
    /// Inside the group.
    Inside,
    /// Not known: the place could not be read.
    NotKnown,
    /// Not in the group: outside every workspace, in another one, or gone.
    Elsewhere,
}

impl Seat {
    fn of(location: &Location, group: &WorkspaceGroup) -> Self {
        match location {
            Location::Within(key) if group.contains(key) => Self::Inside,
            Location::Unreadable => Self::NotKnown,
            Location::Within(_) | Location::Outside | Location::Gone => Self::Elsewhere,
        }
    }
}

/// Decides whether `group` is busy, from one classified listing and where its
/// processes work (rule R-C5).
///
/// `locations` is what the process table said for [`Classified::to_locate`];
/// a process missing from it counts as [`Location::Unreadable`].
///
/// A process whose place is [`Location::Gone`] is not counted, whatever it is.
/// This changes which way an ended process errs: it was "not known" (nothing is
/// removed) and is now "not there" (what it left is removable). That is
/// right, because [`Location::Gone`] is told only when the pair of the id and
/// the start time is not alive: when the id is used again, the process that was
/// asked about has still ended, and the new one is absent from the listing as
/// a process that started after the listing is. A process that ended writes
/// nothing. The removal of a worktree treats it so already
/// (`Absence::Ended` in `domain::worktree::protect`).
pub fn busy(
    classified: &Classified,
    locations: &HashMap<ProcessIdentity, Location>,
    group: &WorkspaceGroup,
) -> Busy {
    let mut writers = Vec::new();
    let mut doubts = Vec::new();
    for process in classified.to_locate() {
        let Some(class) = classified.class(&process) else {
            continue;
        };
        let location = locations.get(&process).unwrap_or(&Location::Unreadable);
        match (Seat::of(location, group), class) {
            (Seat::Inside, Class::Unreadable) => doubts.push(Doubt::Process {
                process,
                unread: Unread::Command,
            }),
            (Seat::Inside, Class::Heavy { .. })
            | (Seat::Inside, Class::Light { .. })
            | (Seat::Inside, Class::Daemon { .. })
            | (Seat::Inside, Class::Exempt { .. }) => {
                writers.push(Writer {
                    process,
                    class: class.clone(),
                });
            }
            (Seat::NotKnown, Class::Unreadable) => doubts.push(Doubt::Process {
                process,
                unread: Unread::CommandAndLocation,
            }),
            (Seat::NotKnown, Class::Heavy { .. })
            | (Seat::NotKnown, Class::Light { .. })
            | (Seat::NotKnown, Class::Daemon { .. })
            | (Seat::NotKnown, Class::Exempt { .. }) => doubts.push(Doubt::Process {
                process,
                unread: Unread::Location,
            }),
            (Seat::Elsewhere, _) | (_, Class::NotHeavy) => {}
        }
    }
    if !writers.is_empty() {
        Busy::Busy(writers)
    } else if !doubts.is_empty() {
        Busy::Unknown(doubts)
    } else {
        Busy::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::fixtures::{id, process, recipes_with, unreadable};
    use crate::domain::guard::{ProcessOwner, ProcessSeen, classify_all};
    use crate::domain::ids::WorkspaceKey;

    fn key(raw: &str) -> WorkspaceKey {
        WorkspaceKey::new(raw).unwrap()
    }

    fn group() -> WorkspaceGroup {
        WorkspaceGroup::new(key("/w/outer"), [key("/w/outer/inner")])
    }

    /// One listing with a process of each class, every one of them mine unless
    /// the test changes its owner: 1 heavy, 2 daemon, 3 exempt (below 9),
    /// 4 unreadable command, 5 not heavy, 9 an editor server that is left alone.
    fn listing(owner: ProcessOwner) -> Vec<ProcessSeen> {
        vec![
            process(9, None, "rust-analyzer", &[], owner),
            process(1, None, "cargo", &["build"], owner),
            process(2, None, "gradled", &[], owner),
            process(3, Some(9), "cargo", &["build"], owner),
            unreadable(4, None, owner),
            process(5, None, "vim", &[], owner),
        ]
    }

    fn classified(listing: &[ProcessSeen]) -> Classified {
        let recipes = recipes_with("r", &["cargo"], &[], &["gradled"], &[]);
        let exempt = crate::domain::guard::ProcessPattern::new(
            vec!["rust-analyzer".to_owned()],
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
        classify_all(listing, &recipes, &[exempt])
    }

    fn places(pairs: &[(u32, Location)]) -> HashMap<ProcessIdentity, Location> {
        pairs
            .iter()
            .map(|(pid, location)| (id(*pid), location.clone()))
            .collect()
    }

    fn within(raw: &str) -> Location {
        Location::Within(key(raw))
    }

    /// The answer when every process is outside every workspace but `pid`,
    /// which is where `location` says.
    fn run_one(pid: u32, location: Location) -> Busy {
        let all = classified(&listing(ProcessOwner::Mine));
        let mut at: Vec<(u32, Location)> = [1, 2, 3, 4, 5, 9]
            .into_iter()
            .filter(|other| *other != pid)
            .map(|other| (other, Location::Outside))
            .collect();
        at.push((pid, location));
        busy(&all, &places(&at), &group())
    }

    fn writer_pids(found: &Busy) -> Vec<u32> {
        match found {
            Busy::Busy(writers) => writers.iter().map(|w| w.process.pid()).collect(),
            other => panic!("not busy: {other:?}"),
        }
    }

    fn doubt_of(found: &Busy) -> Vec<(u32, Unread)> {
        match found {
            Busy::Unknown(doubts) => doubts
                .iter()
                .filter_map(|doubt| match doubt {
                    Doubt::Process { process, unread } => Some((process.pid(), *unread)),
                    Doubt::Listing => None,
                })
                .collect(),
            other => panic!("not unknown: {other:?}"),
        }
    }

    #[test]
    fn a_heavy_process_a_daemon_and_one_the_guard_leaves_alone_are_busy_inside_the_group() {
        for pid in [1, 2, 3] {
            for inside in ["/w/outer", "/w/outer/inner"] {
                let found = run_one(pid, within(inside));
                assert_eq!(writer_pids(&found), [pid], "{pid} {inside}");
            }
        }
    }

    #[test]
    fn those_three_are_not_counted_outside_the_group_or_in_another_workspace() {
        for pid in [1, 2, 3] {
            assert_eq!(run_one(pid, Location::Outside), Busy::Idle, "{pid}");
            assert_eq!(run_one(pid, within("/w/other")), Busy::Idle, "{pid}");
        }
    }

    #[test]
    fn those_three_are_unknown_when_where_they_work_cannot_be_read() {
        for pid in [1, 2, 3] {
            let found = run_one(pid, Location::Unreadable);
            assert_eq!(doubt_of(&found), [(pid, Unread::Location)], "{pid}");
        }
    }

    #[test]
    fn a_process_whose_command_cannot_be_read_is_unknown_inside_the_group_and_not_counted_outside()
    {
        let inside = run_one(4, within("/w/outer/inner"));
        assert_eq!(doubt_of(&inside), [(4, Unread::Command)]);
        assert_eq!(run_one(4, Location::Outside), Busy::Idle);
        assert_eq!(run_one(4, within("/w/other")), Busy::Idle);
        let blind = run_one(4, Location::Unreadable);
        assert_eq!(doubt_of(&blind), [(4, Unread::CommandAndLocation)]);
    }

    #[test]
    fn a_process_that_is_not_heavy_is_never_counted_wherever_it_is() {
        for location in [
            within("/w/outer"),
            Location::Outside,
            Location::Unreadable,
            within("/w/other"),
        ] {
            assert_eq!(run_one(5, location), Busy::Idle);
        }
    }

    #[test]
    fn a_process_of_another_user_is_not_counted() {
        let other = classified(&listing(ProcessOwner::Other));
        let everywhere: Vec<_> = [1, 2, 3, 4, 5, 9]
            .into_iter()
            .map(|pid| (pid, within("/w/outer")))
            .collect();
        assert_eq!(busy(&other, &places(&everywhere), &group()), Busy::Idle);
    }

    #[test]
    fn a_process_of_an_unreadable_owner_is_counted_as_mine_is() {
        let unreadable_owner = classified(&listing(ProcessOwner::Unreadable));
        let outside: Vec<_> = [2, 3, 4, 5, 9]
            .into_iter()
            .map(|pid| (pid, Location::Outside))
            .collect();
        let at = [&[(1, within("/w/outer"))][..], &outside].concat();
        let found = busy(&unreadable_owner, &places(&at), &group());
        assert_eq!(writer_pids(&found), [1]);
    }

    #[test]
    fn a_writer_wins_over_a_doubt_and_a_doubt_wins_over_idle() {
        let all = classified(&listing(ProcessOwner::Mine));
        let rest: Vec<_> = [3, 4, 5, 9]
            .into_iter()
            .map(|pid| (pid, Location::Outside))
            .collect();
        let both = [
            &[(1, within("/w/outer")), (2, Location::Unreadable)][..],
            &rest,
        ]
        .concat();
        assert_eq!(writer_pids(&busy(&all, &places(&both), &group())), [1]);
        let doubt = [
            &[(1, Location::Outside), (2, Location::Unreadable)][..],
            &rest,
        ]
        .concat();
        let found = busy(&all, &places(&doubt), &group());
        assert_eq!(doubt_of(&found), [(2, Unread::Location)]);
    }

    #[test]
    fn a_process_that_was_not_located_counts_as_unreadable_and_not_as_outside() {
        let all = classified(&listing(ProcessOwner::Mine));
        let found = busy(&all, &HashMap::new(), &group());
        let mut pids: Vec<u32> = doubt_of(&found).iter().map(|(pid, _)| *pid).collect();
        pids.sort_unstable();
        assert_eq!(pids, [1, 2, 3, 4]);
    }

    #[test]
    fn a_process_that_ended_before_it_was_placed_is_not_counted_whatever_it_is() {
        for pid in [1, 2, 3, 4, 5] {
            assert_eq!(run_one(pid, Location::Gone), Busy::Idle, "{pid}");
        }
    }

    #[test]
    fn a_process_that_ended_does_not_hide_a_writer_and_is_not_a_doubt() {
        let all = classified(&listing(ProcessOwner::Mine));
        let rest: Vec<_> = [3, 4, 5, 9]
            .into_iter()
            .map(|pid| (pid, Location::Outside))
            .collect();
        let with_writer = [&[(1, Location::Gone), (2, within("/w/outer"))][..], &rest].concat();
        assert_eq!(
            writer_pids(&busy(&all, &places(&with_writer), &group())),
            [2]
        );
        let with_doubt = [&[(1, Location::Gone), (2, Location::Unreadable)][..], &rest].concat();
        let found = busy(&all, &places(&with_doubt), &group());
        assert_eq!(doubt_of(&found), [(2, Unread::Location)]);
    }

    #[test]
    fn a_listing_that_could_not_be_read_is_not_idle() {
        assert_eq!(Busy::unlisted(), Busy::Unknown(vec![Doubt::Listing]));
    }

    #[test]
    fn the_processes_it_looks_at_are_those_the_use_case_has_located() {
        let all = classified(&listing(ProcessOwner::Mine));
        let located: Vec<u32> = all.to_locate().iter().map(|p| p.pid()).collect();
        // One process inside the group and the rest outside: the answer
        // differs from idle exactly for the processes that were located.
        for pid in [1, 2, 3, 4, 5, 9] {
            let found = run_one(pid, within("/w/outer"));
            assert_eq!(
                found != Busy::Idle,
                located.contains(&pid),
                "process {pid}: {found:?}"
            );
        }
        assert!(!located.contains(&5), "a process that is not heavy");
        assert!(!located.contains(&9), "a process that is not a build");
    }
}
