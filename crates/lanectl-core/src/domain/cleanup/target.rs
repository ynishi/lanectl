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
//!   WorkspaceFinder::find(roots) ──> Discovery { found, unreadable, roots } ─┴─ KnownSet::of ──> KnownSet
//!                                                                              │ keys()      the known workspaces
//!                                                                              │ entries()   each with its job time, if any
//!   Discovery::accounting_for(roots asked) ──> every root asked has a RootWalk (Walked | Unreadable)
//!   Discovery::reach(key) ──> Inside | OutsideRoots | RootUnreadable   whether the cleaning looks into it at all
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
//! - [`Discovery::reach`] is the one place that decides which known
//!   workspaces a cleaning looks into. When roots were walked, a workspace at
//!   or under none of them ([`Reach::OutsideRoots`]) is not looked into: a job
//!   run in the home directory must not make the cleaning walk the home. It
//!   stays known, so a sweep still holds it and a process in it still counts.
//!   With no walk made (no root set), every known workspace is looked into.
//!   A workspace under a root the walk could not go through (a
//!   [`RootWalk::Unreadable`], a walked root that is in
//!   [`Discovery::unreadable`] after all, or a root the walk was silent about,
//!   which [`Discovery::accounting_for`] adds as unreadable) is
//!   [`Reach::RootUnreadable`], never [`Reach::OutsideRoots`]: that it lies
//!   outside the roots is not known, so the report does not say it. It is not
//!   looked into either. A root is compared both as the settings wrote it and
//!   as the walk spelt it (canonical, the way a key is spelt), so `/var/w` and
//!   `/private/var/w` are one root.
//! - A discovered workspace has no job time. That is not the same as a job
//!   time of zero: [`Activity::job`](super::Activity::job) is `None` for it.
//! - A [`CleanTarget`] is what [`plan`](super::plan) is given about one
//!   workspace's use: its key and its [`Activity`]. A [`WorkspaceUse`] is only
//!   what the store says of a recorded workspace.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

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
    /// What became of each root the walk was asked to go through.
    pub roots: WalkedRoots,
}

/// What became of the roots of a walk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum WalkedRoots {
    /// No walk was made: no root is set, or the mode looks at nothing.
    #[default]
    NotWalked,
    /// A walk was made: one entry for each root it was asked to go through.
    Walked(Vec<RootWalk>),
}

/// One root of a walk: as the settings wrote it, and as the adapter spells a
/// workspace key (canonical) when that could be made, so a key can be compared
/// with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootWalk {
    /// The walk went through it.
    Walked {
        /// The root as the settings wrote it.
        written: ScanDir,
        /// The root, canonical.
        canonical: WorkspaceKey,
    },
    /// The walk could not go through it (it is not there, is not a directory,
    /// could not be listed, or where it leads could not be told): what is
    /// under it is not known.
    Unreadable {
        /// The root as the settings wrote it.
        written: ScanDir,
        /// The root, canonical, when that could be made.
        canonical: Option<WorkspaceKey>,
    },
}

impl RootWalk {
    /// The root as the settings wrote it.
    pub fn written(&self) -> &ScanDir {
        match self {
            Self::Walked { written, .. } | Self::Unreadable { written, .. } => written,
        }
    }

    /// The spellings `workspace` is compared with: as written, and canonical.
    fn spellings(&self) -> [Option<&str>; 2] {
        match self {
            Self::Walked { written, canonical } => {
                [Some(written.as_str()), Some(canonical.as_str())]
            }
            Self::Unreadable { written, canonical } => [
                Some(written.as_str()),
                canonical.as_ref().map(WorkspaceKey::as_str),
            ],
        }
    }

    /// Whether `path` is at or under this root, by path components.
    fn holds(&self, path: &Path) -> bool {
        self.spellings()
            .into_iter()
            .flatten()
            .any(|root| path.starts_with(Path::new(root)))
    }
}

/// Whether a cleaning looks into a known workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// It does: it is at or under a root that was walked, or no root was.
    Inside,
    /// It does not: roots were walked and it is at or under none of them. A
    /// workspace a job was run in elsewhere (the home directory, say) is
    /// left alone.
    OutsideRoots,
    /// It does not: it is under a root the walk could not go through, so
    /// whether it belongs to the roots, and what is around it, is not known.
    /// It is not called outside the roots: it may well be inside them.
    RootUnreadable,
}

impl Discovery {
    /// Whether a cleaning looks into `workspace`. This is the one place that
    /// decides it. The key and the roots are compared by path components, so
    /// `/work2` is not under `/work`; with no walk made, every known workspace
    /// is looked into. A root counts as walked only when the walk says so and
    /// neither spelling of it is in [`Discovery::unreadable`]; a workspace
    /// under a walked root is looked into even if another root it lies under
    /// could not be walked.
    pub fn reach(&self, workspace: &WorkspaceKey) -> Reach {
        let WalkedRoots::Walked(roots) = &self.roots else {
            return Reach::Inside;
        };
        let path = Path::new(workspace.as_str());
        let mut under_unreadable = false;
        for root in roots.iter().filter(|root| root.holds(path)) {
            match root {
                RootWalk::Walked { .. } if !self.unreadable_root(root) => return Reach::Inside,
                RootWalk::Walked { .. } | RootWalk::Unreadable { .. } => under_unreadable = true,
            }
        }
        if under_unreadable {
            Reach::RootUnreadable
        } else {
            Reach::OutsideRoots
        }
    }

    /// Whether either spelling of `root` is among the directories that could
    /// not be read.
    fn unreadable_root(&self, root: &RootWalk) -> bool {
        root.spellings()
            .into_iter()
            .flatten()
            .any(|spelt| self.unreadable.iter().any(|dir| dir.as_str() == spelt))
    }

    /// The discovery of a walk asked to go through `asked`, with every root of
    /// `asked` the walk did not account for added as one it could not go
    /// through, and named as unreadable: a root the walk is silent about is
    /// not known to have been walked. With nothing asked it is as it was.
    #[must_use]
    pub fn accounting_for(mut self, asked: &[ScanDir]) -> Self {
        if asked.is_empty() {
            return self;
        }
        let mut roots = match std::mem::take(&mut self.roots) {
            WalkedRoots::Walked(roots) => roots,
            WalkedRoots::NotWalked => Vec::new(),
        };
        for written in asked {
            if roots.iter().any(|root| root.written() == written) {
                continue;
            }
            if !self.unreadable.contains(written) {
                self.unreadable.push(written.clone());
            }
            roots.push(RootWalk::Unreadable {
                written: written.clone(),
                canonical: None,
            });
        }
        self.roots = WalkedRoots::Walked(roots);
        self
    }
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
            roots: WalkedRoots::NotWalked,
        }
    }

    fn dir(raw: &str) -> ScanDir {
        ScanDir::new(raw).unwrap()
    }

    fn walked(roots: &[&str]) -> Discovery {
        Discovery {
            roots: WalkedRoots::Walked(
                roots
                    .iter()
                    .map(|raw| RootWalk::Walked {
                        written: dir(raw),
                        canonical: key(raw),
                    })
                    .collect(),
            ),
            ..Discovery::default()
        }
    }

    #[test]
    fn a_workspace_under_a_root_that_could_not_be_walked_is_not_called_outside_the_roots() {
        let mut found = walked(&["/w"]);
        let WalkedRoots::Walked(roots) = &mut found.roots else {
            panic!("walked");
        };
        roots.push(RootWalk::Unreadable {
            written: dir("/gone"),
            canonical: None,
        });
        found.unreadable.push(dir("/gone"));
        assert_eq!(found.reach(&key("/gone/a")), Reach::RootUnreadable);
        assert_eq!(found.reach(&key("/w/a")), Reach::Inside);
        assert_eq!(found.reach(&key("/home/me")), Reach::OutsideRoots);
    }

    #[test]
    fn a_walked_root_that_is_unreadable_after_all_does_not_make_a_workspace_inside() {
        let mut found = walked(&["/w", "/w/deep"]);
        found.unreadable.push(dir("/w"));
        assert_eq!(found.reach(&key("/w/a")), Reach::RootUnreadable);
        assert_eq!(
            found.reach(&key("/w/deep/a")),
            Reach::Inside,
            "another root it lies under was walked"
        );
    }

    #[test]
    fn a_root_the_walk_was_silent_about_is_added_as_one_it_could_not_go_through() {
        let asked = [dir("/w"), dir("/v")];
        let found = walked(&["/w"]).accounting_for(&asked);
        assert_eq!(found.unreadable, [dir("/v")]);
        assert_eq!(found.reach(&key("/v/a")), Reach::RootUnreadable);
        assert_eq!(found.reach(&key("/w/a")), Reach::Inside);
        let silent = Discovery::default().accounting_for(&asked);
        assert_eq!(silent.reach(&key("/w/a")), Reach::RootUnreadable);
        assert_eq!(
            Discovery::default().accounting_for(&[]).roots,
            WalkedRoots::NotWalked
        );
    }

    #[test]
    fn a_root_is_compared_as_written_and_as_canonical() {
        let found = Discovery {
            roots: WalkedRoots::Walked(vec![RootWalk::Walked {
                written: dir("/var/w"),
                canonical: key("/private/var/w"),
            }]),
            ..Discovery::default()
        };
        assert_eq!(found.reach(&key("/private/var/w/a")), Reach::Inside);
        assert_eq!(found.reach(&key("/var/w/a")), Reach::Inside);
    }

    #[test]
    fn with_roots_walked_a_workspace_at_or_under_one_is_looked_into_and_any_other_is_not() {
        let found = walked(&["/w", "/srv/projects"]);
        for inside in ["/w", "/w/a", "/srv/projects/x/y"] {
            assert_eq!(found.reach(&key(inside)), Reach::Inside, "{inside}");
        }
        for outside in ["/home/me", "/w2/a", "/srv", "/"] {
            assert_eq!(found.reach(&key(outside)), Reach::OutsideRoots, "{outside}");
        }
    }

    #[test]
    fn with_no_root_walked_every_workspace_is_looked_into_and_with_every_root_unreadable_none() {
        assert_eq!(Discovery::default().reach(&key("/home/me")), Reach::Inside);
        assert_eq!(walked(&[]).reach(&key("/w/a")), Reach::OutsideRoots);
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
