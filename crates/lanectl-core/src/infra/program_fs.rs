//! The program files port over the file system: what an executable looks like,
//! and which one this process runs.
//!
//! ```text
//!   mark(shown)  ── metadata of the file, on the blocking pool ──┬─ there ──────> Mark::Read("<size>:<modified, nanoseconds since the epoch>")
//!                                                                ├─ not there ──> Mark::Missing
//!                                                                └─ anything else > Mark::Unread   (a line in the log says why)
//!   here()       ── the path of the running executable ──> ProgramSeen { shown, mark(shown) }
//! ```
//!
//! # Invariants
//!
//! - It looks and writes nothing. The mark is the size and the time of the last
//!   change of the file the path reaches (a link is followed), so a file that is
//!   replaced by another with the same size in the same instant is not told
//!   from the old one. How the mark is made is this file's and nothing else's:
//!   the use cases compare marks and do not read them.
//! - A file that is not there is [`Mark::Missing`]. Every other failure to look
//!   at it (a directory that cannot be entered, a time the platform does not
//!   say, a thread that failed) is [`Mark::Unread`], and the reason goes to the
//!   log at the place it is known: the mark has no room for it.
//! - The path of the running program is shown as text. One that is not text is
//!   an error, not a lossy spelling that would name another file.
//!
//! # Errors
//!
//! [`ProgramError::Here`]: the path of the running executable is not known, or
//! is not text.

use std::io;
use std::time::UNIX_EPOCH;

use thiserror::Error;

use crate::app::ports::{ProgramError, ProgramFiles};
use crate::domain::watch::{Mark, ProgramSeen};

/// Looks at the executables of this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct FsPrograms;

/// The path of the running program is not text.
#[derive(Debug, Error)]
#[error("the path of the running program is not text: {shown}")]
struct NotText {
    shown: String,
}

/// The mark of the file at `path`.
fn mark_of(path: &str) -> Mark {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking)"
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Mark::Missing,
        Err(error) => {
            tracing::warn!(path, %error, "the program file could not be looked at");
            return Mark::Unread;
        }
    };
    let modified = metadata
        .modified()
        .map_err(|error| error.to_string())
        .and_then(|time| {
            time.duration_since(UNIX_EPOCH)
                .map_err(|error| error.to_string())
        });
    match modified {
        Ok(since) => Mark::Read(format!("{}:{}", metadata.len(), since.as_nanos())),
        Err(error) => {
            tracing::warn!(path, %error, "the time the program file was changed could not be read");
            Mark::Unread
        }
    }
}

impl ProgramFiles for FsPrograms {
    async fn mark(&self, shown: &str) -> Mark {
        let path = shown.to_owned();
        match tokio::task::spawn_blocking(move || mark_of(&path)).await {
            Ok(mark) => mark,
            Err(error) => {
                tracing::warn!(path = shown, %error, "the program file could not be looked at");
                Mark::Unread
            }
        }
    }

    async fn here(&self) -> Result<ProgramSeen, ProgramError> {
        // The path is made absolute: on some platforms (macOS) it is the one the
        // program was started by, which can be relative to the directory it was
        // started in, and a reader in another directory would look at another
        // file.
        let path = tokio::task::spawn_blocking(|| {
            std::env::current_exe().and_then(|path| std::path::absolute(&path))
        })
        .await
        .map_err(|error| ProgramError::Here(Box::new(error)))?
        .map_err(|error| ProgramError::Here(Box::new(error)))?;
        let shown = path
            .to_str()
            .ok_or_else(|| {
                ProgramError::Here(Box::new(NotText {
                    shown: path.to_string_lossy().into_owned(),
                }))
            })?
            .to_owned();
        let mark = self.mark(&shown).await;
        Ok(ProgramSeen { shown, mark })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_same_file_has_the_same_mark() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lanectl");
        tokio::fs::write(&path, "one").await.unwrap();
        let shown = path.to_str().unwrap();
        let first = FsPrograms.mark(shown).await;
        let second = FsPrograms.mark(shown).await;
        assert!(matches!(first, Mark::Read(_)), "{first:?}");
        assert_eq!(first, second);
    }

    #[tokio::test]
    async fn a_file_that_is_written_again_has_another_mark() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lanectl");
        tokio::fs::write(&path, "one").await.unwrap();
        let shown = path.to_str().unwrap();
        let before = FsPrograms.mark(shown).await;
        tokio::fs::write(&path, "another one").await.unwrap();
        assert_ne!(FsPrograms.mark(shown).await, before);
    }

    #[tokio::test]
    async fn a_file_that_is_not_there_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("none");
        assert_eq!(FsPrograms.mark(path.to_str().unwrap()).await, Mark::Missing);
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_looked_at_is_unread_and_not_missing() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        tokio::fs::create_dir(&locked).await.unwrap();
        let path = locked.join("lanectl");
        tokio::fs::write(&path, "one").await.unwrap();
        tokio::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))
            .await
            .unwrap();
        let mark = FsPrograms.mark(path.to_str().unwrap()).await;
        tokio::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700))
            .await
            .unwrap();
        // A user that is not stopped by the mode of a directory (root) sees the file.
        if matches!(mark, Mark::Read(_)) {
            return;
        }
        assert_eq!(mark, Mark::Unread);
    }

    #[tokio::test]
    async fn the_running_program_is_shown_by_its_path_with_its_mark() {
        let seen = FsPrograms.here().await.unwrap();
        assert_eq!(
            seen.shown,
            std::env::current_exe().unwrap().to_str().unwrap()
        );
        assert!(matches!(seen.mark, Mark::Read(_)), "{:?}", seen.mark);
    }
}
