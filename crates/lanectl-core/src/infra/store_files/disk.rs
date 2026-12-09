//! The files of the store: reading them into memory, appending the history
//! and replacing the state.
//!
//! ```text
//!   load(dir)      history/<stream>.<n>.jsonl, the lowest n first ── state.json ──> Data, Disk
//!   persist(data, what the write changed)
//!       the jobs and leases it ended ──> jobs    ┐
//!       the events it appended       ──> events  ├─ appended to the newest file of each stream,
//!       the watch events it appended ──> watch   ┘  synced; a full one is followed by a new one,
//!                                                   and the oldest beyond KEPT_SEGMENTS removed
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

use super::census_row::CensusRows;
use super::codes::{RowError, name, time, timestamp};
use super::event_row::EventRow;
use super::gauge_row::GaugeEntry;
use super::job_row::JobRow;
use super::keep_row::KeepRow;
use super::lease_row::LeaseRow;
use super::load_row::LoadRow;
use super::memory::{Data, Note, Undo, Uses, lease_id};
use super::reaction_row::ReactionRow;
use super::schedule_row::ScheduleRow;
use super::sighting_row::SightingRow;
use super::watch_row::WatchRow;
use super::{HISTORY_DIR, KEPT_SEGMENTS, SEGMENT_RECORDS, STATE_FILE};
use crate::app::ports::{CensusState, StoreError};
use crate::domain::ids::{OwnerName, WorkspaceKey};
use crate::domain::inbox::{LetterId, Read};
use crate::domain::lease::Lease;
use crate::domain::watch::Seq;
use crate::infra::placement::{DIR_MODE, FILE_MODE};

/// The version of `state.json` this program writes and reads.
const STATE_VERSION: u32 = 1;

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
enum JobLine {
    Job(JobRow),
    Lease(LeaseRow),
}

/// One line of the stream of watch events.
#[derive(Debug, Serialize, Deserialize)]
struct WatchLine {
    seq: i64,
    event: WatchRow,
}

/// One note of the inbox.
#[derive(Debug, Serialize, Deserialize)]
struct NoteRow {
    id: i64,
    owner: String,
    seq: i64,
    at: i64,
    #[serde(default)]
    read_at: Option<i64>,
}

/// When one workspace was last used.
#[derive(Debug, Serialize, Deserialize)]
struct UseRow {
    workspace: String,
    #[serde(default)]
    job: Option<i64>,
    #[serde(default)]
    lease: Option<i64>,
}

/// What `state.json` holds.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct StateFile {
    version: u32,
    last_seq: i64,
    next_note: i64,
    jobs: Vec<JobRow>,
    leases: Vec<LeaseRow>,
    keeps: Vec<KeepRow>,
    schedules: Vec<ScheduleRow>,
    reaction_runs: Vec<ReactionRow>,
    gauges: Vec<GaugeEntry>,
    sightings: Vec<SightingRow>,
    loads: Vec<LoadRow>,
    census: Option<CensusRows>,
    push_cursor: Option<i64>,
    notes: Vec<NoteRow>,
    uses: Vec<UseRow>,
}

/// A value that could not be made a record to write.
fn unwritable(error: RowError) -> StoreError {
    StoreError::Write(Box::new(error))
}

/// A record that was read and is not one.
fn unreadable(error: RowError) -> StoreError {
    super::corrupt(error)
}

/// A failure of the file system while writing.
fn write_failed(path: &Path, error: &io::Error) -> StoreError {
    StoreError::Write(format!("{}: {error}", path.display()).into())
}

/// A failure of the file system while reading.
fn open_failed(path: &Path, error: &io::Error) -> StoreError {
    StoreError::Open(format!("{}: {error}", path.display()).into())
}

/// The three streams of the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Jobs,
    Events,
    Watch,
}

impl Kind {
    const ALL: [Self; 3] = [Self::Jobs, Self::Events, Self::Watch];

    fn name(self) -> &'static str {
        match self {
            Self::Jobs => "jobs",
            Self::Events => "events",
            Self::Watch => "watch",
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

/// Whether there is something at `path`.
pub(super) fn exists(path: &Path) -> bool {
    // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
    fs::symlink_metadata(path).is_ok()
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
                for line in read_stream::<JobLine>(&history, stream)? {
                    match line {
                        JobLine::Job(row) => {
                            let job = row.into_job().map_err(unreadable)?;
                            data.jobs.insert(job.id(), job);
                        }
                        JobLine::Lease(row) => {
                            let lease = row.into_lease().map_err(unreadable)?;
                            data.leases.insert(lease_id(&lease), lease);
                        }
                    }
                }
            }
            Kind::Events => {
                for row in read_stream::<EventRow>(&history, stream)? {
                    data.events.push(row.into_event().map_err(unreadable)?);
                }
            }
            Kind::Watch => {
                for line in read_stream::<WatchLine>(&history, stream)? {
                    let event = line.event.into_event().map_err(unreadable)?;
                    data.last_seq = data.last_seq.max(line.seq);
                    data.watch.push((Seq::new(line.seq), event));
                }
                data.watch.sort_by_key(|(seq, _)| *seq);
            }
        }
    }
    let path = dir.join(STATE_FILE);
    // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
    let last_state = match fs::read(&path) {
        Ok(bytes) => {
            let state: StateFile = serde_json::from_slice(&bytes).map_err(|error| {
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
fn apply_state(data: &mut Data, state: StateFile) -> Result<(), StoreError> {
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
    for row in state.jobs {
        let job = row.into_job().map_err(unreadable)?;
        data.jobs.entry(job.id()).or_insert(job);
    }
    for row in state.leases {
        let lease = row.into_lease().map_err(unreadable)?;
        data.leases.entry(lease_id(&lease)).or_insert(lease);
    }
    let small = &mut data.small;
    small.next_note = state.next_note;
    for row in state.keeps {
        let keep = row.into_keep().map_err(unreadable)?;
        small.keeps.insert(keep.id, keep);
    }
    for row in state.schedules {
        let (schedule, at) = row.into_seen().map_err(unreadable)?;
        small.schedules.insert(schedule, at);
    }
    for row in state.reaction_runs {
        let (key, record) = row.into_record().map_err(unreadable)?;
        small.reaction_runs.insert(key, record);
    }
    for entry in state.gauges {
        let record = entry.into_record().map_err(unreadable)?;
        small.gauges.insert(record.id(), record);
    }
    for row in state.sightings {
        small
            .sightings
            .push(row.into_sighting().map_err(unreadable)?);
    }
    for row in state.loads {
        let load = row.into_load().map_err(unreadable)?;
        small.loads.insert(load.lease, load);
    }
    small.census = match state.census {
        Some(rows) => rows.into_state().map_err(unreadable)?,
        None => CensusState::default(),
    };
    small.push_cursor = state.push_cursor.map(Seq::new);
    for row in state.notes {
        small.notes.push(Note {
            id: LetterId::new(row.id),
            to: name(row.owner, "owner", OwnerName::restore).map_err(unreadable)?,
            seq: Seq::new(row.seq),
            at: timestamp(row.at),
            read: row
                .read_at
                .map_or(Read::Unread, |at| Read::ReadAt(timestamp(at))),
        });
    }
    for row in state.uses {
        let workspace = name(row.workspace, "workspace", WorkspaceKey::new).map_err(unreadable)?;
        small.uses.insert(
            workspace,
            Uses {
                job: row.job.map(timestamp),
                lease: row.lease.map(timestamp),
            },
        );
    }
    Ok(())
}

/// What `state.json` is to hold for `data`.
fn state_of(data: &Data) -> Result<StateFile, StoreError> {
    let small = &data.small;
    let jobs = data
        .jobs
        .values()
        .filter(|job| job.ended_at().is_none())
        .map(JobRow::from_job)
        .collect::<Result<_, _>>()
        .map_err(unwritable)?;
    let leases = data
        .leases
        .values()
        .filter(|lease| matches!(lease, Lease::Active(_)))
        .map(LeaseRow::from_lease)
        .collect::<Result<_, _>>()
        .map_err(unwritable)?;
    let census = match &small.census.last {
        Some(last) => Some(
            CensusRows::from_domain(last, &small.census.reported, &small.census.warnings)
                .map_err(unwritable)?,
        ),
        None => None,
    };
    Ok(StateFile {
        version: STATE_VERSION,
        last_seq: data.last_seq,
        next_note: small.next_note,
        jobs,
        leases,
        keeps: small
            .keeps
            .values()
            .map(KeepRow::from_keep)
            .collect::<Result<_, _>>()
            .map_err(unwritable)?,
        schedules: small
            .schedules
            .iter()
            .map(|(schedule, at)| ScheduleRow::from_seen(schedule, *at))
            .collect(),
        reaction_runs: small
            .reaction_runs
            .iter()
            .map(|(key, record)| ReactionRow::from_record(key, record))
            .collect(),
        gauges: small.gauges.values().map(GaugeEntry::from_record).collect(),
        sightings: small
            .sightings
            .iter()
            .map(SightingRow::from_sighting)
            .collect::<Result<_, _>>()
            .map_err(unwritable)?,
        loads: small
            .loads
            .values()
            .map(LoadRow::from_load)
            .collect::<Result<_, _>>()
            .map_err(unwritable)?,
        census,
        push_cursor: small.push_cursor.map(Seq::get),
        notes: small
            .notes
            .iter()
            .map(|note| NoteRow {
                id: note.id.get(),
                owner: note.to.as_str().to_owned(),
                seq: note.seq.get(),
                at: time(note.at),
                read_at: match note.read {
                    Read::Unread => None,
                    Read::ReadAt(at) => Some(time(at)),
                },
            })
            .collect(),
        uses: small
            .uses
            .iter()
            .map(|(workspace, uses)| UseRow {
                workspace: workspace.as_str().to_owned(),
                job: uses.job.map(time),
                lease: uses.lease.map(time),
            })
            .collect(),
    })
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
    /// (a keep, a letter, the cursor) is lost. A failure between the two
    /// marks the files ahead of the memory ([`Disk::catch_up`]).
    pub(super) fn persist(&mut self, data: &Data, undo: &Undo) -> Result<(), StoreError> {
        let mut jobs = Vec::new();
        for id in undo.changed_jobs() {
            let Some(job) = data.jobs.get(id) else {
                continue;
            };
            if job.ended_at().is_some() && undo.was_job(id) != Some(job) {
                jobs.push(line_of(&JobLine::Job(
                    JobRow::from_job(job).map_err(unwritable)?,
                ))?);
            }
        }
        for id in undo.changed_leases() {
            let Some(lease) = data.leases.get(id) else {
                continue;
            };
            if matches!(lease, Lease::Ended(_)) && undo.was_lease(id) != Some(lease) {
                jobs.push(line_of(&JobLine::Lease(
                    LeaseRow::from_lease(lease).map_err(unwritable)?,
                ))?);
            }
        }
        let events = undo
            .new_events(data)
            .iter()
            .map(|event| line_of(&EventRow::from_event(event).map_err(unwritable)?))
            .collect::<Result<Vec<_>, _>>()?;
        let watch = undo
            .new_watch(data)
            .iter()
            .map(|(seq, event)| {
                line_of(&WatchLine {
                    seq: seq.get(),
                    event: WatchRow::from_event(event).map_err(unwritable)?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if !(jobs.is_empty() && events.is_empty() && watch.is_empty()) {
            let history = self.dir.join(HISTORY_DIR);
            make_dir(&history)?;
            let limits = self.limits;
            self.behind = true;
            for (kind, lines) in [
                (Kind::Jobs, jobs),
                (Kind::Events, events),
                (Kind::Watch, watch),
            ] {
                if lines.is_empty() {
                    continue;
                }
                if let Some(stream) = self.stream(kind) {
                    stream.append(&history, &lines, limits)?;
                }
            }
        }
        let state = serde_json::to_vec_pretty(&state_of(data)?)
            .map_err(|error| StoreError::Write(Box::new(error)))?;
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
fn replace_synced(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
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
