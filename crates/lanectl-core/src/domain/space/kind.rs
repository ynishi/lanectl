//! What an occupant of the disk is: a regenerable resource, and of which
//! family.
//!
//! ```text
//!   Kind ──family()──> Family::BuildOutput    a build writes it again (cargo target, gradle build and .gradle)
//!                      Family::Dependencies   a package manager installs it again (node_modules, a Python .venv)
//!                      Family::Cache          a tool fills it again (a registry, Library/Caches/*)
//! ```
//!
//! # Invariants
//!
//! - Every kind is a regenerable resource: a reclaim removes nothing else. A
//!   work tree, a clone, source files and any directory or file of no kind
//!   are never occupants; a walk goes through them to find the resources
//!   inside.
//! - Which kind a directory is, is the adapter's (it reads the markers beside
//!   it). Which family a kind is in is said here, once, by [`Kind::family`].
//! - The name of a kind is how the settings and the output write it.

/// What an occupant of the disk is: one of the regenerable resources.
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
    /// The `.venv` directory of a Python project.
    PythonVenv,
    /// A cache a tool keeps for itself (a registry, `Library/Caches/*`).
    Cache,
}

/// Which family of regenerable resource a kind is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// A build writes it again.
    BuildOutput,
    /// A package manager installs it again.
    Dependencies,
    /// A tool fills it again as it needs.
    Cache,
}

impl Kind {
    /// Every kind, in the order of the declaration.
    pub const ALL: [Self; 6] = [
        Self::CargoTarget,
        Self::GradleBuild,
        Self::GradleProject,
        Self::NodeModules,
        Self::PythonVenv,
        Self::Cache,
    ];

    /// The name of the kind, as the settings and the output write it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::CargoTarget => "cargo_target",
            Self::GradleBuild => "gradle_build",
            Self::GradleProject => "gradle_project",
            Self::NodeModules => "node_modules",
            Self::PythonVenv => "python_venv",
            Self::Cache => "cache",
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

    /// The family of the kind: the one place it is said.
    pub const fn family(self) -> Family {
        match self {
            Self::CargoTarget | Self::GradleBuild | Self::GradleProject => Family::BuildOutput,
            Self::NodeModules | Self::PythonVenv => Family::Dependencies,
            Self::Cache => Family::Cache,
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
    fn each_kind_is_a_resource_of_one_family_and_trees_are_no_kind() {
        assert_eq!(Kind::CargoTarget.family(), Family::BuildOutput);
        assert_eq!(Kind::GradleProject.family(), Family::BuildOutput);
        assert_eq!(Kind::NodeModules.family(), Family::Dependencies);
        assert_eq!(Kind::PythonVenv.family(), Family::Dependencies);
        assert_eq!(Kind::Cache.family(), Family::Cache);
        for gone in ["worktree", "clone", "other"] {
            assert_eq!(Kind::from_name(gone), None);
        }
    }
}
