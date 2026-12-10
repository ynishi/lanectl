//! What the last discovery walk of the reclaim of space found, kept in a
//! file of the state directory so that the next reclaims need not walk.
//!
//! ```text
//!   save(Discovery) ── JSON ──> <state dir>/space-found.json.tmp ── rename ──> <state dir>/space-found.json
//!   load()          ── <state dir>/space-found.json
//!        no file                         ──> None
//!        not JSON, another version,      ──> None, with a warning: a walk is made, and its save
//!        or not readable                     writes the file again
//!        a place that is no location     ──> left out
//!        otherwise                       ──> Some(Discovery { made, scope, found })
//! ```
//!
//! # Invariants
//!
//! - The file is a cache: nothing is lost when it is missing, old or wrong.
//!   A file that cannot be read answers nothing, never an error, and one that
//!   cannot be written is a warning.
//! - A write goes to a temporary file beside it and is renamed onto it, so a
//!   reader sees the old file or the new one, never part of one. It is
//!   readable by its owner only, as the rest of the state directory.
//! - The domain's values are written through a record of this adapter, with
//!   a version: a change of the record is a new version, and a file of
//!   another version is not read.
//! - The file is read and written on tokio's blocking pool.

use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::workspace_fs::is_absent;
use crate::app::space::{Discovery, Found, FoundCache};
use crate::domain::space::{Kind, Location};
use crate::domain::time::Timestamp;

/// The name of the file in the state directory.
pub const FOUND_FILE: &str = "space-found.json";

/// The version of the record this build writes.
const VERSION: u32 = 1;

/// The mode of the file: its owner reads and writes it.
const FILE_MODE: u32 = 0o600;

/// One resource, as the file keeps it.
#[derive(Debug, Serialize, Deserialize)]
struct FoundRecord {
    path: String,
    kind: Kind,
    touched: Timestamp,
    holds_denied: bool,
    holds_work_tree: bool,
}

/// The file.
#[derive(Debug, Serialize, Deserialize)]
struct FoundFile {
    version: u32,
    made: Timestamp,
    scope: String,
    found: Vec<FoundRecord>,
}

/// What the last discovery walk found, in a file of the state directory.
#[derive(Debug, Clone)]
pub struct SpaceCacheFile {
    path: PathBuf,
}

impl SpaceCacheFile {
    /// The cache in [`FOUND_FILE`] of `state_dir`.
    pub fn in_dir(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join(FOUND_FILE),
        }
    }

    /// The path of the file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// The record of `discovery`; a place whose path is not text is left out.
fn record_of(discovery: &Discovery) -> FoundFile {
    FoundFile {
        version: VERSION,
        made: discovery.made,
        scope: discovery.scope.clone(),
        found: discovery
            .found
            .iter()
            .filter_map(|found| {
                Some(FoundRecord {
                    path: found.location.as_path().to_str()?.to_owned(),
                    kind: found.kind,
                    touched: found.touched,
                    holds_denied: found.holds_denied,
                    holds_work_tree: found.holds_work_tree,
                })
            })
            .collect(),
    }
}

/// The discovery of `file`; `None` when it is of another version.
fn discovery_of(file: FoundFile) -> Option<Discovery> {
    if file.version != VERSION {
        return None;
    }
    let found = file
        .found
        .into_iter()
        .filter_map(|record| {
            Some(Found {
                location: Location::new(record.path).ok()?,
                kind: record.kind,
                touched: record.touched,
                holds_denied: record.holds_denied,
                holds_work_tree: record.holds_work_tree,
            })
        })
        .collect();
    Some(Discovery {
        made: file.made,
        scope: file.scope,
        found,
    })
}

/// Reads the file at `path`. Blocks.
fn load_blocking(path: &Path) -> Option<Discovery> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in load)"
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if is_absent(&error) => return None,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "the places found by the last walk could not be read");
            return None;
        }
    };
    match serde_json::from_slice::<FoundFile>(&bytes) {
        Ok(file) => discovery_of(file),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "the places found by the last walk are not a record of this build");
            None
        }
    }
}

/// Writes `bytes` beside `path` and renames it onto `path`. Blocks.
fn save_blocking(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut beside = path.as_os_str().to_os_string();
    beside.push(".tmp");
    let beside = PathBuf::from(beside);
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in save)"
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(FILE_MODE)
        .open(&beside)?;
    file.write_all(bytes)?;
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in save)"
    std::fs::rename(&beside, path)
}

impl FoundCache for SpaceCacheFile {
    async fn load(&self) -> Option<Discovery> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || load_blocking(&path))
            .await
            .ok()
            .flatten()
    }

    async fn save(&self, discovery: &Discovery) {
        let bytes = match serde_json::to_vec(&record_of(discovery)) {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(%error, "the places found by the walk could not be written");
                return;
            }
        };
        let path = self.path.clone();
        let saved = tokio::task::spawn_blocking(move || save_blocking(&path, &bytes)).await;
        match saved {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(path = %self.path.display(), %error, "the places found by the walk could not be kept");
            }
            Err(error) => {
                tracing::warn!(%error, "the keeping of the places found by the walk did not finish");
            }
        }
    }
}
