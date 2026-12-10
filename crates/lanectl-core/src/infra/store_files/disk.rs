//! The files of the store: reading them into memory, appending the history
//! and replacing the state.
//!
//! ```text
//!   load(dir)      history/<stream>.<n>.jsonl, the lowest n first ── state.json ──> Data, Disk
//!   persist(data, what the write changed)
//!       the jobs and leases it ended ──> jobs    ┐
//!       the events it appended       ──> events  ├─ appended to the newest file of each stream,
//!       the watch events it appended ──> watch   │  synced; a full one is followed by a new one,
//!       the points of free space     ──> free    ┘  and the oldest beyond KEPT_SEGMENTS removed
//!       the state, when it is not what was last written ──> state.json.tmp ── sync ── rename
//! ```
//!
//! Everything here blocks: the store calls it on the blocking pool.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::memory::{Data, Small, Undo, lease_id};
use super::{HISTORY_DIR, KEPT_SEGMENTS, SEGMENT_RECORDS, STATE_FILE};
use crate::app::ports::StoreError;
use crate::domain::event::Event;
use crate::domain::health::FreePoint;
use crate::domain::job::Job;
use crate::domain::lease::Lease;
use crate::domain::watch::{Seq, WatchEvent};
use crate::infra::placement::{DIR_MODE, FILE_MODE};

/// The version of `state.json` this program writes and reads. Version 1 is
/// the format whose records were rows of their own; the module `v1` carries
/// what it must out of it before [`load`] reads the store.
pub(super) const STATE_VERSION: u32 = 2;

/// How the history is cut into files and how much of it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Limits {
    /// How many lines a file holds.
    pub(super) segment: usize,
    /// How many files of each stream are kept, the newest.
    pub(super) kept: usize,
}

impl Limits {
    /// The limits of the daemon: [`SEGMENT_RECORDS`] and [`KEPT_SEGMENTS`].
    pub(super) const DAEMON: Self = Self {
        segment: SEGMENT_RECORDS,
        kept: KEPT_SEGMENTS,
    };

    /// How many records of each stream the memory keeps: as many as the
    /// files that are kept can hold.
    pub(super) fn records(self) -> usize {
        self.segment.saturating_mul(self.kept)
    }
}

/// One line of the stream of jobs: a job or a lease as it ended.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum JobLine<J, L> {
    Job(J),
    Lease(L),
}

/// One line of the stream of watch events.
#[derive(Debug, Serialize, Deserialize)]
struct WatchLine<E> {
    seq: Seq,
    event: E,
}

/// The kinds of watch event earlier versions wrote that this one no longer
/// has: the cleaning of workspaces, the sweeps, the holdings, the work
/// copies, the census, the keeps and the removal of worktrees. A line of one is
/// read as [`WatchEvent::Retired`].
const RETIRED_KINDS: [&str; 12] = [
    "artifacts_purged",
    "artifact_kept",
    "clean_tool_ran",
    "sweep_ran",
    "sweep_skipped",
    "sweep_removed",
    "holding_warned",
    "work_copy_removed",
    "workspace_kept",
    "workspace_unkept",
    "worktree_removed",
    "disk_unaccounted",
];

/// What a timed-out reaction was that earlier versions wrote and this one no
/// longer has: the census and the removal of worktrees. A `reaction_timed_out`
/// line of it is read as [`WatchEvent::Retired`] of that kind.
const RETIRED_WHATS: [&str; 2] = ["Census", "Worktrees"];

/// Whether `value` is a `reaction_timed_out` event of a reaction this version
/// no longer has. A reaction that carried something (the project of a removal
/// of worktrees) is written as an object keyed by its name, one that did not
/// as the bare name.
fn is_retired_timeout(value: &serde_json::Value) -> bool {
    if value.get("type").and_then(serde_json::Value::as_str) != Some("reaction_timed_out") {
        return false;
    }
    match value.get("what") {
        Some(serde_json::Value::String(what)) => RETIRED_WHATS.contains(&what.as_str()),
        Some(serde_json::Value::Object(map)) => map
            .keys()
            .any(|what| RETIRED_WHATS.contains(&what.as_str())),
        _ => false,
    }
}

/// The reasons for a skipped reaction that earlier versions wrote and this one
/// no longer has: a reaction waiting for its interval, and one waiting for a
/// quiet machine. A `reaction_skipped` line with one is read as
/// [`WatchEvent::Retired`] of that kind.
const RETIRED_SKIP_REASONS: [&str; 2] = ["TooSoon", "NotQuiet"];

/// Whether `value` is a `reaction_skipped` event whose reason this version no
/// longer has. A reason that carried something is written as an object keyed
/// by its name, one that did not as the bare name.
fn is_retired_skip(value: &serde_json::Value) -> bool {
    if value.get("type").and_then(serde_json::Value::as_str) != Some("reaction_skipped") {
        return false;
    }
    match value.get("reason") {
        Some(serde_json::Value::String(name)) => RETIRED_SKIP_REASONS.contains(&name.as_str()),
        Some(serde_json::Value::Object(map)) => map
            .keys()
            .any(|name| RETIRED_SKIP_REASONS.contains(&name.as_str())),
        _ => false,
    }
}

/// A watch event as the history holds it: one of this version, or one of a
/// retired kind (or a skip for a retired reason, or a time limit of a retired
/// reaction), kept as its kind and its time.
#[derive(Debug)]
struct StoredWatch(WatchEvent);

impl<'de> Deserialize<'de> for StoredWatch {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = serde_json::Value::deserialize(deserializer)?;
        let retired = value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .filter(|kind| {
                RETIRED_KINDS.contains(kind)
                    || is_retired_skip(&value)
                    || is_retired_timeout(&value)
            })
            .map(str::to_owned);
        if let Some(kind) = retired {
            let at = value
                .get("at")
                .cloned()
                .ok_or_else(|| D::Error::custom(format!("a {kind} event without its time")))?;
            let at = serde_json::from_value(at).map_err(D::Error::custom)?;
            return Ok(Self(WatchEvent::Retired { at, kind }));
        }
        serde_json::from_value(value)
            .map(Self)
            .map_err(D::Error::custom)
    }
}

/// What `state.json` holds: the live jobs, the active leases and the rest.
#[derive(Debug, Serialize, Deserialize)]
struct StateFile<J, L, S> {
    version: u32,
    last_seq: i64,
    jobs: Vec<J>,
    leases: Vec<L>,
    small: S,
}

/// A failure of the file system while writing.
fn write_failed(path: &Path, error: &io::Error) -> StoreError {
    StoreError::Write(format!("{}: {error}", path.display()).into())
}

/// A failure of the file system while reading.
pub(super) fn open_failed(path: &Path, error: &io::Error) -> StoreError {
    StoreError::Open(format!("{}: {error}", path.display()).into())
}

/// The four streams of the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Jobs,
    Events,
    Watch,
    Free,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Jobs, Self::Events, Self::Watch, Self::Free];

    fn name(self) -> &'static str {
        match self {
            Self::Jobs => "jobs",
            Self::Events => "events",
            Self::Watch => "watch",
            Self::Free => "free",
        }
    }
}

/// The files of one stream of the history.
#[derive(Debug)]
struct Stream {
    kind: Kind,
    /// The numbers of its files, the lowest (the oldest) first.
    segments: Vec<u64>,
    /// How many lines the newest file has.
    lines: usize,
    /// Whether the newest file does not end with a line break (a crash cut
    /// its last line short), so the next line starts with one.
    torn: bool,
}

impl Stream {
    fn file(&self, history: &Path, number: u64) -> PathBuf {
        history.join(format!("{}.{number:06}.jsonl", self.kind.name()))
    }

    /// Appends `lines` to the stream, starting a new file when the newest is
    /// full and removing the oldest beyond what is kept; synced.
    fn append(
        &mut self,
        history: &Path,
        lines: &[String],
        limits: Limits,
    ) -> Result<(), StoreError> {
        let mut rest = lines;
        while !rest.is_empty() {
            let full = self.lines >= limits.segment;
            let number = match self.segments.last() {
                Some(last) if !full => *last,
                last => {
                    let next = last.map_or(1, |last| last.saturating_add(1));
                    self.segments.push(next);
                    self.lines = 0;
                    self.torn = false;
                    next
                }
            };
            let room = limits.segment.saturating_sub(self.lines).max(1);
            let (now, later) = rest.split_at(room.min(rest.len()));
            let path = self.file(history, number);
            let mut text = String::new();
            if self.torn {
                text.push('\n');
            }
            for line in now {
                text.push_str(line);
                text.push('\n');
            }
            if let Err(error) = append_synced(&path, text.as_bytes()) {
                self.torn = true;
                return Err(write_failed(&path, &error));
            }
            self.torn = false;
            self.lines = self.lines.saturating_add(now.len());
            rest = later;
        }
        while self.segments.len() > limits.kept.max(1) {
            let oldest = self.segments.remove(0);
            let path = self.file(history, oldest);
            // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
            if let Err(error) = fs::remove_file(&path)
                && error.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!(path = %path.display(), %error, "could not remove an old history file");
            }
        }
        Ok(())
    }
}

/// Appends `bytes` to the file at `path` (made 0600 if it is new) and syncs
/// it.
fn append_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(FILE_MODE)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_data()
}

/// The files of the store, and what was last written to them.
#[derive(Debug)]
pub(super) struct Disk {
    dir: PathBuf,
    streams: Vec<Stream>,
    /// The text of `state.json` as it was last written or read.
    last_state: Option<Vec<u8>>,
    limits: Limits,
    /// Whether a write failed after its history lines started to reach the
    /// files, so the files hold what the memory does not: the memory is read
    /// back from them before the next write ([`Disk::catch_up`]).
    behind: bool,
}

/// Cuts the file at `path` to its first `len` bytes, synced.
fn cut_to(path: &Path, len: usize) -> io::Result<()> {
    // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_len(u64::try_from(len).unwrap_or(u64::MAX))?;
    file.sync_data()
}

/// The records of one stream, oldest first. A last line of the newest file
/// that has no line break after it and is not a record (a crash cut it short)
/// is cut off the file, with a line in the log; any other line that is not a
/// record is [`StoreError::Corrupt`].
fn read_stream<T: for<'de> Deserialize<'de>>(
    history: &Path,
    stream: &mut Stream,
) -> Result<Vec<T>, StoreError> {
    let mut records = Vec::new();
    let newest = stream.segments.last().copied();
    for number in stream.segments.clone() {
        let path = stream.file(history, number);
        // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
        let text = fs::read_to_string(&path).map_err(|error| open_failed(&path, &error))?;
        let mut count = 0_usize;
        let mut start = 0_usize;
        let mut torn = false;
        for (index, piece) in text.split_inclusive('\n').enumerate() {
            let line_number = index.saturating_add(1);
            let whole = piece.ends_with('\n');
            let line = piece.trim();
            if !line.is_empty() {
                match serde_json::from_str::<T>(line) {
                    Ok(record) => {
                        records.push(record);
                        count = count.saturating_add(1);
                    }
                    Err(_) if !whole && Some(number) == newest => {
                        tracing::warn!(
                            path = %path.display(),
                            line = line_number,
                            "cut off a history line cut short, as by a crash"
                        );
                        cut_to(&path, start).map_err(|error| open_failed(&path, &error))?;
                        break;
                    }
                    Err(error) => {
                        return Err(StoreError::Corrupt(
                            format!("{} line {line_number}: {error}", path.display()).into(),
                        ));
                    }
                }
            }
            torn = !whole;
            start = start.saturating_add(piece.len());
        }
        if Some(number) == newest {
            stream.lines = count;
            stream.torn = torn;
        }
    }
    Ok(records)
}

/// The streams of the history found in `history`: each file named
/// `<stream>.<number>.jsonl`, in the order of their numbers.
fn find_streams(history: &Path) -> Result<Vec<Stream>, StoreError> {
    let mut numbers: BTreeMap<&'static str, Vec<u64>> = BTreeMap::new();
    // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
    match fs::read_dir(history) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|error| open_failed(history, &error))?;
                let file = entry.file_name();
                let Some(file) = file.to_str() else {
                    continue;
                };
                let Some(stem) = file.strip_suffix(".jsonl") else {
                    continue;
                };
                let Some((stream, number)) = stem.split_once('.') else {
                    continue;
                };
                let Ok(number) = number.parse::<u64>() else {
                    continue;
                };
                if let Some(kind) = Kind::ALL.into_iter().find(|kind| kind.name() == stream) {
                    numbers.entry(kind.name()).or_default().push(number);
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(open_failed(history, &error)),
    }
    Ok(Kind::ALL
        .into_iter()
        .map(|kind| {
            let mut segments = numbers.remove(kind.name()).unwrap_or_default();
            segments.sort_unstable();
            Stream {
                kind,
                segments,
                lines: 0,
                torn: false,
            }
        })
        .collect())
}

/// Reads the store in `dir` into memory, to be kept within `limits` from now
/// on.
pub(super) fn load(dir: &Path, limits: Limits) -> Result<(Data, Disk), StoreError> {
    let history = dir.join(HISTORY_DIR);
    let mut streams = find_streams(&history)?;
    let mut data = Data::default();
    for stream in &mut streams {
        match stream.kind {
            Kind::Jobs => {
                for line in read_stream::<JobLine<Job, Lease>>(&history, stream)? {
                    match line {
                        JobLine::Job(job) => {
                            data.jobs.insert(job.id(), job);
                        }
                        JobLine::Lease(lease) => {
                            data.leases.insert(lease_id(&lease), lease);
                        }
                    }
                }
            }
            Kind::Events => {
                data.events.extend(read_stream::<Event>(&history, stream)?);
            }
            Kind::Watch => {
                for line in read_stream::<WatchLine<StoredWatch>>(&history, stream)? {
                    data.last_seq = data.last_seq.max(line.seq.get());
                    data.watch.push((line.seq, line.event.0));
                }
                data.watch.sort_by_key(|(seq, _)| *seq);
            }
            Kind::Free => {
                data.free
                    .extend(read_stream::<FreePoint>(&history, stream)?);
                data.free.sort_by_key(|point| point.at);
            }
        }
    }
    let path = dir.join(STATE_FILE);
    // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
    let last_state = match fs::read(&path) {
        Ok(bytes) => {
            let state: StateFile<Job, Lease, Small> =
                serde_json::from_slice(&bytes).map_err(|error| {
                    StoreError::Corrupt(format!("{}: {error}", path.display()).into())
                })?;
            apply_state(&mut data, state)?;
            Some(bytes)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(open_failed(&path, &error)),
    };
    data.trim(limits.records());
    Ok((
        data,
        Disk {
            dir: dir.to_path_buf(),
            streams,
            last_state,
            limits,
            behind: false,
        },
    ))
}

/// Puts what `state.json` holds into `data`, whose history is read already:
/// a job or a lease the history has is taken as the history has it.
fn apply_state(data: &mut Data, state: StateFile<Job, Lease, Small>) -> Result<(), StoreError> {
    if state.version > STATE_VERSION {
        return Err(StoreError::Corrupt(
            format!(
                "state.json is of version {}, newer than this program reads ({STATE_VERSION})",
                state.version
            )
            .into(),
        ));
    }
    data.last_seq = data.last_seq.max(state.last_seq);
    for job in state.jobs {
        data.jobs.entry(job.id()).or_insert(job);
    }
    for lease in state.leases {
        data.leases.entry(lease_id(&lease)).or_insert(lease);
    }
    data.small = state.small;
    Ok(())
}

/// What `state.json` is to hold for `data`.
fn state_of(data: &Data) -> StateFile<&Job, &Lease, &Small> {
    StateFile {
        version: STATE_VERSION,
        last_seq: data.last_seq,
        jobs: data
            .jobs
            .values()
            .filter(|job| job.ended_at().is_none())
            .collect(),
        leases: data
            .leases
            .values()
            .filter(|lease| matches!(lease, Lease::Active(_)))
            .collect(),
        small: &data.small,
    }
}

/// The text of `state.json` for `data`.
pub(super) fn state_bytes(data: &Data) -> Result<Vec<u8>, StoreError> {
    serde_json::to_vec_pretty(&state_of(data)).map_err(|error| StoreError::Write(Box::new(error)))
}

/// Renames every file of the history in `dir` to its name with `suffix`
/// after it: no longer `<stream>.<number>.jsonl`, it is never read again.
pub(super) fn set_history_aside(dir: &Path, suffix: &str) -> Result<(), StoreError> {
    let history = dir.join(HISTORY_DIR);
    for stream in find_streams(&history)? {
        for number in &stream.segments {
            let path = stream.file(&history, *number);
            let mut aside = path.as_os_str().to_os_string();
            aside.push(suffix);
            // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
            fs::rename(&path, PathBuf::from(aside)).map_err(|error| write_failed(&path, &error))?;
        }
    }
    Ok(())
}

/// A record as one line of JSON.
fn line_of<T: Serialize>(record: &T) -> Result<String, StoreError> {
    serde_json::to_string(record).map_err(|error| StoreError::Write(Box::new(error)))
}

impl Disk {
    fn stream(&mut self, kind: Kind) -> Option<&mut Stream> {
        self.streams.iter_mut().find(|stream| stream.kind == kind)
    }

    /// How many records of each stream the memory keeps.
    pub(super) fn kept_records(&self) -> usize {
        self.limits.records()
    }

    /// Whether the files hold lines of a write that failed, which the memory
    /// does not have.
    pub(super) fn is_behind(&self) -> bool {
        self.behind
    }

    /// When a failed write left lines in the files, reads the files back into
    /// `data`: the memory becomes what a restart would read, so a seq or a
    /// job the files have is never given again. Nothing to do otherwise.
    ///
    /// # Errors
    ///
    /// As [`load`]; the memory and the files are left as they were, and the
    /// next write tries again.
    pub(super) fn catch_up(&mut self, data: &mut Data) -> Result<(), StoreError> {
        if !self.behind {
            return Ok(());
        }
        let (fresh, disk) = load(&self.dir, self.limits)?;
        *data = fresh;
        *self = disk;
        Ok(())
    }

    /// Writes what a write changed in `data` (`undo` says what): the new lines
    /// of the history first, then the state. A crash between the two leaves
    /// the lines without the state of their write, which [`load`] reads as
    /// that write's jobs ended and its events kept; the rest of that write
    /// (a sighting, a schedule, the cursor) is lost. A failure between the two
    /// marks the files ahead of the memory ([`Disk::catch_up`]).
    pub(super) fn persist(&mut self, data: &Data, undo: &Undo) -> Result<(), StoreError> {
        let mut jobs = Vec::new();
        for id in undo.changed_jobs() {
            let Some(job) = data.jobs.get(id) else {
                continue;
            };
            if job.ended_at().is_some() && undo.was_job(id) != Some(job) {
                jobs.push(line_of(&JobLine::<_, &Lease>::Job(job))?);
            }
        }
        for id in undo.changed_leases() {
            let Some(lease) = data.leases.get(id) else {
                continue;
            };
            if matches!(lease, Lease::Ended(_)) && undo.was_lease(id) != Some(lease) {
                jobs.push(line_of(&JobLine::<&Job, _>::Lease(lease))?);
            }
        }
        let events = undo
            .new_events(data)
            .iter()
            .map(line_of)
            .collect::<Result<Vec<_>, _>>()?;
        let watch = undo
            .new_watch(data)
            .iter()
            .map(|(seq, event)| line_of(&WatchLine { seq: *seq, event }))
            .collect::<Result<Vec<_>, _>>()?;
        let free = undo
            .new_free(data)
            .iter()
            .map(line_of)
            .collect::<Result<Vec<_>, _>>()?;
        if !(jobs.is_empty() && events.is_empty() && watch.is_empty() && free.is_empty()) {
            let history = self.dir.join(HISTORY_DIR);
            make_dir(&history)?;
            let limits = self.limits;
            self.behind = true;
            for (kind, lines) in [
                (Kind::Jobs, jobs),
                (Kind::Events, events),
                (Kind::Watch, watch),
                (Kind::Free, free),
            ] {
                if lines.is_empty() {
                    continue;
                }
                if let Some(stream) = self.stream(kind) {
                    stream.append(&history, &lines, limits)?;
                }
            }
        }
        let state = state_bytes(data)?;
        if self.last_state.as_deref() != Some(state.as_slice()) {
            replace_synced(&self.dir.join(STATE_FILE), &state)?;
            self.last_state = Some(state);
        }
        self.behind = false;
        Ok(())
    }
}

/// Makes the directory `path` (0700) when it is not there.
fn make_dir(path: &Path) -> Result<(), StoreError> {
    // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
    fs::DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(path)
        .map_err(|error| write_failed(path, &error))
}

/// Replaces the file at `path` with `bytes`: written beside it (0600),
/// synced, and renamed over it.
pub(super) fn replace_synced(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let mut beside = path.as_os_str().to_os_string();
    beside.push(".tmp");
    let beside = PathBuf::from(beside);
    let written = (|| -> io::Result<()> {
        // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
        let mut file: File = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(FILE_MODE)
            .open(&beside)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
        fs::rename(&beside, path)
    })();
    written.map_err(|error| write_failed(path, &error))
}
