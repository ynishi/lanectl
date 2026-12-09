//! A group of processes whose resident memory is watched, and the one place
//! that says which process belongs to it (rules R-M6, R-M7 and R-M9).
//!
//! ```text
//!   ProcessGroup { name, selection }
//!   Selection    { patterns, older_than?, larger_than? }
//!
//!   &[ProcessUsage] ─┐
//!   now ─────────────┴─ ProcessGroup::measure ──> Reading::ProcessMemory { group, resident, count, unread }
//!
//!   a process is in the group when
//!     its command was read
//!     AND one of the patterns matches it                       (two matching patterns: once)
//!     AND (no older_than OR now - started_at  >  older_than)   (a start after `now` is an age of zero)
//!     AND (no larger_than OR its resident size was read AND is  >  larger_than)
//!   a process that matches and is old enough, but whose resident size could not be read,
//!     is not summed: it is counted in `unread`
//!
//!   Selection::mark() ──> SelectionMark   "what the group looks for", as text that is only compared
//! ```
//!
//! # Invariants
//!
//! - A selection has at least one pattern, so a group cannot be asked to
//!   count every process by writing nothing.
//! - [`ProcessGroup::measure`] is the one function that says which process
//!   belongs to a group, what the sum is and how many could not be read. A
//!   pattern is matched only by [`ProcessPattern::matches`]. The owner of a
//!   process is not asked: a process started by a reaction or a schedule is
//!   counted when a pattern matches it.
//! - "Strictly" means strictly: a process exactly as old as `older_than`, or
//!   exactly as large as `larger_than`, is left out.
//! - A process whose resident size could not be read is never counted as a
//!   size of zero ([`Resident::Unreadable`]); it adds to `unread` and to
//!   nothing else, and a group with only such processes reads as a sum of zero
//!   with `unread` set. The sum does not wrap: at the largest size it stays.
//! - Nothing here reads the process table or the clock: the listing and `now`
//!   come in as arguments.
//! - [`SelectionMark`] is made by [`Selection::mark`] alone. It writes every
//!   word of every pattern (`program`, `any_arg`, `no_arg`, in the order they
//!   were written) and both filters, each word with its length in front and
//!   each list with its count, the way a reaction's key is written, so two
//!   selections that differ in any way have different marks, and so do two
//!   that list the same patterns in another order. It is compared and never
//!   read back.
//!
//! # Errors
//!
//! [`InvalidSelection::NoPattern`] for a selection with no pattern.

use thiserror::Error;

use super::bytes::Bytes;
use super::gauge_id::GroupName;
use super::reading::Reading;
use crate::domain::guard::{ProcessPattern, ProcessUsage, Resident};
use crate::domain::time::{Span, Timestamp};

/// Why a selection was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidSelection {
    /// No pattern was given.
    #[error("a process group needs at least one pattern")]
    NoPattern,
}

/// What a selection looks for, written as text that is only compared: the
/// part of a group's identity that says which processes it counts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct SelectionMark(String);

impl SelectionMark {
    /// The mark as a store keeps it.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A mark read back from a store.
    pub fn from_stored(text: String) -> Self {
        Self(text)
    }
}

/// Which processes a group counts: the patterns that name them and the two
/// filters that leave out the young and the small.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    patterns: Vec<ProcessPattern>,
    older_than: Option<Span>,
    larger_than: Option<Bytes>,
}

impl Selection {
    /// A selection of the processes that one of `patterns` matches, that have
    /// run longer than `older_than` (when given) and that hold more resident
    /// memory than `larger_than` (when given).
    ///
    /// # Errors
    ///
    /// [`InvalidSelection::NoPattern`] when `patterns` is empty.
    pub fn new(
        patterns: Vec<ProcessPattern>,
        older_than: Option<Span>,
        larger_than: Option<Bytes>,
    ) -> Result<Self, InvalidSelection> {
        if patterns.is_empty() {
            return Err(InvalidSelection::NoPattern);
        }
        Ok(Self {
            patterns,
            older_than,
            larger_than,
        })
    }

    /// The patterns, in the order they were written.
    pub fn patterns(&self) -> &[ProcessPattern] {
        &self.patterns
    }

    /// A process must have run longer than this, when given.
    pub const fn older_than(&self) -> Option<Span> {
        self.older_than
    }

    /// A process must hold more than this, when given.
    pub const fn larger_than(&self) -> Option<Bytes> {
        self.larger_than
    }

    /// What this selection looks for, as a mark. See the module's invariants.
    pub fn mark(&self) -> SelectionMark {
        let mut text = String::new();
        for pattern in &self.patterns {
            text.push_str("/pattern");
            for (label, words) in [
                ("program", pattern.program()),
                ("any_arg", pattern.any_arg()),
                ("no_arg", pattern.no_arg()),
            ] {
                text.push_str(&format!("/{label}={}", words.len()));
                for word in words {
                    text.push_str(&format!("/{}:{word}", word.len()));
                }
            }
        }
        match self.older_than {
            Some(span) => text.push_str(&format!("/older_than={}", span.as_micros())),
            None => text.push_str("/older_than=-"),
        }
        match self.larger_than {
            Some(bytes) => text.push_str(&format!("/larger_than={}", bytes.get())),
            None => text.push_str("/larger_than=-"),
        }
        SelectionMark(text)
    }

    /// Whether `process` is named by one of the patterns. A process whose
    /// command could not be read is named by none.
    fn names(&self, process: &ProcessUsage) -> bool {
        process.seen.read_command().is_some_and(|(program, args)| {
            self.patterns
                .iter()
                .any(|pattern| pattern.matches(program, args))
        })
    }

    /// Whether `process` has run longer than `older_than`, when one is given.
    /// A process that started after `now` has an age of zero.
    fn is_old_enough(&self, process: &ProcessUsage, now: Timestamp) -> bool {
        self.older_than
            .is_none_or(|older| now.since(process.seen.identity.started_at()) > older)
    }

    /// Whether `size` is above `larger_than`, when one is given.
    fn is_large_enough(&self, size: Bytes) -> bool {
        self.larger_than.is_none_or(|larger| size > larger)
    }
}

/// A group of processes, named, with what it counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessGroup {
    name: GroupName,
    selection: Selection,
}

impl ProcessGroup {
    /// A group called `name` that counts what `selection` says.
    pub const fn new(name: GroupName, selection: Selection) -> Self {
        Self { name, selection }
    }

    /// The name.
    pub const fn name(&self) -> &GroupName {
        &self.name
    }

    /// What it counts.
    pub const fn selection(&self) -> &Selection {
        &self.selection
    }

    /// The reading of this group from one listing of the process table taken
    /// before `now`: the resident memory of the processes that belong to it,
    /// how many they are, and how many that would belong to it have no
    /// resident size that could be read.
    pub fn measure(&self, usage: &[ProcessUsage], now: Timestamp) -> Reading {
        let mut resident = 0u64;
        let mut count = 0u32;
        let mut unread = 0u32;
        for process in usage {
            if !self.selection.names(process) || !self.selection.is_old_enough(process, now) {
                continue;
            }
            match process.resident {
                Resident::Unreadable => unread = unread.saturating_add(1),
                Resident::Read(size) if self.selection.is_large_enough(size) => {
                    resident = resident.saturating_add(size.get());
                    count = count.saturating_add(1);
                }
                Resident::Read(_) => {}
            }
        }
        Reading::ProcessMemory {
            group: self.name.clone(),
            resident: Bytes::new(resident),
            count,
            unread,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::{Command, ProcessOwner, ProcessSeen, TableName};
    use crate::domain::owner::ProcessIdentity;

    const MIB: u64 = 1024 * 1024;

    fn list(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    fn pattern(program: &[&str], any_arg: &[&str], no_arg: &[&str]) -> ProcessPattern {
        ProcessPattern::new(list(program), list(any_arg), list(no_arg)).unwrap()
    }

    fn secs(n: i64) -> Timestamp {
        Timestamp::from_micros(n * 1_000_000)
    }

    fn process(
        pid: u32,
        started: i64,
        program: &str,
        args: &[&str],
        resident: Resident,
    ) -> ProcessUsage {
        ProcessUsage {
            seen: ProcessSeen {
                identity: ProcessIdentity::new(pid, secs(started)),
                parent: None,
                command: Command::Read {
                    program: program.to_owned(),
                    args: list(args),
                },
                owner: ProcessOwner::Other,
            },
            resident,
        }
    }

    fn mib(n: u64) -> Resident {
        Resident::Read(Bytes::new(n * MIB))
    }

    fn group(selection: Selection) -> ProcessGroup {
        ProcessGroup::new(GroupName::new("java").unwrap(), selection)
    }

    fn java() -> Selection {
        Selection::new(vec![pattern(&["java"], &[], &[])], None, None).unwrap()
    }

    fn reading(sum_mib: u64, count: u32, unread: u32) -> Reading {
        Reading::ProcessMemory {
            group: GroupName::new("java").unwrap(),
            resident: Bytes::new(sum_mib * MIB),
            count,
            unread,
        }
    }

    #[test]
    fn a_selection_needs_a_pattern() {
        assert_eq!(
            Selection::new(vec![], None, None),
            Err(InvalidSelection::NoPattern)
        );
        assert_eq!(
            InvalidSelection::NoPattern.to_string(),
            "a process group needs at least one pattern"
        );
    }

    #[test]
    fn the_sum_counts_every_matching_process_once_and_leaves_the_others_out() {
        let usage = [
            process(1, 0, "java", &["-jar", "a.jar"], mib(100)),
            process(2, 0, "java", &[], mib(50)),
            process(3, 0, "python", &[], mib(900)),
            process(4, 0, "javac", &[], mib(900)),
        ];
        assert_eq!(group(java()).measure(&usage, secs(10)), reading(150, 2, 0));
    }

    #[test]
    fn a_process_that_two_patterns_match_is_counted_once() {
        let both = Selection::new(
            vec![
                pattern(&["java"], &[], &[]),
                pattern(&["java", "kotlin"], &["-jar"], &[]),
            ],
            None,
            None,
        )
        .unwrap();
        let usage = [process(1, 0, "java", &["-jar"], mib(100))];
        assert_eq!(group(both).measure(&usage, secs(1)), reading(100, 1, 0));
    }

    #[test]
    fn a_pattern_with_arguments_names_only_the_processes_that_fit_it() {
        let daemons = Selection::new(
            vec![pattern(
                &["java"],
                &["org.gradle.launcher.daemon.bootstrap.GradleDaemon"],
                &["--stop"],
            )],
            None,
            None,
        )
        .unwrap();
        let usage = [
            process(
                1,
                0,
                "java",
                &["org.gradle.launcher.daemon.bootstrap.GradleDaemon"],
                mib(10),
            ),
            process(2, 0, "java", &["Other"], mib(20)),
            process(
                3,
                0,
                "java",
                &[
                    "org.gradle.launcher.daemon.bootstrap.GradleDaemon",
                    "--stop",
                ],
                mib(40),
            ),
        ];
        assert_eq!(group(daemons).measure(&usage, secs(1)), reading(10, 1, 0));
    }

    #[test]
    fn a_process_whose_command_could_not_be_read_is_not_in_the_group() {
        let mut unreadable = process(1, 0, "java", &[], mib(100));
        unreadable.seen.command = Command::Unreadable(TableName::of(""));
        assert_eq!(
            group(java()).measure(&[unreadable], secs(1)),
            reading(0, 0, 0)
        );
    }

    #[test]
    fn the_owner_of_a_process_is_not_asked() {
        for owner in [
            ProcessOwner::Mine,
            ProcessOwner::Other,
            ProcessOwner::Unreadable,
        ] {
            let mut one = process(1, 0, "java", &[], mib(7));
            one.seen.owner = owner;
            assert_eq!(group(java()).measure(&[one], secs(1)), reading(7, 1, 0));
        }
    }

    #[test]
    fn older_than_leaves_out_a_process_that_is_exactly_that_old_or_younger() {
        let selection = Selection::new(
            vec![pattern(&["java"], &[], &[])],
            Some(Span::from_secs(100)),
            None,
        )
        .unwrap();
        let usage = |started| [process(1, started, "java", &[], mib(5))];
        let now = secs(1000);
        // Started 101 s ago, exactly 100 s ago, and 99 s ago.
        assert_eq!(
            group(selection.clone()).measure(&usage(899), now),
            reading(5, 1, 0)
        );
        assert_eq!(
            group(selection.clone()).measure(&usage(900), now),
            reading(0, 0, 0)
        );
        assert_eq!(group(selection).measure(&usage(901), now), reading(0, 0, 0));
    }

    #[test]
    fn a_start_in_the_future_is_an_age_of_zero() {
        let old = Selection::new(
            vec![pattern(&["java"], &[], &[])],
            Some(Span::from_secs(1)),
            None,
        )
        .unwrap();
        let usage = [process(1, 5000, "java", &[], mib(5))];
        assert_eq!(group(old).measure(&usage, secs(1000)), reading(0, 0, 0));
        // With no age asked for, the process counts wherever it started.
        assert_eq!(group(java()).measure(&usage, secs(1000)), reading(5, 1, 0));
    }

    #[test]
    fn larger_than_leaves_out_a_process_that_is_exactly_that_large_or_smaller() {
        let selection = Selection::new(
            vec![pattern(&["java"], &[], &[])],
            None,
            Some(Bytes::new(100 * MIB)),
        )
        .unwrap();
        let usage = [
            process(1, 0, "java", &[], Resident::Read(Bytes::new(100 * MIB + 1))),
            process(2, 0, "java", &[], mib(100)),
            process(3, 0, "java", &[], Resident::Read(Bytes::new(100 * MIB - 1))),
            process(4, 0, "java", &[], mib(0)),
        ];
        assert_eq!(
            group(selection).measure(&usage, secs(1)),
            Reading::ProcessMemory {
                group: GroupName::new("java").unwrap(),
                resident: Bytes::new(100 * MIB + 1),
                count: 1,
                unread: 0,
            }
        );
    }

    #[test]
    fn a_process_without_a_readable_size_is_counted_apart_and_never_as_zero() {
        let usage = [
            process(1, 0, "java", &[], mib(10)),
            process(2, 0, "java", &[], Resident::Unreadable),
            process(3, 0, "python", &[], Resident::Unreadable),
        ];
        assert_eq!(group(java()).measure(&usage, secs(1)), reading(10, 1, 1));
        let only = [process(1, 0, "java", &[], Resident::Unreadable)];
        assert_eq!(group(java()).measure(&only, secs(1)), reading(0, 0, 1));
    }

    #[test]
    fn an_unreadable_size_is_counted_even_when_larger_than_is_asked_for() {
        let selection = Selection::new(
            vec![pattern(&["java"], &[], &[])],
            None,
            Some(Bytes::new(MIB)),
        )
        .unwrap();
        let usage = [process(1, 0, "java", &[], Resident::Unreadable)];
        assert_eq!(group(selection).measure(&usage, secs(1)), reading(0, 0, 1));
    }

    #[test]
    fn a_process_too_young_for_older_than_is_not_counted_as_unread() {
        let selection = Selection::new(
            vec![pattern(&["java"], &[], &[])],
            Some(Span::from_secs(100)),
            None,
        )
        .unwrap();
        let usage = [process(1, 990, "java", &[], Resident::Unreadable)];
        assert_eq!(
            group(selection).measure(&usage, secs(1000)),
            reading(0, 0, 0)
        );
    }

    #[test]
    fn the_old_and_large_daemons_are_what_is_left_after_both_filters() {
        // The recipe of the settings: old build daemons that are large.
        let daemons = Selection::new(
            vec![pattern(
                &["java"],
                &["GradleDaemon", "KotlinCompileDaemon"],
                &[],
            )],
            Some(Span::from_secs(10_800)),
            Some(Bytes::new(1024 * MIB)),
        )
        .unwrap();
        let now = secs(100_000);
        let young = process(1, 99_000, "java", &["GradleDaemon"], mib(2048));
        let small = process(2, 1000, "java", &["GradleDaemon"], mib(512));
        let big = process(3, 1000, "java", &["KotlinCompileDaemon"], mib(2048));
        let other = process(4, 1000, "java", &["Main"], mib(4096));
        let none = [young.clone(), small.clone(), other.clone()];
        assert_eq!(group(daemons.clone()).measure(&none, now), reading(0, 0, 0));
        let one = [young, small, big, other];
        assert_eq!(group(daemons).measure(&one, now), reading(2048, 1, 0));
    }

    #[test]
    fn the_sum_stays_at_the_largest_size_instead_of_wrapping() {
        let usage = [
            process(1, 0, "java", &[], Resident::Read(Bytes::new(u64::MAX))),
            process(2, 0, "java", &[], mib(1)),
        ];
        assert_eq!(
            group(java()).measure(&usage, secs(1)),
            Reading::ProcessMemory {
                group: GroupName::new("java").unwrap(),
                resident: Bytes::new(u64::MAX),
                count: 2,
                unread: 0,
            }
        );
    }

    #[test]
    fn an_empty_listing_reads_as_nothing() {
        assert_eq!(group(java()).measure(&[], secs(1)), reading(0, 0, 0));
    }

    fn mark(selection: &Selection) -> SelectionMark {
        selection.mark()
    }

    #[test]
    fn the_mark_differs_when_anything_in_the_selection_differs() {
        let base = || {
            Selection::new(
                vec![pattern(&["java"], &["a"], &["b"])],
                Some(Span::from_secs(5)),
                Some(Bytes::new(7)),
            )
            .unwrap()
        };
        assert_eq!(mark(&base()), mark(&base()));
        let others = [
            Selection::new(
                vec![pattern(&["javaa"], &["a"], &["b"])],
                Some(Span::from_secs(5)),
                Some(Bytes::new(7)),
            ),
            Selection::new(
                vec![pattern(&["java", "x"], &["a"], &["b"])],
                Some(Span::from_secs(5)),
                Some(Bytes::new(7)),
            ),
            Selection::new(
                vec![pattern(&["java"], &["a", "x"], &["b"])],
                Some(Span::from_secs(5)),
                Some(Bytes::new(7)),
            ),
            Selection::new(
                vec![pattern(&["java"], &["a"], &["b", "x"])],
                Some(Span::from_secs(5)),
                Some(Bytes::new(7)),
            ),
            // The same words, in another list.
            Selection::new(
                vec![pattern(&["java"], &["b"], &["a"])],
                Some(Span::from_secs(5)),
                Some(Bytes::new(7)),
            ),
            Selection::new(
                vec![pattern(&["java"], &["a"], &["b"])],
                Some(Span::from_secs(6)),
                Some(Bytes::new(7)),
            ),
            Selection::new(
                vec![pattern(&["java"], &["a"], &["b"])],
                None,
                Some(Bytes::new(7)),
            ),
            Selection::new(
                vec![pattern(&["java"], &["a"], &["b"])],
                Some(Span::from_secs(5)),
                Some(Bytes::new(8)),
            ),
            Selection::new(
                vec![pattern(&["java"], &["a"], &["b"])],
                Some(Span::from_secs(5)),
                None,
            ),
            Selection::new(
                vec![
                    pattern(&["java"], &["a"], &["b"]),
                    pattern(&["java"], &["a"], &["b"]),
                ],
                Some(Span::from_secs(5)),
                Some(Bytes::new(7)),
            ),
        ];
        for (index, other) in others.into_iter().enumerate() {
            assert_ne!(
                mark(&base()),
                mark(&other.unwrap()),
                "variation number {index}"
            );
        }
    }

    #[test]
    fn the_mark_tells_where_a_word_ends_and_which_list_it_is_in() {
        let one = Selection::new(vec![pattern(&["a", "bc"], &[], &[])], None, None).unwrap();
        let two = Selection::new(vec![pattern(&["ab", "c"], &[], &[])], None, None).unwrap();
        let split = Selection::new(
            vec![pattern(&["a"], &[], &[]), pattern(&["bc"], &[], &[])],
            None,
            None,
        )
        .unwrap();
        assert_ne!(mark(&one), mark(&two));
        assert_ne!(mark(&one), mark(&split));
        let with_slash = Selection::new(vec![pattern(&["a/1:b"], &[], &[])], None, None).unwrap();
        let apart = Selection::new(vec![pattern(&["a", "b"], &[], &[])], None, None).unwrap();
        assert_ne!(mark(&with_slash), mark(&apart));
    }

    #[test]
    fn the_mark_changes_when_the_patterns_are_written_in_another_order() {
        let (a, b) = (pattern(&["a"], &[], &[]), pattern(&["b"], &[], &[]));
        let ab = Selection::new(vec![a.clone(), b.clone()], None, None).unwrap();
        let ba = Selection::new(vec![b, a], None, None).unwrap();
        assert_ne!(mark(&ab), mark(&ba));
    }

    #[test]
    fn a_mark_read_back_from_a_store_is_the_mark_that_was_stored() {
        let selection = java();
        let stored = selection.mark().as_str().to_owned();
        assert_eq!(SelectionMark::from_stored(stored), selection.mark());
    }

    #[test]
    fn a_group_knows_its_name_and_what_it_counts() {
        let made = group(java());
        assert_eq!(made.name().as_str(), "java");
        assert_eq!(made.selection(), &java());
        assert_eq!(made.selection().patterns().len(), 1);
        assert_eq!(made.selection().older_than(), None);
        assert_eq!(made.selection().larger_than(), None);
    }
}
