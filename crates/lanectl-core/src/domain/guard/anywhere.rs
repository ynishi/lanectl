//! Whether a build runs anywhere on the machine, whatever the place (rule R-U10).
//!
//! The guard's other questions are about a place or a lease: whether a build
//! is covered, whether a process may write in a workspace ([`busy`](super::busy)).
//! This one is about the machine. A sweep removes what is shared by every
//! workspace (a global cache), so what matters to it is not where a build
//! works but whether one runs at all.
//!
//! ```text
//!   Classified (one listing) + the recipes that stop the asker + the asker's own holders
//!        │ builds_anywhere
//!        ▼
//!   per process, unless it is, or is below, a process of the asker's own holders
//!   (and unless it is another user's)
//!     class Heavy, its recipe is in blocked_by (all recipes when none is named)  ──> Running
//!     class Light, its recipe is in blocked_by (all recipes when none is named)  ──> Running
//!     class Exempt (below a program the guard leaves alone, which has no recipe) ──> Running
//!     class Heavy of another recipe, its exemption is unknown                    ──> Unknown (doubt: the ancestor that hides it)
//!     class Unreadable (its command could not be read)                           ──> Unknown (doubt: the process)
//!     class Daemon / NotHeavy / Heavy of another recipe, known not exempt        ──> not counted
//!
//!   any Running ──> Running(how many)     else any Unknown ──> Unknown(Unsures)     else None
//! ```
//!
//! # Invariants
//!
//! - It takes the [`Classified`] the guard made from one listing and classifies
//!   nothing again, as [`busy`](super::busy) does.
//! - A build daemon is not counted. A daemon (Gradle's, for one) stays for
//!   hours while idle, so counting it would keep a sweep from ever running; a
//!   build in progress shows as the client process, which is a heavy process of
//!   its recipe. Whether a sweep is a tool that stops daemons is up to whoever
//!   writes it.
//! - A build that the guard leaves alone because of an ancestor (an editor's
//!   language server) is counted whatever `blocked_by` says. It has no recipe
//!   (see [`Class::Exempt`]), so which recipe it belongs to is not known, and a
//!   build that is not known to be harmless to the sweep is a build.
//! - A light process (a `cargo check`) is a build for this question too: it
//!   writes into the caches a sweep removes. It is never exempt, so its
//!   recipe is always known and it never makes the answer
//!   [`BuildsAnywhere::Unknown`]; it counts when its recipe is in `blocked_by`,
//!   or when `blocked_by` is empty. This is a different question from the
//!   one [`busy`](super::busy) answers, and the two stay two functions.
//! - A process whose command could not be read, and a heavy process whose
//!   exemption is not known (an ancestor's command could not be read), are
//!   [`BuildsAnywhere::Unknown`]: not knowing is not "no build". A heavy
//!   process of a recipe in `blocked_by` is a build whether or not it is
//!   exempt, because an exempt build counts too, so its unknown exemption does
//!   not make it unknown; the doubt is only about a process of another recipe.
//!   A count wins over a doubt: when a build is known to run, the answer is
//!   [`BuildsAnywhere::Running`], since what is unknown cannot make it `None`.
//! - Processes of another user are not looked at, as in [`busy`](super::busy):
//!   they do not use the user's caches, and a machine hides the commands of
//!   many of them, so counting those would leave the answer `Unknown` for ever.
//!   A process whose owner could not be read is looked at.
//! - A process that is, or descends from, a process in `own_holders` is not
//!   counted, whatever it is. `own_holders` are the processes that hold the
//!   holds of the cleaning that asks, so the tool that cleaning runs does not
//!   stop it. The match is by pid and start time ([`ProcessIdentity`]), so a
//!   process that reuses the pid of a holder is not ignored. What other
//!   cleanings run is counted.
//! - [`BuildsAnywhere::Unknown`] always has at least one doubt ([`Unsure`]),
//!   and has exactly the doubts that make it unknown: a process whose command
//!   could not be read is a doubt, and so is, for a heavy process whose
//!   exemption is not known, the nearest ancestor that hides it (once, whether
//!   it is reached by one process or by several). A doubt is shown, never
//!   decided from: the name of a process in a doubt does not change the answer.
//!   A listing that could not be read ([`Unsure::Listing`]) stands alone in
//!   [`Unsures`]: it replaces every other doubt and nothing is counted as more.
//!   [`Unsures`] names at most [`SHOWN`] of them, by process id, and counts the
//!   rest.
//! - The answer is one of three values and the caller matches on it; nothing
//!   decides from the count.
//! - A listing that could not be read at all is [`BuildsAnywhere::unlisted`]
//!   (the doubt [`Unsure::Listing`]): not knowing, as for [`Busy::unlisted`](super::Busy::unlisted). An answer
//!   that is [`BuildsAnywhere::Unknown`] may be replaced by a later look
//!   ([`BuildsAnywhere::is_unknown`]), as a [`Busy`](super::Busy) one may.
//!
//! # Use
//!
//! This is the one entry for the question, and a use case does not rebuild it
//! from the classes. The sweep asks it (see
//! [`Sweep::decide`](crate::domain::cleanup::Sweep::decide), which takes the
//! answer as a value), and so do the reactions of an alert that run only when
//! the machine is quiet (see [`Quietness::of`](crate::domain::health::Quietness::of)),
//! with every recipe and no holder of their own.

use std::collections::BTreeMap;

use super::classify::{Class, Classified, Exemption};
use super::seen::{Command, ProcessSeen, TableName};
use crate::domain::ids::RecipeName;
use crate::domain::owner::ProcessIdentity;

/// How many doubts an answer names; the rest are only counted.
pub const SHOWN: usize = 8;

/// Whether a build runs anywhere on the machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildsAnywhere {
    /// No build is known to run, and nothing is in doubt.
    None,
    /// This many processes are builds, whatever place they work in.
    Running(usize),
    /// No build is known to run, but something could not be read well enough
    /// to say. The doubts say what.
    Unknown(Unsures),
}

impl BuildsAnywhere {
    /// The answer when the process table could not be listed.
    pub fn unlisted() -> Self {
        Self::Unknown(Unsures {
            shown: vec![Unsure::Listing],
            more: 0,
        })
    }

    /// Whether this answer is "could not be told", which a later look may
    /// replace by a real one.
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown(_))
    }
}

/// One reason it could not be told whether a build runs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum Unsure {
    /// The command of a process could not be read. The process is the one whose
    /// command is unreadable: a heavy process whose exemption is not known is
    /// named by the ancestor that hides it, not by itself.
    Command {
        /// The process.
        process: ProcessIdentity,
        /// The name the table gives it, to be shown.
        name: TableName,
    },
    /// The process table could not be listed. It stands alone: without a
    /// listing no process is known, so no command is a separate doubt.
    Listing,
}

/// The doubts of one answer: at most [`SHOWN`] named, and how many more there
/// were. It is never empty, so a doubt that has no cause cannot be built. It
/// holds either processes or the listing alone: [`Unsure::Listing`] among the
/// doubts replaces the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Unsures {
    shown: Vec<Unsure>,
    more: usize,
}

/// The fields of [`Unsures`] as the store reads them, before they are checked.
#[cfg(feature = "infra")]
#[derive(serde::Deserialize)]
struct StoredUnsures {
    shown: Vec<Unsure>,
    more: usize,
}

#[cfg(feature = "infra")]
crate::domain::names::deserialize_through!(Unsures, StoredUnsures, |stored: StoredUnsures| {
    Unsures::recorded(stored.shown, stored.more).ok_or("no doubt is named")
});

impl Unsures {
    /// The doubts of an answer, or `None` when there is none.
    pub fn of(all: Vec<Unsure>) -> Option<Self> {
        Self::build(all, 0)
    }

    /// The doubts read back from a record: those that were named, and how many
    /// more there were. `None` when none was named.
    pub fn recorded(shown: Vec<Unsure>, more: usize) -> Option<Self> {
        Self::build(shown, more)
    }

    /// The doubts that are named: processes by their ids in order, or the
    /// listing alone.
    pub fn shown(&self) -> &[Unsure] {
        &self.shown
    }

    /// How many doubts are not named.
    pub fn more(&self) -> usize {
        self.more
    }

    /// The one place that orders the doubts, cuts them at [`SHOWN`] and refuses
    /// an empty list. A listing that could not be read stands alone: when one
    /// is among the doubts, it is the only one, and nothing is counted as more.
    fn build(mut shown: Vec<Unsure>, more: usize) -> Option<Self> {
        if shown.is_empty() {
            return None;
        }
        if shown.iter().any(|unsure| matches!(unsure, Unsure::Listing)) {
            return Some(Self {
                shown: vec![Unsure::Listing],
                more: 0,
            });
        }
        shown.sort_by_key(|unsure| match unsure {
            Unsure::Command { process, .. } => (0, Some(*process)),
            Unsure::Listing => (1, None),
        });
        let cut = shown.len().saturating_sub(SHOWN);
        shown.truncate(SHOWN);
        Some(Self {
            shown,
            more: more.saturating_add(cut),
        })
    }
}

/// Whether a build runs anywhere (rule R-U10), from one classification of the
/// process listing.
///
/// `blocked_by` are the recipes whose heavy processes count; an empty list
/// means every recipe. `own_holders` are the processes that hold the asking
/// cleaning's holds: what is, or is below, one of them is not counted. See the
/// module documentation for the rest.
pub fn builds_anywhere(
    classified: &Classified,
    blocked_by: &[RecipeName],
    own_holders: &[ProcessIdentity],
) -> BuildsAnywhere {
    let mut running = 0usize;
    let mut doubts: BTreeMap<ProcessIdentity, TableName> = BTreeMap::new();
    for (process, class) in classified.iter() {
        if process.is_another_users() || is_own(classified, own_holders, process) {
            continue;
        }
        match class {
            Class::Heavy { recipe, exemption } => {
                if blocked_by.is_empty() || blocked_by.contains(recipe) {
                    running += 1;
                } else if let Exemption::Unknown { hidden_by } = exemption {
                    let name = classified
                        .get(hidden_by)
                        .map_or_else(|| TableName::of(""), |(hider, _)| name_of(hider));
                    doubts.entry(*hidden_by).or_insert(name);
                }
            }
            Class::Light { recipe } => {
                if blocked_by.is_empty() || blocked_by.contains(recipe) {
                    running += 1;
                }
            }
            Class::Exempt { .. } => running += 1,
            Class::Unreadable => {
                doubts
                    .entry(process.identity)
                    .or_insert_with(|| name_of(process));
            }
            Class::Daemon { .. } | Class::NotHeavy => {}
        }
    }
    if running > 0 {
        return BuildsAnywhere::Running(running);
    }
    let all = doubts
        .into_iter()
        .map(|(process, name)| Unsure::Command { process, name })
        .collect();
    Unsures::of(all).map_or(BuildsAnywhere::None, BuildsAnywhere::Unknown)
}

/// The name the table gave a process, to carry; a command that was read has
/// none to show.
fn name_of(process: &ProcessSeen) -> TableName {
    match &process.command {
        Command::Unreadable(name) => name.clone(),
        Command::Read { .. } => TableName::of(""),
    }
}

/// Whether `process` is, or is below, a process of `own_holders`.
fn is_own(classified: &Classified, own_holders: &[ProcessIdentity], process: &ProcessSeen) -> bool {
    classified
        .nearest_in_chain(&process.identity, |holder| {
            own_holders.contains(holder).then_some(())
        })
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::classify::classify_all;
    use crate::domain::guard::fixtures::{id, process, unreadable, unreadable_named};
    use crate::domain::guard::pattern::ProcessPattern;
    use crate::domain::guard::seen::ProcessOwner;
    use crate::domain::recipe::Recipes;
    use crate::domain::testkit::at;

    fn exempt() -> Vec<ProcessPattern> {
        vec![ProcessPattern::new(vec!["rust-analyzer".to_owned()], Vec::new(), Vec::new()).unwrap()]
    }

    fn recipe(name: &str) -> RecipeName {
        RecipeName::new(name).unwrap()
    }

    fn answer(
        processes: &[ProcessSeen],
        blocked_by: &[&str],
        own_holders: &[ProcessIdentity],
    ) -> BuildsAnywhere {
        let classified = classify_all(processes, &Recipes::builtin(), &exempt());
        let blocked: Vec<RecipeName> = blocked_by.iter().map(|name| recipe(name)).collect();
        builds_anywhere(&classified, &blocked, own_holders)
    }

    fn cargo(pid: u32, parent: Option<u32>) -> ProcessSeen {
        process(pid, parent, "cargo", &["build"], ProcessOwner::Mine)
    }

    fn gradle_client(pid: u32, parent: Option<u32>) -> ProcessSeen {
        process(
            pid,
            parent,
            "java",
            &["org.gradle.wrapper.GradleWrapperMain", "build"],
            ProcessOwner::Mine,
        )
    }

    fn gradle_daemon(pid: u32) -> ProcessSeen {
        process(
            pid,
            None,
            "java",
            &["org.gradle.launcher.daemon.bootstrap.GradleDaemon"],
            ProcessOwner::Mine,
        )
    }

    fn the_recipe_of(process: &ProcessSeen) -> RecipeName {
        let classified = classify_all(
            std::slice::from_ref(process),
            &Recipes::builtin(),
            &exempt(),
        );
        match classified.class(&process.identity) {
            Some(Class::Heavy { recipe, .. }) => recipe.clone(),
            other => panic!("not a heavy process: {other:?}"),
        }
    }

    #[test]
    fn a_machine_with_no_build_has_none() {
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "vim", &[], ProcessOwner::Mine),
        ];
        assert_eq!(answer(&processes, &[], &[]), BuildsAnywhere::None);
        assert_eq!(answer(&[], &[], &[]), BuildsAnywhere::None);
    }

    #[test]
    fn a_heavy_process_runs_a_build_wherever_it_works() {
        let processes = [cargo(10, Some(1)), cargo(11, Some(10))];
        assert_eq!(answer(&processes, &[], &[]), BuildsAnywhere::Running(2));
    }

    #[test]
    fn only_the_recipes_that_stop_the_asker_are_counted_and_none_named_means_all() {
        let cargo_build = cargo(10, Some(1));
        let gradle = gradle_client(20, Some(1));
        let processes = [cargo_build.clone(), gradle.clone()];
        let cargo_recipe = the_recipe_of(&cargo_build);
        let gradle_recipe = the_recipe_of(&gradle);
        assert_ne!(cargo_recipe, gradle_recipe);
        let classified = classify_all(&processes, &Recipes::builtin(), &exempt());
        let only =
            |recipe: &RecipeName| builds_anywhere(&classified, std::slice::from_ref(recipe), &[]);
        assert_eq!(only(&cargo_recipe), BuildsAnywhere::Running(1));
        assert_eq!(only(&gradle_recipe), BuildsAnywhere::Running(1));
        assert_eq!(
            builds_anywhere(&classified, &[cargo_recipe, gradle_recipe], &[]),
            BuildsAnywhere::Running(2)
        );
        assert_eq!(
            builds_anywhere(&classified, &[], &[]),
            BuildsAnywhere::Running(2)
        );
        let other = recipe("not-a-recipe-of-these");
        assert_eq!(
            builds_anywhere(&classified, &[other], &[]),
            BuildsAnywhere::None
        );
    }

    #[test]
    fn a_daemon_is_not_a_build_however_long_it_stays() {
        let processes = [gradle_daemon(10)];
        assert_eq!(answer(&processes, &[], &[]), BuildsAnywhere::None);
    }

    #[test]
    fn a_build_below_a_program_the_guard_leaves_alone_counts_whatever_the_recipes_say() {
        let processes = [
            process(10, Some(1), "rust-analyzer", &[], ProcessOwner::Mine),
            cargo(11, Some(10)),
        ];
        let classified = classify_all(&processes, &Recipes::builtin(), &exempt());
        assert!(matches!(
            classified.class(&id(11)),
            Some(Class::Exempt { .. })
        ));
        let gradle_only = [the_recipe_of(&gradle_client(1, None))];
        assert_eq!(
            builds_anywhere(&classified, &gradle_only, &[]),
            BuildsAnywhere::Running(1),
            "it has no recipe, so the list of recipes cannot leave it out"
        );
        assert_eq!(
            builds_anywhere(&classified, &[], &[]),
            BuildsAnywhere::Running(1)
        );
    }

    fn command(pid: u32, name: &str) -> Unsure {
        Unsure::Command {
            process: id(pid),
            name: TableName::of(name),
        }
    }

    fn unknown(answer: BuildsAnywhere) -> Unsures {
        match answer {
            BuildsAnywhere::Unknown(unsures) => unsures,
            other => panic!("not unknown: {other:?}"),
        }
    }

    #[test]
    fn a_command_that_cannot_be_read_is_unknown_and_names_the_process() {
        let processes = [unreadable_named(10, Some(1), ProcessOwner::Mine, "rustc")];
        let unsures = unknown(answer(&processes, &[], &[]));
        assert_eq!(unsures.shown(), [command(10, "rustc")]);
        assert_eq!(unsures.more(), 0);
        let hidden_owner = [unreadable(10, Some(1), ProcessOwner::Unreadable)];
        let unsures = unknown(answer(&hidden_owner, &[], &[]));
        assert_eq!(unsures.shown(), [command(10, "")], "no name is a doubt too");
    }

    #[test]
    fn the_name_of_a_process_does_not_change_the_answer() {
        for name in ["", "rustc", "cargo", "rust-analyzer", "java"] {
            let processes = [unreadable_named(10, Some(1), ProcessOwner::Mine, name)];
            assert!(
                matches!(answer(&processes, &[], &[]), BuildsAnywhere::Unknown(_)),
                "{name}"
            );
        }
    }

    #[test]
    fn a_heavy_process_whose_exemption_is_not_known_is_unknown_and_names_the_ancestor() {
        let processes = [
            unreadable_named(10, Some(1), ProcessOwner::Mine, "launcher"),
            cargo(11, Some(10)),
        ];
        let classified = classify_all(&processes, &Recipes::builtin(), &exempt());
        assert!(matches!(
            classified.class(&id(11)),
            Some(Class::Heavy {
                exemption: Exemption::Unknown { .. },
                ..
            })
        ));
        let cargo_only = [the_recipe_of(&cargo(1, None))];
        // Its own recipe is named: it is a build, whether it is exempt or not.
        assert!(matches!(
            builds_anywhere(&classified, &cargo_only, &[]),
            BuildsAnywhere::Running(1)
        ));
        // Another recipe is named: whether it matters depends on the exemption.
        let gradle_only = [the_recipe_of(&gradle_client(1, None))];
        let unsures = unknown(builds_anywhere(&classified, &gradle_only, &[]));
        assert_eq!(
            unsures.shown(),
            [command(10, "launcher")],
            "the ancestor that hides the heavy process, once, and not the process"
        );
        assert_eq!(unsures.more(), 0);
    }

    #[test]
    fn several_heavy_processes_below_one_hidden_ancestor_name_it_once() {
        let processes = [
            unreadable_named(10, Some(1), ProcessOwner::Mine, "launcher"),
            cargo(11, Some(10)),
            cargo(12, Some(10)),
            cargo(13, Some(12)),
        ];
        let classified = classify_all(&processes, &Recipes::builtin(), &exempt());
        let gradle_only = [the_recipe_of(&gradle_client(1, None))];
        let unsures = unknown(builds_anywhere(&classified, &gradle_only, &[]));
        assert_eq!(unsures.shown(), [command(10, "launcher")]);
    }

    #[test]
    fn the_nearest_hidden_ancestor_is_the_one_named() {
        let processes = [
            unreadable_named(10, Some(1), ProcessOwner::Mine, "far"),
            unreadable_named(11, Some(10), ProcessOwner::Mine, "near"),
            cargo(12, Some(11)),
        ];
        let classified = classify_all(&processes, &Recipes::builtin(), &exempt());
        let gradle_only = [the_recipe_of(&gradle_client(1, None))];
        let unsures = unknown(builds_anywhere(&classified, &gradle_only, &[]));
        assert_eq!(
            unsures.shown(),
            [command(10, "far"), command(11, "near")],
            "both are unreadable processes of their own; the heavy one adds only the nearest"
        );
    }

    #[test]
    fn a_hidden_ancestor_that_is_skipped_as_the_askers_own_is_still_the_doubt() {
        // The chain from the heavy process to the holder is longer than the walk
        // follows, so the heavy process is counted although its hidden ancestor
        // is not.
        let mut processes = vec![
            process(1, None, "lanectl", &["clean"], ProcessOwner::Mine),
            unreadable_named(2, Some(1), ProcessOwner::Mine, "launcher"),
        ];
        for pid in 3..=65 {
            processes.push(process(pid, Some(pid - 1), "zsh", &[], ProcessOwner::Mine));
        }
        processes.push(cargo(66, Some(65)));
        let classified = classify_all(&processes, &Recipes::builtin(), &exempt());
        assert!(matches!(
            classified.class(&id(66)),
            Some(Class::Heavy {
                exemption: Exemption::Unknown { .. },
                ..
            })
        ));
        let gradle_only = [the_recipe_of(&gradle_client(1, None))];
        let unsures = unknown(builds_anywhere(&classified, &gradle_only, &[id(1)]));
        assert_eq!(unsures.shown(), [command(2, "launcher")]);
    }

    #[test]
    fn unsures_are_never_empty_are_cut_at_the_shown_limit_and_come_in_the_order_of_the_pid() {
        assert_eq!(Unsures::of(Vec::new()), None);
        let nine: Vec<Unsure> = (1..=9u32).rev().map(|pid| command(pid, "")).collect();
        let unsures = Unsures::of(nine).unwrap();
        assert_eq!(unsures.shown().len(), SHOWN);
        assert_eq!(unsures.more(), 1);
        let pids: Vec<u32> = unsures
            .shown()
            .iter()
            .map(|unsure| match unsure {
                Unsure::Command { process, .. } => process.pid(),
                Unsure::Listing => 0,
            })
            .collect();
        assert_eq!(pids, (1..=8).collect::<Vec<u32>>());
    }

    #[test]
    fn unsures_read_back_from_a_record_keep_the_count_of_the_rest() {
        let named =
            |count: u32| -> Vec<Unsure> { (1..=count).map(|pid| command(pid, "")).collect() };
        assert_eq!(Unsures::recorded(Vec::new(), 0), None);
        assert_eq!(Unsures::recorded(Vec::new(), 3), None);
        let eight = Unsures::recorded(named(8), 3).unwrap();
        assert_eq!((eight.shown().len(), eight.more()), (8, 3));
        let ten = Unsures::recorded(named(10), 1).unwrap();
        assert_eq!((ten.shown().len(), ten.more()), (8, 3));
    }

    #[test]
    fn a_listing_that_could_not_be_read_stands_alone_whatever_else_is_given() {
        let alone = Unsures::of(vec![Unsure::Listing]).unwrap();
        let with_command = Unsures::of(vec![command(1, "rustc"), Unsure::Listing]).unwrap();
        assert_eq!(with_command, alone);
        assert_eq!(with_command.shown(), [Unsure::Listing]);
        assert_eq!(with_command.more(), 0);
        let counted = Unsures::recorded(vec![Unsure::Listing], 3).unwrap();
        assert_eq!(counted, alone);
        let many: Vec<Unsure> = (1..=10).map(|pid| command(pid, "")).collect();
        let crowded = Unsures::recorded([many, vec![Unsure::Listing, Unsure::Listing]].concat(), 2);
        assert_eq!(crowded.unwrap(), alone);
    }

    #[test]
    fn a_build_that_is_known_wins_over_what_is_unknown() {
        let processes = [
            unreadable(10, Some(1), ProcessOwner::Mine),
            cargo(20, Some(1)),
        ];
        assert_eq!(answer(&processes, &[], &[]), BuildsAnywhere::Running(1));
    }

    #[test]
    fn what_another_user_runs_is_not_looked_at_and_an_unreadable_owner_is() {
        let processes = [
            process(10, Some(1), "cargo", &["build"], ProcessOwner::Other),
            unreadable(11, Some(1), ProcessOwner::Other),
        ];
        assert_eq!(answer(&processes, &[], &[]), BuildsAnywhere::None);
        let hidden = [process(
            12,
            Some(1),
            "cargo",
            &["build"],
            ProcessOwner::Unreadable,
        )];
        assert_eq!(answer(&hidden, &[], &[]), BuildsAnywhere::Running(1));
    }

    #[test]
    fn what_runs_below_the_askers_own_holder_is_not_counted() {
        let processes = [
            process(10, Some(1), "lanectl", &["clean"], ProcessOwner::Mine),
            process(11, Some(10), "sh", &["-c", "tool"], ProcessOwner::Mine),
            cargo(12, Some(11)),
            unreadable(13, Some(11), ProcessOwner::Mine),
            process(14, Some(12), "rust-analyzer", &[], ProcessOwner::Mine),
            cargo(15, Some(14)),
        ];
        assert_eq!(answer(&processes, &[], &[id(10)]), BuildsAnywhere::None);
        assert_eq!(
            answer(&processes, &[], &[]),
            BuildsAnywhere::Running(2),
            "without the holder, the build and the one below the language server count"
        );
    }

    #[test]
    fn a_build_outside_the_askers_holder_still_counts_and_so_does_another_cleanings_tool() {
        let processes = [
            process(10, Some(1), "lanectl", &["clean"], ProcessOwner::Mine),
            cargo(12, Some(10)),
            process(20, Some(1), "lanectl", &["clean"], ProcessOwner::Mine),
            cargo(22, Some(20)),
        ];
        assert_eq!(
            answer(&processes, &[], &[id(10)]),
            BuildsAnywhere::Running(1)
        );
    }

    #[test]
    fn a_listing_that_could_not_be_read_is_unknown_and_only_unknown_is_looked_at_again() {
        let unsures = unknown(BuildsAnywhere::unlisted());
        assert_eq!(unsures.shown(), [Unsure::Listing]);
        assert_eq!(unsures.more(), 0);
        assert!(BuildsAnywhere::unlisted().is_unknown());
        assert!(!BuildsAnywhere::None.is_unknown());
        assert!(!BuildsAnywhere::Running(1).is_unknown());
    }

    #[test]
    fn a_process_that_took_the_pid_of_a_holder_is_not_ignored() {
        let mut reused = cargo(10, Some(1));
        reused.identity = ProcessIdentity::new(10, at(999));
        let child = cargo(11, Some(10));
        assert_eq!(
            answer(&[reused, child], &[], &[id(10)]),
            BuildsAnywhere::Running(2)
        );
    }
}
