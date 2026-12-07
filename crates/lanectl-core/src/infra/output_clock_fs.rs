//! The output clock port over the file system: when the output directories of
//! a workspace were last written (rule R-U2).
//!
//! ```text
//!   written(workspace, outputs)    spawn_blocking:
//!        the workspace's canonical path must be its key, and a directory
//!             not there ──> NoOutput        not usable ──> Unreadable
//!        for each (place, dir): <workspace>/<place>/<dir>, no link on the way
//!             not there, a link, or not a directory ──> it is no output
//!             a directory ──> the newest modification time among the directory and the
//!                             entries down to OUTPUT_CLOCK_DEPTH levels below it
//!             cannot be read ──> Unreadable
//!        any Unreadable ──> Unreadable
//!        else the newest of the times ──> Written(t), or none ──> NoOutput
//! ```
//!
//! # The rule, and the measurement that settled it
//!
//! The modification time of a directory changes only when an entry is added to
//! it, removed from it or renamed in it. A file that is rewritten in place does
//! not move the time of the directory it is in, so the time of `target` alone
//! does not show that Cargo built something. What Cargo changes was measured on
//! a real project (`tests/output_clock_fs.rs`, `cargo 1.95`): a package with a
//! path dependency, built, then its source changed and built again, with
//! `cargo build`, `cargo check`, `cargo test --no-run` and `cargo build
//! --release`, each after a pause longer than the file system's coarsest time
//! stamp:
//!
//! ```text
//!   after a command that built (every command above, the first time and after a change)
//!        the newest time down to depth 2 below `target` is later than the start of the command
//!   after `cargo build` that changed a source of the package
//!        depth 0 (`target` itself) did not move                         (so look deeper)
//!   after `cargo check` or `cargo test --no-run` that changed a source
//!        depth 0 and depth 1 (`target/debug`) did not move              (so look deeper than 1)
//!        what moved were `target/debug/deps`, `.fingerprint` and `incremental`, which are depth 2
//!        (the directories whose entries were added and renamed)
//!   after `cargo build` with nothing to do
//!        macOS: depth 1 moved (`target/debug` is touched)
//!        Linux: no time moved at any depth down to 4
//! ```
//!
//! A build with nothing to do built nothing, so it is not a use the rule
//! promises to see: on Linux no time shows it, and the output is as old as the
//! last build that did something.
//!
//! So the rule is: **the newest modification time among the output directory,
//! its entries and their entries** (`OUTPUT_CLOCK_DEPTH` is `2`), links not
//! followed. It reads the output directory and one directory below it for each
//! profile (`debug`, `release`), so its cost is a handful of directory
//! listings, not a walk of the build. It sees the default `target` layout; a
//! build for another target (`deps` in `debug` in `<triple>` in `target` is at depth 3), a
//! project that sets another `target-dir`, or writes only below depth 2 (a
//! `cargo doc`, which rewrites files in `doc/<crate>` inside `target`) does not move it.
//! That is a limit of what a time can say, and why the time is trusted only for
//! a recipe whose output was measured: Cargo's. Gradle and .NET were not
//! measured and are not trusted (the recipe's `output_clock` says so).
//!
//! # Invariants
//!
//! - It only reads, below `<canonical workspace>/<place>/<dir>`, and follows no
//!   link: the time of a link is not read and a link in place of an output
//!   directory is no output.
//! - What could not be read is [`OutputSeen::Unreadable`], never "no output" and
//!   never a time of zero, whichever output it was.
//! - A workspace that is not there has no output.
//! - The file system is read on tokio's blocking pool.

use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::cleaner_fs::{FsCleaner, PlaceAt, Rooted, place_path, root_of};
use crate::app::ports::OutputClockReader;
use crate::domain::cleanup::{ArtifactDir, OutputSeen, PlaceDir};
use crate::domain::ids::WorkspaceKey;
use crate::domain::time::Timestamp;

/// How many levels below an output directory the newest time is looked for: `0`
/// is the directory itself, so the directory, its entries and their entries.
/// See the module doc for the measurement.
pub const OUTPUT_CLOCK_DEPTH: usize = 2;

/// What one output directory said.
enum One {
    /// It is not an output: not there, a link, or not a directory.
    None,
    /// The newest time down to the depth.
    Newest(SystemTime),
    /// It could not be read.
    Unreadable,
}

/// The newest modification time of `top` and of its entries down to
/// [`OUTPUT_CLOCK_DEPTH`] levels, links not followed. Blocks.
fn newest_below(top: &Path) -> io::Result<SystemTime> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in written)"
    newest_below_with(top, |path| std::fs::symlink_metadata(path))
}

/// [`newest_below`] with the look at each entry given: `look` is what is asked
/// of an entry after the directory that lists it has been read. It is a seam
/// for one thing only: an entry can be gone between the listing and the look (a
/// build renames and removes files as it goes), which cannot be made to happen
/// on demand on a real file system.
///
/// An entry that `look` says is not found has no time to give and is passed
/// over; it is not an unreadable one. Any other failure of a look, or of a
/// listing, fails the whole read: the time is then not known.
fn newest_below_with(
    top: &Path,
    look: impl Fn(&Path) -> io::Result<std::fs::Metadata>,
) -> io::Result<SystemTime> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in written)"
    let mut newest = std::fs::symlink_metadata(top)?.modified()?;
    let mut level = vec![top.to_path_buf()];
    for _ in 0..OUTPUT_CLOCK_DEPTH {
        let mut next = Vec::new();
        for dir in &level {
            // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in written)"
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                let meta = match look(&entry.path()) {
                    Ok(meta) => meta,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                newest = newest.max(meta.modified()?);
                // arch-lint: allow(no-sync-io) reason="is_dir of Metadata already read; no I/O"
                if meta.is_dir() {
                    next.push(entry.path());
                }
            }
        }
        level = next;
    }
    Ok(newest)
}

/// What `<workspace>/<place>/<dir>` says. Blocks.
fn read_one(root: &super::cleaner_fs::Root, place: &PlaceDir, dir: &ArtifactDir) -> One {
    let here = match place_path(root, place) {
        Ok(PlaceAt::At(here)) => here,
        Ok(PlaceAt::Gone) => return One::None,
        // A link or another volume on the way to the place, which the search
        // for places does not find: what is there is not known.
        Err(_) => return One::Unreadable,
    };
    let path = here.join(dir.as_str());
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in written)"
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => One::None,
        Err(_) => One::Unreadable,
        // arch-lint: allow(no-sync-io) reason="is_dir of Metadata already read; no I/O"
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => One::None,
        // A volume mounted there is not the workspace's own output.
        Ok(meta) if meta.dev() != root.device => One::None,
        Ok(_) => newest_below(&path).map_or(One::Unreadable, One::Newest),
    }
}

/// A time as microseconds since the epoch; a time before it is negative.
pub(super) fn timestamp(time: SystemTime) -> Timestamp {
    let micros = match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_micros()).unwrap_or(i64::MAX),
        Err(before) => {
            let back: Duration = before.duration();
            i64::try_from(back.as_micros()).map_or(i64::MIN, |micros| -micros)
        }
    };
    Timestamp::from_micros(micros)
}

/// Everything `written` does. Blocks.
fn written_blocking(workspace: &WorkspaceKey, outputs: &[(PlaceDir, ArtifactDir)]) -> OutputSeen {
    let root = match root_of(workspace) {
        Rooted::Ready(root) => root,
        Rooted::Gone => return OutputSeen::NoOutput,
        Rooted::Unusable(refusal) => {
            tracing::warn!(%refusal, "a workspace cannot be read for the time of its output");
            return OutputSeen::Unreadable;
        }
    };
    let mut newest: Option<SystemTime> = None;
    for (place, dir) in outputs {
        match read_one(&root, place, dir) {
            One::None => {}
            One::Newest(time) => newest = Some(newest.map_or(time, |seen| seen.max(time))),
            One::Unreadable => return OutputSeen::Unreadable,
        }
    }
    newest.map_or(OutputSeen::NoOutput, |time| {
        OutputSeen::Written(timestamp(time))
    })
}

impl OutputClockReader for FsCleaner {
    async fn written(
        &self,
        workspace: &WorkspaceKey,
        outputs: &[(PlaceDir, ArtifactDir)],
    ) -> OutputSeen {
        let (key, owned) = (workspace.clone(), outputs.to_vec());
        match tokio::task::spawn_blocking(move || written_blocking(&key, &owned)).await {
            Ok(seen) => seen,
            Err(error) => {
                tracing::warn!(%error, "reading the time of an output did not finish");
                OutputSeen::Unreadable
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The look the real read makes, with the entries named in `gone` not
    /// found and the ones in `denied` refused, as if they had been removed, or
    /// had lost their permissions, between the listing and the look.
    fn look_with<'a>(
        gone: &'a [&'a str],
        denied: &'a [&'a str],
    ) -> impl Fn(&Path) -> io::Result<std::fs::Metadata> + 'a {
        move |path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if gone.contains(&name) {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            if denied.contains(&name) {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            // arch-lint: allow(no-sync-io) reason="a test of what runs on the blocking pool"
            std::fs::symlink_metadata(path)
        }
    }

    /// An output directory with two files and a directory in it.
    async fn output() -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let top = root.path().join("target");
        tokio::fs::create_dir_all(top.join("debug")).await.unwrap();
        tokio::fs::write(top.join("stays.bin"), b"x").await.unwrap();
        tokio::fs::write(top.join("vanishes.bin"), b"y")
            .await
            .unwrap();
        (root, top)
    }

    #[tokio::test]
    async fn an_entry_that_is_gone_between_the_listing_and_the_look_is_passed_over() {
        let (_root, top) = output().await;

        let with_the_entry = newest_below_with(&top, look_with(&[], &[]));
        let without_it = newest_below_with(&top, look_with(&["vanishes.bin"], &[]));

        assert!(with_the_entry.is_ok());
        assert!(
            without_it.is_ok(),
            "an entry that is gone is not an unreadable output: {without_it:?}"
        );
        assert!(
            without_it.unwrap() >= tokio::fs::metadata(&top).await.unwrap().modified().unwrap(),
            "the time of the directory is still counted"
        );
    }

    #[tokio::test]
    async fn an_entry_that_cannot_be_looked_at_for_another_reason_makes_the_whole_read_fail() {
        let (_root, top) = output().await;

        let refused = newest_below_with(&top, look_with(&[], &["vanishes.bin"]));

        let error = refused.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}
