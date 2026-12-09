//! How many build entries run below a lease at the same time (rule R-G10).
//!
//! A lease is the slot of one piece of work, and what runs below it is left to
//! its holder. A holder that keeps one lease while it starts several builds
//! defeats the lane's capacity, and lanectl cannot see that from the lease
//! alone, so it counts, round by round, how many build entries each lease
//! covers (decision DEC-7).
//!
//! ```text
//!   Classified + verdicts ──lease_loads──> lease ──> entries in this round
//!                                                     (root entries covered by ancestry)
//!   stored LeaseLoad ──observe(entries)──> LeaseLoad
//!        entries >= 1   ticks_with_entries + 1
//!        entries >= 2   ticks_shared + 1
//!        max_entries    the larger of the two
//! ```
//!
//! # Invariants
//!
//! - An entry is a root entry: a build entry covered by ancestry by the lease
//!   that has no build entry above it covered by the same lease. A `just check`
//!   that runs `cargo test`, which runs `cargo build`, is one entry.
//! - Only covering by ancestry counts. A lease that names no process covers by
//!   directory, and what runs in the directory is not below it.
//! - Only a lease's cover counts. A build below the holder of a hold (a
//!   cleaning's tool, rule R-U13) is covered but belongs to no lease, so it is
//!   in no lease's count and `status` shows nothing for it.
//! - A round in which a lease covers no entry changes nothing: it is not
//!   counted, so a lease that sits idle for hours does not dilute the share of
//!   the rounds that had builds.
//! - Counting changes no verdict.

use std::collections::HashMap;

use super::classify::{Class, Classified};
use super::judge::{Coverage, Verdict};
use crate::domain::ids::LeaseId;
use crate::domain::owner::ProcessIdentity;

/// What was seen below one lease over the rounds so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct LeaseLoad {
    /// The lease.
    pub lease: LeaseId,
    /// The rounds in which at least one build entry ran below it.
    pub ticks_with_entries: u64,
    /// The rounds in which two or more build entries ran below it at once.
    pub ticks_shared: u64,
    /// The most build entries seen below it at once.
    pub max_entries: u32,
}

impl LeaseLoad {
    /// A load with nothing counted yet.
    pub const fn new(lease: LeaseId) -> Self {
        Self {
            lease,
            ticks_with_entries: 0,
            ticks_shared: 0,
            max_entries: 0,
        }
    }

    /// The load after a round in which `entries` build entries ran below the
    /// lease. A round with none changes nothing.
    #[must_use]
    pub fn observe(self, entries: u32) -> Self {
        if entries == 0 {
            return self;
        }
        Self {
            ticks_with_entries: self.ticks_with_entries.saturating_add(1),
            ticks_shared: self.ticks_shared.saturating_add(u64::from(entries >= 2)),
            max_entries: self.max_entries.max(entries),
            ..self
        }
    }
}

/// How many root build entries each lease covers by ancestry in this round.
/// A lease that covers none is not in the map. Only a heavy entry counts: a
/// light command (a `cargo check`) needs no lease, so it is not an entry below
/// one.
pub fn lease_loads(
    classified: &Classified,
    verdicts: &HashMap<ProcessIdentity, Verdict>,
) -> HashMap<LeaseId, u32> {
    let covered_by = |identity: &ProcessIdentity| match verdicts.get(identity) {
        Some(Verdict::Covered(Coverage::ByAncestry(lease))) => Some(*lease),
        _ => None,
    };
    let is_heavy = |identity: &ProcessIdentity| {
        matches!(classified.class(identity), Some(Class::Heavy { .. }))
    };
    let mut loads: HashMap<LeaseId, u32> = HashMap::new();
    for (process, class) in classified.iter() {
        if !matches!(class, Class::Heavy { .. }) {
            continue;
        }
        let Some(lease) = covered_by(&process.identity) else {
            continue;
        };
        let has_entry_above = classified
            .ancestors(&process.identity)
            .iter()
            .any(|ancestor| is_heavy(ancestor) && covered_by(ancestor) == Some(lease));
        if !has_entry_above {
            let count = loads.entry(lease).or_insert(0);
            *count = count.saturating_add(1);
        }
    }
    loads
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::classify::classify_all;
    use crate::domain::guard::fixtures::{grant_in, holder_of, process, roomy_queue};
    use crate::domain::guard::judge::judge;
    use crate::domain::guard::seen::{ProcessOwner, ProcessSeen};
    use crate::domain::queue::Queue;
    use crate::domain::recipe::Recipes;
    use crate::domain::testkit::{at, lease_id, owner_named};

    fn loads(processes: &[ProcessSeen], queue: &Queue) -> HashMap<LeaseId, u32> {
        let classified = classify_all(processes, &Recipes::builtin(), &[]);
        let verdicts = judge(
            &classified,
            queue,
            queue.cleaning_holders(),
            &HashMap::new(),
        );
        lease_loads(&classified, &verdicts)
    }

    #[test]
    fn a_build_covered_by_a_hold_belongs_to_no_lease_and_is_not_counted() {
        use crate::domain::cleanup::WorkspaceGroup;
        use crate::domain::guard::fixtures::{id, key};
        use crate::domain::queue::HoldDecision;
        use crate::domain::testkit::name;

        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(20, Some(1), "lanectl", &["clean"], ProcessOwner::Mine),
            cargo(11, 10, "test"),
            cargo(21, 20, "build"),
            cargo(22, 21, "check"),
        ];
        let mut queue = queue_with_holders(&[10]);
        let group = WorkspaceGroup::new(key("/cleaned"), []);
        let held = queue.hold_for_cleaning(group, name("d"), id(20), at(0), at(1000));
        assert!(matches!(held, HoldDecision::Held(_)));
        let counted = loads(&processes, &queue);
        assert_eq!(
            counted,
            HashMap::from([(lease_id(1), 1)]),
            "only the build below the lease holder is counted"
        );
    }

    fn cargo(pid: u32, parent: u32, sub: &str) -> ProcessSeen {
        process(pid, Some(parent), "cargo", &[sub], ProcessOwner::Mine)
    }

    fn queue_with_holders(holders: &[u32]) -> Queue {
        let mut queue = roomy_queue();
        for (n, pid) in holders.iter().enumerate() {
            let number = u8::try_from(n + 1).unwrap();
            grant_in(
                &mut queue,
                number,
                holder_of("agent", &[*pid]),
                "/ws",
                at(0),
            );
        }
        queue
    }

    #[test]
    fn a_nest_of_builds_below_a_lease_is_one_entry() {
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            cargo(11, 10, "test"),
            cargo(12, 11, "build"),
            cargo(13, 12, "check"),
        ];
        let counted = loads(&processes, &queue_with_holders(&[10]));
        assert_eq!(counted, HashMap::from([(lease_id(1), 1)]));
    }

    #[test]
    fn two_builds_started_side_by_side_below_one_lease_are_two_entries() {
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            cargo(11, 10, "test"),
            cargo(12, 10, "build"),
            cargo(13, 12, "check"),
        ];
        let counted = loads(&processes, &queue_with_holders(&[10]));
        assert_eq!(counted, HashMap::from([(lease_id(1), 2)]));
    }

    #[test]
    fn the_holders_own_build_entry_counts_once_with_what_it_runs() {
        let processes = [cargo(10, 1, "test"), cargo(11, 10, "build")];
        let counted = loads(&processes, &queue_with_holders(&[10]));
        assert_eq!(counted, HashMap::from([(lease_id(1), 1)]));
    }

    #[test]
    fn each_lease_counts_its_own_entries_and_a_lease_with_none_is_absent() {
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(20, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(30, Some(1), "zsh", &[], ProcessOwner::Mine),
            cargo(11, 10, "test"),
            cargo(21, 20, "test"),
            cargo(22, 20, "build"),
        ];
        let counted = loads(&processes, &queue_with_holders(&[10, 20, 30]));
        assert_eq!(counted, HashMap::from([(lease_id(1), 1), (lease_id(2), 2)]));
    }

    #[test]
    fn a_stray_a_daemon_and_a_build_covered_by_directory_are_not_counted() {
        let gradle = "org.gradle.launcher.daemon.bootstrap.GradleDaemon";
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            cargo(40, 1, "build"),
            process(41, Some(10), "java", &[gradle], ProcessOwner::Mine),
        ];
        let mut queue = roomy_queue();
        grant_in(&mut queue, 1, holder_of("agent", &[10]), "/ws", at(0));
        grant_in(&mut queue, 2, owner_named("beat"), "/ws", at(0));
        assert!(loads(&processes, &queue).is_empty());
    }

    #[test]
    fn a_build_below_a_build_that_another_lease_covers_still_counts_for_its_own_lease() {
        let processes = [cargo(10, 1, "test"), cargo(20, 10, "build")];
        let queue = queue_with_holders(&[10, 20]);
        let counted = loads(&processes, &queue);
        assert_eq!(
            counted,
            HashMap::from([(lease_id(1), 1), (lease_id(2), 1)]),
            "a process is covered by the lease of its nearest holder process"
        );
    }

    #[test]
    fn a_round_with_no_entry_is_not_counted() {
        let load = LeaseLoad::new(lease_id(1));
        assert_eq!(load.observe(0), load);
        assert_eq!(load, LeaseLoad::new(lease_id(1)).observe(0).observe(0));
    }

    #[test]
    fn one_entry_counts_a_round_with_entries_and_two_or_more_count_a_shared_round() {
        let load = LeaseLoad::new(lease_id(1))
            .observe(1)
            .observe(0)
            .observe(2)
            .observe(1)
            .observe(5)
            .observe(3);
        assert_eq!(load.ticks_with_entries, 5);
        assert_eq!(load.ticks_shared, 3);
        assert_eq!(load.max_entries, 5);
        assert_eq!(load.lease, lease_id(1));
    }

    #[test]
    fn the_counters_do_not_wrap() {
        let full = LeaseLoad {
            lease: lease_id(1),
            ticks_with_entries: u64::MAX,
            ticks_shared: u64::MAX,
            max_entries: u32::MAX,
        };
        assert_eq!(full.observe(2), full);
    }
}
