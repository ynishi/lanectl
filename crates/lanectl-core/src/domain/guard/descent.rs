//! Which processes below a stray are strays too, when the guard is set to stop
//! a stray together with what runs below it (rules R-T1 to R-T5).
//!
//! ```text
//!   Classified + verdicts + Covers + the queue's owners + the sightings before the round
//!        │ Descent::of  (scope Tree only; with Process it returns nothing)
//!        ▼
//!   per process P of the listing, from the top down
//!     P is a stray of its own judgement (verdict Stray)         ──> P is in the tree, and a stray as it is
//!     else, if P may be entered (entry):
//!       (a) its parent is in the tree                           ──> BelowTarget { P, root, since }
//!       (b) it was followed below a stray before, the mode is
//!           enforce, its root is gone or still a stray, and
//!           the root or P itself was asked to stop              ──> BelowTarget { P, root, since }
//!     otherwise                                                 ──> not in the tree
//!
//!   entry(P)  Enters | StaysOut(Reason)
//!     StaysOut: another user's or an unreadable owner; a command that could not be read;
//!               an exempt program itself; a daemon, an exempt or a light command;
//!               a heavy command that is covered or not known; a process with a holder in
//!               its chain; a process the queue knows as someone's
//! ```
//!
//! # Invariants
//!
//! - This is the one place that decides whether a process below a stray is a
//!   stray, which stray it is below (its `root`, the topmost stray of its own
//!   judgement) and the time its confirming counts from. A caller matches on the
//!   [`BelowTarget`]s it returns and does not rebuild the decision from the
//!   classes, the verdicts or the sightings. What it reads is only what other
//!   decisions already made: the class and the standing as an exempt program
//!   ([`classify_all`](super::classify_all)), the verdict ([`judge`](super::judge)),
//!   the nearest holder ([`Covers::above`]), what the queue knows as someone's
//!   ([`Queue::known_owners`](crate::domain::queue::Queue::known_owners)) and
//!   whether a sighting asked its process to stop ([`Sighting::asked_fate`]). No
//!   pattern is applied here and no covering rule is written again.
//! - The tree is walked downward only. A process that stays out is not entered,
//!   and nothing below it is looked at through it. An ancestor of a stray is never
//!   a target.
//! - A process that is a stray of its own judgement keeps its own sighting, with
//!   [`Origin::Itself`](super::Origin::Itself), whether or not it is below
//!   another stray: it is not a [`BelowTarget`]. A process that is covered by a
//!   lease or a cleaning, or not known, is not entered, and neither is anything
//!   below it through it.
//! - A heavy process is told by its own verdict only. The covering of a
//!   directory by a lease that names no process is a verdict of heavy commands
//!   alone, so a process that is not heavy is not asked about it: it is covered
//!   through its root, which stops being a stray when it is covered, and the
//!   whole tree below it stops being one with it.
//! - A parent is the process of that id in the listing that did not start after
//!   the child ([`Classified::parent_of`](super::Classified::parent_of)). A
//!   parent that is gone leaves a process below a stray only under (b).
//! - (b) follows only a process that was followed below a stray before, and only
//!   in the mode `enforce`: what is asked of a process while it runs is the
//!   grace to end in order, and one that outlives its parent while its root is
//!   being stopped is a process the stop was meant for. The root was asked when
//!   the sighting that the store holds last for it is asking, or ended after it
//!   was asked and not more than [`GuardPolicy::tracking_limit`] ago. A root
//!   whose record is not there any more, and one that was refused, were not
//!   asked: what is below them is not followed once its parent is gone. The
//!   process itself was asked when its own sighting is asking, and that holds
//!   whatever time has passed, as the table of [`Sighting`] has it.
//! - `since` of a target is when the sighting of its root began, when the root
//!   has one that is still followed (as this round's step of the root leaves
//!   it: a root confirmed again from now under a new mode gives now), and `now`
//!   when it has none (a root first seen in the same round included). It is not
//!   used for a process that already has a sighting.
//! - The scope `Process` returns no target, so a sighting that was made below a
//!   stray is, on the next round, no longer followed and ends as no longer
//!   judged.
//! - Nothing here reads the process table, a file or the clock: `now` comes in
//!   as an argument.

use std::collections::{BTreeSet, HashMap};

use super::classify::{Class, Classified, ExemptStanding, MAX_DEPTH};
use super::judge::{Covers, Verdict};
#[cfg(test)]
use super::seen::ProcessOwner;
use super::seen::{ProcessSeen, Reach};
use super::sighting::{ActiveMode, AskedFate, GuardPolicy, Observation, Sighting};
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Timestamp;

/// How much of what runs below a stray the guard stops with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopScope {
    /// Only the process that is a stray itself.
    Process,
    /// The stray and every process below it that may be entered, each as a
    /// stray of its own that is asked in the same way.
    Tree,
}

impl StopScope {
    /// Every scope with its name, the one table the names are read from.
    pub const NAMES: &'static [(Self, &'static str)] =
        &[(Self::Process, "process"), (Self::Tree, "tree")];

    /// The scope as it is written in the settings: `process` or `tree`.
    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(scope, _)| *scope == self)
            .map_or("", |(_, name)| name)
    }

    /// The scope a settings value names, or `None` for any other text.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(scope, _)| *scope)
    }

    /// The names of the scopes, in the order of the table, as a list for a
    /// message: `"process" and "tree"`.
    pub fn names_text() -> String {
        let quoted: Vec<String> = Self::NAMES
            .iter()
            .map(|(_, name)| format!("\"{name}\""))
            .collect();
        match quoted.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            Some((last, _)) => last.clone(),
            None => String::new(),
        }
    }
}

/// A process below a stray that is a stray too, and the stray it is below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BelowTarget {
    /// The process.
    pub process: ProcessIdentity,
    /// The topmost stray of its own judgement above it; for a process whose
    /// parent is gone, the root its sighting remembers.
    pub root: ProcessIdentity,
    /// When the root was first suspected: the sighting of the root that is still
    /// followed began then, or it is now when the root has none.
    pub since: Timestamp,
}

impl BelowTarget {
    /// What the sighting of the process is given this round: it is read as a
    /// stray. The use case passes it on and chooses no verdict.
    pub const fn observation(&self) -> Observation {
        Observation::Seen(Verdict::Stray)
    }
}

/// The sightings as they stood before the round: every sighting that is still
/// followed, and the last sighting of each root that a process below a stray
/// remembers, ended or not.
#[derive(Debug, Clone, Default)]
pub struct Prior {
    live: HashMap<ProcessIdentity, Sighting>,
    roots: HashMap<ProcessIdentity, Sighting>,
}

impl Prior {
    /// The roots whose last sighting is to be read from the store: those that a
    /// followed sighting of a process below a stray remembers.
    pub fn roots_to_read(live: &[Sighting]) -> BTreeSet<ProcessIdentity> {
        live.iter()
            .filter_map(|sighting| sighting.origin().root())
            .collect()
    }

    /// The sightings before the round: `live` are those that are still
    /// followed, and `roots` the last sighting of each of
    /// [`roots_to_read`](Self::roots_to_read) that the store has.
    pub fn new(live: &[Sighting], roots: Vec<Sighting>) -> Self {
        Self {
            live: live
                .iter()
                .map(|sighting| (sighting.process(), sighting.clone()))
                .collect(),
            roots: roots
                .into_iter()
                .map(|sighting| (sighting.process(), sighting))
                .collect(),
        }
    }

    fn live(&self, process: &ProcessIdentity) -> Option<&Sighting> {
        self.live.get(process)
    }

    /// The last sighting of `process`: the one that is still followed, or else
    /// the last that was read for it.
    fn last_of(&self, process: &ProcessIdentity) -> Option<&Sighting> {
        self.live.get(process).or_else(|| self.roots.get(process))
    }
}

/// Why a process is not entered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// It belongs to another user.
    OtherUser,
    /// Whose it is could not be read.
    OwnerUnreadable,
    /// Its command could not be read.
    CommandUnreadable,
    /// It is itself a program the user asked to leave alone.
    ExemptProgram,
    /// A build daemon.
    Daemon,
    /// Below a program the user asked to leave alone.
    Exempt,
    /// A command that needs no lease.
    Light,
    /// A heavy command that a lease or a cleaning covers.
    Covered,
    /// A heavy command that could not be judged.
    NotKnown,
    /// A holder of a lease or of a cleaning is at it or above it in its chain.
    Held,
    /// The queue knows the process as someone's: a holder, an owner or the
    /// holder of a cleaning.
    KnownOwner,
}

/// Whether a process may be a stray below another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// It may.
    Enters,
    /// It may not, for this reason.
    StaysOut(Reason),
}

/// The decision about the processes below the strays of a round.
#[derive(Debug, Clone, Copy)]
pub struct Descent;

/// What `of` reads, kept together while the tree is walked.
struct Walk<'a> {
    classified: &'a Classified,
    verdicts: &'a HashMap<ProcessIdentity, Verdict>,
    covers: &'a Covers<'a>,
    owners: &'a BTreeSet<ProcessIdentity>,
    prior: &'a Prior,
    policy: &'a GuardPolicy,
    now: Timestamp,
}

impl Descent {
    /// The processes below the strays of `verdicts` that are strays too, in the
    /// order of the listing. `owners` are the processes the queue knows as
    /// someone's, `prior` the sightings as they stood before the round, `policy`
    /// the mode and the times the guard follows with, and `scope` what the
    /// settings say is to be stopped. With the scope
    /// [`StopScope::Process`] there is none.
    #[allow(
        clippy::too_many_arguments,
        reason = "the inputs are the decisions this one reads, each made elsewhere; a bundle would only rename them"
    )]
    pub fn of(
        classified: &Classified,
        verdicts: &HashMap<ProcessIdentity, Verdict>,
        covers: &Covers<'_>,
        owners: &BTreeSet<ProcessIdentity>,
        prior: &Prior,
        policy: &GuardPolicy,
        scope: StopScope,
        now: Timestamp,
    ) -> Vec<BelowTarget> {
        match scope {
            StopScope::Process => return Vec::new(),
            StopScope::Tree => {}
        }
        let walk = Walk {
            classified,
            verdicts,
            covers,
            owners,
            prior,
            policy,
            now,
        };
        let mut memo = HashMap::new();
        classified
            .iter()
            .filter(|(process, _)| verdicts.get(&process.identity) != Some(&Verdict::Stray))
            .filter_map(|(process, _)| {
                let root = walk.root_of(&process.identity, 0, &mut memo)?;
                Some(BelowTarget {
                    process: process.identity,
                    root,
                    since: walk.since_of(&root),
                })
            })
            .collect()
    }
}

impl Walk<'_> {
    /// The stray of its own judgement at the top of the tree that `id` is in, if
    /// it is in one (itself included).
    fn root_of(
        &self,
        id: &ProcessIdentity,
        depth: usize,
        memo: &mut HashMap<ProcessIdentity, Option<ProcessIdentity>>,
    ) -> Option<ProcessIdentity> {
        self.root_walk(id, depth, memo).0
    }

    /// [`root_of`](Self::root_of), and whether the answer is whole: one that
    /// the depth limit cut is not remembered, so that the answer for a process
    /// does not depend on the order the listing is walked in.
    fn root_walk(
        &self,
        id: &ProcessIdentity,
        depth: usize,
        memo: &mut HashMap<ProcessIdentity, Option<ProcessIdentity>>,
    ) -> (Option<ProcessIdentity>, bool) {
        if let Some(done) = memo.get(id) {
            return (*done, true);
        }
        if depth >= MAX_DEPTH {
            return (None, false);
        }
        let Some((process, class)) = self.classified.get(id) else {
            return (None, true);
        };
        let (above, whole) = self
            .classified
            .parent_of(id)
            .map_or((None, true), |parent| {
                self.root_walk(&parent.identity, depth + 1, memo)
            });
        let found = if self.verdicts.get(id) == Some(&Verdict::Stray) {
            Some(above.unwrap_or(*id))
        } else {
            match self.entry(process, class) {
                Entry::Enters => above.or_else(|| self.tracked_root(process)),
                Entry::StaysOut(_) => None,
            }
        };
        if whole {
            memo.insert(*id, found);
        }
        (found, whole)
    }

    /// Whether `process` may be a stray below another (rule R-T3).
    fn entry(&self, process: &ProcessSeen, class: &Class) -> Entry {
        let out = Entry::StaysOut;
        match process.owner.reach() {
            Reach::Beyond => return out(Reason::OtherUser),
            Reach::Unreadable => return out(Reason::OwnerUnreadable),
            Reach::Within => {}
        }
        if matches!(class, Class::Unreadable) {
            return out(Reason::CommandUnreadable);
        }
        if self.classified.exempt_standing(&process.identity) == ExemptStanding::Program {
            return out(Reason::ExemptProgram);
        }
        match class {
            Class::Daemon { .. } => return out(Reason::Daemon),
            Class::Exempt { .. } => return out(Reason::Exempt),
            Class::Light { .. } => return out(Reason::Light),
            Class::Unreadable => return out(Reason::CommandUnreadable),
            Class::Heavy { .. } => match self.verdicts.get(&process.identity) {
                Some(Verdict::Stray) => {}
                Some(Verdict::Covered(_)) => return out(Reason::Covered),
                Some(Verdict::Unknown(_) | Verdict::NotJudged(_)) | None => {
                    return out(Reason::NotKnown);
                }
            },
            Class::NotHeavy => {}
        }
        if self
            .covers
            .above(self.classified, &process.identity)
            .is_some()
        {
            return out(Reason::Held);
        }
        if self.owners.contains(&process.identity) {
            return out(Reason::KnownOwner);
        }
        Entry::Enters
    }

    /// The root of a process whose parent is gone, when it is still followed
    /// below it (rule R-T4 (b), R-T4b).
    fn tracked_root(&self, process: &ProcessSeen) -> Option<ProcessIdentity> {
        if self.policy.mode.active() != Some(ActiveMode::Enforce) {
            return None;
        }
        let mine = self.prior.live(&process.identity)?;
        let root = mine.origin().root()?;
        let root_stands = match self.classified.get(&root) {
            None => true,
            Some(_) => self.verdicts.get(&root) == Some(&Verdict::Stray),
        };
        if !root_stands {
            return None;
        }
        let root_asked = match self.prior.last_of(&root).map(Sighting::asked_fate) {
            Some(AskedFate::Asking) => true,
            Some(AskedFate::AskedAndEnded { at }) => {
                self.now.since(at) <= self.policy.tracking_limit()
            }
            Some(AskedFate::NotAsked) | None => false,
        };
        let itself_asked = mine.asked_fate() == AskedFate::Asking;
        (root_asked || itself_asked).then_some(root)
    }

    /// When the confirming of `root` counts from: the start of its sighting
    /// that is still followed, as this round's step of the root (seen as a
    /// stray) leaves it, or now. A root whose sighting this round confirms
    /// again from `now` (R-G9, the mode changed) gives `now`, so that what is
    /// below it is not flagged under the new mode before the root is.
    fn since_of(&self, root: &ProcessIdentity) -> Timestamp {
        self.prior.live(root).map_or(self.now, |sighting| {
            Sighting::step(
                Some(sighting.clone()),
                sighting.subject(),
                Observation::Seen(Verdict::Stray),
                self.now,
                self.policy,
            )
            .next
            .map_or(self.now, |next| next.began_at())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::Place;
    use crate::domain::guard::classify::classify_all;
    use crate::domain::guard::fixtures::{
        grant_in, holder_of, id, key, process, roomy_queue, unreadable,
    };
    use crate::domain::guard::judge::{Location, judge};
    use crate::domain::guard::pattern::ProcessPattern;
    use crate::domain::guard::seen::{Command, ProcessSeen};
    use crate::domain::guard::sighting::{
        CommandSummary, GuardMode, Origin, SightingEnd, SightingState, Subject,
    };
    use crate::domain::guard::stop::StopKind;
    use crate::domain::job::Priority;
    use crate::domain::owner::Evidence;
    use crate::domain::queue::{HoldDecision, Queue};
    use crate::domain::recipe::Recipes;
    use crate::domain::testkit::{at, enqueue_job_as, owner_with, recipe_name, secs};

    const NOW: i64 = 1000;
    const CONFIRM: u64 = 15;
    const GRACE: u64 = 10;
    /// What `GuardPolicy::tracking_limit` makes of the two times above.
    const LIMIT: i64 = 50;
    const ROOT: u32 = 20;

    fn policy(mode: GuardMode) -> GuardPolicy {
        GuardPolicy {
            mode,
            confirm_after: secs(CONFIRM),
            stop_grace: secs(GRACE),
        }
    }

    fn exempt() -> Vec<ProcessPattern> {
        let words = |text: &[&str]| text.iter().map(|word| (*word).to_owned()).collect();
        vec![
            ProcessPattern::new(words(&["rust-analyzer"]), Vec::new(), Vec::new()).unwrap(),
            ProcessPattern::new(words(&["tool-server"]), Vec::new(), Vec::new()).unwrap(),
        ]
    }

    fn mine(pid: u32, parent: u32, program: &str, args: &[&str]) -> ProcessSeen {
        process(pid, Some(parent), program, args, ProcessOwner::Mine)
    }

    /// A shell, a build outside a lease below it (process 20), and what the
    /// build runs: a shell (21) that runs a compiler (22), and a sleep (23).
    fn a_build_with_children() -> Vec<ProcessSeen> {
        vec![
            process(1, None, "launchd", &[], ProcessOwner::Other),
            mine(10, 1, "zsh", &[]),
            mine(ROOT, 10, "cargo", &["build"]),
            mine(21, ROOT, "sh", &[]),
            mine(22, 21, "rustc", &[]),
            mine(23, ROOT, "sleep", &["60"]),
        ]
    }

    fn sleeps_in_the_directories(
        classified: &Classified,
        queue: &Queue,
        unreadable_at: &[u32],
    ) -> HashMap<ProcessIdentity, Verdict> {
        let locations = classified
            .iter()
            .map(|(process, _)| {
                let location = if unreadable_at.contains(&process.identity.pid()) {
                    Location::Unreadable
                } else {
                    Location::Within(key("/ws"))
                };
                (process.identity, location)
            })
            .collect();
        judge(classified, queue, queue.cleaning_holders(), &locations)
    }

    /// What `Descent::of` makes of `processes`, with the queue, the sightings
    /// before the round and the settings of the call.
    struct Case<'a> {
        processes: Vec<ProcessSeen>,
        queue: Queue,
        prior: Prior,
        mode: GuardMode,
        scope: StopScope,
        unreadable_at: &'a [u32],
    }

    impl<'a> Case<'a> {
        fn of(processes: Vec<ProcessSeen>) -> Self {
            Self {
                processes,
                queue: roomy_queue(),
                prior: Prior::default(),
                mode: GuardMode::Shadow,
                scope: StopScope::Tree,
                unreadable_at: &[],
            }
        }

        fn targets(&self) -> Vec<BelowTarget> {
            let classified = classify_all(&self.processes, &Recipes::builtin(), &exempt());
            let verdicts = sleeps_in_the_directories(&classified, &self.queue, self.unreadable_at);
            let covers = Covers::of(&self.queue, self.queue.cleaning_holders());
            Descent::of(
                &classified,
                &verdicts,
                &covers,
                &self.queue.known_owners(),
                &self.prior,
                &policy(self.mode),
                self.scope,
                at(NOW),
            )
        }

        /// The pids of the processes below a stray, in the listing's order.
        fn below(&self) -> Vec<u32> {
            self.targets()
                .iter()
                .map(|target| target.process.pid())
                .collect()
        }

        /// Why `pid` is, or is not, entered.
        fn entry_of(&self, pid: u32) -> Entry {
            let classified = classify_all(&self.processes, &Recipes::builtin(), &exempt());
            let verdicts = sleeps_in_the_directories(&classified, &self.queue, self.unreadable_at);
            let covers = Covers::of(&self.queue, self.queue.cleaning_holders());
            let owners = self.queue.known_owners();
            let policy = policy(self.mode);
            let walk = Walk {
                classified: &classified,
                verdicts: &verdicts,
                covers: &covers,
                owners: &owners,
                prior: &self.prior,
                policy: &policy,
                now: at(NOW),
            };
            let (seen, class) = classified.get(&id(pid)).unwrap();
            walk.entry(seen, class)
        }
    }

    fn stays_out(reason: Reason) -> Entry {
        Entry::StaysOut(reason)
    }

    fn subject_of(process: ProcessIdentity, origin: Origin) -> Subject {
        Subject {
            process,
            recipe: recipe_name("cargo"),
            command: CommandSummary {
                program: "x".into(),
                args: Vec::new(),
            },
            place: Place::NotRecorded,
            origin,
        }
    }

    fn sighting_of(pid_: u32, origin: Origin, began: i64, state: SightingState) -> Sighting {
        Sighting::from_parts(subject_of(id(pid_), origin), at(began), state)
    }

    fn the_root_since(since: i64) -> Origin {
        Origin::Below {
            root: id(ROOT),
            since: at(since),
        }
    }

    fn asked(kind_at: i64) -> SightingState {
        SightingState::Terminating {
            asked_at: at(kind_at),
        }
    }

    fn flagged(when: i64) -> SightingState {
        SightingState::Flagged {
            at: at(when),
            under: crate::domain::guard::sighting::ActiveMode::Enforce,
        }
    }

    fn ended(end: SightingEnd, when: i64) -> SightingState {
        SightingState::Ended { at: at(when), end }
    }

    // ---- R-T1, R-T4 (a) --------------------------------------------------

    #[test]
    fn with_the_scope_process_nothing_below_a_stray_is_a_target() {
        let mut case = Case::of(a_build_with_children());
        case.scope = StopScope::Process;
        assert!(case.targets().is_empty());
    }

    #[test]
    fn with_the_scope_tree_everything_below_a_stray_that_may_be_entered_is_a_target_of_its_root() {
        let case = Case::of(a_build_with_children());
        let targets = case.targets();
        assert_eq!(
            targets.iter().map(|t| t.process.pid()).collect::<Vec<_>>(),
            [21, 22, 23],
            "the listing's order, and neither the stray itself nor anything above it"
        );
        for target in &targets {
            assert_eq!(target.root, id(ROOT));
            assert_eq!(target.since, at(NOW), "the root has no sighting yet: now");
            assert_eq!(
                target.observation(),
                Observation::Seen(Verdict::Stray),
                "a target is read as a stray"
            );
        }
    }

    #[test]
    fn a_target_counts_the_confirming_from_when_the_live_sighting_of_its_root_began() {
        let mut case = Case::of(a_build_with_children());
        case.prior = Prior::new(
            &[sighting_of(
                ROOT,
                Origin::Itself,
                940,
                SightingState::Suspected { since: at(940) },
            )],
            Vec::new(),
        );
        for target in case.targets() {
            assert_eq!(target.since, at(940));
        }
    }

    #[test]
    fn a_target_of_a_root_confirmed_again_under_a_new_mode_counts_from_now() {
        let mut case = Case::of(a_build_with_children());
        case.mode = GuardMode::Enforce;
        case.prior = Prior::new(
            &[sighting_of(
                ROOT,
                Origin::Itself,
                940,
                SightingState::Flagged {
                    at: at(960),
                    under: crate::domain::guard::sighting::ActiveMode::Shadow,
                },
            )],
            Vec::new(),
        );
        for target in case.targets() {
            assert_eq!(
                target.since,
                at(NOW),
                "the root is confirmed again from now under enforce (R-G9)"
            );
        }
    }

    #[test]
    fn a_stray_below_a_stray_keeps_its_own_sighting_and_what_is_below_it_belongs_to_the_topmost() {
        let mut processes = a_build_with_children();
        processes.push(mine(24, 21, "cargo", &["test"]));
        processes.push(mine(25, 24, "sleep", &["60"]));
        let case = Case::of(processes);
        assert_eq!(case.below(), [21, 22, 23, 25], "24 is a stray of its own");
        let under_24 = case
            .targets()
            .into_iter()
            .find(|target| target.process.pid() == 25)
            .unwrap();
        assert_eq!(
            under_24.root,
            id(ROOT),
            "the topmost stray, not the nearest"
        );
    }

    #[test]
    fn what_is_not_below_a_stray_is_not_a_target() {
        let mut processes = a_build_with_children();
        processes.push(mine(30, 10, "vim", &[]));
        processes.push(mine(31, 30, "sleep", &["60"]));
        let case = Case::of(processes);
        assert_eq!(case.below(), [21, 22, 23]);
    }

    #[test]
    fn a_parent_that_started_after_its_child_is_a_reused_id_and_no_link() {
        let mut processes = a_build_with_children();
        processes.push(ProcessSeen {
            identity: ProcessIdentity::new(40, at(300)),
            parent: Some(ROOT),
            command: Command::Read {
                program: "late".into(),
                args: Vec::new(),
            },
            owner: ProcessOwner::Mine,
        });
        processes.push(mine(41, 40, "sleep", &["60"]));
        let case = Case::of(processes);
        assert_eq!(
            case.below(),
            [21, 22, 23, 40],
            "41 names a parent that started after it: that is another process with the id"
        );
    }

    // ---- R-T3 --------------------------------------------------------------

    /// A row of the table of reasons: the name, the processes added below the
    /// build, the queue, the processes whose directory cannot be read, the
    /// process asked about and the reason it stays out.
    type Row = (&'static str, Vec<ProcessSeen>, Queue, Vec<u32>, u32, Reason);

    #[test]
    fn every_reason_to_stay_out_is_one_of_the_entry_and_keeps_out_what_is_below_it() {
        let mut rows: Vec<Row> = Vec::new();
        let child = |program: &str, args: &[&str]| mine(30, ROOT, program, args);
        let below_30 = || mine(31, 30, "sleep", &["60"]);

        rows.push((
            "another user's",
            vec![
                process(30, Some(ROOT), "sleep", &["60"], ProcessOwner::Other),
                below_30(),
            ],
            roomy_queue(),
            vec![],
            30,
            Reason::OtherUser,
        ));
        rows.push((
            "an owner that could not be read",
            vec![
                process(30, Some(ROOT), "sleep", &["60"], ProcessOwner::Unreadable),
                below_30(),
            ],
            roomy_queue(),
            vec![],
            30,
            Reason::OwnerUnreadable,
        ));
        rows.push((
            "a command that could not be read",
            vec![unreadable(30, Some(ROOT), ProcessOwner::Mine), below_30()],
            roomy_queue(),
            vec![],
            30,
            Reason::CommandUnreadable,
        ));
        rows.push((
            "an exempt program itself",
            vec![child("tool-server", &[]), below_30()],
            roomy_queue(),
            vec![],
            30,
            Reason::ExemptProgram,
        ));
        rows.push((
            "a build daemon",
            vec![
                child(
                    "java",
                    &["org.gradle.launcher.daemon.bootstrap.GradleDaemon"],
                ),
                below_30(),
            ],
            roomy_queue(),
            vec![],
            30,
            Reason::Daemon,
        ));
        rows.push((
            "a light command",
            vec![child("cargo", &["check"]), below_30()],
            roomy_queue(),
            vec![],
            30,
            Reason::Light,
        ));
        let mut leased_at_30 = roomy_queue();
        grant_in(
            &mut leased_at_30,
            1,
            holder_of("agent", &[30]),
            "/ws",
            at(0),
        );
        rows.push((
            "a holder in its chain",
            vec![child("sh", &[]), below_30()],
            leased_at_30.clone(),
            vec![],
            30,
            Reason::Held,
        ));
        rows.push((
            "a holder in its chain, asked about below it",
            vec![child("sh", &[]), below_30()],
            leased_at_30,
            vec![],
            31,
            Reason::Held,
        ));
        let mut leased_at_30_for_a_build = roomy_queue();
        grant_in(
            &mut leased_at_30_for_a_build,
            1,
            holder_of("agent", &[30]),
            "/ws",
            at(0),
        );
        rows.push((
            "a heavy command that a lease covers",
            vec![child("sh", &[]), mine(31, 30, "cargo", &["test"])],
            leased_at_30_for_a_build,
            vec![],
            31,
            Reason::Covered,
        ));
        let mut cleaned_by_30 = roomy_queue();
        let group = crate::domain::cleanup::WorkspaceGroup::new(key("/w/cleaned"), []);
        let held = cleaned_by_30.hold_for_cleaning(
            group,
            crate::domain::testkit::name("d"),
            id(30),
            at(0),
            at(10_000),
        );
        assert!(matches!(held, HoldDecision::Held(_)));
        rows.push((
            "the holder of a cleaning",
            vec![child("sh", &[]), below_30()],
            cleaned_by_30,
            vec![],
            30,
            Reason::Held,
        ));
        // A lease of another workspace that names no process: the build is not
        // covered by it, and a directory that cannot be read might be.
        let mut heartbeat_elsewhere = roomy_queue();
        grant_in(
            &mut heartbeat_elsewhere,
            1,
            crate::domain::testkit::owner_named("agent"),
            "/other",
            at(0),
        );
        rows.push((
            "a heavy command whose directory could not be read while a heartbeat lease exists",
            vec![child("sh", &[]), mine(31, 30, "cargo", &["test"])],
            heartbeat_elsewhere,
            vec![31],
            31,
            Reason::NotKnown,
        ));
        let mut waiting_owner = roomy_queue();
        enqueue_job_as(
            &mut waiting_owner,
            7,
            owner_with("waiter", Evidence::process(id(30))),
            Priority::default(),
            at(0),
        );
        rows.push((
            "the owner of a waiting job",
            vec![child("sh", &[]), below_30()],
            waiting_owner,
            vec![],
            30,
            Reason::KnownOwner,
        ));

        for (what, added, queue, unreadable_at, asked, reason) in rows {
            let mut processes = a_build_with_children();
            processes.extend(added);
            let mut case = Case::of(processes);
            case.queue = queue;
            case.unreadable_at = &unreadable_at;
            assert_eq!(case.entry_of(asked), stays_out(reason), "{what}");
            let below = case.below();
            assert!(
                !below.contains(&asked),
                "{what}: {asked} stays out, so it is no target ({below:?})"
            );
            if asked == 30 {
                assert!(
                    !below.contains(&31),
                    "{what}: what is below a process that stays out is not looked at ({below:?})"
                );
            }
            assert!(
                below.contains(&21) && below.contains(&22) && below.contains(&23),
                "{what}: the rest of the tree is still below the stray ({below:?})"
            );
        }
    }

    #[test]
    fn what_runs_below_an_exempt_program_is_not_followed_even_when_it_is_a_build() {
        let mut processes = a_build_with_children();
        processes.push(mine(30, ROOT, "tool-server", &[]));
        processes.push(mine(31, 30, "cargo", &["test"]));
        processes.push(mine(32, 31, "sleep", &["60"]));
        let case = Case::of(processes);
        assert_eq!(
            case.entry_of(31),
            stays_out(Reason::Exempt),
            "a build below the program is exempt by its class"
        );
        assert_eq!(case.below(), [21, 22, 23]);
    }

    #[test]
    fn a_root_that_a_lease_covers_has_no_tree_below_it() {
        let mut queue = roomy_queue();
        grant_in(&mut queue, 1, holder_of("agent", &[10]), "/ws", at(0));
        let mut case = Case::of(a_build_with_children());
        case.queue = queue;
        assert!(
            case.below().is_empty(),
            "the lease of process 10 covers it all"
        );

        let mut hb = roomy_queue();
        grant_in(
            &mut hb,
            1,
            crate::domain::testkit::owner_named("agent"),
            "/ws",
            at(0),
        );
        let mut case = Case::of(a_build_with_children());
        case.queue = hb;
        assert!(
            case.below().is_empty(),
            "a heartbeat lease in the directory covers the root, and so what is below it"
        );
    }

    // ---- R-T4 (b), R-T4b ---------------------------------------------------

    /// The build is gone or a stray, its child's parent is gone (it is below
    /// process 1), and the sightings are those the arguments say.
    fn an_orphan(root_listed: bool) -> Vec<ProcessSeen> {
        let mut processes = vec![
            process(1, None, "launchd", &[], ProcessOwner::Other),
            mine(10, 1, "zsh", &[]),
            mine(22, 1, "rustc", &[]),
        ];
        if root_listed {
            processes.push(mine(ROOT, 10, "cargo", &["build"]));
        }
        processes
    }

    fn the_orphan_was_below(state: SightingState) -> Sighting {
        sighting_of(22, the_root_since(900), 900, state)
    }

    fn the_root_ended_after_asking(at_secs: i64) -> Sighting {
        sighting_of(
            ROOT,
            Origin::Itself,
            900,
            ended(
                SightingEnd::Stopped {
                    by: StopKind::Graceful,
                },
                at_secs,
            ),
        )
    }

    fn orphan_case(
        root_listed: bool,
        own: SightingState,
        roots: Vec<Sighting>,
        live_root: Option<Sighting>,
    ) -> Case<'static> {
        let mut live = vec![the_orphan_was_below(own)];
        live.extend(live_root);
        let mut case = Case::of(an_orphan(root_listed));
        case.mode = GuardMode::Enforce;
        case.prior = Prior::new(&live, roots);
        case
    }

    #[test]
    fn a_process_whose_parent_is_gone_is_followed_while_its_root_is_still_being_asked() {
        let asking_root = sighting_of(ROOT, Origin::Itself, 900, asked(990));
        let case = orphan_case(true, flagged(960), Vec::new(), Some(asking_root));
        let targets = case.targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].process, id(22));
        assert_eq!(targets[0].root, id(ROOT), "the root its sighting remembers");
    }

    #[test]
    fn a_process_whose_parent_is_gone_is_followed_for_the_tracking_limit_after_its_root_was_asked_and_ended()
     {
        for (ended_at, followed) in [
            (NOW - 10, true),
            (NOW - LIMIT, true),
            (NOW - LIMIT - 1, false),
        ] {
            let case = orphan_case(
                false,
                flagged(960),
                vec![the_root_ended_after_asking(ended_at)],
                None,
            );
            assert_eq!(
                case.below(),
                if followed { vec![22] } else { Vec::new() },
                "the root ended {} seconds ago",
                NOW - ended_at
            );
        }
    }

    #[test]
    fn a_root_that_was_gone_while_it_was_to_be_asked_counts_as_asked() {
        let gone = sighting_of(
            ROOT,
            Origin::Itself,
            900,
            ended(SightingEnd::GoneWhileStopping, NOW - 5),
        );
        let case = orphan_case(false, flagged(960), vec![gone], None);
        assert_eq!(case.below(), [22]);
    }

    #[test]
    fn a_process_whose_parent_is_gone_is_not_followed_when_its_root_was_never_asked() {
        let not_asked = [
            ("flagged only", flagged(950)),
            ("suspected", SightingState::Suspected { since: at(990) }),
            (
                "refused: the system would not take the request",
                SightingState::Refused {
                    kind: StopKind::Graceful,
                    at: at(995),
                },
            ),
            (
                "ended as covered",
                ended(SightingEnd::CoveredLater, NOW - 5),
            ),
            ("ended by itself", ended(SightingEnd::ExitedItself, NOW - 5)),
            (
                "ended as no longer judged",
                ended(SightingEnd::NoLongerJudged, NOW - 5),
            ),
        ];
        for (what, state) in not_asked {
            let root = sighting_of(ROOT, Origin::Itself, 900, state);
            let case = orphan_case(false, flagged(960), vec![root], None);
            assert!(case.below().is_empty(), "{what}");
        }
        let case = orphan_case(false, flagged(960), Vec::new(), None);
        assert!(
            case.below().is_empty(),
            "a root whose record is not there any more was not asked"
        );
    }

    #[test]
    fn a_process_that_was_itself_asked_is_followed_whatever_time_has_passed() {
        let long_ago = sighting_of(
            ROOT,
            Origin::Itself,
            100,
            ended(SightingEnd::ExitedItself, 200),
        );
        for state in [
            SightingState::StopPending {
                kind: StopKind::Graceful,
            },
            asked(500),
            SightingState::Killing {
                asked_at: at(500),
                seen_since: true,
            },
        ] {
            let case = orphan_case(false, state, vec![long_ago.clone()], None);
            assert_eq!(case.below(), [22], "{state:?}");
        }
    }

    #[test]
    fn a_process_that_was_refused_is_not_followed_without_its_parent() {
        let refused = SightingState::Refused {
            kind: StopKind::Forced,
            at: at(990),
        };
        let case = orphan_case(
            false,
            refused,
            vec![the_root_ended_after_asking(NOW - 5)],
            None,
        );
        assert_eq!(
            case.below(),
            [22],
            "the root was asked, and that is what follows it"
        );
        let case = orphan_case(false, refused, Vec::new(), None);
        assert!(
            case.below().is_empty(),
            "a refused process is not asked: it does not follow itself"
        );
    }

    #[test]
    fn a_process_whose_parent_is_gone_is_followed_in_the_mode_enforce_only() {
        for mode in [GuardMode::Shadow, GuardMode::Off] {
            let mut case = orphan_case(
                false,
                asked(990),
                vec![the_root_ended_after_asking(NOW - 5)],
                None,
            );
            case.mode = mode;
            assert!(case.below().is_empty(), "{mode:?}");
        }
    }

    #[test]
    fn a_process_whose_parent_is_gone_is_not_followed_once_its_root_is_no_longer_a_stray() {
        let mut queue = roomy_queue();
        grant_in(&mut queue, 1, holder_of("agent", &[10]), "/ws", at(0));
        let asking_root = sighting_of(ROOT, Origin::Itself, 900, asked(990));
        let mut case = orphan_case(true, asked(990), Vec::new(), Some(asking_root));
        case.queue = queue;
        assert!(
            case.below().is_empty(),
            "the root is covered now, and what was below it goes with it"
        );
    }

    #[test]
    fn a_root_that_is_another_process_with_the_same_id_is_not_the_root() {
        let mut processes = an_orphan(false);
        processes.push(ProcessSeen {
            identity: ProcessIdentity::new(ROOT, at(777)),
            ..mine(ROOT, 10, "cargo", &["test"])
        });
        let mut case = Case::of(processes);
        case.mode = GuardMode::Enforce;
        // The remembered root is gone (its pid is another stray's now) and the
        // process itself was asked: it is followed, and below the root it had.
        let live = [the_orphan_was_below(asked(990))];
        case.prior = Prior::new(&live, Vec::new());
        let targets = case.targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].process, id(22));
        assert_eq!(targets[0].root, id(ROOT), "the identity it remembers");
        // A root that is gone and was not asked leaves it alone.
        let live = [the_orphan_was_below(flagged(990))];
        case.prior = Prior::new(&live, Vec::new());
        assert!(case.below().is_empty());
    }

    #[test]
    fn a_child_of_a_followed_orphan_is_below_it() {
        let mut processes = an_orphan(false);
        processes.push(mine(23, 22, "sleep", &["60"]));
        let live = [the_orphan_was_below(asked(990))];
        let mut case = Case::of(processes);
        case.mode = GuardMode::Enforce;
        case.prior = Prior::new(&live, vec![the_root_ended_after_asking(NOW - 5)]);
        let targets = case.targets();
        assert_eq!(
            targets.iter().map(|t| t.process.pid()).collect::<Vec<_>>(),
            [22, 23]
        );
        assert!(targets.iter().all(|target| target.root == id(ROOT)));
    }

    // ---- the data the decision reads ---------------------------------------

    #[test]
    fn the_roots_to_read_are_those_a_followed_process_below_a_stray_remembers() {
        let live = [
            sighting_of(ROOT, Origin::Itself, 900, flagged(910)),
            sighting_of(22, the_root_since(900), 900, flagged(960)),
            sighting_of(23, the_root_since(900), 900, flagged(960)),
        ];
        assert_eq!(Prior::roots_to_read(&live), BTreeSet::from([id(ROOT)]));
        assert!(Prior::roots_to_read(&[]).is_empty());
    }

    #[test]
    fn the_last_sighting_of_a_process_is_the_live_one_or_else_the_one_that_was_read() {
        let live = sighting_of(ROOT, Origin::Itself, 950, asked(990));
        let read = the_root_ended_after_asking(930);
        let both = Prior::new(std::slice::from_ref(&live), vec![read.clone()]);
        assert_eq!(both.last_of(&id(ROOT)), Some(&live));
        let only_read = Prior::new(&[], vec![read.clone()]);
        assert_eq!(only_read.last_of(&id(ROOT)), Some(&read));
        assert!(only_read.live(&id(ROOT)).is_none());
        assert!(only_read.last_of(&id(99)).is_none());
    }

    #[test]
    fn the_scopes_are_one_table_and_a_name_that_is_not_in_it_is_no_scope() {
        for (scope, name) in StopScope::NAMES {
            assert_eq!(scope.name(), *name);
            assert_eq!(StopScope::from_name(name), Some(*scope));
        }
        assert_eq!(StopScope::Process.name(), "process");
        assert_eq!(StopScope::Tree.name(), "tree");
        assert_eq!(StopScope::from_name("Tree"), None);
        assert_eq!(StopScope::from_name(""), None);
        assert_eq!(StopScope::names_text(), "\"process\" and \"tree\"");
    }
}
