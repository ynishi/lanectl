//! The process-table port over `sysinfo`.
//!
//! ```text
//!   current() / identify(pid) / observe(identities)
//!        │ the pids to look at
//!        ▼
//!   spawn_blocking ──> System::new() + refresh those pids ──> per pid: Running(start) | Gone | Unreadable
//!        │                   (a fresh table on every call; nothing is kept)
//!        ▼
//!   identify: Running ──> ProcessIdentity   Gone ──> NotFound   Unreadable / table error ──> Unreadable
//!   observe:  Running ──> Present{started_at}   Gone ──> Absent   Unreadable / table error ──> Unreadable
//!
//!   list()    spawn_blocking ──> System::new() + refresh of every process (command, user)
//!               ──> one ProcessSeen each: identity, parent pid, program name + args, owner
//!   usage()   the same collecting code with the memory of each process refreshed as well
//!               ──> one ProcessUsage each: the ProcessSeen, and Resident::Read(rss) | Unreadable (rss 0)
//!               (a flag "a read with memory is on its thread": set ──> ListError, no thread started)
//!   locate(identities, workspaces)
//!             spawn_blocking ──> refresh of those pids (working directory) ──> canonicalize
//!               ──> At{cwd, innermost workspace or none}
//!                   | Unknown(Gone | CwdUnreadable | NotResolved)
//! ```
//!
//! # Invariants
//!
//! - Reading the process table blocks, so every read runs on tokio's blocking
//!   pool and the async side only awaits it. The table is read afresh on each
//!   call; keeping one open would make this adapter stateful.
//! - A start time is `sysinfo`'s, in whole seconds since the Unix epoch, both
//!   when a process is identified and when it is observed, so the two compare
//!   equal for the same process. Two processes that reuse one pid within the
//!   same second cannot be told apart.
//! - A process that has ended but has not been reaped (a zombie) counts as
//!   gone: it runs nothing and will not run again.
//! - A process listed without a start time (sysinfo reports 0 when it cannot
//!   read one) is [`OwnerObservation::Unreadable`], never "absent": not
//!   knowing is not the same as knowing it is dead.
//! - When the table cannot be read at all, `observe` reports every process as
//!   unreadable and logs the reason once per table value.
//! - `list` reads every process once and keeps nothing. The program of a
//!   command is the file name of its first word (the name the table gives the
//!   process when that word has none), and the rest are its arguments, as
//!   `sysinfo` reports them. A process whose command line is empty, which is
//!   what the table gives for a process it may not read, is
//!   [`Command::Unreadable`] and is kept in the listing. A zombie and a process
//!   with no start time are left out, as `observe` counts the zombie as gone.
//! - `usage` collects the table with the same function as `list` (the same
//!   processes, the same commands, owners and start times; a zombie and a
//!   process with no start time are left out), and asks for memory only in
//!   this read, so `list`, which the guard calls, does not pay for it. A
//!   process for which `sysinfo` reports no memory (0) is
//!   [`Resident::Unreadable`], not a size of zero. Like the probe's reads it
//!   keeps one flag: while a read of its own kind is on its thread (the
//!   caller gave up on it), the next call fails with [`ListError`] and starts
//!   no thread, and the thread clears the flag when it returns.
//! - A process is `Mine` when its user is the user of this process, `Other`
//!   when it is another, and `Unreadable` when either user cannot be read.
//! - `locate` finds a working directory only for the process that was asked
//!   about, with the same start time, and compares canonical paths by their
//!   components, so a workspace `/a/b` does not contain `/a/bc`. A workspace
//!   key is the canonical path that `workspace_fs` made of a directory, so the
//!   same spelling is compared. The three reasons it cannot place a process
//!   are kept apart: the process is gone or replaced (`Gone`), its directory
//!   cannot be read (`CwdUnreadable`, which is also the answer for every process
//!   when the table cannot be read), or the directory read has no canonical
//!   path (`NotResolved`). A canonical path that is not text is placed by the
//!   path itself and recorded with its text made lossily.
//!
//! # Errors
//!
//! [`IdentifyError::NotFound`]: no live process has the pid.
//! [`IdentifyError::Unreadable`]: the platform has no process table `sysinfo`
//! supports, the blocking task failed, or the process has no readable start
//! time; the source says which. [`ListError::Unreadable`]: the platform has no
//! process table `sysinfo` supports, or the blocking task failed. `locate`
//! never fails: it answers `Unreadable` for what it could not read.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sysinfo::{
    Pid, Process, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, Uid, UpdateKind,
};
use thiserror::Error;

use crate::app::ports::{IdentifyError, ListError, ProcessTable, SourceError};
use crate::domain::guard::{
    Command, Cwd, NoPlace, ProcessOwner, ProcessSeen, ProcessUsage, Resident, Whereabouts,
};
use crate::domain::health::Bytes;
use crate::domain::ids::WorkspaceKey;
use crate::domain::owner::{OwnerObservation, ProcessIdentity};
use crate::domain::time::Timestamp;

/// The process table of the machine lanectl runs on.
#[derive(Debug, Default)]
pub struct SysinfoProcesses {
    warned: AtomicBool,
    /// Whether a read of the table with memory is still on its thread.
    reading_memory: Arc<AtomicBool>,
}

impl SysinfoProcesses {
    /// A table that has not yet warned about being unreadable.
    pub fn new() -> Self {
        Self::default()
    }
}

/// What one read found for one pid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Seen {
    /// The process is there, and started at this time.
    Running(Timestamp),
    /// No live process has the pid.
    Gone,
    /// Nothing is known: the table could not be read, or the process has no
    /// readable start time.
    Unreadable,
}

/// What a fresh table says about one pid, read the way `identify` and
/// `observe` read it, so a start time compares equal to theirs. Blocks.
pub(super) fn read_one(pid: u32) -> Seen {
    match read_table(&[pid]) {
        Ok(table) => lookup(&table, pid),
        Err(_) => Seen::Unreadable,
    }
}

/// The process exists, but its start time could not be read.
#[derive(Debug, Error)]
#[error("process {pid} has no readable start time")]
struct NoStartTime {
    pid: u32,
}

const MICROS_PER_SEC: i64 = 1_000_000;

fn seen(system: &System, pid: u32) -> Seen {
    let Some(process) = system.process(Pid::from_u32(pid)) else {
        return Seen::Gone;
    };
    if process.status() == ProcessStatus::Zombie {
        return Seen::Gone;
    }
    // 0 is sysinfo's "unknown"; a time past the range of a timestamp is not a
    // time this machine has seen. Neither says the process is gone.
    match i64::try_from(process.start_time()) {
        Ok(secs) if secs > 0 => match secs.checked_mul(MICROS_PER_SEC) {
            Some(micros) => Seen::Running(Timestamp::from_micros(micros)),
            None => Seen::Unreadable,
        },
        Ok(_) | Err(_) => Seen::Unreadable,
    }
}

/// What the table says about `pid`; a pid the read did not report is unknown.
fn lookup(table: &HashMap<u32, Seen>, pid: u32) -> Seen {
    table.get(&pid).copied().unwrap_or(Seen::Unreadable)
}

/// Reads `pids` from a fresh table. Blocks.
fn read_table(pids: &[u32]) -> Result<HashMap<u32, Seen>, sysinfo::Error> {
    let mut system = System::new()?;
    let wanted: Vec<Pid> = pids.iter().copied().map(Pid::from_u32).collect();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&wanted),
        true,
        ProcessRefreshKind::nothing(),
    );
    Ok(pids.iter().map(|pid| (*pid, seen(&system, *pid))).collect())
}

/// Reads `pids` on the blocking pool.
async fn look(pids: Vec<u32>) -> Result<HashMap<u32, Seen>, SourceError> {
    match tokio::task::spawn_blocking(move || read_table(&pids)).await {
        Ok(Ok(seen)) => Ok(seen),
        Ok(Err(error)) => Err(Box::new(error)),
        Err(error) => Err(Box::new(error)),
    }
}

async fn identify_pid(pid: u32) -> Result<ProcessIdentity, IdentifyError> {
    let table = look(vec![pid]).await.map_err(IdentifyError::Unreadable)?;
    match lookup(&table, pid) {
        Seen::Running(started_at) => Ok(ProcessIdentity::new(pid, started_at)),
        Seen::Gone => Err(IdentifyError::NotFound),
        Seen::Unreadable => Err(IdentifyError::Unreadable(Box::new(NoStartTime { pid }))),
    }
}

/// The name of the program a command line starts: the file name of its first
/// word, or the name the table gives the process when that word has none.
fn program_name(first: &OsStr, fallback: &OsStr) -> String {
    Path::new(first)
        .file_name()
        .unwrap_or(fallback)
        .to_string_lossy()
        .into_owned()
}

/// Whose process it is, by comparing its user with the user lanectl runs as.
fn owner_of(process: &Process, me: Option<&Uid>) -> ProcessOwner {
    match (process.user_id(), me) {
        (Some(user), Some(me)) if user == me => ProcessOwner::Mine,
        (Some(_), Some(_)) => ProcessOwner::Other,
        _ => ProcessOwner::Unreadable,
    }
}

fn command_of(process: &Process) -> Command {
    let mut words = process.cmd().iter();
    match words.next() {
        Some(first) => Command::Read {
            program: program_name(first, process.name()),
            args: words
                .map(|word| word.to_string_lossy().into_owned())
                .collect(),
        },
        None => Command::Unreadable,
    }
}

/// What a read of the table can ask for besides the command and the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Memory {
    /// Leave the memory of the processes unread.
    Skip,
    /// Read the resident memory of each process.
    Read,
}

/// Every process of a fresh table, with its command and its owner, and the
/// resident memory `sysinfo` reports for it (0 when it was not asked for, or
/// when the table would not say). Blocks. This is the one place the table is
/// collected: `list` and `usage` both read it here.
///
/// A zombie runs nothing and is left out. So is a process with no start time:
/// without one it cannot be told from a later process that has its id.
fn collect_table(memory: Memory) -> Result<Vec<(ProcessSeen, u64)>, sysinfo::Error> {
    let mut system = System::new()?;
    let base = ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::Always)
        .with_user(UpdateKind::Always)
        .without_tasks();
    let kind = match memory {
        Memory::Skip => base,
        Memory::Read => base.with_memory(),
    };
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    let me = system
        .process(Pid::from_u32(std::process::id()))
        .and_then(|process| process.user_id());
    let mut listed = Vec::new();
    for (pid, process) in system.processes() {
        let Seen::Running(started_at) = seen(&system, pid.as_u32()) else {
            continue;
        };
        listed.push((
            ProcessSeen {
                identity: ProcessIdentity::new(pid.as_u32(), started_at),
                parent: process.parent().map(Pid::as_u32),
                command: command_of(process),
                owner: owner_of(process, me),
            },
            process.memory(),
        ));
    }
    listed.sort_by_key(|(process, _)| process.identity);
    Ok(listed)
}

/// Every process of a fresh table. Blocks.
fn list_table() -> Result<Vec<ProcessSeen>, sysinfo::Error> {
    Ok(collect_table(Memory::Skip)?
        .into_iter()
        .map(|(process, _)| process)
        .collect())
}

/// Every process of a fresh table with its resident memory. Blocks.
///
/// `sysinfo` reports 0 for a process whose memory it cannot read, and a
/// process that is alive holds some memory, so a 0 is "could not read".
fn usage_table() -> Result<Vec<ProcessUsage>, sysinfo::Error> {
    Ok(collect_table(Memory::Read)?
        .into_iter()
        .map(|(seen, memory)| ProcessUsage {
            seen,
            resident: if memory == 0 {
                Resident::Unreadable
            } else {
                Resident::Read(Bytes::new(memory))
            },
        })
        .collect())
}

/// Lists the table on the blocking pool.
async fn list_all() -> Result<Vec<ProcessSeen>, ListError> {
    match tokio::task::spawn_blocking(list_table).await {
        Ok(Ok(processes)) => Ok(processes),
        Ok(Err(error)) => Err(ListError::Unreadable(Box::new(error))),
        Err(error) => Err(ListError::Unreadable(Box::new(error))),
    }
}

/// A read of the table with memory is still on its thread.
#[derive(Debug, Error)]
#[error("the previous read of the process memory has not returned yet, so no new one was started")]
struct StillReading;

/// Clears the flag of a read that is on its thread when dropped: when the
/// read returns, when it panics, and when the pool drops the work unrun.
struct Clear(Arc<AtomicBool>);

impl Drop for Clear {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Reads the table with memory on the blocking pool, unless the previous such
/// read is still on its thread: then it is an error and no thread is started.
/// The flag is set before the thread is asked for and cleared by the thread,
/// so a caller that dropped the future leaves it set until the read is over.
async fn usage_all(in_flight: &Arc<AtomicBool>) -> Result<Vec<ProcessUsage>, ListError> {
    if in_flight.swap(true, Ordering::AcqRel) {
        return Err(ListError::Unreadable(Box::new(StillReading)));
    }
    let clear = Clear(Arc::clone(in_flight));
    let task = tokio::task::spawn_blocking(move || {
        let _clear = clear;
        usage_table()
    });
    match task.await {
        Ok(Ok(processes)) => Ok(processes),
        Ok(Err(error)) => Err(ListError::Unreadable(Box::new(error))),
        Err(error) => Err(ListError::Unreadable(Box::new(error))),
    }
}

/// Every process asked about, with no known place.
fn unknown_places(processes: Vec<ProcessIdentity>) -> HashMap<ProcessIdentity, Whereabouts> {
    processes
        .into_iter()
        .map(|process| (process, Whereabouts::Unknown(NoPlace::CwdUnreadable)))
        .collect()
}

/// The innermost of `workspaces` that contains `directory`: the longest path
/// of which `directory` is a descendant, compared by path components.
fn innermost<'a>(
    workspaces: &'a [(WorkspaceKey, PathBuf)],
    directory: &Path,
) -> Option<&'a WorkspaceKey> {
    workspaces
        .iter()
        .filter(|(_, path)| directory.starts_with(path))
        .max_by_key(|(_, path)| path.components().count())
        .map(|(key, _)| key)
}

/// Where each of `processes` works. Blocks.
fn locate_in(
    processes: &[ProcessIdentity],
    workspaces: &[WorkspaceKey],
) -> Result<HashMap<ProcessIdentity, Whereabouts>, sysinfo::Error> {
    let mut system = System::new()?;
    let wanted: Vec<Pid> = processes
        .iter()
        .map(|process| Pid::from_u32(process.pid()))
        .collect();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&wanted),
        true,
        ProcessRefreshKind::nothing()
            .with_cwd(UpdateKind::Always)
            .without_tasks(),
    );
    let places: Vec<(WorkspaceKey, PathBuf)> = workspaces
        .iter()
        .map(|key| (key.clone(), PathBuf::from(key.as_str())))
        .collect();
    Ok(processes
        .iter()
        .map(|identity| (*identity, place_of(&system, identity, &places)))
        .collect())
}

/// Where one process works, when it is still the process asked about.
fn place_of(
    system: &System,
    identity: &ProcessIdentity,
    places: &[(WorkspaceKey, PathBuf)],
) -> Whereabouts {
    match seen(system, identity.pid()) {
        Seen::Running(started_at) if started_at == identity.started_at() => {}
        Seen::Running(_) | Seen::Gone => return Whereabouts::Unknown(NoPlace::Gone),
        Seen::Unreadable => return Whereabouts::Unknown(NoPlace::CwdUnreadable),
    }
    let Some(cwd) = system
        .process(Pid::from_u32(identity.pid()))
        .and_then(Process::cwd)
    else {
        return Whereabouts::Unknown(NoPlace::CwdUnreadable);
    };
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in locate)"
    let Ok(directory) = std::fs::canonicalize(cwd) else {
        return Whereabouts::Unknown(NoPlace::NotResolved);
    };
    // A directory whose path is not text is still placed by its real path; only
    // the record of it is written lossily, so the judging does not change.
    let Ok(text) = Cwd::new(directory.to_string_lossy().into_owned()) else {
        return Whereabouts::Unknown(NoPlace::NotResolved);
    };
    Whereabouts::At {
        cwd: text,
        workspace: innermost(places, &directory).cloned(),
    }
}

fn observation(seen: Seen) -> OwnerObservation {
    match seen {
        Seen::Running(started_at) => OwnerObservation::Present { started_at },
        Seen::Gone => OwnerObservation::Absent,
        Seen::Unreadable => OwnerObservation::Unreadable,
    }
}

impl ProcessTable for SysinfoProcesses {
    fn current(&self) -> impl Future<Output = Result<ProcessIdentity, IdentifyError>> + Send {
        identify_pid(std::process::id())
    }

    fn identify(
        &self,
        pid: u32,
    ) -> impl Future<Output = Result<ProcessIdentity, IdentifyError>> + Send {
        identify_pid(pid)
    }

    fn list(&self) -> impl Future<Output = Result<Vec<ProcessSeen>, ListError>> + Send {
        list_all()
    }

    fn usage(&self) -> impl Future<Output = Result<Vec<ProcessUsage>, ListError>> + Send {
        usage_all(&self.reading_memory)
    }

    fn locate(
        &self,
        processes: &[ProcessIdentity],
        workspaces: &[WorkspaceKey],
    ) -> impl Future<Output = HashMap<ProcessIdentity, Whereabouts>> + Send {
        let processes = processes.to_vec();
        let workspaces = workspaces.to_vec();
        async move {
            if processes.is_empty() {
                return HashMap::new();
            }
            let asked = processes.clone();
            let found =
                tokio::task::spawn_blocking(move || locate_in(&processes, &workspaces)).await;
            match found {
                Ok(Ok(found)) => found,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "the process table cannot be read; no working directory is known");
                    unknown_places(asked)
                }
                Err(error) => {
                    tracing::warn!(%error, "looking for working directories did not finish");
                    unknown_places(asked)
                }
            }
        }
    }

    fn observe(
        &self,
        identities: &[ProcessIdentity],
    ) -> impl Future<Output = HashMap<ProcessIdentity, OwnerObservation>> + Send {
        let identities = identities.to_vec();
        async move {
            if identities.is_empty() {
                return HashMap::new();
            }
            let pids = identities.iter().map(ProcessIdentity::pid).collect();
            match look(pids).await {
                Ok(table) => identities
                    .into_iter()
                    .map(|identity| (identity, observation(lookup(&table, identity.pid()))))
                    .collect(),
                Err(error) => {
                    if !self.warned.swap(true, Ordering::Relaxed) {
                        tracing::warn!(
                            %error,
                            "the process table cannot be read; owners are judged by their heartbeat alone"
                        );
                    }
                    identities
                        .into_iter()
                        .map(|identity| (identity, OwnerObservation::Unreadable))
                        .collect()
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pid no process has: above every platform's limit.
    const NO_SUCH_PID: u32 = 2_000_000_000;

    fn now_secs() -> i64 {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        i64::try_from(since.as_secs()).unwrap()
    }

    #[tokio::test]
    async fn current_reads_this_process_or_says_why_not() {
        match SysinfoProcesses::new().current().await {
            Ok(identity) => {
                assert_eq!(identity.pid(), std::process::id());
                let started = identity.started_at().as_micros() / MICROS_PER_SEC;
                assert!(started > 0 && started <= now_secs());
            }
            Err(IdentifyError::Unreadable(why)) => {
                eprintln!("this environment cannot read its own process: {why}");
            }
            Err(IdentifyError::NotFound) => panic!("this process was not found"),
        }
    }

    #[tokio::test]
    async fn a_child_is_identified_while_it_runs_and_not_found_once_reaped() {
        let table = SysinfoProcesses::new();
        let before = now_secs();
        let mut child = tokio::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        let identified = table.identify(pid).await;
        child.kill().await.unwrap();
        let after_reaping = table.identify(pid).await;
        match identified {
            Ok(identity) => {
                assert_eq!(identity.pid(), pid);
                let started = identity.started_at().as_micros() / MICROS_PER_SEC;
                assert!(started >= before - 1 && started <= now_secs(), "{started}");
                assert!(matches!(after_reaping, Err(IdentifyError::NotFound)));
                let observed = table.observe(&[identity]).await;
                assert_eq!(observed.get(&identity), Some(&OwnerObservation::Absent));
            }
            Err(IdentifyError::Unreadable(why)) => {
                eprintln!("this environment cannot read a child's start time: {why}");
            }
            Err(IdentifyError::NotFound) => panic!("the running child was not found"),
        }
    }

    #[tokio::test]
    async fn usage_lists_this_process_with_a_readable_resident_size() {
        let table = SysinfoProcesses::new();
        let usage = match table.usage().await {
            Ok(usage) => usage,
            Err(why) => {
                eprintln!("this environment cannot read the process table: {why}");
                return;
            }
        };
        let me = std::process::id();
        let mine = usage
            .iter()
            .find(|process| process.seen.identity.pid() == me)
            .expect("this process is in its own table");
        match mine.resident {
            Resident::Read(size) => assert!(size.get() > 0, "{size}"),
            Resident::Unreadable => panic!("this process's own memory could not be read"),
        }
        assert!(
            usage
                .iter()
                .any(|process| matches!(process.seen.command, Command::Read { .. })),
            "some command was read"
        );
        // The listing and the usage are the same processes read the same way.
        let listed = table.list().await.unwrap();
        let both = |seen: &ProcessSeen| {
            usage
                .iter()
                .any(|process| process.seen.identity == seen.identity)
        };
        assert!(
            listed
                .iter()
                .filter(|seen| seen.identity.pid() == me)
                .all(both)
        );
    }

    #[tokio::test]
    async fn a_read_of_memory_that_is_still_running_is_not_stacked() {
        let table = SysinfoProcesses::new();
        table.reading_memory.store(true, Ordering::Release);
        let refused = table.usage().await;
        assert!(
            matches!(refused, Err(ListError::Unreadable(_))),
            "{refused:?}"
        );
        // The flag is not cleared by the refused call: the read that holds it
        // is still there.
        assert!(table.reading_memory.load(Ordering::Acquire));
        table.reading_memory.store(false, Ordering::Release);
        if let Ok(usage) = table.usage().await {
            assert!(!usage.is_empty());
        }
        assert!(
            !table.reading_memory.load(Ordering::Acquire),
            "a finished read frees the kind"
        );
    }

    #[tokio::test]
    async fn a_pid_no_process_has_is_not_found() {
        let result = SysinfoProcesses::new().identify(NO_SUCH_PID).await;
        match result {
            Err(IdentifyError::NotFound) => {}
            Err(IdentifyError::Unreadable(why)) => {
                eprintln!("this environment cannot read the process table: {why}");
            }
            Ok(identity) => panic!("found {identity:?}"),
        }
    }

    #[tokio::test]
    async fn observe_tells_present_absent_and_restarted_apart() {
        let table = SysinfoProcesses::new();
        let me = match table.current().await {
            Ok(me) => me,
            Err(why) => {
                eprintln!("this environment cannot read its own process: {why}");
                return;
            }
        };
        let earlier = Timestamp::from_micros(me.started_at().as_micros() - 10 * MICROS_PER_SEC);
        let reused = ProcessIdentity::new(me.pid(), earlier);
        let missing = ProcessIdentity::new(NO_SUCH_PID, me.started_at());
        let observed = table.observe(&[me, reused, missing]).await;
        let present = OwnerObservation::Present {
            started_at: me.started_at(),
        };
        assert_eq!(observed.get(&me), Some(&present));
        assert_eq!(
            observed.get(&reused),
            Some(&present),
            "started at another time"
        );
        assert_ne!(reused.started_at(), me.started_at());
        assert_eq!(observed.get(&missing), Some(&OwnerObservation::Absent));
        assert!(table.observe(&[]).await.is_empty());
    }
}
