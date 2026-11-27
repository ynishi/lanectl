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
//!
//! # Errors
//!
//! [`IdentifyError::NotFound`]: no live process has the pid.
//! [`IdentifyError::Unreadable`]: the platform has no process table `sysinfo`
//! supports, the blocking task failed, or the process has no readable start
//! time; the source says which.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};

use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
use thiserror::Error;

use crate::app::ports::{IdentifyError, ProcessTable, SourceError};
use crate::domain::owner::{OwnerObservation, ProcessIdentity};
use crate::domain::time::Timestamp;

/// The process table of the machine lanectl runs on.
#[derive(Debug, Default)]
pub struct SysinfoProcesses {
    warned: AtomicBool,
}

impl SysinfoProcesses {
    /// A table that has not yet warned about being unreadable.
    pub fn new() -> Self {
        Self::default()
    }
}

/// What one read found for one pid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    Running(Timestamp),
    Gone,
    Unreadable,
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
