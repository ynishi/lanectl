//! Which files git tracks in a resource directory, for the reclaim of space.
//!
//! ```text
//!   tracked(at)
//!     `at` is not there                                  ──> Got(0)
//!     no entry named `.git` in `at` or any directory above it ──> Got(0)   no repository holds it
//!     ls-files -z -- . (run in `at`)                     ──> Got(how many entries it printed)
//!     the command could not be run, failed or was late   ──> Failed
//!
//!   every git call
//!       <git> --no-pager --no-optional-locks -c core.fsmonitor=false ls-files -z -- .
//!       the environment of this process without every variable that starts with GIT_,
//!       plus GIT_OPTIONAL_LOCKS=0 and GIT_TERMINAL_PROMPT=0; its own process group; output captured
//! ```
//!
//! # Invariants
//!
//! - **git is started the same way for every call**, with the program it was
//!   given (an absolute path, [`DEFAULT_GIT`] for the daemon) and not one
//!   found on `PATH`, and with no variable of this process that starts with
//!   `GIT_` (a `GIT_DIR` or `GIT_WORK_TREE` that this process was started with
//!   would aim git at another repository). `GIT_OPTIONAL_LOCKS=0` and
//!   `--no-optional-locks` keep git from rewriting the index,
//!   `core.fsmonitor=false` keeps it from starting a daemon, and
//!   `GIT_TERMINAL_PROMPT=0` keeps it from asking for a password.
//! - A command runs under its time limit (`timing.probe_timeout`) and is
//!   killed when it is over or when its future is dropped.
//! - A command that could not be run, failed or was late is [`Read::Failed`]:
//!   the domain then keeps the resource.
//! - The adapter only counts; whether the resource may go is
//!   [`Recoverable::of_tracked`](crate::domain::space::Recoverable::of_tracked)'s.
//! - It is asked only of the resource a reclaim is about to remove, right
//!   before the removal: never of every resource a walk found.
//! - git is started only when a repository may hold the place: a cache
//!   outside every work tree costs no process.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use tokio::process::Command;

use super::tree_names::WORK_TREE_MARK;
use super::workspace_fs::is_absent;
use crate::app::space::GitFacts;
use crate::domain::space::{Location, Read};
use crate::domain::time::Span;

/// The git program the daemon reads with: an absolute path, so the `PATH` the
/// daemon was started with does not choose it.
pub const DEFAULT_GIT: &str = "/usr/bin/git";

/// The arguments that list every file git tracks at or below the directory
/// git runs in, each ended by a NUL.
const TRACKED: [&str; 4] = ["ls-files", "-z", "--", "."];

/// Where a place lies, as far as git is concerned.
enum Standing {
    /// It is not there.
    Gone,
    /// No directory at or above it holds a `.git`.
    Outside,
    /// A directory at or above it holds a `.git`.
    Inside,
}

/// Where `at` lies. Blocks.
fn standing_of(at: &Path) -> io::Result<Standing> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in tracked)"
    match std::fs::symlink_metadata(at) {
        Ok(_) => {}
        Err(error) if is_absent(&error) => return Ok(Standing::Gone),
        Err(error) => return Err(error),
    }
    for dir in at.ancestors() {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in tracked)"
        match std::fs::symlink_metadata(dir.join(WORK_TREE_MARK)) {
            Ok(_) => return Ok(Standing::Inside),
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(Standing::Outside)
}

/// How many entries a NUL-separated listing holds.
fn entries(listing: &str) -> u32 {
    let count = listing
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Which files git tracks in a place, read with one `git` program.
#[derive(Debug, Clone)]
pub struct SpaceGit {
    git: PathBuf,
    read_limit: Duration,
}

impl SpaceGit {
    /// An adapter that starts `git` (an absolute path) and gives each command
    /// `read_limit` (`timing.probe_timeout`).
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
            .process_group(0)
            .kill_on_drop(true);
        command
    }

    /// What a command that has to succeed printed; [`Read::Failed`] when it
    /// could not be started, failed or was late.
    async fn output_of(&self, dir: &Path, args: &[&str]) -> Read<String> {
        let mut command = self.command(dir, args);
        let output: Output = match tokio::time::timeout(self.read_limit, command.output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(error)) => {
                tracing::warn!(dir = %dir.display(), %error, "git could not be started");
                return Read::Failed;
            }
            Err(_) => {
                tracing::warn!(dir = %dir.display(), "git did not finish within its time limit");
                return Read::Failed;
            }
        };
        if !output.status.success() {
            tracing::warn!(
                dir = %dir.display(),
                status = %output.status,
                stderr = %String::from_utf8_lossy(&output.stderr).trim(),
                "git ended badly"
            );
            return Read::Failed;
        }
        Read::Got(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

impl GitFacts for SpaceGit {
    async fn tracked(&self, at: &Location) -> Read<u32> {
        let dir = at.as_path().to_path_buf();
        let standing = match tokio::task::spawn_blocking(move || standing_of(&dir)).await {
            Ok(Ok(standing)) => standing,
            Ok(Err(error)) => {
                tracing::warn!(place = %at, %error, "whether a repository holds a resource could not be read");
                return Read::Failed;
            }
            Err(error) => {
                tracing::warn!(place = %at, %error, "whether a repository holds a resource was not read");
                return Read::Failed;
            }
        };
        match standing {
            Standing::Gone | Standing::Outside => Read::Got(0),
            Standing::Inside => match self.output_of(at.as_path(), &TRACKED).await {
                Read::Got(listing) => Read::Got(entries(&listing)),
                Read::Failed => Read::Failed,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_is_counted_by_its_entries() {
        assert_eq!(entries(""), 0);
        assert_eq!(entries("a\0"), 1);
        assert_eq!(entries("a\0b/c\0"), 2);
    }
}
