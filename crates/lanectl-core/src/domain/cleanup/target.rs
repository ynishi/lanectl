//! What a cleaning looks at: the workspaces it knows, and the one it is
//! thinking of cleaning (rules R-U1 and R-U2).
//!
//! A workspace is (a) a directory a job lanectl ran was recorded in, or (b) a
//! version-control work tree root that lies under a directory the user named
//! (`cleanup.roots`): a directory that directly holds an entry called `.git`.
//! The two are put together, once each, into the [`KnownSet`] of a run; where
//! processes work, which workspaces overlap, which are held together and
//! whether a writer is in one are all answered against it.
//!
//! ```text
//!   Store::workspace_uses ──> [WorkspaceUse { workspace, last_used }]  ─┐
//!   WorkspaceFinder::find(roots) ──> Discovery { found, unreadable } ───┴─ KnownSet::of ──> KnownSet
//!                                                                              │ keys()      the known workspaces
//!                                                                              │ entries()   each with its job time, if any
//!   job time + Places + OutputClockReader ──> Activity ──> CleanTarget { key, activity } ──> plan
//! ```
//!
//! # Invariants
//!
//! - [`KnownSet::of`] is the one place that decides which workspaces are known:
//!   the union of the recorded ones and the discovered ones, each once (the
//!   adapter spells both as the same key for the same directory, so a
//!   workspace with a job and a `.git` is one), in key order. A workspace that
//!   is both keeps the job time of its record.
//! - A [`Discovery`] says what the walk found and what it could not read, and
//!   a directory it could not read is its own list: it is never taken for a
//!   directory with no work tree in it. A directory that could not be read (or
//!   only partly listed) is not searched for work trees and is not itself a
//!   found one, so a work tree in or below it is not a workspace the run knows
//!   through the walk. A workspace known from a job record is known whatever
//!   the walk could read, and is judged on its own.
//! - A discovered workspace has no job time. That is not the same as a job
//!   time of zero: [`Activity::job`](super::Activity::job) is `None` for it.
//! - A [`CleanTarget`] is what [`plan`](super::plan) is given about one
//!   workspace's use: its key and its [`Activity`]. A [`WorkspaceUse`] is only
//!   what the store says of a recorded workspace.

use std::collections::BTreeMap;
use std::fmt;

use super::Activity;
use crate::domain::ids::{InvalidName, WorkspaceKey};
use crate::domain::time::Timestamp;

/// A directory a walk for workspaces starts at, or could not read, as text. It
/// is not empty. The domain does not look into it; that it is absolute is the
/// entry's, and what it leads to is the adapter's.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ScanDir(String);

impl ScanDir {
    /// Wraps a directory path written the same way every time (no trailing
    /// separator).
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when `raw` is empty.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty {
                kind: "directory to look for workspaces in",
            });
        }
        Ok(Self(raw))
    }

    /// The path as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ScanDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// When a recorded workspace was last used by a job, as the store says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceUse {
    /// The workspace.
    pub workspace: WorkspaceKey,
    /// The newest time any job in it was queued, seen waiting, started or
    /// ended.
    pub last_used: Timestamp,
}

/// What the walk of the directories under the roots found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Discovery {
    /// The work tree roots found, as keys.
    pub found: Vec<WorkspaceKey>,
    /// The directories that could not be read: they were not searched for work
    /// trees, so what is in them is not known.
    pub unreadable: Vec<ScanDir>,
}

/// One known workspace, with the time of its last job when it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownWorkspace {
    /// The workspace.
    pub key: WorkspaceKey,
    /// The newest time of a job recorded in it; `None` for a workspace that
    /// was only discovered.
    pub job: Option<Timestamp>,
}

/// The workspaces one run knows: the recorded ones and the discovered ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownSet(BTreeMap<WorkspaceKey, Option<Timestamp>>);

impl KnownSet {
    /// The union of the recorded workspaces `uses` and the discovered ones,
    /// each once. This is the one place that decides it.
    pub fn of(uses: &[WorkspaceUse], discovery: &Discovery) -> Self {
        let mut known: BTreeMap<WorkspaceKey, Option<Timestamp>> = BTreeMap::new();
        for found in &discovery.found {
            known.entry(found.clone()).or_insert(None);
        }
        for used in uses {
            known.insert(used.workspace.clone(), Some(used.last_used));
        }
        Self(known)
    }

    /// The known workspaces, in key order.
    pub fn keys(&self) -> Vec<WorkspaceKey> {
        self.0.keys().cloned().collect()
    }

    /// Each known workspace with its job time, in key order.
    pub fn entries(&self) -> Vec<KnownWorkspace> {
        self.0
            .iter()
            .map(|(key, job)| KnownWorkspace {
                key: key.clone(),
                job: *job,
            })
            .collect()
    }

    /// The job time of `key`: `None` when it is not known, and `Some(None)`
    /// when it is known and has no job.
    pub fn job_of(&self, key: &WorkspaceKey) -> Option<Option<Timestamp>> {
        self.0.get(key).copied()
    }

    /// How many workspaces are known.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether none is.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A workspace and what is known of its use: what [`plan`](super::plan)
/// decides on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanTarget {
    /// The workspace.
    pub key: WorkspaceKey,
    /// The clues to when it was last used.
    pub activity: Activity,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::at;

    fn key(raw: &str) -> WorkspaceKey {
        WorkspaceKey::new(raw).unwrap()
    }

    fn used(raw: &str, secs: i64) -> WorkspaceUse {
        WorkspaceUse {
            workspace: key(raw),
            last_used: at(secs),
        }
    }

    fn discovery(found: &[&str]) -> Discovery {
        Discovery {
            found: found.iter().map(|raw| key(raw)).collect(),
            unreadable: Vec::new(),
        }
    }

    #[test]
    fn a_scan_dir_is_text_that_is_not_empty() {
        assert!(ScanDir::new("").is_err());
        let dir = ScanDir::new("/work/projects").unwrap();
        assert_eq!(dir.as_str(), "/work/projects");
        assert_eq!(dir.to_string(), "/work/projects");
    }

    #[test]
    fn the_known_set_is_the_recorded_and_the_discovered_workspaces_once_each_in_key_order() {
        let uses = [used("/w/b", 20), used("/w/a", 10)];
        let found = discovery(&["/w/c", "/w/a", "/w/c"]);
        let known = KnownSet::of(&uses, &found);
        assert_eq!(known.keys(), [key("/w/a"), key("/w/b"), key("/w/c")]);
        assert_eq!(known.len(), 3);
        assert!(!known.is_empty());
    }

    #[test]
    fn a_workspace_that_is_recorded_and_discovered_keeps_the_time_of_its_job() {
        let known = KnownSet::of(&[used("/w/a", 10)], &discovery(&["/w/a", "/w/d"]));
        let jobs: Vec<_> = known
            .entries()
            .into_iter()
            .map(|entry| (entry.key.to_string(), entry.job))
            .collect();
        assert_eq!(
            jobs,
            [("/w/a".to_owned(), Some(at(10))), ("/w/d".to_owned(), None)]
        );
        assert_eq!(known.job_of(&key("/w/a")), Some(Some(at(10))));
        assert_eq!(known.job_of(&key("/w/d")), Some(None));
        assert_eq!(known.job_of(&key("/w/z")), None);
    }

    #[test]
    fn without_roots_the_known_set_is_what_the_store_says() {
        let known = KnownSet::of(&[used("/w/a", 1)], &Discovery::default());
        assert_eq!(known.keys(), [key("/w/a")]);
        assert!(KnownSet::of(&[], &Discovery::default()).is_empty());
    }
}
