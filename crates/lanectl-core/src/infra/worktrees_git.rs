//! The worktrees port on this machine: the `git` program the settings name,
//! and a few files of git's own records.
//!
//! ```text
//!   every git call
//!       <worktrees.git> --no-pager --no-optional-locks -c core.fsmonitor=false <command ..>
//!       the environment of this process without every variable that starts with GIT_,
//!       plus GIT_OPTIONAL_LOCKS=0 and GIT_TERMINAL_PROMPT=0; its own process group; output captured
//!
//!   list(repo)      rev-parse --path-format=absolute --git-common-dir     ──> Listing.repo (a key)
//!                   worktree list --porcelain                              ──> Listed::{Keyed | Unkeyed}
//!   facts(..)       status --porcelain=v1 --untracked-files=all --ignore-submodules=none ──> Changes
//!                   rev-list --count HEAD --not --remotes                  ──> unpushed
//!                   rev-list --count HEAD --not --branches --tags --remotes ──> unreferenced
//!                   merge-base --is-ancestor HEAD refs/heads/<main>        ──> Merged (0 yes, 1 no, else Failed)
//!                   log -1 --format=%ct HEAD                               ──> commit_at
//!                   rev-parse --path-format=absolute --git-dir             ──> where git keeps the worktree's records
//!                   files: the directory's creation time (else the time of `gitdir`), `HEAD`, `logs/HEAD`,
//!                          the markers of an operation in progress, `.gitmodules`
//!   ignored(..)     status --porcelain=v1 -z --ignored=traditional --untracked-files=normal
//!                                                                          ──> the `!!` entries (a directory ignored
//!                                                                              as a whole is one entry, ending in `/`)
//!                   files: beside each entry, the marker CacheKind::marker_for names (Cargo.toml, package.json, ..)
//!   remove(..)      worktree remove <path>        no force, no time limit, awaited, not stopped when dropped
//! ```
//!
//! # Invariants
//!
//! - **git is started the same way for every call**, with the program of
//!   `worktrees.git` and not one found on `PATH`, and with no variable of this
//!   process that starts with `GIT_` (a `GIT_DIR` or `GIT_WORK_TREE` that this
//!   process was started with would aim git at another repository).
//!   `GIT_OPTIONAL_LOCKS=0` and `--no-optional-locks` keep `status` from
//!   rewriting the index, `core.fsmonitor=false` keeps it from starting a
//!   daemon, and `GIT_TERMINAL_PROMPT=0` keeps it from asking for a password.
//! - A read command runs under `timing.probe_timeout` and is killed when it is
//!   over. A command that fails, is over its time, or prints what is not
//!   understood makes that one fact [`Read::Failed`]; the other facts are read
//!   as they would be. Nothing is guessed: a failed read is never a zero, a
//!   `false` or "none".
//! - The adapter judges nothing. It does not say whether a worktree may be
//!   removed; it says what it read.
//! - `remove` is `git worktree remove <path>` with no `--force`, so git refuses
//!   a worktree with changes, a lock or a submodule, and says so. It has no
//!   time limit, because a worktree with gigabytes of ignored build output
//!   takes long and a removal cut off leaves half a worktree; its child is not
//!   killed when the future is dropped (the daemon stopping included), and it
//!   leads a process group of its own, so a Ctrl-C at a terminal does not
//!   reach it.
//! - Keys are made the way the workspace inspector makes them
//!   (`workspace_fs::key_of`). A worktree whose path cannot be made a key, or
//!   whose branch is not a valid name, is [`Listed::Unkeyed`].
//! - A fact read from a file distinguishes a file that is not there (the
//!   reflog of a repository that keeps none) from one that could not be
//!   looked at.
//!
//! # Errors
//!
//! [`WorktreesError`] when git could not list the worktrees or answered in a
//! shape that is not understood; [`RemoveError`] when git could not be started
//! or refused.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use thiserror::Error;
use tokio::process::Command;

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use super::workspace_fs::key_of;
use crate::app::ports::{Listing, RemoveError, Worktrees, WorktreesError};
use crate::domain::time::{Span, Timestamp};
use crate::domain::worktree::{
    BranchName, BranchRef, Changes, Listed, Merged, OperationKind, Read, RepoPath, WorktreeFacts,
    WorktreeSeen,
};
use crate::domain::worktree::{CacheKind, IgnoredEntry};

/// The files in a worktree's git directory that say an operation is in
/// progress, with the operation each one is.
const OPERATION_MARKERS: [(&str, OperationKind); 8] = [
    ("MERGE_HEAD", OperationKind::Merge),
    ("CHERRY_PICK_HEAD", OperationKind::CherryPick),
    ("REVERT_HEAD", OperationKind::Revert),
    ("REBASE_HEAD", OperationKind::Rebase),
    ("rebase-merge", OperationKind::Rebase),
    ("rebase-apply", OperationKind::Rebase),
    ("BISECT_LOG", OperationKind::Bisect),
    ("sequencer", OperationKind::Sequencer),
];

/// Why one read of git did not give an answer. It stays inside this module:
/// the port's answer for a failed read is [`Read::Failed`].
#[derive(Debug, Error)]
enum GitFailure {
    #[error("git could not be started")]
    Start(#[source] io::Error),
    #[error("git did not finish within its time limit")]
    Late,
    #[error("git ended with {0}: {1}")]
    Ended(String, String),
    #[error("the output of git is not understood: {0:?}")]
    Output(String),
}

/// Lists, reads and removes git worktrees with the `git` of the settings.
#[derive(Debug, Clone)]
pub struct GitWorktrees {
    git: PathBuf,
    read_limit: Duration,
}

impl GitWorktrees {
    /// An adapter that starts `git` (an absolute path) and gives each read
    /// command `read_limit` (`timing.probe_timeout`).
    pub fn new(git: PathBuf, read_limit: Span) -> Self {
        Self {
            git,
            read_limit: Duration::from_micros(read_limit.as_micros()),
        }
    }

    /// The command for `args` in `dir`, started as the module doc says.
    fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(&self.git);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "--no-pager",
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
            ])
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        command
    }

    /// Runs a read command under the time limit. The child is killed when the
    /// limit passes or the future is dropped.
    async fn read(&self, dir: &Path, args: &[&str]) -> Result<Output, GitFailure> {
        let mut command = self.command(dir, args);
        command.kill_on_drop(true);
        match tokio::time::timeout(self.read_limit, command.output()).await {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(error)) => Err(GitFailure::Start(error)),
            Err(_) => Err(GitFailure::Late),
        }
    }

    /// Runs a read command that has to succeed, and gives its output as text.
    async fn text(&self, dir: &Path, args: &[&str]) -> Result<String, GitFailure> {
        let output = self.read(dir, args).await?;
        if !output.status.success() {
            return Err(ended(&output));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    async fn changes(&self, dir: &Path) -> Read<Changes> {
        let args = [
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ];
        match self.text(dir, &args).await {
            Ok(text) if text.is_empty() => Read::Got(Changes::Clean),
            Ok(_) => Read::Got(Changes::Dirty),
            Err(_) => Read::Failed,
        }
    }

    /// The count a `rev-list --count` prints.
    async fn count(&self, dir: &Path, args: &[&str]) -> Read<u32> {
        match self.text(dir, args).await {
            Ok(text) => text.trim().parse::<u32>().map_or(Read::Failed, Read::Got),
            Err(_) => Read::Failed,
        }
    }

    async fn merged(&self, dir: &Path, main: Option<&BranchName>) -> Read<Merged> {
        let Some(main) = main else {
            return Read::Failed;
        };
        let target = format!("refs/heads/{main}");
        let args = ["merge-base", "--is-ancestor", "HEAD", target.as_str()];
        match self.read(dir, &args).await {
            Ok(output) => match output.status.code() {
                Some(0) => Read::Got(Merged::Yes),
                Some(1) => Read::Got(Merged::No),
                _ => Read::Failed,
            },
            Err(_) => Read::Failed,
        }
    }

    async fn commit_at(&self, dir: &Path) -> Read<Timestamp> {
        match self.text(dir, &["log", "-1", "--format=%ct", "HEAD"]).await {
            Ok(text) => text
                .trim()
                .parse::<i64>()
                .ok()
                .and_then(|secs| secs.checked_mul(1_000_000))
                .map_or(Read::Failed, |micros| {
                    Read::Got(Timestamp::from_micros(micros))
                }),
            Err(_) => Read::Failed,
        }
    }

    /// The directory git keeps the records of the worktree in.
    async fn git_dir(&self, dir: &Path) -> Option<PathBuf> {
        let args = ["rev-parse", "--path-format=absolute", "--git-dir"];
        let text = self.text(dir, &args).await.ok()?;
        let line = text.lines().next()?.trim();
        (!line.is_empty()).then(|| PathBuf::from(line))
    }

    /// What a read command that has to succeed printed, for another adapter
    /// that reads git the same way (the files git tracks in a resource, for
    /// the reclaim of space); [`Read::Failed`] when it could not be run,
    /// failed or was late.
    pub(super) async fn output_of(&self, dir: &Path, args: &[&str]) -> Read<String> {
        self.text(dir, args).await.map_or(Read::Failed, Read::Got)
    }
}

/// What a command that ended unsuccessfully said.
fn ended(output: &Output) -> GitFailure {
    GitFailure::Ended(
        output.status.to_string(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )
}

/// One block of `git worktree list --porcelain`.
#[derive(Debug, Default)]
struct Entry {
    path: String,
    head: String,
    branch: Option<String>,
    locked: bool,
    prunable: bool,
}

/// The blocks of the porcelain output, in order. A block that does not begin
/// with a `worktree` line is not understood.
fn entries(text: &str) -> Result<Vec<Entry>, GitFailure> {
    let mut found: Vec<Entry> = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        if word == "worktree" {
            found.push(Entry {
                path: rest.to_owned(),
                ..Entry::default()
            });
            continue;
        }
        let Some(entry) = found.last_mut() else {
            return Err(GitFailure::Output(line.to_owned()));
        };
        match word {
            "HEAD" => entry.head = rest.to_owned(),
            "branch" => entry.branch = Some(rest.to_owned()),
            "locked" => entry.locked = true,
            "prunable" => entry.prunable = true,
            // `detached` and `bare` need nothing: no branch is a detached
            // HEAD here. Words a later git adds are not needed either.
            _ => {}
        }
    }
    Ok(found)
}

/// One entry as the port gives it: with a key, or without one.
fn listed(entry: Entry, main: bool) -> Listed {
    let unkeyed = |entry: &Entry| Listed::Unkeyed {
        shown: entry.path.clone(),
        // git's own words about it are carried, so a worktree whose directory
        // is gone is told as prunable and not as one with no key.
        prunable: entry.prunable,
        locked: entry.locked,
    };
    let branch = match &entry.branch {
        None => BranchRef::Detached,
        Some(reference) => {
            let Some(name) = reference.strip_prefix("refs/heads/") else {
                return unkeyed(&entry);
            };
            match BranchName::new(name) {
                Ok(name) => BranchRef::Branch(name),
                Err(_) => return unkeyed(&entry),
            }
        }
    };
    match key_of(Path::new(&entry.path)) {
        Ok(key) => Listed::Keyed(WorktreeSeen {
            key,
            shown: entry.path,
            head: entry.head,
            branch,
            main,
            locked: entry.locked,
            prunable: entry.prunable,
        }),
        Err(_) => unkeyed(&entry),
    }
}

/// A time of the file system as a timestamp; `None` for one before the epoch.
fn stamp(time: SystemTime) -> Option<Timestamp> {
    let micros = time.duration_since(UNIX_EPOCH).ok()?.as_micros();
    i64::try_from(micros).ok().map(Timestamp::from_micros)
}

/// The modification time of the file at `path`.
fn modified(path: &Path) -> io::Result<Option<Timestamp>> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in facts)"
    let time = std::fs::metadata(path)?.modified()?;
    Ok(stamp(time))
}

/// What is read from files, in one pass on the blocking pool.
struct FileFacts {
    born: Read<Timestamp>,
    head_at: Read<Timestamp>,
    reflog_at: Read<Option<Timestamp>>,
    operation: Read<Option<OperationKind>>,
    submodules: Read<bool>,
}

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Whether the entry at `path` exists: `Ok(false)` when it is not there.
fn exists(path: &Path) -> io::Result<bool> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in facts)"
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_missing(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// The operation in progress, by the markers in `git_dir`. A marker that is
/// there wins over one that could not be looked at.
fn operation_in(git_dir: &Path) -> Read<Option<OperationKind>> {
    let mut failed = false;
    for (name, kind) in OPERATION_MARKERS {
        match exists(&git_dir.join(name)) {
            Ok(true) => return Read::Got(Some(kind)),
            Ok(false) => {}
            Err(_) => failed = true,
        }
    }
    if failed {
        Read::Failed
    } else {
        Read::Got(None)
    }
}

/// When the worktree's directory was made: its creation time, or, on a file
/// system that keeps none, the time of the `gitdir` file git wrote for it.
fn born_of(root: &Path, git_dir: Option<&Path>) -> Read<Timestamp> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in facts)"
    let created = std::fs::metadata(root).and_then(|meta| meta.created());
    if let Some(at) = created.ok().and_then(stamp) {
        return Read::Got(at);
    }
    let Some(git_dir) = git_dir else {
        return Read::Failed;
    };
    match modified(&git_dir.join("gitdir")) {
        Ok(Some(at)) => Read::Got(at),
        Ok(None) | Err(_) => Read::Failed,
    }
}

fn read_files(root: &Path, git_dir: Option<&Path>) -> FileFacts {
    let submodules = match exists(&root.join(".gitmodules")) {
        Ok(found) => Read::Got(found),
        Err(_) => Read::Failed,
    };
    let Some(git_dir) = git_dir else {
        return FileFacts {
            born: born_of(root, None),
            head_at: Read::Failed,
            reflog_at: Read::Failed,
            operation: Read::Failed,
            submodules,
        };
    };
    let head_at = match modified(&git_dir.join("HEAD")) {
        Ok(Some(at)) => Read::Got(at),
        Ok(None) | Err(_) => Read::Failed,
    };
    let reflog_at = match modified(&git_dir.join("logs").join("HEAD")) {
        Ok(at) => Read::Got(at),
        Err(error) if is_missing(&error) => Read::Got(None),
        Err(_) => Read::Failed,
    };
    FileFacts {
        born: born_of(root, Some(git_dir)),
        head_at,
        reflog_at,
        operation: operation_in(git_dir),
        submodules,
    }
}

/// The paths `git status --porcelain=v1 -z` marks as ignored (`!!`), as
/// bytes; `None` when the output is not understood. The second path of a
/// rename or a copy is skipped.
fn ignored_paths(output: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut found = Vec::new();
    let mut fields = output.split(|byte| *byte == 0);
    while let Some(field) = fields.next() {
        // The output ends with a NUL, which leaves one empty field.
        if field.is_empty() {
            continue;
        }
        let (Some(status), Some(b' '), Some(path)) =
            (field.get(..2), field.get(2).copied(), field.get(3..))
        else {
            return None;
        };
        if path.is_empty() {
            return None;
        }
        match status {
            b"!!" => found.push(path.to_vec()),
            [b'R' | b'C', _] | [_, b'R' | b'C'] => {
                fields.next()?;
            }
            _ => {}
        }
    }
    Some(found)
}

/// Each ignored path as an entry, with the marker its kind needs (as
/// [`CacheKind::marker_for`] names it) looked for in the directory that
/// holds it. A marker that could not be looked at fails the whole answer.
fn ignored_entries(root: &Path, paths: Vec<Vec<u8>>) -> Read<Vec<IgnoredEntry>> {
    let mut entries = Vec::with_capacity(paths.len());
    for raw in paths {
        let path = String::from_utf8_lossy(&raw).into_owned();
        let mut beside = Vec::new();
        if let Some(marker) = CacheKind::marker_for(&path) {
            let relative = Path::new(OsStr::from_bytes(&raw));
            let holder = relative
                .parent()
                .map_or_else(|| root.to_path_buf(), |parent| root.join(parent));
            let mut found = false;
            for name in marker.file_names() {
                match exists(&holder.join(name)) {
                    Ok(true) => {
                        found = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(_) => return Read::Failed,
                }
            }
            if found {
                beside.push(marker);
            }
        }
        entries.push(IgnoredEntry { path, beside });
    }
    Read::Got(entries)
}

/// What `remove` could not do, as the port says it.
fn refused(path: &str, output: &Output) -> RemoveError {
    RemoveError::Refused {
        path: path.to_owned(),
        said: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    }
}

impl Worktrees for GitWorktrees {
    fn list(
        &self,
        repo: &RepoPath,
    ) -> impl Future<Output = Result<Listing, WorktreesError>> + Send {
        let repo = repo.clone();
        async move {
            let failed = |source: GitFailure| WorktreesError::List {
                repo: repo.clone(),
                source: Box::new(source),
            };
            let common = self
                .text(
                    repo.as_path(),
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                )
                .await
                .map_err(failed)?;
            let common = common.trim().to_owned();
            let text = self
                .text(repo.as_path(), &["worktree", "list", "--porcelain"])
                .await
                .map_err(failed)?;
            let entries = entries(&text).map_err(|source| WorktreesError::Unreadable {
                repo: repo.clone(),
                source: Box::new(source),
            })?;
            let at = repo.clone();
            let made = tokio::task::spawn_blocking(move || {
                let key = key_of(Path::new(&common));
                let worktrees: Vec<Listed> = entries
                    .into_iter()
                    .enumerate()
                    .map(|(index, entry)| listed(entry, index == 0))
                    .collect();
                (key, worktrees)
            })
            .await
            .map_err(|error| WorktreesError::List {
                repo: at.clone(),
                source: Box::new(error),
            })?;
            let (key, worktrees) = made;
            let key = key.map_err(|error| WorktreesError::Unreadable {
                repo: at,
                source: Box::new(error),
            })?;
            Ok(Listing {
                repo: key,
                entries: worktrees,
            })
        }
    }

    fn facts(
        &self,
        _repo: &RepoPath,
        seen: &WorktreeSeen,
        main: Option<&BranchName>,
    ) -> impl Future<Output = WorktreeFacts> + Send {
        let root = PathBuf::from(seen.key.as_str());
        let main = main.cloned();
        async move {
            let dir = root.as_path();
            let (changes, unpushed, unreferenced, merged, commit_at, git_dir) = tokio::join!(
                self.changes(dir),
                self.count(dir, &["rev-list", "--count", "HEAD", "--not", "--remotes"]),
                self.count(
                    dir,
                    &[
                        "rev-list",
                        "--count",
                        "HEAD",
                        "--not",
                        "--branches",
                        "--tags",
                        "--remotes"
                    ]
                ),
                self.merged(dir, main.as_ref()),
                self.commit_at(dir),
                self.git_dir(dir),
            );
            let files = {
                let root = root.clone();
                tokio::task::spawn_blocking(move || read_files(&root, git_dir.as_deref())).await
            };
            // A pass that did not finish read nothing: every file fact failed.
            let files = files.unwrap_or(FileFacts {
                born: Read::Failed,
                head_at: Read::Failed,
                reflog_at: Read::Failed,
                operation: Read::Failed,
                submodules: Read::Failed,
            });
            WorktreeFacts {
                born: files.born,
                changes,
                unpushed,
                unreferenced,
                merged,
                operation: files.operation,
                submodules: files.submodules,
                commit_at,
                head_at: files.head_at,
                reflog_at: files.reflog_at,
            }
        }
    }

    fn ignored(
        &self,
        _repo: &RepoPath,
        seen: &WorktreeSeen,
    ) -> impl Future<Output = Read<Vec<IgnoredEntry>>> + Send {
        let root = PathBuf::from(seen.key.as_str());
        async move {
            // `--untracked-files=normal` against a setting that hides
            // untracked files, which would hide the ignored ones too.
            let args = [
                "status",
                "--porcelain=v1",
                "-z",
                "--ignored=traditional",
                "--untracked-files=normal",
            ];
            let output = match self.read(&root, &args).await {
                Ok(output) if output.status.success() => output,
                Ok(_) | Err(_) => return Read::Failed,
            };
            let Some(paths) = ignored_paths(&output.stdout) else {
                return Read::Failed;
            };
            if paths.is_empty() {
                return Read::Got(Vec::new());
            }
            tokio::task::spawn_blocking(move || ignored_entries(&root, paths))
                .await
                .unwrap_or(Read::Failed)
        }
    }

    fn remove(
        &self,
        repo: &RepoPath,
        seen: &WorktreeSeen,
    ) -> impl Future<Output = Result<(), RemoveError>> + Send {
        let path = seen.key.as_str().to_owned();
        let mut command = self.command(repo.as_path(), &["worktree", "remove", path.as_str()]);
        // Not stopped when the future is dropped, and not given a time limit:
        // a removal that is cut off leaves half a worktree.
        command.kill_on_drop(false);
        async move {
            // Waited for on a task of its own: a caller that drops this future
            // (the daemon giving up) leaves the task, and with it the readers
            // of git's output, running, so git is not cut off by a pipe that
            // was closed under it.
            let task = tokio::spawn(async move { command.output().await });
            let output = task
                .await
                .unwrap_or_else(|error| Err(io::Error::other(error)))
                .map_err(|error| RemoveError::Start {
                    path: path.clone(),
                    source: Box::new(error),
                })?;
            if output.status.success() {
                Ok(())
            } else {
                Err(refused(&path, &output))
            }
        }
    }
}
