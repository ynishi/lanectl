//! Judging which build entries no lease covers (rules R-G2 to R-G5).
//!
//! ```text
//!   Classified + Queue (after the reap) + where each process works
//!        │ judge
//!        ▼
//!   per process of the listing
//!     class Heavy:
//!       1. it is, or descends from, a process of the holder of an active lease
//!                                            ──> Covered(ByAncestry(lease))      R-G2
//!       2. a lease that names no process (heartbeat only) has, as its workspace,
//!          the innermost known workspace around the process's working directory
//!                                            ──> Covered(ByWorkspace(lease))     R-G3
//!       3. otherwise: exemption unknown, or not my user's, or the directory is
//!          unreadable while a heartbeat-only lease exists
//!                                            ──> Unknown(why)                    R-G5
//!          else                              ──> Stray                           R-G4
//!     class Daemon / Exempt / NotHeavy       ──> NotJudged(..)
//!     class Unreadable                       ──> Unknown(CommandUnreadable)
//! ```
//!
//! # Invariants
//!
//! - Ancestry is asked first and alone: a process that is, or descends from, a
//!   process in a holder's evidence is covered whatever the lease's class, the
//!   process's directory, its exemption or its owner say. The lease's class is
//!   never compared with the recipe's, and no limit is put on how many build
//!   entries one lease covers (decision DEC-7).
//! - A process is the one in the evidence only when its pid and its start time
//!   both match ([`ProcessIdentity`]), so a process that reuses a pid is not
//!   covered by the holder that had it.
//! - A directory decides only for a lease whose holder has no process. A lease
//!   that names processes never covers a process by directory, so another
//!   session's build in the same directory is a stray.
//! - The location of a process that was not asked for counts as unreadable.
//! - Only a heavy process of my user, with a known exemption, whose directory
//!   was needed and read, is a [`Verdict::Stray`]. Anything else that no lease
//!   covers is [`Verdict::Unknown`], which is never acted on.
//! - The chain of parents is the listing's own and ends at a parent that is not
//!   in the listing. An ancestor whose start time the adapter could not read is
//!   not in the listing, so a process below it is judged without whatever lease
//!   names a process above the cut: it can be a stray although a lease covers
//!   it. A cut chain is not read as unknown: on a machine that hides some
//!   processes from the user, the chain of an ordinary shell is cut above it,
//!   and a rule that said so would leave the guard little to find.

use std::collections::{HashMap, HashSet};

use super::classify::{Class, Classified, Exemption};
use super::seen::{ProcessOwner, ProcessSeen};
use crate::domain::ids::{LeaseId, WorkspaceKey};
use crate::domain::owner::{Evidence, ProcessIdentity};
use crate::domain::queue::Queue;

/// Where a process works, among the workspaces lanectl knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// Its working directory is inside this workspace, the innermost known
    /// workspace that contains it.
    Within(WorkspaceKey),
    /// Its working directory is in none of the known workspaces.
    Outside,
    /// Its working directory could not be read.
    Unreadable,
}

/// How a lease covers a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// The process is, or descends from, a process of the lease's holder.
    ByAncestry(LeaseId),
    /// The lease's holder has no process, and the lease's workspace is the one
    /// the process works in.
    ByWorkspace(LeaseId),
}

impl Coverage {
    /// The lease that covers.
    pub fn lease(&self) -> LeaseId {
        match self {
            Self::ByAncestry(lease) | Self::ByWorkspace(lease) => *lease,
        }
    }
}

/// Why a process is not judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotJudged {
    /// A build daemon.
    Daemon,
    /// Below a program the user asked to leave alone.
    Exempt,
    /// Not a build.
    NotHeavy,
}

/// What is not known, so that the process is not judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Its command could not be read.
    CommandUnreadable,
    /// An ancestor's command could not be read, so it may be exempt.
    ExemptionUnknown,
    /// It belongs to another user.
    OtherUser,
    /// Whose it is could not be read.
    OwnerUnreadable,
    /// Its working directory could not be read, and a lease that names no
    /// process might cover it by directory.
    LocationUnreadable,
}

/// What the guard says about one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// A lease covers it.
    Covered(Coverage),
    /// It is not something the guard judges.
    NotJudged(NotJudged),
    /// Something needed to judge it is not known.
    Unknown(Why),
    /// A build entry of my user that no lease covers.
    Stray,
}

/// What the leases of a queue offer to cover a process.
struct Leases<'a> {
    /// The leases that name processes, with the processes.
    by_process: Vec<(LeaseId, HashSet<ProcessIdentity>)>,
    /// The leases that name no process, with their workspace.
    by_directory: Vec<(LeaseId, &'a WorkspaceKey)>,
}

impl<'a> Leases<'a> {
    fn of(queue: &'a Queue) -> Self {
        let mut by_process = Vec::new();
        let mut by_directory = Vec::new();
        for (lease, workspace) in queue.workspaces_in_use() {
            match lease.holder().evidence() {
                Evidence::HeartbeatOnly => by_directory.push((lease.id(), workspace)),
                evidence @ Evidence::Processes { .. } => {
                    by_process.push((lease.id(), evidence.identities().copied().collect()));
                }
            }
        }
        Self {
            by_process,
            by_directory,
        }
    }

    /// The lease whose holder has the nearest process of `lineage` (the
    /// process itself, then its parent, and so on). Of two leases that have
    /// that same process, the first in the queue's order.
    fn by_ancestry(&self, lineage: &[ProcessIdentity]) -> Option<LeaseId> {
        lineage.iter().find_map(|process| {
            self.by_process
                .iter()
                .find(|(_, processes)| processes.contains(process))
                .map(|(lease, _)| *lease)
        })
    }

    /// The first lease that names no process and works in `workspace`.
    fn by_workspace(&self, workspace: &WorkspaceKey) -> Option<LeaseId> {
        self.by_directory
            .iter()
            .find(|(_, leased)| *leased == workspace)
            .map(|(lease, _)| *lease)
    }
}

/// Judges every process of `classified` against the active leases of `queue`
/// (rules R-G2 to R-G5). `queue` is the one that was reaped in the same
/// transaction, so a lease that has just expired covers nothing.
/// `locations` says where the processes of
/// [`Classified::to_locate`](Classified::to_locate) work; a process missing
/// from it counts as unreadable.
pub fn judge(
    classified: &Classified,
    queue: &Queue,
    locations: &HashMap<ProcessIdentity, Location>,
) -> HashMap<ProcessIdentity, Verdict> {
    let leases = Leases::of(queue);
    classified
        .iter()
        .map(|(process, class)| {
            let verdict = match class {
                Class::Heavy { exemption, .. } => {
                    judge_heavy(classified, &leases, locations, process, *exemption)
                }
                Class::Daemon { .. } => Verdict::NotJudged(NotJudged::Daemon),
                Class::Exempt { .. } => Verdict::NotJudged(NotJudged::Exempt),
                Class::NotHeavy => Verdict::NotJudged(NotJudged::NotHeavy),
                Class::Unreadable => Verdict::Unknown(Why::CommandUnreadable),
            };
            (process.identity, verdict)
        })
        .collect()
}

fn judge_heavy(
    classified: &Classified,
    leases: &Leases<'_>,
    locations: &HashMap<ProcessIdentity, Location>,
    process: &ProcessSeen,
    exemption: Exemption,
) -> Verdict {
    let mut lineage = vec![process.identity];
    lineage.extend(classified.ancestors(&process.identity));
    if let Some(lease) = leases.by_ancestry(&lineage) {
        return Verdict::Covered(Coverage::ByAncestry(lease));
    }
    let location = locations
        .get(&process.identity)
        .unwrap_or(&Location::Unreadable);
    if let Location::Within(workspace) = location
        && let Some(lease) = leases.by_workspace(workspace)
    {
        return Verdict::Covered(Coverage::ByWorkspace(lease));
    }
    if exemption == Exemption::Unknown {
        return Verdict::Unknown(Why::ExemptionUnknown);
    }
    match process.owner {
        ProcessOwner::Other => return Verdict::Unknown(Why::OtherUser),
        ProcessOwner::Unreadable => return Verdict::Unknown(Why::OwnerUnreadable),
        ProcessOwner::Mine => {}
    }
    if !leases.by_directory.is_empty() && *location == Location::Unreadable {
        return Verdict::Unknown(Why::LocationUnreadable);
    }
    Verdict::Stray
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::classify::classify_all;
    use crate::domain::guard::fixtures::{
        grant_class, grant_in, holder_of, id, key, process, roomy_queue, unreadable,
    };
    use crate::domain::guard::pattern::ProcessPattern;
    use crate::domain::guard::seen::ProcessOwner;
    use crate::domain::owner::ProcessIdentity;
    use crate::domain::recipe::Recipes;
    use crate::domain::testkit::{at, lease_id, owner_named};

    fn exempt() -> Vec<ProcessPattern> {
        vec![ProcessPattern::new(vec!["rust-analyzer".to_owned()], Vec::new(), Vec::new()).unwrap()]
    }

    fn judged(
        processes: &[ProcessSeen],
        queue: &Queue,
        locations: &[(u32, Location)],
    ) -> HashMap<ProcessIdentity, Verdict> {
        let classified = classify_all(processes, &Recipes::builtin(), &exempt());
        let locations = locations
            .iter()
            .map(|(pid, location)| (id(*pid), location.clone()))
            .collect();
        judge(&classified, queue, &locations)
    }

    fn cargo(pid: u32, parent: Option<u32>) -> ProcessSeen {
        process(pid, parent, "cargo", &["build"], ProcessOwner::Mine)
    }

    fn within(path: &str) -> Location {
        Location::Within(key(path))
    }

    /// A queue where lease 1 is held by the process `holder`, working in `/ws`.
    fn queue_held_by(holder: u32) -> Queue {
        let mut queue = roomy_queue();
        grant_in(&mut queue, 1, holder_of("agent", &[holder]), "/ws", at(0));
        queue
    }

    /// A queue where lease 1 names no process and works in `path`.
    fn queue_heartbeat_in(path: &str) -> Queue {
        let mut queue = roomy_queue();
        grant_in(&mut queue, 1, owner_named("agent"), path, at(0));
        queue
    }

    #[test]
    fn a_build_that_is_a_process_of_a_holder_is_covered_by_ancestry() {
        let verdicts = judged(&[cargo(50, Some(1))], &queue_held_by(50), &[]);
        assert_eq!(
            verdicts[&id(50)],
            Verdict::Covered(Coverage::ByAncestry(lease_id(1)))
        );
    }

    #[test]
    fn a_descendant_of_a_holder_is_covered_in_whatever_directory_it_works() {
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "just", &[], ProcessOwner::Mine),
            cargo(12, Some(11)),
        ];
        let verdicts = judged(
            &processes,
            &queue_held_by(10),
            &[(12, within("/somewhere/else"))],
        );
        assert_eq!(
            verdicts[&id(12)],
            Verdict::Covered(Coverage::ByAncestry(lease_id(1)))
        );
        assert_eq!(verdicts[&id(10)], Verdict::NotJudged(NotJudged::NotHeavy));
    }

    #[test]
    fn a_descendant_is_covered_when_nothing_about_it_could_be_read() {
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            unreadable(11, Some(10), ProcessOwner::Mine),
            process(12, Some(11), "cargo", &["test"], ProcessOwner::Other),
        ];
        let verdicts = judged(&processes, &queue_held_by(10), &[]);
        assert_eq!(
            verdicts[&id(12)],
            Verdict::Covered(Coverage::ByAncestry(lease_id(1))),
            "unknown exemption, another owner and no location do not matter"
        );
    }

    #[test]
    fn another_sessions_build_in_the_same_directory_under_a_holder_with_a_process_is_a_stray() {
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(60, Some(1), "zsh", &[], ProcessOwner::Mine),
            cargo(61, Some(60)),
        ];
        let verdicts = judged(&processes, &queue_held_by(10), &[(61, within("/ws"))]);
        assert_eq!(verdicts[&id(61)], Verdict::Stray);
    }

    #[test]
    fn a_lease_covers_by_class_of_its_own_whatever_the_recipe_says() {
        let mut queue = roomy_queue();
        let holder = holder_of("agent", &[10]);
        grant_class(&mut queue, 1, holder, "/ws", "test", at(0));
        let processes = [
            process(10, Some(1), "lanectl", &["run"], ProcessOwner::Mine),
            cargo(11, Some(10)),
        ];
        let verdicts = judged(&processes, &queue, &[]);
        assert_eq!(
            verdicts[&id(11)],
            Verdict::Covered(Coverage::ByAncestry(lease_id(1)))
        );
    }

    #[test]
    fn a_pid_that_another_process_took_after_the_holder_is_not_covered() {
        let mut reused = cargo(10, Some(1));
        reused.identity = ProcessIdentity::new(10, at(999));
        let verdicts = judged(
            &[reused.clone()],
            &queue_held_by(10),
            &[(10, Location::Outside)],
        );
        assert_eq!(verdicts[&reused.identity], Verdict::Stray);
    }

    #[test]
    fn a_build_in_the_workspace_of_a_lease_that_names_no_process_is_covered_by_workspace() {
        let verdicts = judged(
            &[cargo(50, Some(1))],
            &queue_heartbeat_in("/ws"),
            &[(50, within("/ws"))],
        );
        assert_eq!(
            verdicts[&id(50)],
            Verdict::Covered(Coverage::ByWorkspace(lease_id(1)))
        );
    }

    #[test]
    fn the_outer_workspace_of_a_heartbeat_lease_does_not_cover_a_build_in_an_inner_one() {
        let queue = queue_heartbeat_in("/ws");
        let processes = [cargo(50, Some(1)), cargo(51, Some(1))];
        let verdicts = judged(
            &processes,
            &queue,
            &[(50, within("/ws/inner")), (51, within("/ws"))],
        );
        assert_eq!(verdicts[&id(50)], Verdict::Stray);
        assert_eq!(
            verdicts[&id(51)],
            Verdict::Covered(Coverage::ByWorkspace(lease_id(1)))
        );
    }

    #[test]
    fn a_build_outside_every_workspace_is_a_stray_even_when_a_heartbeat_lease_exists() {
        let verdicts = judged(
            &[cargo(50, Some(1))],
            &queue_heartbeat_in("/ws"),
            &[(50, Location::Outside)],
        );
        assert_eq!(verdicts[&id(50)], Verdict::Stray);
    }

    #[test]
    fn a_lease_that_names_a_process_never_covers_by_directory() {
        let verdicts = judged(
            &[cargo(50, Some(1))],
            &queue_held_by(10),
            &[(50, within("/ws"))],
        );
        assert_eq!(verdicts[&id(50)], Verdict::Stray);
    }

    #[test]
    fn a_working_directory_that_cannot_be_read_is_unknown_only_when_a_heartbeat_lease_exists() {
        let processes = [cargo(50, Some(1))];
        let with_heartbeat = judged(
            &processes,
            &queue_heartbeat_in("/ws"),
            &[(50, Location::Unreadable)],
        );
        assert_eq!(
            with_heartbeat[&id(50)],
            Verdict::Unknown(Why::LocationUnreadable)
        );
        let not_asked = judged(&processes, &queue_heartbeat_in("/ws"), &[]);
        assert_eq!(
            not_asked[&id(50)],
            Verdict::Unknown(Why::LocationUnreadable)
        );
        let with_process = judged(
            &processes,
            &queue_held_by(10),
            &[(50, Location::Unreadable)],
        );
        assert_eq!(with_process[&id(50)], Verdict::Stray);
        let with_nothing = judged(&processes, &roomy_queue(), &[]);
        assert_eq!(with_nothing[&id(50)], Verdict::Stray);
    }

    #[test]
    fn an_unreadable_directory_does_not_undo_a_cover_by_ancestry() {
        let verdicts = judged(
            &[cargo(50, Some(1))],
            &queue_held_by(50),
            &[(50, Location::Unreadable)],
        );
        assert!(matches!(verdicts[&id(50)], Verdict::Covered(_)));
    }

    #[test]
    fn an_exemption_that_is_unknown_is_covered_when_a_lease_covers_it_and_unknown_when_not() {
        let processes = [
            unreadable(10, Some(1), ProcessOwner::Mine),
            process(11, Some(10), "cargo", &["test"], ProcessOwner::Mine),
        ];
        let covered = judged(&processes, &queue_held_by(11), &[]);
        assert_eq!(
            covered[&id(11)],
            Verdict::Covered(Coverage::ByAncestry(lease_id(1)))
        );
        let covered_by_parent = judged(&processes, &queue_held_by(10), &[]);
        assert_eq!(
            covered_by_parent[&id(11)],
            Verdict::Covered(Coverage::ByAncestry(lease_id(1)))
        );
        let none = judged(&processes, &roomy_queue(), &[(11, Location::Outside)]);
        assert_eq!(none[&id(11)], Verdict::Unknown(Why::ExemptionUnknown));
        let by_directory = judged(
            &processes,
            &queue_heartbeat_in("/ws"),
            &[(11, within("/ws"))],
        );
        assert!(matches!(
            by_directory[&id(11)],
            Verdict::Covered(Coverage::ByWorkspace(_))
        ));
    }

    #[test]
    fn a_build_of_another_user_or_of_an_unreadable_owner_is_unknown_when_no_lease_covers_it() {
        let processes = [
            process(50, Some(1), "cargo", &["build"], ProcessOwner::Other),
            process(51, Some(1), "cargo", &["build"], ProcessOwner::Unreadable),
        ];
        let verdicts = judged(&processes, &roomy_queue(), &[(51, Location::Outside)]);
        assert_eq!(verdicts[&id(50)], Verdict::Unknown(Why::OtherUser));
        assert_eq!(verdicts[&id(51)], Verdict::Unknown(Why::OwnerUnreadable));
    }

    #[test]
    fn a_build_with_no_lease_at_all_is_a_stray() {
        let verdicts = judged(
            &[cargo(50, Some(1))],
            &roomy_queue(),
            &[(50, Location::Outside)],
        );
        assert_eq!(verdicts[&id(50)], Verdict::Stray);
    }

    #[test]
    fn the_other_classes_are_not_judged_or_unknown_and_every_process_has_a_verdict() {
        let gradle = "org.gradle.launcher.daemon.bootstrap.GradleDaemon";
        let processes = [
            process(10, None, "java", &[gradle], ProcessOwner::Mine),
            process(11, None, "rust-analyzer", &[], ProcessOwner::Mine),
            process(12, Some(11), "cargo", &["check"], ProcessOwner::Mine),
            process(13, None, "vim", &[], ProcessOwner::Mine),
            unreadable(14, None, ProcessOwner::Mine),
        ];
        let verdicts = judged(&processes, &roomy_queue(), &[]);
        assert_eq!(verdicts.len(), processes.len());
        assert_eq!(verdicts[&id(10)], Verdict::NotJudged(NotJudged::Daemon));
        assert_eq!(verdicts[&id(12)], Verdict::NotJudged(NotJudged::Exempt));
        assert_eq!(verdicts[&id(13)], Verdict::NotJudged(NotJudged::NotHeavy));
        assert_eq!(verdicts[&id(14)], Verdict::Unknown(Why::CommandUnreadable));
    }

    #[test]
    fn a_lease_that_is_no_longer_in_the_queue_covers_nothing() {
        let mut queue = queue_held_by(50);
        queue.reap(
            at(10),
            &HashMap::from([(id(50), crate::domain::owner::OwnerObservation::Absent)]),
            crate::domain::queue::ReapTiming::new(crate::domain::time::Span::from_secs(30)),
        );
        let verdicts = judged(&[cargo(50, Some(1))], &queue, &[(50, Location::Outside)]);
        assert_eq!(verdicts[&id(50)], Verdict::Stray);
    }

    #[test]
    fn a_process_is_covered_by_the_lease_of_its_nearest_holder_process() {
        let mut queue = roomy_queue();
        grant_in(&mut queue, 1, holder_of("outer", &[10]), "/ws", at(0));
        grant_in(&mut queue, 2, holder_of("inner", &[11]), "/ws", at(0));
        let processes = [cargo(10, Some(1)), cargo(11, Some(10)), cargo(12, Some(11))];
        let verdicts = judged(&processes, &queue, &[]);
        let covering = |pid: u32| match verdicts[&id(pid)] {
            Verdict::Covered(coverage) => coverage.lease(),
            other => panic!("not covered: {other:?}"),
        };
        assert_eq!(covering(10), lease_id(1));
        assert_eq!(covering(11), lease_id(2));
        assert_eq!(covering(12), lease_id(2));
    }

    #[test]
    fn a_build_below_an_ancestor_that_is_not_in_the_listing_is_judged_by_what_the_listing_shows() {
        // Process 11 between the shell 10, which a lease names, and the build 12
        // is not in the listing (its start time could not be read). The chain
        // of 12 ends there, so the lease is not found: a known limit of the
        // judgement, which says what the listing shows and no more.
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            cargo(12, Some(11)),
        ];
        let verdicts = judged(&processes, &queue_held_by(10), &[(12, Location::Outside)]);
        assert_eq!(verdicts[&id(12)], Verdict::Stray);
    }

    #[test]
    fn a_coverage_names_its_lease() {
        assert_eq!(Coverage::ByAncestry(lease_id(3)).lease(), lease_id(3));
        assert_eq!(Coverage::ByWorkspace(lease_id(4)).lease(), lease_id(4));
    }
}
