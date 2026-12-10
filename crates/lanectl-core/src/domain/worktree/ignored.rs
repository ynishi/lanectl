//! Which files git ignores in a worktree may go with it: only the output of a
//! build or a tool, which is made again (rule R-W14).
//!
//! ```text
//!   Worktrees::ignored ──> Read<Vec<IgnoredEntry { path, beside: [Marker] }>>
//!                             (the adapter asks CacheKind::marker_for(path) which marker to look for)
//!   CacheKind::of(entry) ──> Some(kind) | None
//!   Shield::of_ignored(entries) ──> None (every entry is a cache) | Some(Shield::IgnoredNotCache)
//! ```
//!
//! # Invariants
//!
//! - `.gitignore` says what is not shared, not what may be deleted. An
//!   ignored file exists nowhere else (a `.env`, local settings, data, notes),
//!   so a worktree goes only when every ignored entry in it is one of the
//!   kinds listed here; any other entry, anywhere in the tree, keeps it.
//! - The kinds are listed here and only here: the name of the entry, whether
//!   it is a directory, and the file that must sit beside it when the name
//!   alone says too little (`target/` is a Cargo target only next to a
//!   `Cargo.toml`). The adapter looks only for the markers this module names.
//! - Only the last name of an entry is compared, never a whole path.
//! - Pure: no file, process, git or environment.
//!
//! # Errors
//!
//! None.

/// A file whose presence beside an ignored directory says which tool made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Marker {
    /// A Cargo package: `Cargo.toml`.
    Cargo,
    /// A Gradle project: a build or settings script.
    Gradle,
    /// A Node package: `package.json`.
    Node,
}

impl Marker {
    /// The file names any one of which is the marker.
    pub const fn file_names(self) -> &'static [&'static str] {
        match self {
            Self::Cargo => &["Cargo.toml"],
            Self::Gradle => &[
                "build.gradle",
                "build.gradle.kts",
                "settings.gradle",
                "settings.gradle.kts",
            ],
            Self::Node => &["package.json"],
        }
    }
}

/// One entry git ignores in a worktree, as `git status --ignored` names it: a
/// file, or a directory that is ignored as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredEntry {
    /// Its path from the top of the worktree, `/` between the names; a
    /// directory ends with `/`.
    pub path: String,
    /// The markers found in the directory that holds it, of the one
    /// [`CacheKind::marker_for`] names for it.
    pub beside: Vec<Marker>,
}

/// A kind of ignored entry that a build or a tool makes again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheKind {
    /// `target/` next to a `Cargo.toml`.
    CargoTarget,
    /// `build/` next to a Gradle script.
    GradleBuild,
    /// `.gradle/`.
    GradleProject,
    /// `node_modules/` next to a `package.json`.
    NodeModules,
    /// `.venv/`.
    Venv,
    /// `__pycache__/`.
    PyCache,
    /// `.DS_Store`, the file the Finder writes.
    DsStore,
}

/// Whether an entry of a kind is a directory or a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Dir,
    File,
}

/// One kind: its name, its form and the marker it needs beside it.
struct KindRow {
    kind: CacheKind,
    name: &'static str,
    form: Form,
    marker: Option<Marker>,
}

/// Every kind of ignored entry that may go with a worktree: the one list.
static KINDS: [KindRow; 7] = [
    KindRow {
        kind: CacheKind::CargoTarget,
        name: "target",
        form: Form::Dir,
        marker: Some(Marker::Cargo),
    },
    KindRow {
        kind: CacheKind::GradleBuild,
        name: "build",
        form: Form::Dir,
        marker: Some(Marker::Gradle),
    },
    KindRow {
        kind: CacheKind::GradleProject,
        name: ".gradle",
        form: Form::Dir,
        marker: None,
    },
    KindRow {
        kind: CacheKind::NodeModules,
        name: "node_modules",
        form: Form::Dir,
        marker: Some(Marker::Node),
    },
    KindRow {
        kind: CacheKind::Venv,
        name: ".venv",
        form: Form::Dir,
        marker: None,
    },
    KindRow {
        kind: CacheKind::PyCache,
        name: "__pycache__",
        form: Form::Dir,
        marker: None,
    },
    KindRow {
        kind: CacheKind::DsStore,
        name: ".DS_Store",
        form: Form::File,
        marker: None,
    },
];

/// The last name of `path` and its form; `None` for a path with no name.
fn name_of(path: &str) -> Option<(&str, Form)> {
    let (trimmed, form) = match path.strip_suffix('/') {
        Some(dir) => (dir, Form::Dir),
        None => (path, Form::File),
    };
    let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
    (!name.is_empty()).then_some((name, form))
}

/// The row whose name and form `path` has.
fn row_of(path: &str) -> Option<&'static KindRow> {
    let (name, form) = name_of(path)?;
    KINDS
        .iter()
        .find(|row| row.name == name && row.form == form)
}

impl CacheKind {
    /// The kind of `entry`, when it is one: its name and form are a kind's,
    /// and the marker that kind needs was found beside it.
    pub fn of(entry: &IgnoredEntry) -> Option<Self> {
        let row = row_of(&entry.path)?;
        row.marker
            .is_none_or(|marker| entry.beside.contains(&marker))
            .then_some(row.kind)
    }

    /// The marker the adapter has to look for beside the entry at `path`,
    /// when its kind needs one.
    pub fn marker_for(path: &str) -> Option<Marker> {
        row_of(path).and_then(|row| row.marker)
    }
}

/// The entries that are not a cache, in the order given.
pub fn not_cache(entries: &[IgnoredEntry]) -> Vec<&IgnoredEntry> {
    entries
        .iter()
        .filter(|entry| CacheKind::of(entry).is_none())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::worktree::{Doubt, Fact, Read, Shield};

    fn entry(path: &str, beside: &[Marker]) -> IgnoredEntry {
        IgnoredEntry {
            path: path.to_owned(),
            beside: beside.to_vec(),
        }
    }

    #[test]
    fn each_kind_is_told_by_its_name_its_form_and_its_marker() {
        let cases = [
            (
                entry("target/", &[Marker::Cargo]),
                Some(CacheKind::CargoTarget),
            ),
            (
                entry("crates/a/target/", &[Marker::Cargo]),
                Some(CacheKind::CargoTarget),
            ),
            (entry("target/", &[]), None),
            (entry("target", &[Marker::Cargo]), None),
            (
                entry("app/build/", &[Marker::Gradle]),
                Some(CacheKind::GradleBuild),
            ),
            (entry("build/", &[]), None),
            (entry("build/", &[Marker::Cargo]), None),
            (entry(".gradle/", &[]), Some(CacheKind::GradleProject)),
            (
                entry("web/node_modules/", &[Marker::Node]),
                Some(CacheKind::NodeModules),
            ),
            (entry("node_modules/", &[]), None),
            (entry(".venv/", &[]), Some(CacheKind::Venv)),
            (entry("pkg/__pycache__/", &[]), Some(CacheKind::PyCache)),
            (entry("docs/.DS_Store", &[]), Some(CacheKind::DsStore)),
            (entry(".DS_Store/", &[]), None),
            (entry(".env", &[]), None),
            (entry("data/", &[]), None),
            (entry("/", &[]), None),
            (entry("", &[]), None),
        ];
        for (given, expected) in cases {
            assert_eq!(CacheKind::of(&given), expected, "{given:?}");
        }
    }

    #[test]
    fn the_adapter_is_asked_for_a_marker_only_where_a_kind_needs_one() {
        assert_eq!(CacheKind::marker_for("a/target/"), Some(Marker::Cargo));
        assert_eq!(CacheKind::marker_for("build/"), Some(Marker::Gradle));
        assert_eq!(CacheKind::marker_for("node_modules/"), Some(Marker::Node));
        assert_eq!(CacheKind::marker_for(".venv/"), None);
        assert_eq!(CacheKind::marker_for(".env"), None);
        assert_eq!(CacheKind::marker_for("target"), None);
    }

    #[test]
    fn only_caches_let_the_worktree_go() {
        let caches = [
            entry("target/", &[Marker::Cargo]),
            entry(".gradle/", &[]),
            entry("a/.DS_Store", &[]),
        ];
        assert!(not_cache(&caches).is_empty());
        assert_eq!(Shield::of_ignored(&Read::Got(caches.to_vec())), None);
        assert_eq!(Shield::of_ignored(&Read::Got(Vec::new())), None);
    }

    #[test]
    fn a_dot_env_keeps_the_worktree() {
        let entries = vec![entry("target/", &[Marker::Cargo]), entry(".env", &[])];
        assert_eq!(
            Shield::of_ignored(&Read::Got(entries)),
            Some(Shield::IgnoredNotCache {
                count: 1,
                first: ".env".to_owned(),
            })
        );
    }

    #[test]
    fn an_ignored_data_directory_keeps_the_worktree_and_every_other_entry_is_counted() {
        let entries = vec![
            entry("data/", &[]),
            entry(".venv/", &[]),
            entry("notes/todo.md", &[]),
            entry("build/", &[]),
        ];
        assert_eq!(
            Shield::of_ignored(&Read::Got(entries)),
            Some(Shield::IgnoredNotCache {
                count: 3,
                first: "data/".to_owned(),
            })
        );
    }

    #[test]
    fn ignored_entries_that_could_not_be_read_keep_the_worktree() {
        assert_eq!(
            Shield::of_ignored(&Read::Failed),
            Some(Shield::Unknown(Doubt::Fact(Fact::Ignored)))
        );
    }
}
