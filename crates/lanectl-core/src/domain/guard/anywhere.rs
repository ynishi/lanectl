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
//!     class Heavy of another recipe, its exemption is unknown                    ──> Unknown
//!     class Unreadable (its command could not be read)                           ──> Unknown
//!     class Daemon / NotHeavy / Heavy of another recipe, known not exempt        ──> not counted
//!
//!   any Running ──> Running(how many)     else any Unknown ──> Unknown     else None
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
//! - The answer is one of three values and the caller matches on it; nothing
//!   decides from the count.
//! - A listing that could not be read at all is [`BuildsAnywhere::unlisted`]:
//!   not knowing, as for [`Busy::unlisted`](super::Busy::unlisted). An answer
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

use super::classify::{Class, Classified, Exemption};
use super::seen::ProcessSeen;
use crate::domain::ids::RecipeName;
use crate::domain::owner::ProcessIdentity;

/// Whether a build runs anywhere on the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildsAnywhere {
    /// No build is known to run, and nothing is in doubt.
    None,
    /// This many processes are builds, whatever place they work in.
    Running(usize),
    /// No build is known to run, but some process could not be read well
    /// enough to say.
    Unknown,
}

impl BuildsAnywhere {
    /// The answer when the process table could not be listed.
    pub fn unlisted() -> Self {
        Self::Unknown
    }

    /// Whether this answer is "could not be told", which a later look may
    /// replace by a real one.
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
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
    let mut unknown = false;
    for (process, class) in classified.iter() {
        if process.is_another_users() || is_own(classified, own_holders, process) {
            continue;
        }
        match class {
            Class::Heavy { recipe, exemption } => {
                if blocked_by.is_empty() || blocked_by.contains(recipe) {
                    running += 1;
                } else if *exemption == Exemption::Unknown {
                    unknown = true;
                }
            }
            Class::Light { recipe } => {
                if blocked_by.is_empty() || blocked_by.contains(recipe) {
                    running += 1;
                }
            }
            Class::Exempt { .. } => running += 1,
            Class::Unreadable => unknown = true,
            Class::Daemon { .. } | Class::NotHeavy => {}
        }
    }
    match (running, unknown) {
        (0, false) => BuildsAnywhere::None,
        (0, true) => BuildsAnywhere::Unknown,
        (count, _) => BuildsAnywhere::Running(count),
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
    use crate::domain::guard::fixtures::{id, process, unreadable};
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

    #[test]
    fn a_command_that_cannot_be_read_is_unknown() {
        let processes = [unreadable(10, Some(1), ProcessOwner::Mine)];
        assert_eq!(answer(&processes, &[], &[]), BuildsAnywhere::Unknown);
        let hidden_owner = [unreadable(10, Some(1), ProcessOwner::Unreadable)];
        assert_eq!(answer(&hidden_owner, &[], &[]), BuildsAnywhere::Unknown);
    }

    #[test]
    fn a_heavy_process_whose_exemption_is_not_known_is_unknown() {
        let processes = [
            unreadable(10, Some(1), ProcessOwner::Mine),
            cargo(11, Some(10)),
        ];
        let classified = classify_all(&processes, &Recipes::builtin(), &exempt());
        assert!(matches!(
            classified.class(&id(11)),
            Some(Class::Heavy {
                exemption: Exemption::Unknown,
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
        assert_eq!(
            builds_anywhere(&classified, &gradle_only, &[]),
            BuildsAnywhere::Unknown
        );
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
        assert_eq!(BuildsAnywhere::unlisted(), BuildsAnywhere::Unknown);
        assert!(BuildsAnywhere::unlisted().is_unknown());
        assert!(BuildsAnywhere::Unknown.is_unknown());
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
