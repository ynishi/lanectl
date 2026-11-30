//! Telling what each process of one listing is: a build entry, a build
//! daemon, a process left alone, or not a build at all (rule R-G1).
//!
//! ```text
//!   [ProcessSeen] + Recipes + exempt-ancestor patterns
//!        │ classify_all, once per listing
//!        ▼
//!   per process, the first row that fits
//!     command unreadable                                   ──> Unreadable
//!     matches a daemon pattern of a recipe                 ──> Daemon { recipe }
//!     matches a heavy pattern, an ancestor matches an
//!       exempt-ancestor pattern                            ──> Exempt { by }
//!     matches a heavy pattern, an ancestor has an
//!       unreadable command and an owner who is mine or
//!       unreadable                                         ──> Heavy { exemption: Unknown }
//!     matches a heavy pattern                              ──> Heavy { exemption: NotExempt }
//!     matches a light pattern (no exemption is asked)      ──> Light { recipe }
//!     matches a heavy or light pattern that has a `lead`,
//!       with the lead words read in any position
//!       (ProcessPattern::loosened)                         ──> Light { recipe }
//!     otherwise                                            ──> NotHeavy
//!
//!   Classified: the listing, the class of each process, and its tree
//!               (ancestors, parents) and whether each process is itself an
//!               exempt program, for the rules that follow
//! ```
//!
//! # Invariants
//!
//! - This is the only place that classifies. [`judge`](super::judge), the
//!   loads and the choice of the processes to locate take a [`Classified`] and
//!   never classify again.
//! - The tree is the listing's own: a process's parent is the process of that
//!   id in the same listing. A chain is followed at most [`MAX_DEPTH`] steps
//!   and never twice through one process, so a loop in a listing that changed
//!   while it was read ends the walk instead of repeating.
//! - A chain also ends at a parent that is not in the listing, which is what
//!   an ancestor whose start time the adapter could not read looks like. The
//!   walk does not say that it ended there, so a process below such an ancestor
//!   can be judged outside a lease although a lease names a process above the
//!   cut (see the Limitations of the crate documentation).
//! - An ancestor owned by another user counts as one that matches no
//!   exempt-ancestor pattern and hides nothing: `init` and the like are
//!   neither an exemption nor a reason for doubt. An ancestor whose command
//!   cannot be read, and whose owner is mine or unreadable, is a reason for
//!   doubt, because it may be the program that exempts the process.
//! - The exempt-ancestor patterns are applied to every process once, when the
//!   listing is classified, and the answer is its [`ExemptStanding`]. The
//!   exemption of a heavy command and [`Classified::exempt_standing`] both read
//!   that one answer, so a process that is such a program is told the same way
//!   whether it is asked about as an ancestor or on its own.
//! - A heavy pattern is tried recipe by recipe in the order of the recipes'
//!   names, and the first recipe that fits names the process. The light
//!   patterns, and then the loosened ones, are tried the same way, and only
//!   after every heavy pattern has been tried (R-D2).
//! - Only a heavy command is asked about an exemption. A light one is `Light`
//!   whatever is above it, so a command that the guard does not judge is never
//!   hidden behind one that it would.
//! - A command whose first word could have been mistaken (an option that takes
//!   a value and is not in the recipe's `value_flags`) fits no pattern as
//!   written, and is `Light` through its loosened form instead of `NotHeavy`: a
//!   cleanup still counts it as a writer, and the guard does not judge a command
//!   whose subcommand it could not read (R-D5b). The loosened form is tried for
//!   every command that fits no pattern as written, not only for one where an
//!   unlisted option comes first, so a lead word anywhere in the arguments
//!   (`cargo new test`, `cargo watch -x build`) also makes a command `Light`.

use std::collections::{HashMap, HashSet};

use super::pattern::ProcessPattern;
use super::seen::{Command, ProcessSeen};
use crate::domain::ids::RecipeName;
use crate::domain::owner::ProcessIdentity;
use crate::domain::recipe::{Recipe, Recipes};

/// The longest chain of parents that is followed.
pub const MAX_DEPTH: usize = 64;

/// Whether a heavy process may be one that the user asked to leave alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exemption {
    /// No ancestor matches an exemption and none is hidden: the process is not
    /// exempt.
    NotExempt,
    /// An ancestor's command could not be read, so whether the process is
    /// exempt is not known.
    Unknown {
        /// The nearest ancestor whose command could not be read.
        hidden_by: ProcessIdentity,
    },
}

/// What a process is, by the recipes and the exemptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Class {
    /// A build entry of a recipe.
    Heavy {
        /// The recipe whose heavy pattern it matches.
        recipe: RecipeName,
        /// Whether it may be exempt.
        exemption: Exemption,
    },
    /// A command that writes build output but needs no lease: a light pattern
    /// of a recipe, or a heavy or light pattern with a lead that is read in
    /// any position because the first word could have been mistaken. It is
    /// never exempt and never judged.
    Light {
        /// The recipe whose pattern it matches.
        recipe: RecipeName,
    },
    /// A helper daemon of a recipe's build system.
    Daemon {
        /// The recipe whose daemon pattern it matches.
        recipe: RecipeName,
    },
    /// A build entry started below a program the user asked to leave alone.
    Exempt {
        /// The program name of the nearest ancestor that matched.
        by: String,
    },
    /// Not a build.
    NotHeavy,
    /// Its command could not be read.
    Unreadable,
}

/// Whether a process is itself one of the programs the user asked to leave
/// alone (the exempt-ancestor patterns), whatever it is below or runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExemptStanding {
    /// Its command fits an exempt-ancestor pattern, and it is not another
    /// user's.
    Program,
    /// It is not such a program, or its command could not be read.
    NotProgram,
}

/// A listing with the class of each of its processes and its tree.
#[derive(Debug, Clone)]
pub struct Classified {
    processes: Vec<ProcessSeen>,
    classes: Vec<Class>,
    standings: Vec<ExemptStanding>,
    index: HashMap<ProcessIdentity, usize>,
    by_pid: HashMap<u32, usize>,
}

/// The standing of one process as an exempt program: the one place an
/// exempt-ancestor pattern is applied to a command. A process of another user
/// matches none, and neither does one whose command was not read.
fn exempt_standing_of(
    process: &ProcessSeen,
    exempt_ancestors: &[ProcessPattern],
) -> ExemptStanding {
    if process.is_another_users() {
        return ExemptStanding::NotProgram;
    }
    match process.read_command() {
        Some((program, args))
            if exempt_ancestors
                .iter()
                .any(|pattern| pattern.matches(program, args)) =>
        {
            ExemptStanding::Program
        }
        Some(_) | None => ExemptStanding::NotProgram,
    }
}

/// Classifies every process of `processes` (rule R-G1). `exempt_ancestors`
/// are the patterns of the programs whose descendants are left alone.
pub fn classify_all(
    processes: &[ProcessSeen],
    recipes: &Recipes,
    exempt_ancestors: &[ProcessPattern],
) -> Classified {
    let mut tree = Classified {
        processes: processes.to_vec(),
        classes: Vec::new(),
        standings: processes
            .iter()
            .map(|process| exempt_standing_of(process, exempt_ancestors))
            .collect(),
        index: HashMap::new(),
        by_pid: HashMap::new(),
    };
    for (at, process) in processes.iter().enumerate() {
        tree.index.insert(process.identity, at);
        tree.by_pid.insert(process.identity.pid(), at);
    }
    let classes = (0..processes.len())
        .map(|at| tree.class_at(at, recipes))
        .collect();
    tree.classes = classes;
    tree
}

impl Classified {
    fn class_at(&self, at: usize, recipes: &Recipes) -> Class {
        let Some(process) = self.processes.get(at) else {
            return Class::Unreadable;
        };
        // Every unreadable command is `Class::Unreadable`, whatever name the
        // table gave it (see `TableName`).
        let Some((program, args)) = process.read_command() else {
            return Class::Unreadable;
        };
        if let Some(recipe) = recipes.iter().find(|recipe| {
            let flags = recipe.value_flags();
            recipe
                .daemons()
                .iter()
                .any(|p| p.matches_with(program, args, flags))
        }) {
            return Class::Daemon {
                recipe: recipe.name().clone(),
            };
        }
        let Some(recipe) = recipes.iter().find(|recipe| {
            let flags = recipe.value_flags();
            recipe
                .heavy()
                .iter()
                .any(|p| p.matches_with(program, args, flags))
        }) else {
            return Self::light_class(recipes, program, args);
        };
        let ancestors = self.ancestor_indices(at);
        if let Some(by) = self.exempting_ancestor(&ancestors) {
            return Class::Exempt { by };
        }
        let exemption = match self.hiding_ancestor(&ancestors) {
            Some(hidden_by) => Exemption::Unknown { hidden_by },
            None => Exemption::NotExempt,
        };
        Class::Heavy {
            recipe: recipe.name().clone(),
            exemption,
        }
    }

    /// The class of a command that no daemon or heavy pattern fits (R-D2,
    /// R-D5b): a light pattern, then a heavy or light pattern with its `lead`
    /// loosened (the lead words read in any position). A command that fits none
    /// of them is not heavy. Neither is asked about an exemption.
    fn light_class(recipes: &Recipes, program: &str, args: &[String]) -> Class {
        let light = |recipe: &Recipe| Class::Light {
            recipe: recipe.name().clone(),
        };
        if let Some(recipe) = recipes.iter().find(|recipe| {
            let flags = recipe.value_flags();
            recipe
                .light()
                .iter()
                .any(|p| p.matches_with(program, args, flags))
        }) {
            return light(recipe);
        }
        recipes
            .iter()
            .find(|recipe| {
                let flags = recipe.value_flags();
                recipe
                    .heavy()
                    .iter()
                    .chain(recipe.light())
                    .filter_map(ProcessPattern::loosened)
                    .any(|p| p.matches_with(program, args, flags))
            })
            .map_or(Class::NotHeavy, light)
    }

    /// The program name of the nearest ancestor whose standing is
    /// [`ExemptStanding::Program`].
    fn exempting_ancestor(&self, ancestors: &[usize]) -> Option<String> {
        ancestors.iter().find_map(|at| {
            let ancestor = self.processes.get(*at)?;
            match self.standings.get(*at)? {
                ExemptStanding::Program => ancestor
                    .read_command()
                    .map(|(program, _)| program.to_owned()),
                ExemptStanding::NotProgram => None,
            }
        })
    }

    /// Whether the process is itself a program the user asked to leave alone
    /// (rule R-T2): the one answer, made once per listing where the
    /// exempt-ancestor patterns are applied, and read by
    /// [`Descent`](super::Descent) and by the exemption of a heavy command. A
    /// process that is not in the listing is [`ExemptStanding::NotProgram`].
    pub fn exempt_standing(&self, identity: &ProcessIdentity) -> ExemptStanding {
        self.index
            .get(identity)
            .and_then(|at| self.standings.get(*at))
            .copied()
            .unwrap_or(ExemptStanding::NotProgram)
    }

    /// The process that is the parent of `identity` in the listing, or `None`
    /// when the process is not in the listing, has no parent, or its parent is
    /// not in the listing. A parent that started after the process cannot be
    /// its parent (the id was reused), and is not returned.
    pub fn parent_of(&self, identity: &ProcessIdentity) -> Option<&ProcessSeen> {
        let process = self.processes.get(*self.index.get(identity)?)?;
        let parent = self.processes.get(*self.by_pid.get(&process.parent?)?)?;
        (parent.identity.started_at() <= process.identity.started_at()
            && parent.identity != process.identity)
            .then_some(parent)
    }

    /// The nearest ancestor that could be an exempting program that cannot be
    /// seen: its command is unreadable and it is not another user's.
    fn hiding_ancestor(&self, ancestors: &[usize]) -> Option<ProcessIdentity> {
        ancestors.iter().find_map(|at| {
            let ancestor = self.processes.get(*at)?;
            (matches!(ancestor.command, Command::Unreadable(_)) && !ancestor.is_another_users())
                .then_some(ancestor.identity)
        })
    }

    /// The indices of the ancestors of the process at `at`, nearest first.
    fn ancestor_indices(&self, at: usize) -> Vec<usize> {
        let mut seen = HashSet::from([at]);
        let mut chain = Vec::new();
        let mut current = at;
        while chain.len() < MAX_DEPTH {
            let Some(parent) = self.processes.get(current).and_then(|p| p.parent) else {
                break;
            };
            let Some(next) = self.by_pid.get(&parent).copied() else {
                break;
            };
            if !seen.insert(next) {
                break;
            }
            chain.push(next);
            current = next;
        }
        chain
    }

    /// Every process of the listing with its class, in listing order.
    pub fn iter(&self) -> impl Iterator<Item = (&ProcessSeen, &Class)> {
        self.processes.iter().zip(&self.classes)
    }

    /// The process and its class, or `None` when this process is not in the
    /// listing.
    pub fn get(&self, identity: &ProcessIdentity) -> Option<(&ProcessSeen, &Class)> {
        let at = *self.index.get(identity)?;
        Some((self.processes.get(at)?, self.classes.get(at)?))
    }

    /// The class of the process, or `None` when it is not in the listing.
    pub fn class(&self, identity: &ProcessIdentity) -> Option<&Class> {
        self.get(identity).map(|(_, class)| class)
    }

    /// How many processes the listing holds.
    pub fn len(&self) -> usize {
        self.processes.len()
    }

    /// Whether the listing holds no process.
    pub fn is_empty(&self) -> bool {
        self.processes.is_empty()
    }

    /// The ancestors of the process, nearest first, that are in the listing.
    /// The walk ends at [`MAX_DEPTH`] steps, at a process whose parent is not
    /// in the listing, or where it would return to a process already passed.
    /// A process that is not in the listing has none.
    pub fn ancestors(&self, identity: &ProcessIdentity) -> Vec<ProcessIdentity> {
        let Some(at) = self.index.get(identity).copied() else {
            return Vec::new();
        };
        self.ancestor_indices(at)
            .into_iter()
            .filter_map(|ancestor| self.processes.get(ancestor).map(|p| p.identity))
            .collect()
    }

    /// The first answer of `find` along the chain of the process: the process
    /// itself (whether or not it is in the listing), then its parent, and so
    /// on as [`ancestors`](Self::ancestors) walks. The nearest process for
    /// which `find` answers decides. This is the one place that asks which
    /// holder a process is, or is below.
    pub fn nearest_in_chain<T>(
        &self,
        identity: &ProcessIdentity,
        mut find: impl FnMut(&ProcessIdentity) -> Option<T>,
    ) -> Option<T> {
        std::iter::once(*identity)
            .chain(self.ancestors(identity))
            .find_map(|process| find(&process))
    }

    /// The processes whose working directory is worth finding out: those of
    /// mine or of an unreadable owner whose class is heavy, daemon, exempt or
    /// unreadable.
    pub fn to_locate(&self) -> Vec<ProcessIdentity> {
        self.iter()
            .filter(|(process, class)| {
                !process.is_another_users()
                    && matches!(
                        class,
                        Class::Heavy { .. }
                            | Class::Light { .. }
                            | Class::Daemon { .. }
                            | Class::Exempt { .. }
                            | Class::Unreadable
                    )
            })
            .map(|(process, _)| process.identity)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::fixtures::{
        heavy_recipe, id, names, process, recipes_with, unreadable, unreadable_named,
    };
    use crate::domain::guard::seen::ProcessOwner;
    use crate::domain::recipe::Recipes;

    fn exempt() -> Vec<ProcessPattern> {
        vec![ProcessPattern::new(names(&["rust-analyzer"]), Vec::new(), Vec::new()).unwrap()]
    }

    fn classify(processes: &[ProcessSeen]) -> Classified {
        classify_all(processes, &Recipes::builtin(), &exempt())
    }

    fn class_of(classified: &Classified, pid: u32) -> Class {
        classified.class(&id(pid)).cloned().unwrap()
    }

    fn heavy(recipe: &str, exemption: Exemption) -> Class {
        Class::Heavy {
            recipe: crate::domain::testkit::recipe_name(recipe),
            exemption,
        }
    }

    #[test]
    fn a_command_that_cannot_be_read_is_unreadable_before_anything_else() {
        let classified = classify(&[unreadable(10, None, ProcessOwner::Mine)]);
        assert_eq!(class_of(&classified, 10), Class::Unreadable);
    }

    #[test]
    fn a_command_of_a_daemon_pattern_is_a_daemon_even_when_it_is_also_heavy() {
        let gradle = "org.gradle.launcher.daemon.bootstrap.GradleDaemon";
        let both = recipes_with("both", &["java"], &["boom"], &["java"], &["boom"]);
        let classified = classify_all(
            &[process(11, None, "java", &["boom"], ProcessOwner::Mine)],
            &both,
            &[],
        );
        assert_eq!(
            class_of(&classified, 11),
            Class::Daemon {
                recipe: crate::domain::testkit::recipe_name("both")
            },
            "the daemon row comes before the heavy row"
        );
        let builtin = classify(&[process(10, None, "java", &[gradle], ProcessOwner::Mine)]);
        assert_eq!(
            class_of(&builtin, 10),
            Class::Daemon {
                recipe: crate::domain::testkit::recipe_name("gradle")
            }
        );
    }

    #[test]
    fn a_heavy_command_below_an_exempt_program_is_exempt_and_names_it() {
        let classified = classify(&[
            process(10, None, "rust-analyzer", &[], ProcessOwner::Mine),
            process(11, Some(10), "sh", &[], ProcessOwner::Mine),
            process(12, Some(11), "cargo", &["build"], ProcessOwner::Mine),
        ]);
        assert_eq!(
            class_of(&classified, 12),
            Class::Exempt {
                by: "rust-analyzer".into()
            }
        );
        assert_eq!(class_of(&classified, 10), Class::NotHeavy);
    }

    #[test]
    fn a_heavy_command_not_below_an_exempt_program_is_not_exempt() {
        let classified = classify(&[
            process(10, None, "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "cargo", &["build"], ProcessOwner::Mine),
        ]);
        assert_eq!(
            class_of(&classified, 11),
            heavy("cargo", Exemption::NotExempt)
        );
    }

    #[test]
    fn an_unreadable_ancestor_of_mine_or_of_an_unreadable_owner_makes_the_exemption_unknown() {
        for owner in [ProcessOwner::Mine, ProcessOwner::Unreadable] {
            let classified = classify(&[
                unreadable(10, None, owner),
                process(11, Some(10), "cargo", &["test"], ProcessOwner::Mine),
            ]);
            assert_eq!(
                class_of(&classified, 11),
                heavy("cargo", Exemption::Unknown { hidden_by: id(10) }),
                "{owner:?}"
            );
        }
    }

    #[test]
    fn the_nearest_unreadable_ancestor_is_the_one_that_hides_the_exemption() {
        let classified = classify(&[
            unreadable(10, None, ProcessOwner::Mine),
            unreadable(11, Some(10), ProcessOwner::Mine),
            process(12, Some(11), "cargo", &["test"], ProcessOwner::Mine),
        ]);
        assert_eq!(
            class_of(&classified, 12),
            heavy("cargo", Exemption::Unknown { hidden_by: id(11) })
        );
    }

    #[test]
    fn a_name_the_table_gave_does_not_change_the_class_of_an_unreadable_command() {
        for name in ["", "cargo", "rustc", "rust-analyzer"] {
            let classified = classify(&[
                unreadable_named(10, None, ProcessOwner::Mine, name),
                process(11, Some(10), "cargo", &["build"], ProcessOwner::Mine),
            ]);
            assert_eq!(class_of(&classified, 10), Class::Unreadable, "{name}");
            assert_eq!(
                class_of(&classified, 11),
                heavy("cargo", Exemption::Unknown { hidden_by: id(10) }),
                "{name}"
            );
        }
    }

    #[test]
    fn an_unreadable_ancestor_of_another_user_hides_nothing() {
        let classified = classify(&[
            unreadable(1, None, ProcessOwner::Other),
            process(11, Some(1), "cargo", &["test"], ProcessOwner::Mine),
        ]);
        assert_eq!(
            class_of(&classified, 11),
            heavy("cargo", Exemption::NotExempt)
        );
    }

    #[test]
    fn an_exempt_program_of_another_user_does_not_exempt() {
        let classified = classify(&[
            process(10, None, "rust-analyzer", &[], ProcessOwner::Other),
            process(11, Some(10), "cargo", &["build"], ProcessOwner::Mine),
        ]);
        assert_eq!(
            class_of(&classified, 11),
            heavy("cargo", Exemption::NotExempt)
        );
    }

    #[test]
    fn an_exempt_ancestor_wins_over_an_unreadable_one() {
        let classified = classify(&[
            process(10, None, "rust-analyzer", &[], ProcessOwner::Mine),
            unreadable(11, Some(10), ProcessOwner::Mine),
            process(12, Some(11), "cargo", &["build"], ProcessOwner::Mine),
        ]);
        assert!(matches!(class_of(&classified, 12), Class::Exempt { .. }));
    }

    fn light(recipe: &str) -> Class {
        Class::Light {
            recipe: crate::domain::testkit::recipe_name(recipe),
        }
    }

    #[test]
    fn a_light_command_is_light_even_below_an_exempt_program_and_asks_no_exemption() {
        let classified = classify(&[
            process(10, None, "rust-analyzer", &[], ProcessOwner::Mine),
            process(11, Some(10), "cargo", &["check"], ProcessOwner::Mine),
            unreadable(12, None, ProcessOwner::Mine),
            process(13, Some(12), "cargo", &["clippy"], ProcessOwner::Mine),
            process(
                14,
                None,
                "cargo",
                &["check", "-p", "test"],
                ProcessOwner::Mine,
            ),
        ]);
        assert_eq!(class_of(&classified, 11), light("cargo"));
        assert_eq!(
            class_of(&classified, 13),
            light("cargo"),
            "no unknown exemption"
        );
        assert_eq!(class_of(&classified, 14), light("cargo"));
    }

    #[test]
    fn the_first_word_decides_cargo_by_its_place_and_a_build_cargo_is_a_light_command() {
        let table: [(&[&str], Class); 8] = [
            (&["check", "-p", "test"], light("cargo")),
            (&["clippy", "--bin", "run"], light("cargo")),
            (&["+nightly", "test"], heavy("cargo", Exemption::NotExempt)),
            (
                &["--color", "always", "build"],
                heavy("cargo", Exemption::NotExempt),
            ),
            (&["-C", "build", "check"], light("cargo")),
            (&["--foo", "x", "build"], light("cargo")),
            (&["--foo", "x", "check"], light("cargo")),
            (&["fmt"], Class::NotHeavy),
        ];
        for (args, expected) in table {
            let classified = classify(&[process(10, None, "cargo", args, ProcessOwner::Mine)]);
            assert_eq!(class_of(&classified, 10), expected, "{args:?}");
        }
    }

    #[test]
    fn a_mistaken_first_word_is_light_in_every_position_the_lead_word_is_found() {
        let classified = classify(&[process(
            10,
            None,
            "cargo",
            &["--foo", "x", "build", "--list"],
            ProcessOwner::Mine,
        )]);
        assert_eq!(class_of(&classified, 10), light("cargo"));
        let rustc = classify(&[process(11, None, "rustc", &["build"], ProcessOwner::Mine)]);
        assert_eq!(class_of(&rustc, 11), Class::NotHeavy, "the program stays");
    }

    #[test]
    fn a_daemon_wins_over_light_and_heavy_wins_over_light() {
        let both = recipes_with("both", &["java"], &["boom"], &["java"], &["boom"]);
        let classified = classify_all(
            &[process(11, None, "java", &["boom"], ProcessOwner::Mine)],
            &both,
            &[],
        );
        assert!(matches!(class_of(&classified, 11), Class::Daemon { .. }));
    }

    #[test]
    fn a_script_run_by_node_is_heavy_only_when_the_recipe_names_it_and_its_value_flags_are_the_recipes()
     {
        let listing = [
            process(
                20,
                None,
                "node",
                &["--require", "y", "/x/vitest.mjs"],
                ProcessOwner::Mine,
            ),
            process(
                21,
                None,
                "node",
                &["/x/server.js", "test"],
                ProcessOwner::Mine,
            ),
        ];
        let by_default = classify(&listing);
        assert_eq!(class_of(&by_default, 20), Class::NotHeavy);
        let vitest = ProcessPattern::new(names(&["node"]), Vec::new(), Vec::new())
            .unwrap()
            .with_lead(Vec::new(), names(&["vitest.mjs"]))
            .unwrap();
        let named = Recipes::builtin().with(
            Recipes::builtin()
                .get(&crate::domain::testkit::recipe_name("node"))
                .unwrap()
                .clone()
                .with_patterns(vec![vitest.clone()], Vec::new())
                .with_value_flags(names(&["--require"])),
        );
        let classified = classify_all(&listing, &named, &exempt());
        assert_eq!(
            class_of(&classified, 20),
            heavy("node", Exemption::NotExempt)
        );
        assert_eq!(class_of(&classified, 21), Class::NotHeavy);
        let without_flags = Recipes::builtin().with(
            Recipes::builtin()
                .get(&crate::domain::testkit::recipe_name("node"))
                .unwrap()
                .clone()
                .with_patterns(vec![vitest], Vec::new()),
        );
        let classified = classify_all(&listing, &without_flags, &exempt());
        assert_eq!(
            class_of(&classified, 20),
            Class::NotHeavy,
            "an option the recipe does not list makes its value the first word"
        );
    }

    #[test]
    fn a_process_that_is_not_a_build_is_not_heavy_whoever_started_it() {
        let classified = classify(&[
            process(10, None, "rust-analyzer", &[], ProcessOwner::Mine),
            process(11, Some(10), "cargo", &["fmt"], ProcessOwner::Mine),
            process(12, None, "sleep", &["5"], ProcessOwner::Mine),
        ]);
        assert_eq!(class_of(&classified, 11), Class::NotHeavy);
        assert_eq!(class_of(&classified, 12), Class::NotHeavy);
    }

    #[test]
    fn the_first_recipe_by_name_names_a_process_that_fits_two() {
        let recipes =
            recipes_with("zeta", &["tool"], &[], &[], &[]).with(heavy_recipe("alpha", &["tool"]));
        let classified = classify_all(
            &[process(10, None, "tool", &[], ProcessOwner::Mine)],
            &recipes,
            &[],
        );
        assert_eq!(
            class_of(&classified, 10),
            heavy("alpha", Exemption::NotExempt)
        );
    }

    #[test]
    fn a_parent_that_is_not_in_the_listing_ends_the_chain() {
        let classified = classify(&[process(
            11,
            Some(999),
            "cargo",
            &["build"],
            ProcessOwner::Mine,
        )]);
        assert_eq!(classified.ancestors(&id(11)), Vec::new());
        assert_eq!(
            class_of(&classified, 11),
            heavy("cargo", Exemption::NotExempt)
        );
    }

    #[test]
    fn ancestors_come_nearest_first() {
        let classified = classify(&[
            process(1, Some(0), "launchd", &[], ProcessOwner::Other),
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "just", &[], ProcessOwner::Mine),
            process(12, Some(11), "cargo", &["test"], ProcessOwner::Mine),
            process(13, Some(10), "vim", &[], ProcessOwner::Mine),
        ]);
        assert_eq!(classified.ancestors(&id(12)), vec![id(11), id(10), id(1)]);
        assert!(classified.ancestors(&id(77)).is_empty());
    }

    #[test]
    fn a_process_is_an_exempt_program_by_its_own_command_whatever_it_is_below() {
        let classified = classify(&[
            process(10, None, "rust-analyzer", &[], ProcessOwner::Mine),
            process(11, Some(10), "sh", &[], ProcessOwner::Mine),
            process(12, Some(11), "cargo", &["build"], ProcessOwner::Mine),
            process(13, None, "rust-analyzer", &[], ProcessOwner::Other),
            unreadable(14, None, ProcessOwner::Mine),
        ]);
        assert_eq!(classified.exempt_standing(&id(10)), ExemptStanding::Program);
        for not_program in [11, 12, 13, 14, 77] {
            assert_eq!(
                classified.exempt_standing(&id(not_program)),
                ExemptStanding::NotProgram,
                "{not_program}: below a program, another user's, unreadable or not listed"
            );
        }
    }

    #[test]
    fn the_parent_is_the_process_of_that_id_that_did_not_start_after_the_child() {
        let classified = classify(&[
            process(10, None, "a", &[], ProcessOwner::Mine),
            process(11, Some(10), "b", &[], ProcessOwner::Mine),
            process(12, Some(99), "c", &[], ProcessOwner::Mine),
            process(13, Some(13), "d", &[], ProcessOwner::Mine),
        ]);
        assert_eq!(
            classified.parent_of(&id(11)).map(|p| p.identity),
            Some(id(10))
        );
        assert!(classified.parent_of(&id(10)).is_none(), "no parent");
        assert!(
            classified.parent_of(&id(12)).is_none(),
            "not in the listing"
        );
        assert!(classified.parent_of(&id(13)).is_none(), "its own parent");
        assert!(classified.parent_of(&id(77)).is_none(), "not listed");

        let reused = ProcessSeen {
            identity: ProcessIdentity::new(20, crate::domain::testkit::at(200)),
            ..process(20, None, "late", &[], ProcessOwner::Mine)
        };
        let child = process(21, Some(20), "child", &[], ProcessOwner::Mine);
        let classified = classify(&[reused, child]);
        assert!(
            classified.parent_of(&id(21)).is_none(),
            "a parent that started after the child is a reused id"
        );
    }

    #[test]
    fn the_nearest_process_of_the_chain_that_find_answers_for_decides() {
        let classified = classify(&[
            process(10, None, "a", &[], ProcessOwner::Mine),
            process(11, Some(10), "b", &[], ProcessOwner::Mine),
            process(12, Some(11), "c", &[], ProcessOwner::Mine),
        ]);
        let in_set = |set: &'static [u32]| {
            move |p: &ProcessIdentity| set.contains(&p.pid()).then_some(p.pid())
        };
        assert_eq!(
            classified.nearest_in_chain(&id(12), in_set(&[10, 11])),
            Some(11)
        );
        assert_eq!(
            classified.nearest_in_chain(&id(12), in_set(&[12, 10])),
            Some(12)
        );
        assert_eq!(classified.nearest_in_chain(&id(12), in_set(&[99])), None);
        // A process that is not in the listing is only itself.
        assert_eq!(
            classified.nearest_in_chain(&id(77), in_set(&[77])),
            Some(77)
        );
        assert_eq!(classified.nearest_in_chain(&id(77), in_set(&[10])), None);
    }

    #[test]
    fn another_users_process_is_told_from_mine_and_from_an_unreadable_owner() {
        let seen = |owner| process(10, None, "a", &[], owner);
        assert!(seen(ProcessOwner::Other).is_another_users());
        assert!(!seen(ProcessOwner::Mine).is_another_users());
        assert!(!seen(ProcessOwner::Unreadable).is_another_users());
    }

    #[test]
    fn a_loop_in_the_listing_ends_the_walk_and_a_self_parent_has_no_ancestor() {
        let classified = classify(&[
            process(10, Some(11), "a", &[], ProcessOwner::Mine),
            process(11, Some(10), "b", &[], ProcessOwner::Mine),
            process(12, Some(12), "cargo", &["build"], ProcessOwner::Mine),
        ]);
        assert_eq!(classified.ancestors(&id(10)), vec![id(11)]);
        assert_eq!(classified.ancestors(&id(11)), vec![id(10)]);
        assert!(classified.ancestors(&id(12)).is_empty());
    }

    #[test]
    fn a_chain_is_followed_for_at_most_the_depth_cap() {
        let mut listing = vec![process(1, None, "root", &[], ProcessOwner::Mine)];
        for pid in 2..=200_u32 {
            listing.push(process(pid, Some(pid - 1), "link", &[], ProcessOwner::Mine));
        }
        let classified = classify(&listing);
        assert_eq!(classified.ancestors(&id(200)).len(), MAX_DEPTH);
        assert_eq!(classified.ancestors(&id(30)).len(), 29);
    }

    #[test]
    fn a_heavy_command_deeper_than_the_cap_does_not_see_an_exempt_ancestor_past_it() {
        let mut listing = vec![process(1, None, "rust-analyzer", &[], ProcessOwner::Mine)];
        for pid in 2..=(MAX_DEPTH as u32 + 3) {
            listing.push(process(pid, Some(pid - 1), "link", &[], ProcessOwner::Mine));
        }
        let last = MAX_DEPTH as u32 + 4;
        listing.push(process(
            last,
            Some(last - 1),
            "cargo",
            &["build"],
            ProcessOwner::Mine,
        ));
        let classified = classify(&listing);
        assert_eq!(
            class_of(&classified, last),
            heavy("cargo", Exemption::NotExempt)
        );
    }

    #[test]
    fn to_locate_lists_the_processes_of_mine_or_unreadable_with_a_class_that_needs_a_place() {
        let gradle = "org.gradle.launcher.daemon.bootstrap.GradleDaemon";
        let classified = classify(&[
            process(10, None, "rust-analyzer", &[], ProcessOwner::Mine),
            process(11, Some(10), "cargo", &["check"], ProcessOwner::Mine),
            process(12, None, "cargo", &["build"], ProcessOwner::Unreadable),
            process(13, None, "cargo", &["build"], ProcessOwner::Other),
            process(14, None, "java", &[gradle], ProcessOwner::Mine),
            unreadable(15, None, ProcessOwner::Mine),
            unreadable(16, None, ProcessOwner::Other),
            process(17, None, "sleep", &["1"], ProcessOwner::Mine),
        ]);
        let located: HashSet<_> = classified.to_locate().into_iter().collect();
        assert_eq!(
            located,
            HashSet::from([id(11), id(12), id(14), id(15)]),
            "the exempt, heavy, daemon and unreadable of mine or unreadable owner"
        );
    }

    #[test]
    fn a_listing_is_kept_in_order_and_answers_for_each_identity() {
        let listing = [
            process(30, None, "a", &[], ProcessOwner::Mine),
            process(20, None, "cargo", &["build"], ProcessOwner::Mine),
        ];
        let classified = classify(&listing);
        assert_eq!(classified.len(), 2);
        assert!(!classified.is_empty());
        let pids: Vec<u32> = classified.iter().map(|(p, _)| p.identity.pid()).collect();
        assert_eq!(pids, [30, 20]);
        assert!(classified.get(&id(9999)).is_none());
        assert!(classified.class(&id(9999)).is_none());
        assert!(classify(&[]).is_empty());
        assert_eq!(names(&["a"]), ["a"]);
    }
}
