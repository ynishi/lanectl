//! Judging which build entries no lease covers (rules R-G2 to R-G5, and R-U13
//! for what a cleaning runs).
//!
//! ```text
//!   Classified + Queue (after the reap) + the holders of its holds + where each process works
//!        │ judge
//!        ▼
//!   per process of the listing
//!     class Heavy:
//!       1. it is, or descends from, a process of the holder of an active lease
//!                                            ──> Covered(ByAncestry(lease))      R-G2
//!          or of the holder of a hold in force (a cleaning)
//!                                            ──> Covered(ByCleaning(holder))     R-U13
//!          (the nearest such process of the process's own chain decides: that walk
//!           is `Covers::above`, which `run` also reads to see whether it is inside a lease)
//!       2. a lease that names no process (heartbeat only) has, as its workspace,
//!          the innermost known workspace around the process's working directory
//!                                            ──> Covered(ByWorkspace(lease))     R-G3
//!       3. otherwise: exemption unknown, or not my user's, or the directory is
//!          unreadable while a heartbeat-only lease exists
//!                                            ──> Unknown(why)                    R-G5
//!          else                              ──> Stray                           R-G4
//!     class Daemon / Exempt / Light / NotHeavy ──> NotJudged(..)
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
//! - A process that is, or descends from, the holder of a hold in force is
//!   covered in the same way and in the same place (rule R-U13): by ancestry
//!   only, whatever its directory, exemption or owner say, and in every guard
//!   mode. A cleaning runs a tool of the user's choice as a child, and that
//!   tool, or what it starts, may match a heavy pattern; it is not a build
//!   that a lease should have covered. The cover belongs to no lease: nothing
//!   counts it below a lease ([`lease_loads`](super::lease_loads) counts only
//!   covers by a lease), it starts no sighting, and under `enforce` it is never
//!   asked to stop. `status` therefore shows nothing for it. A hold that is
//!   over (its holder gone or its time up) is not in the queue after the reap,
//!   so what still runs is judged like any other process, and is a stray if
//!   nothing else covers it. When the daemon holds, everything it starts is
//!   covered, and the daemon starts only reaction commands and cleaning tools,
//!   one at a time.
//! - A process is the one in the evidence only when its pid and its start time
//!   both match ([`ProcessIdentity`]), so a process that reuses a pid is not
//!   covered by the holder that had it, of a lease or of a hold.
//! - Of one process's chain, the nearest process that is the holder (or in the
//!   evidence of the holder) of a lease or of a hold decides; of a lease and a
//!   hold on the same process, the lease.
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
use super::seen::{ProcessSeen, Reach};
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
    /// The process had ended before its place was read, or another process
    /// had its id. It is nowhere: it writes nothing, and it is not in doubt.
    Gone,
}

/// How a process is covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// The process is, or descends from, a process of the lease's holder.
    ByAncestry(LeaseId),
    /// The lease's holder has no process, and the lease's workspace is the one
    /// the process works in.
    ByWorkspace(LeaseId),
    /// The process is, or descends from, the process that holds a hold in force
    /// (a cleaning), the one named here (rule R-U13). It is no lease's: it is
    /// not counted below any lease.
    ///
    /// It names the holder's process and not the workspace the hold is for,
    /// because a verdict is a small value that is copied freely and a workspace
    /// key is not.
    ByCleaning(ProcessIdentity),
}

impl Coverage {
    /// The lease that covers, or `None` when a hold does.
    pub fn lease(&self) -> Option<LeaseId> {
        match self {
            Self::ByAncestry(lease) | Self::ByWorkspace(lease) => Some(*lease),
            Self::ByCleaning(_) => None,
        }
    }

    /// The process that holds the hold that covers, or `None` when a lease
    /// does.
    pub fn cleaning_holder(&self) -> Option<ProcessIdentity> {
        match self {
            Self::ByCleaning(holder) => Some(*holder),
            Self::ByAncestry(_) | Self::ByWorkspace(_) => None,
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
    /// A command that writes build output but needs no lease (a `cargo check`).
    Light,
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
    /// A lease covers it, or a hold in force does (a cleaning's tool).
    Covered(Coverage),
    /// It is not something the guard judges.
    NotJudged(NotJudged),
    /// Something needed to judge it is not known.
    Unknown(Why),
    /// A build entry of my user that no lease covers.
    Stray,
}

/// What the leases of a queue offer to cover a process.
#[derive(Debug)]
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

    /// The first lease, in the queue's order, whose holder has `process` and
    /// that `wanted` says yes to.
    fn by_process_where(
        &self,
        process: &ProcessIdentity,
        wanted: impl Fn(LeaseId) -> bool,
    ) -> Option<LeaseId> {
        self.by_process
            .iter()
            .find(|(lease, processes)| wanted(*lease) && processes.contains(process))
            .map(|(lease, _)| *lease)
    }

    /// The first lease that names no process and works in `workspace`.
    fn by_workspace(&self, workspace: &WorkspaceKey) -> Option<LeaseId> {
        self.by_directory
            .iter()
            .find(|(_, leased)| *leased == workspace)
            .map(|(lease, _)| *lease)
    }
}

/// The nearest holder above a process, or at it: what its own chain of
/// parents meets first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Above {
    /// The nearest holder holds this lease.
    Lease(LeaseId),
    /// The nearest holder holds a hold in force (a cleaning), and is this
    /// process.
    Cleaning(ProcessIdentity),
}

/// What covers a process by its ancestry: the leases, and the holds in force.
#[derive(Debug)]
pub struct Covers<'a> {
    leases: Leases<'a>,
    /// The processes that hold the holds in force.
    cleaners: HashSet<ProcessIdentity>,
}

impl<'a> Covers<'a> {
    /// What the leases of `queue` and the holds in force offer to cover a
    /// process. `queue` is the reaped one, and `cleaners` are the processes
    /// that hold its holds, as [`Queue::cleaning_holders`] gives them.
    pub fn of(queue: &'a Queue, cleaners: impl IntoIterator<Item = ProcessIdentity>) -> Self {
        Self {
            leases: Leases::of(queue),
            cleaners: cleaners.into_iter().collect(),
        }
    }

    /// The nearest holder above `process`: the nearest process of its own
    /// chain (itself, then its parent, and so on) that is a holder, of a lease
    /// or of a hold. Of a lease and a hold on that same process, the lease.
    /// This is the one walk of the chain; the guard and the nesting of `run`
    /// both read its answer.
    pub fn above(&self, classified: &Classified, process: &ProcessIdentity) -> Option<Above> {
        self.above_where(classified, process, |_| true)
    }

    /// The same walk, reading only the leases `wanted` says yes to: a lease it
    /// says no to is passed over as if its holder held none (a hold on that
    /// same process still counts), and the walk goes on to the parent. The
    /// nearest of what is read decides, so a hold nearer than the nearest
    /// wanted lease wins over it.
    pub fn above_where(
        &self,
        classified: &Classified,
        process: &ProcessIdentity,
        wanted: impl Fn(LeaseId) -> bool,
    ) -> Option<Above> {
        classified.nearest_in_chain(process, |holder| {
            match self.leases.by_process_where(holder, &wanted) {
                Some(lease) => Some(Above::Lease(lease)),
                None => self
                    .cleaners
                    .contains(holder)
                    .then_some(Above::Cleaning(*holder)),
            }
        })
    }

    /// What covers `process` by what it is, or is below: [`above`](Self::above)
    /// as a cover.
    fn by_ancestry(&self, classified: &Classified, process: &ProcessIdentity) -> Option<Coverage> {
        self.above(classified, process).map(|above| match above {
            Above::Lease(lease) => Coverage::ByAncestry(lease),
            Above::Cleaning(holder) => Coverage::ByCleaning(holder),
        })
    }
}

/// Judges every process of `classified` against the active leases of `queue`
/// (rules R-G2 to R-G5) and the holds in force (rule R-U13). `queue` is the
/// one that was reaped in the same transaction, so a lease that has just
/// expired covers nothing. `cleaners` are the processes that hold the holds in
/// force, as [`Queue::cleaning_holders`] gives them for that same queue: the
/// queue's own holds are not read again here, so a caller that has none to
/// give passes none. `locations` says where the processes of
/// [`Classified::to_locate`](Classified::to_locate) work; a process missing
/// from it counts as unreadable.
///
/// A process whose place is [`Location::Gone`] is judged as one whose place is
/// [`Location::Unreadable`]: a process that ended is not in the listing of the
/// next round, so telling the two apart would change nothing the guard records.
pub fn judge(
    classified: &Classified,
    queue: &Queue,
    cleaners: impl IntoIterator<Item = ProcessIdentity>,
    locations: &HashMap<ProcessIdentity, Location>,
) -> HashMap<ProcessIdentity, Verdict> {
    let covers = Covers::of(queue, cleaners);
    classified
        .iter()
        .map(|(process, class)| {
            let verdict = match class {
                Class::Heavy { exemption, .. } => {
                    judge_heavy(classified, &covers, locations, process, *exemption)
                }
                Class::Light { .. } => Verdict::NotJudged(NotJudged::Light),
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
    covers: &Covers<'_>,
    locations: &HashMap<ProcessIdentity, Location>,
    process: &ProcessSeen,
    exemption: Exemption,
) -> Verdict {
    let leases = &covers.leases;
    if let Some(coverage) = covers.by_ancestry(classified, &process.identity) {
        return Verdict::Covered(coverage);
    }
    let location = locations
        .get(&process.identity)
        .unwrap_or(&Location::Unreadable);
    if let Location::Within(workspace) = location
        && let Some(lease) = leases.by_workspace(workspace)
    {
        return Verdict::Covered(Coverage::ByWorkspace(lease));
    }
    if matches!(exemption, Exemption::Unknown { .. }) {
        return Verdict::Unknown(Why::ExemptionUnknown);
    }
    match process.owner.reach() {
        Reach::Beyond => return Verdict::Unknown(Why::OtherUser),
        Reach::Unreadable => return Verdict::Unknown(Why::OwnerUnreadable),
        Reach::Within => {}
    }
    // `Gone` is judged as `Unreadable`; see `judge`.
    if !leases.by_directory.is_empty() && matches!(location, Location::Unreadable | Location::Gone)
    {
        return Verdict::Unknown(Why::LocationUnreadable);
    }
    Verdict::Stray
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::cleanup::WorkspaceGroup;
    use crate::domain::guard::classify::classify_all;
    use crate::domain::guard::fixtures::{
        grant_class, grant_in, holder_of, id, key, process, roomy_queue, unreadable,
    };
    use crate::domain::guard::pattern::ProcessPattern;
    use crate::domain::guard::seen::ProcessOwner;
    use crate::domain::owner::ProcessIdentity;
    use crate::domain::queue::HoldDecision;
    use crate::domain::recipe::Recipes;
    use crate::domain::testkit::{at, lease_id, name, owner_named};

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
        judge(&classified, queue, queue.cleaning_holders(), &locations)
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
    fn a_process_that_ended_before_it_was_placed_is_judged_as_an_unreadable_directory_is() {
        let processes = [cargo(50, Some(1))];
        let queues = [queue_heartbeat_in("/ws"), queue_held_by(10), roomy_queue()];
        for queue in &queues {
            let gone = judged(&processes, queue, &[(50, Location::Gone)]);
            let unreadable = judged(&processes, queue, &[(50, Location::Unreadable)]);
            assert_eq!(gone[&id(50)], unreadable[&id(50)]);
        }
        let gone = judged(&processes, &queues[0], &[(50, Location::Gone)]);
        assert_eq!(gone[&id(50)], Verdict::Unknown(Why::LocationUnreadable));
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
    fn a_heavy_build_that_runs_with_another_users_rights_is_not_a_stray_to_act_on() {
        let processes = [process(
            52,
            Some(1),
            "cargo",
            &["build"],
            ProcessOwner::Elevated,
        )];
        let verdicts = judged(&processes, &roomy_queue(), &[(52, Location::Outside)]);
        assert_eq!(verdicts[&id(52)], Verdict::Unknown(Why::OtherUser));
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
            process(12, Some(11), "cargo", &["build"], ProcessOwner::Mine),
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
            Verdict::Covered(coverage) => coverage.lease().expect("a lease covers"),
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
        assert_eq!(Coverage::ByAncestry(lease_id(3)).lease(), Some(lease_id(3)));
        assert_eq!(
            Coverage::ByWorkspace(lease_id(4)).lease(),
            Some(lease_id(4))
        );
    }

    // What a hold in force covers (rule R-U13).

    /// Holds `/cleaned` for a cleaning that the process `holder` holds.
    fn hold_by(queue: &mut Queue, holder: u32) {
        let group = WorkspaceGroup::new(key("/cleaned"), []);
        let decision =
            queue.hold_for_cleaning(group, name("lanectl-daemon"), id(holder), at(0), at(1000));
        assert!(matches!(decision, HoldDecision::Held(_)), "{decision:?}");
    }

    /// A queue where the process `holder` holds `/cleaned` for a cleaning.
    fn queue_cleaned_by(holder: u32) -> Queue {
        let mut queue = roomy_queue();
        hold_by(&mut queue, holder);
        queue
    }

    fn covered_by_cleaning(holder: u32) -> Verdict {
        Verdict::Covered(Coverage::ByCleaning(id(holder)))
    }

    #[test]
    fn a_build_below_the_holder_of_a_hold_is_covered_by_the_cleaning() {
        let processes = [
            process(10, Some(1), "lanectl", &["clean"], ProcessOwner::Mine),
            process(11, Some(10), "sh", &["-c", "tool"], ProcessOwner::Mine),
            cargo(12, Some(11)),
        ];
        let verdicts = judged(
            &processes,
            &queue_cleaned_by(10),
            &[(12, Location::Outside)],
        );
        assert_eq!(verdicts[&id(12)], covered_by_cleaning(10));
        assert_eq!(verdicts[&id(10)], Verdict::NotJudged(NotJudged::NotHeavy));
    }

    #[test]
    fn the_holder_itself_is_covered_when_it_is_a_build() {
        let verdicts = judged(&[cargo(10, Some(1))], &queue_cleaned_by(10), &[]);
        assert_eq!(verdicts[&id(10)], covered_by_cleaning(10));
    }

    #[test]
    fn a_cleaning_covers_whatever_the_directory_the_owner_or_the_exemption_say() {
        let processes = [
            process(10, Some(1), "lanectl", &["clean"], ProcessOwner::Mine),
            unreadable(11, Some(10), ProcessOwner::Mine),
            process(12, Some(11), "cargo", &["test"], ProcessOwner::Other),
            process(13, Some(10), "cargo", &["build"], ProcessOwner::Unreadable),
        ];
        // A heartbeat lease exists too, and a directory could not be read.
        let mut queue = queue_heartbeat_in("/elsewhere");
        hold_by(&mut queue, 10);
        let verdicts = judged(&processes, &queue, &[(12, Location::Unreadable)]);
        assert_eq!(verdicts[&id(12)], covered_by_cleaning(10));
        assert_eq!(verdicts[&id(13)], covered_by_cleaning(10));
    }

    #[test]
    fn a_build_that_is_not_below_the_holder_is_a_stray_while_a_hold_exists() {
        let processes = [
            process(10, Some(1), "lanectl", &["clean"], ProcessOwner::Mine),
            process(60, Some(1), "zsh", &[], ProcessOwner::Mine),
            cargo(61, Some(60)),
        ];
        let verdicts = judged(
            &processes,
            &queue_cleaned_by(10),
            &[(61, within("/cleaned"))],
        );
        assert_eq!(
            verdicts[&id(61)],
            Verdict::Stray,
            "the hold's workspace covers nothing: only ancestry does"
        );
    }

    #[test]
    fn a_process_that_took_the_pid_of_the_holder_is_not_covered() {
        let mut reused = cargo(10, Some(1));
        reused.identity = ProcessIdentity::new(10, at(999));
        let child = cargo(11, Some(10));
        let verdicts = judged(
            &[reused.clone(), child],
            &queue_cleaned_by(10),
            &[(10, Location::Outside), (11, Location::Outside)],
        );
        assert_eq!(verdicts[&reused.identity], Verdict::Stray);
        assert_eq!(
            verdicts[&id(11)],
            Verdict::Stray,
            "a child is below the process that is there now, not the holder"
        );
    }

    #[test]
    fn a_hold_that_is_over_covers_nothing() {
        let mut queue = queue_cleaned_by(10);
        let seen = HashMap::from([(id(10), crate::domain::owner::OwnerObservation::Absent)]);
        queue.reap(
            at(10),
            &seen,
            crate::domain::queue::ReapTiming::new(crate::domain::time::Span::from_secs(30)),
        );
        let verdicts = judged(&below_10(), &queue, &[(11, Location::Outside)]);
        assert_eq!(verdicts[&id(11)], Verdict::Stray);
        let while_held = judged(&below_10(), &queue_cleaned_by(10), &[]);
        assert_eq!(
            while_held[&id(11)],
            covered_by_cleaning(10),
            "the same listing is covered while the hold is in the queue"
        );
    }

    /// The process 10 and a build 11 below it.
    fn below_10() -> [ProcessSeen; 2] {
        [
            process(10, Some(1), "lanectl", &["clean"], ProcessOwner::Mine),
            cargo(11, Some(10)),
        ]
    }

    #[test]
    fn a_hold_whose_time_is_up_covers_nothing_even_while_its_holder_lives() {
        let mut queue = queue_cleaned_by(10);
        let seen = HashMap::from([(
            id(10),
            crate::domain::owner::OwnerObservation::Present {
                started_at: id(10).started_at(),
            },
        )]);
        let timing =
            crate::domain::queue::ReapTiming::new(crate::domain::time::Span::from_secs(30));
        queue.reap(at(500), &seen, timing);
        let covered = judged(&below_10(), &queue, &[(11, Location::Outside)]);
        assert_eq!(covered[&id(11)], covered_by_cleaning(10));
        queue.reap(at(1000), &seen, timing);
        let over = judged(&below_10(), &queue, &[(11, Location::Outside)]);
        assert_eq!(over[&id(11)], Verdict::Stray);
    }

    #[test]
    fn the_nearest_holder_decides_between_a_lease_and_a_hold() {
        // 10 holds the lease, 11 (its child) the hold, 12 (below) is a build.
        let mut queue = queue_held_by(10);
        hold_by(&mut queue, 11);
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "lanectl", &["clean"], ProcessOwner::Mine),
            cargo(12, Some(11)),
        ];
        let below_hold = judged(&processes, &queue, &[]);
        assert_eq!(below_hold[&id(12)], covered_by_cleaning(11));
        // The other way round: the lease is the nearer holder.
        let mut queue = queue_held_by(11);
        hold_by(&mut queue, 10);
        let below_lease = judged(&processes, &queue, &[]);
        assert_eq!(
            below_lease[&id(12)],
            Verdict::Covered(Coverage::ByAncestry(lease_id(1)))
        );
    }

    #[test]
    fn a_lease_and_a_hold_on_the_same_process_are_the_lease() {
        let mut queue = queue_held_by(10);
        hold_by(&mut queue, 10);
        let verdicts = judged(&below_10(), &queue, &[]);
        assert_eq!(
            verdicts[&id(11)],
            Verdict::Covered(Coverage::ByAncestry(lease_id(1)))
        );
    }

    #[test]
    fn a_cleaning_covers_only_heavy_processes_and_changes_no_other_class() {
        let gradle = "org.gradle.launcher.daemon.bootstrap.GradleDaemon";
        let processes = [
            process(10, Some(1), "lanectl", &["clean"], ProcessOwner::Mine),
            process(11, Some(10), "java", &[gradle], ProcessOwner::Mine),
            process(12, Some(10), "vim", &[], ProcessOwner::Mine),
            unreadable(13, Some(10), ProcessOwner::Mine),
        ];
        let verdicts = judged(&processes, &queue_cleaned_by(10), &[]);
        assert_eq!(verdicts[&id(11)], Verdict::NotJudged(NotJudged::Daemon));
        assert_eq!(verdicts[&id(12)], Verdict::NotJudged(NotJudged::NotHeavy));
        assert_eq!(verdicts[&id(13)], Verdict::Unknown(Why::CommandUnreadable));
    }

    #[test]
    fn a_coverage_by_a_hold_names_its_holder_and_no_lease() {
        let coverage = Coverage::ByCleaning(id(10));
        assert_eq!(coverage.lease(), None);
        assert_eq!(coverage.cleaning_holder(), Some(id(10)));
        assert_eq!(Coverage::ByAncestry(lease_id(3)).cleaning_holder(), None);
    }

    fn above(
        processes: &[ProcessSeen],
        queue: &Queue,
        process: u32,
    ) -> Option<crate::domain::guard::Above> {
        let classified = classify_all(processes, &Recipes::builtin(), &exempt());
        Covers::of(queue, queue.cleaning_holders()).above(&classified, &id(process))
    }

    #[test]
    fn above_names_the_lease_of_the_nearest_holder_of_the_chain() {
        let mut queue = roomy_queue();
        grant_in(&mut queue, 1, holder_of("outer", &[10]), "/ws", at(0));
        grant_in(&mut queue, 2, holder_of("inner", &[11]), "/ws", at(0));
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "zsh", &[], ProcessOwner::Mine),
            process(12, Some(11), "lanectl", &["run"], ProcessOwner::Mine),
        ];
        assert_eq!(
            above(&processes, &queue, 12),
            Some(Above::Lease(lease_id(2)))
        );
        assert_eq!(
            above(&processes, &queue, 10),
            Some(Above::Lease(lease_id(1)))
        );
    }

    #[test]
    fn above_names_a_cleaning_and_prefers_the_lease_on_one_process() {
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "lanectl", &["run"], ProcessOwner::Mine),
        ];
        let cleaned = queue_cleaned_by(10);
        assert_eq!(
            above(&processes, &cleaned, 11),
            Some(Above::Cleaning(id(10)))
        );
        let mut both = queue_cleaned_by(10);
        grant_in(&mut both, 1, holder_of("h", &[10]), "/ws", at(0));
        assert_eq!(
            above(&processes, &both, 11),
            Some(Above::Lease(lease_id(1)))
        );
    }

    #[test]
    fn above_where_passes_over_a_lease_it_says_no_to_and_reads_the_one_further_up() {
        use crate::domain::guard::fixtures::grant_class;
        let mut queue = roomy_queue();
        grant_in(&mut queue, 1, holder_of("outer", &[10]), "/ws", at(0));
        grant_class(
            &mut queue,
            2,
            holder_of("middle", &[11]),
            "/ws",
            "test",
            at(0),
        );
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "zsh", &[], ProcessOwner::Mine),
            process(12, Some(11), "lanectl", &["run"], ProcessOwner::Mine),
        ];
        let classified = classify_all(&processes, &Recipes::builtin(), &exempt());
        let covers = Covers::of(&queue, queue.cleaning_holders());
        let not_lease_2 = |lease| lease != lease_id(2);
        assert_eq!(
            covers.above_where(&classified, &id(12), not_lease_2),
            Some(Above::Lease(lease_id(1)))
        );
        // Every lease read, the nearest one decides, as `above` says.
        assert_eq!(
            covers.above(&classified, &id(12)),
            Some(Above::Lease(lease_id(2)))
        );
        assert_eq!(covers.above_where(&classified, &id(12), |_| false), None);
    }

    #[test]
    fn above_where_lets_a_hold_nearer_than_the_wanted_lease_win_and_not_one_further() {
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "zsh", &[], ProcessOwner::Mine),
            process(12, Some(11), "lanectl", &["run"], ProcessOwner::Mine),
        ];
        let classified = classify_all(&processes, &Recipes::builtin(), &exempt());
        // The hold is on 11, nearer than the lease on 10.
        let mut nearer = queue_cleaned_by(11);
        grant_in(&mut nearer, 1, holder_of("outer", &[10]), "/ws", at(0));
        let covers = Covers::of(&nearer, nearer.cleaning_holders());
        assert_eq!(
            covers.above_where(&classified, &id(12), |_| true),
            Some(Above::Cleaning(id(11)))
        );
        // The hold is on 10, further than the lease on 11.
        let mut further = queue_cleaned_by(10);
        grant_in(&mut further, 1, holder_of("inner", &[11]), "/ws", at(0));
        let covers = Covers::of(&further, further.cleaning_holders());
        assert_eq!(
            covers.above_where(&classified, &id(12), |_| true),
            Some(Above::Lease(lease_id(1)))
        );
    }

    #[test]
    fn above_is_nothing_below_no_holder() {
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "lanectl", &["run"], ProcessOwner::Mine),
        ];
        assert_eq!(above(&processes, &roomy_queue(), 11), None);
    }
}
