//! What an occupant of the disk is, and where what it holds came from.
//!
//! ```text
//!   Kind ──origin()──> Origin::Regenerable   a build writes it again (cargo target, gradle build, node_modules, a cache)
//!                      Origin::GitWork       a git work tree: what it holds is safe only when git has it elsewhere
//!                      Origin::Unknown       nothing says where it came from
//! ```
//!
//! # Invariants
//!
//! - Which kind a directory is, is the adapter's (it reads the markers beside
//!   it). Where a kind's content came from is decided here, once, by
//!   [`Kind::origin`].
//! - The name of a kind is how the settings and the output write it.

/// What an occupant of the disk is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum Kind {
    /// The `target` directory of a Cargo project.
    CargoTarget,
    /// The `build` directory of a Gradle project.
    GradleBuild,
    /// The `.gradle` directory of a Gradle project.
    GradleProject,
    /// The `node_modules` directory of a package.
    NodeModules,
    /// A cache a tool keeps for itself (a registry, `Library/Caches/*`).
    Cache,
    /// A linked git worktree.
    Worktree,
    /// A git clone (a work tree with a repository of its own).
    Clone,
    /// Anything else an Allow rule names.
    Other,
}

/// Where what an occupant holds came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A build or a tool writes it again.
    Regenerable,
    /// A git work tree.
    GitWork,
    /// Nothing says.
    Unknown,
}

impl Kind {
    /// Every kind, in the order of the declaration.
    pub const ALL: [Self; 8] = [
        Self::CargoTarget,
        Self::GradleBuild,
        Self::GradleProject,
        Self::NodeModules,
        Self::Cache,
        Self::Worktree,
        Self::Clone,
        Self::Other,
    ];

    /// The name of the kind, as the settings and the output write it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::CargoTarget => "cargo_target",
            Self::GradleBuild => "gradle_build",
            Self::GradleProject => "gradle_project",
            Self::NodeModules => "node_modules",
            Self::Cache => "cache",
            Self::Worktree => "worktree",
            Self::Clone => "clone",
            Self::Other => "other",
        }
    }

    /// The kind that has this name, if any.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// The names of every kind, in order, for a message that lists them.
    pub fn names() -> impl Iterator<Item = &'static str> {
        Self::ALL.into_iter().map(Self::name)
    }

    /// Where what an occupant of this kind holds came from: the one place it
    /// is said.
    pub const fn origin(self) -> Origin {
        match self {
            Self::CargoTarget
            | Self::GradleBuild
            | Self::GradleProject
            | Self::NodeModules
            | Self::Cache => Origin::Regenerable,
            Self::Worktree | Self::Clone => Origin::GitWork,
            Self::Other => Origin::Unknown,
        }
    }
}

impl core::fmt::Display for Kind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_reads_back_to_its_kind_and_names_are_distinct() {
        for kind in Kind::ALL {
            assert_eq!(Kind::from_name(kind.name()), Some(kind));
        }
        let mut names: Vec<&str> = Kind::names().collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Kind::ALL.len());
        assert_eq!(Kind::from_name("target"), None);
    }

    #[test]
    fn build_output_regenerates_and_a_work_tree_is_git_work() {
        assert_eq!(Kind::CargoTarget.origin(), Origin::Regenerable);
        assert_eq!(Kind::NodeModules.origin(), Origin::Regenerable);
        assert_eq!(Kind::Worktree.origin(), Origin::GitWork);
        assert_eq!(Kind::Clone.origin(), Origin::GitWork);
        assert_eq!(Kind::Other.origin(), Origin::Unknown);
    }
}
