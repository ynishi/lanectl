//! What a command produced, and the one function that turns it into an exit code.
//!
//! ```text
//!   Result<CliOutcome, CliError> ──exit_code──> u8
//!
//!   run        child's code | 128+n (child or wait ended by signal n) | 124 wait timeout
//!              | 3 no slot can come by waiting (the child's own 3 looks the same)
//!              | 123 the slot was held past its limit (max_hold), so the command was stopped
//!              | 127 not found | 126 not executable | 125 anything else
//!   acquire    0 granted | 2 busy (a slot not free now, and no --wait) | 3 no slot can come
//!              by waiting (with --wait or without) | 124 wait timeout | 128+n | 125 wait removed
//!   release    0 released, already released | 1 expired, not releasable, not found
//!   heartbeat  0 renewed | 1 ended, not found
//!   wait       0 every job followed has ended, whatever its own result (the output says how)
//!              | 1 no record of what was named | 2 nothing to watch: the last job had ended
//!              already (its line is printed, stderr says so) | 124 wait timeout
//!              | 128+n a signal n stopped it
//!   log --watch-seq   1 no event of the daemon is at that place (stderr says so), the code `wait --job` has for
//!                     a job that is not there; 0 otherwise
//!   inbox      0 it listed (also when there is no note)
//!   status, history, log, config show, --help, --version    0
//!   clean      0 it ran, whatever it removed or kept (also nothing, and also a tool that failed)
//!              | 128+n a signal n cancelled it: it closed by itself first (see `lanectl::app::CleanCancel`)
//!   worktrees  0 it ran, whatever it removed or kept (also nothing, and also a worktree git refused)
//!              | 128+n a signal n cancelled it: the worktree being removed was finished first
//!   keep       0 the keep was declared (also one that replaced the owner's own)
//!   unkeep     0 the owner's keep was removed, or there was none to remove (it says which)
//!   daemon     0 it ended on a signal (also when it gave up a cleaning)
//!              | 0 another daemon already runs for the state directory
//!   service install    0 installed and started, or, with --print, the plan was printed
//!   service uninstall  0 removed, or nothing was installed, or, with --print, the plan was printed
//!   service status     0 it said whether the service is installed and running (not installed,
//!                        not running and an out-of-date definition included)
//!   any failure of lanectl itself             125 (a service manager that failed or is not
//!                                                  there included)
//! ```
//!
//! # Invariants
//!
//! - [`exit_code`] is the only place a result or an error becomes an exit code.
//!   The values follow `timeout(1)` and the shell: 124 for a timeout, 126 and
//!   127 for a command that cannot be started, 128 plus the signal number for
//!   a signal. The command's own failures use 125, so they do not mix with the
//!   code of a child, and clap's usual 2 for a usage error is not used because
//!   `acquire` uses 2 for "no slot free".
//! - 3 says that waiting cannot give a slot (no lane runs the class), for `run` and for `acquire` with or without
//!   `--wait`. It mixes with neither 2 (a slot is not free now), 124 (the time
//!   ran out) nor 125 (a failure of lanectl). A `run` can also end with 3 as the
//!   child's own code, as it can with 124 and 125; the line on stderr tells
//!   them apart.
//! - 123 says that the command was stopped because its slot was held past its
//!   limit, whatever code the stopped command ended with: 124 is the wait's
//!   timeout already, and the code of the signal would read as a signal from
//!   outside. As with 3, the child's own 123 looks the same; the line on stderr
//!   tells them apart.
//! - A `run` inside the slot of another ends with the child's own code and has
//!   no exit code of its own.
//! - `wait` does not copy how the jobs it followed ended into its exit code: a
//!   job that failed, was cancelled or lost its slot is still a wait that
//!   succeeded. 0 means only that it watched the jobs and they ended. When
//!   there was nothing to watch, because the last job of the name (or the job
//!   or lease named) had ended before it began, the code is 2
//!   ([`EXIT_NOTHING_TO_WATCH`]), with the line of that job on stdout and a
//!   sentence on stderr: a caller that started a job just before may have read
//!   the record before the job was in it, and must not take that for the end
//!   of its job. 1 is for a name with no record, as `release` uses it for a
//!   lease that is not there. 124 and 128+n are the codes of a wait for a slot
//!   that ran out or was stopped.
//! - The signal numbers are those of
//!   [`signal_number`](lanectl::app::signal_number), the same function that
//!   sends a signal to a child, so what is sent and what is reported agree.
//! - The mapping reads the variants of the use cases' results and decides
//!   nothing about slots or leases: whether a slot could be given or a lease
//!   released was decided by the domain.
//! - A second `daemon` for a state directory is not a failure: it exits 0, so a
//!   service manager that restarts a process that failed does not start it
//!   again in a loop.

use std::collections::BTreeMap;
use std::path::PathBuf;

use lanectl::app::StatusReport;
use lanectl::app::ports::ServiceState;
use lanectl::app::{AcquireReport, DaemonEnd, RunReport, WaitEnd, signal_number};
use lanectl::app::{
    CleanReport, ConfigLine, HistoryReport, InboxReport, InstallReport, LogReport, UninstallReport,
    UnkeepReport, WatchReport, WorktreeReport,
};
use lanectl::domain::cleanup::Declaration;
use lanectl::domain::job::{ChildExit, Signal, SpawnFailure};
use lanectl::domain::queue::HoldLimit;
use lanectl::domain::queue::{HeartbeatDecision, ReleaseDecision};
use lanectl::domain::watch::Seq;
use lanectl::domain::watched::Watched;

use super::error::CliError;
use super::wire::RenderedDto;

/// The command ran, or was asked for help.
pub const EXIT_OK: u8 = 0;
/// A lease could not be released or renewed.
pub const EXIT_REFUSED: u8 = 1;
/// `acquire` found no free slot and did not wait.
pub const EXIT_BUSY: u8 = 2;
/// `wait` found nothing to watch: what it was told to follow had ended already.
/// The same number as [`EXIT_BUSY`], for another command.
pub const EXIT_NOTHING_TO_WATCH: u8 = 2;
/// No slot can come by waiting: no lane runs the class.
pub const EXIT_UNSERVABLE: u8 = 3;
/// The slot of a `run` was held past its limit, and the command was stopped.
pub const EXIT_OVER_LIMIT: u8 = 123;
/// The wait for a slot ran out of time.
pub const EXIT_WAIT_TIMEOUT: u8 = 124;
/// A failure of lanectl itself, or a wait that was removed.
pub const EXIT_LANECTL: u8 = 125;
/// The command to run was found but cannot be executed.
pub const EXIT_NOT_EXECUTABLE: u8 = 126;
/// The command to run was not found.
pub const EXIT_NOT_FOUND: u8 = 127;
/// Added to a signal number for a process that a signal ended.
pub const EXIT_SIGNAL_BASE: u8 = 128;

/// How `daemon` ended when lanectl itself did not fail.
#[derive(Debug, serde::Serialize)]
pub enum DaemonOutcome {
    /// The daemon ran and ended this way.
    Ended(DaemonEnd),
    /// Another daemon holds the lock of this state directory, so this one did
    /// not start.
    AlreadyRunning {
        /// The state directory the lock is in.
        state_dir: PathBuf,
    },
}

/// What a command produced when lanectl itself did not fail.
#[derive(Debug)]
pub enum CliOutcome {
    /// The text of `--help` or `--version`.
    Help(String),
    /// How `run` ended.
    Run(RunReport),
    /// How `acquire` ended.
    Acquire(AcquireReport),
    /// What became of a lease handed to `release`.
    Release(ReleaseDecision),
    /// What became of a lease handed to `heartbeat`.
    Heartbeat(HeartbeatDecision),
    /// What `status` found, made inside the daemon (`GET /status`).
    Status(Box<StatusShown>),
    /// The jobs `history` listed.
    History(HistoryReport),
    /// The events `log` listed.
    Log(LogReport),
    /// `log --watch-seq` found no event of the daemon at that place.
    NoSuchWatchEvent(Seq),
    /// The notes `inbox` listed.
    Inbox(InboxReport),
    /// How `wait` ended, and what it followed.
    Wait {
        /// What was named.
        watched: Watched,
        /// How the wait ended.
        report: WatchReport,
    },
    /// How `daemon` ended.
    Daemon(DaemonOutcome),
    /// What `clean` removed and kept.
    Clean(CleanReport),
    /// What `clean` removed and kept before a signal cancelled it: it closed
    /// by itself, with no hold left.
    CleanCancelled {
        /// What it did before it closed.
        report: CleanReport,
        /// The signal that cancelled it.
        signal: Signal,
    },
    /// What `worktrees` removed and kept.
    Worktrees(WorktreeReport),
    /// What `worktrees` removed and kept before a signal cancelled it: the
    /// worktree being removed was finished and no hold is left.
    WorktreesCancelled {
        /// What it did before it closed.
        report: WorktreeReport,
        /// The signal that cancelled it.
        signal: Signal,
    },
    /// The keep `keep` declared, and the one of the same owner it replaced.
    Keep(Declaration),
    /// What `unkeep` removed, and which keeps still name the path.
    Unkeep(UnkeepReport),
    /// What `service install` did, or would do with `--print`.
    ServiceInstall(InstallReport),
    /// What `service uninstall` did, or would do with `--print`.
    ServiceUninstall(UninstallReport),
    /// What `service status` found.
    ServiceStatus(ServiceState),
    /// The effective settings.
    ConfigShow(Vec<ConfigLine>),
    /// The settings the running daemon was started with, or why they are not
    /// shown.
    ConfigShowDaemon(DaemonConfig),
    /// What the daemon made of a result it reached for the command (`release`,
    /// `heartbeat`, `wait`): the command shows it as it is.
    Shown(RenderedDto),
}

/// What `status` shows: the report, and the limit of each lease whose run the
/// daemon serves, by the lease's id.
#[derive(Debug, serde::Serialize)]
pub struct StatusShown {
    /// What the use case reported.
    #[serde(flatten)]
    pub report: StatusReport,
    /// The limit of each run the daemon serves that has one.
    pub max_holds: BTreeMap<String, HoldLimit>,
}

#[cfg(test)]
impl CliOutcome {
    /// The outcome of `status` for `report`, with no limits.
    pub fn status(report: StatusReport) -> Self {
        Self::Status(Box::new(StatusShown {
            report,
            max_holds: BTreeMap::new(),
        }))
    }
}

/// What `config show --daemon` has to show.
#[derive(Debug, serde::Serialize)]
pub enum DaemonConfig {
    /// The settings the daemon runs with, as `config show` shows them.
    Lines(Vec<ConfigLine>),
    /// No daemon answered, so there is no running daemon's settings to show.
    NoRecord,
}

/// The exit code of a command's result.
pub fn exit_code(result: &Result<CliOutcome, CliError>) -> u8 {
    match result {
        Err(_) => EXIT_LANECTL,
        Ok(CliOutcome::Shown(shown)) => shown.code,
        Ok(CliOutcome::Run(report)) => run_code(report),
        Ok(CliOutcome::Acquire(report)) => acquire_code(report),
        Ok(CliOutcome::Release(decision)) => release_code(decision),
        Ok(CliOutcome::Heartbeat(decision)) => heartbeat_code(decision),
        Ok(CliOutcome::Wait { report, .. }) => watch_code(report),
        Ok(CliOutcome::NoSuchWatchEvent(_)) => EXIT_REFUSED,
        Ok(CliOutcome::CleanCancelled { signal, .. }) => {
            EXIT_SIGNAL_BASE.saturating_add(signal_number(*signal))
        }
        Ok(CliOutcome::WorktreesCancelled { signal, .. }) => {
            EXIT_SIGNAL_BASE.saturating_add(signal_number(*signal))
        }
        Ok(
            CliOutcome::Help(_)
            | CliOutcome::Status(_)
            | CliOutcome::History(_)
            | CliOutcome::Log(_)
            | CliOutcome::Inbox(_)
            | CliOutcome::Daemon(_)
            | CliOutcome::Clean(_)
            | CliOutcome::Worktrees(_)
            | CliOutcome::Keep(_)
            | CliOutcome::Unkeep(_)
            | CliOutcome::ServiceInstall(_)
            | CliOutcome::ServiceUninstall(_)
            | CliOutcome::ServiceStatus(_)
            | CliOutcome::ConfigShow(_)
            | CliOutcome::ConfigShowDaemon(_),
        ) => EXIT_OK,
    }
}

fn run_code(report: &RunReport) -> u8 {
    match report {
        RunReport::Ran(exit) => child_code(*exit),
        RunReport::NotStarted { failure, .. } => match failure {
            SpawnFailure::NotFound => EXIT_NOT_FOUND,
            SpawnFailure::NotExecutable => EXIT_NOT_EXECUTABLE,
            SpawnFailure::Other => EXIT_LANECTL,
        },
        RunReport::Cancelled { end, .. } => wait_end_code(*end),
        RunReport::Unservable(_) => EXIT_UNSERVABLE,
        RunReport::WaiterGone(_) | RunReport::ChildUntracked(_) => EXIT_LANECTL,
        RunReport::OverLimit { .. } => EXIT_OVER_LIMIT,
    }
}

fn acquire_code(report: &AcquireReport) -> u8 {
    match report {
        AcquireReport::Granted { .. } => EXIT_OK,
        AcquireReport::Busy { .. } => EXIT_BUSY,
        AcquireReport::Unservable(_) => EXIT_UNSERVABLE,
        AcquireReport::Cancelled { end, .. } => wait_end_code(*end),
        AcquireReport::WaiterGone(_) => EXIT_LANECTL,
    }
}

fn watch_code(report: &WatchReport) -> u8 {
    match report {
        WatchReport::Ended(_) => EXIT_OK,
        WatchReport::NothingLive(_) => EXIT_NOTHING_TO_WATCH,
        WatchReport::Unknown => EXIT_REFUSED,
        WatchReport::Stopped { end, .. } => wait_end_code(*end),
    }
}

fn release_code(decision: &ReleaseDecision) -> u8 {
    match decision {
        ReleaseDecision::Released { .. } | ReleaseDecision::AlreadyReleased => EXIT_OK,
        ReleaseDecision::AlreadyExpired(_)
        | ReleaseDecision::NotReleasable
        | ReleaseDecision::NotFound => EXIT_REFUSED,
    }
}

fn heartbeat_code(decision: &HeartbeatDecision) -> u8 {
    match decision {
        HeartbeatDecision::Renewed(_) => EXIT_OK,
        HeartbeatDecision::Ended(_) | HeartbeatDecision::NotFound => EXIT_REFUSED,
    }
}

fn child_code(exit: ChildExit) -> u8 {
    match exit {
        // A status is 0 to 255 on the platforms lanectl supports; `rem_euclid`
        // keeps any other value in range instead of failing.
        ChildExit::Exited(code) => u8::try_from(code.rem_euclid(256)).unwrap_or(EXIT_LANECTL),
        ChildExit::Signaled(signal) => EXIT_SIGNAL_BASE.saturating_add(signal.get()),
    }
}

fn wait_end_code(end: WaitEnd) -> u8 {
    match end {
        WaitEnd::Timeout => EXIT_WAIT_TIMEOUT,
        WaitEnd::Signal(signal) => EXIT_SIGNAL_BASE.saturating_add(signal_number(signal)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::testkit;
    use lanectl::app::ports::{IdentifyError, RunnerError, StoreError};
    use lanectl::app::{Untracked, WaiterGone};
    use lanectl::domain::job::{CancelReason, Signal, TerminationSignal, WaiterExpiry};
    use lanectl::domain::lease::{LeaseEnd, LeaseExpiry};
    use lanectl::domain::queue::{LinePosition, WaitReason};
    use std::io;

    fn run(report: RunReport) -> u8 {
        exit_code(&Ok(CliOutcome::Run(report)))
    }

    fn acquire(report: AcquireReport) -> u8 {
        exit_code(&Ok(CliOutcome::Acquire(report)))
    }

    fn signaled(number: u8) -> ChildExit {
        ChildExit::Signaled(TerminationSignal::new(number).unwrap())
    }

    fn not_started(failure: SpawnFailure) -> RunReport {
        RunReport::NotStarted {
            failure,
            source: RunnerError::Spawn(Box::new(io::Error::other("x"))),
        }
    }

    #[test]
    fn a_child_that_exited_gives_its_own_code() {
        assert_eq!(run(RunReport::Ran(ChildExit::Exited(0))), 0);
        assert_eq!(run(RunReport::Ran(ChildExit::Exited(7))), 7);
        assert_eq!(run(RunReport::Ran(ChildExit::Exited(255))), 255);
    }

    #[test]
    fn a_child_ended_by_a_signal_gives_128_plus_its_number() {
        assert_eq!(run(RunReport::Ran(signaled(15))), 143);
        assert_eq!(run(RunReport::Ran(signaled(9))), 137);
        assert_eq!(run(RunReport::Ran(signaled(11))), 139);
    }

    #[test]
    fn a_command_stopped_at_the_limit_of_its_hold_gives_123_however_it_ended() {
        let overrun = lanectl::domain::queue::Overrun {
            limit: lanectl::domain::time::Span::from_secs(60),
            held: lanectl::domain::time::Span::from_secs(61),
        };
        for exit in [signaled(15), signaled(9), ChildExit::Exited(0)] {
            assert_eq!(run(RunReport::OverLimit { exit, overrun }), 123);
        }
    }

    #[test]
    fn a_command_that_could_not_start_gives_127_126_or_125() {
        assert_eq!(run(not_started(SpawnFailure::NotFound)), 127);
        assert_eq!(run(not_started(SpawnFailure::NotExecutable)), 126);
        assert_eq!(run(not_started(SpawnFailure::Other)), 125);
    }

    #[test]
    fn a_wait_that_ended_gives_124_or_128_plus_the_signal() {
        let cancelled = |end| RunReport::Cancelled {
            end,
            last: LinePosition::new(0, WaitReason::BehindOthers),
        };
        assert_eq!(run(cancelled(WaitEnd::Timeout)), 124);
        assert_eq!(run(cancelled(WaitEnd::Signal(Signal::Terminate))), 143);
        assert_eq!(run(cancelled(WaitEnd::Signal(Signal::Interrupt))), 130);
        assert_eq!(run(cancelled(WaitEnd::Signal(Signal::Hangup))), 129);
    }

    #[test]
    fn a_slot_that_waiting_cannot_give_is_3_for_run_and_for_acquire_whether_it_waits_or_not() {
        let position = LinePosition::new(0, WaitReason::NoCapableLane);
        assert_eq!(
            run(RunReport::Unservable(position.clone())),
            EXIT_UNSERVABLE
        );
        assert_eq!(EXIT_UNSERVABLE, 3);
        assert_eq!(acquire(AcquireReport::Unservable(position)), 3);
    }

    #[test]
    fn a_wait_that_was_removed_or_a_child_that_was_not_recorded_gives_125() {
        let gone = RunReport::WaiterGone(WaiterGone::Dropped(WaiterExpiry::SeenStale));
        assert_eq!(run(gone), 125);
        assert_eq!(run(RunReport::WaiterGone(WaiterGone::NotFound)), 125);
        let untracked = [
            Untracked::Unidentified(IdentifyError::NotFound),
            Untracked::LeaseEnded(LeaseEnd::Expired(LeaseExpiry::OwnerGone)),
            Untracked::LeaseNotFound,
            Untracked::NotWritten(StoreError::Closed),
        ];
        for reason in untracked {
            assert_eq!(run(RunReport::ChildUntracked(reason)), 125);
        }
    }

    #[test]
    fn acquire_gives_0_for_a_slot_2_for_busy_and_the_wait_codes() {
        let (_, lease) = testkit::granted();
        assert_eq!(acquire(AcquireReport::Granted { lease: lease.id() }), 0);
        let busy = AcquireReport::Busy {
            ahead: 0,
            reason: WaitReason::BehindOthers,
        };
        assert_eq!(acquire(busy), 2);
        let last = LinePosition::new(0, WaitReason::BehindOthers);
        let cancelled = |end| AcquireReport::Cancelled {
            end,
            last: last.clone(),
        };
        assert_eq!(acquire(cancelled(WaitEnd::Timeout)), 124);
        assert_eq!(acquire(cancelled(WaitEnd::Signal(Signal::Terminate))), 143);
        let gone = AcquireReport::WaiterGone(WaiterGone::NotFound);
        assert_eq!(acquire(gone), 125);
    }

    #[test]
    fn release_gives_0_for_released_and_already_released_and_1_otherwise() {
        let (mut queue, lease) = testkit::granted();
        let released = queue.release(lease.id(), testkit::at(2), None);
        assert!(matches!(released, ReleaseDecision::Released { .. }));
        let code = |decision| exit_code(&Ok(CliOutcome::Release(decision)));
        assert_eq!(code(released), 0);
        assert_eq!(code(ReleaseDecision::AlreadyReleased), 0);
        let expired = ReleaseDecision::AlreadyExpired(LeaseExpiry::OwnerGone);
        assert_eq!(code(expired), 1);
        assert_eq!(code(ReleaseDecision::NotReleasable), 1);
        assert_eq!(code(ReleaseDecision::NotFound), 1);
    }

    #[test]
    fn heartbeat_gives_0_for_renewed_and_1_for_ended_and_not_found() {
        let (mut queue, lease) = testkit::granted();
        let renewed = queue.heartbeat(lease.id(), testkit::at(2));
        assert!(matches!(renewed, HeartbeatDecision::Renewed(_)));
        let code = |decision| exit_code(&Ok(CliOutcome::Heartbeat(decision)));
        assert_eq!(code(renewed), 0);
        assert_eq!(code(HeartbeatDecision::Ended(LeaseEnd::Released)), 1);
        assert_eq!(code(HeartbeatDecision::NotFound), 1);
    }

    #[test]
    fn clean_gives_0_whatever_it_removed_or_kept_and_a_daemon_that_gave_up_a_cleaning_too() {
        use lanectl::app::DaemonEnd;
        use lanectl::domain::cleanup::CleanMode;
        let nothing = CleanReport {
            mode: CleanMode::DryRun,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        assert_eq!(exit_code(&Ok(CliOutcome::Clean(nothing.clone()))), 0);
        for (signal, code) in [
            (Signal::Interrupt, 130),
            (Signal::Terminate, 143),
            (Signal::Hangup, 129),
        ] {
            let cancelled = CliOutcome::CleanCancelled {
                report: nothing.clone(),
                signal,
            };
            assert_eq!(exit_code(&Ok(cancelled)), code, "{signal:?}");
        }
        let abandoned = CliOutcome::Daemon(DaemonOutcome::Ended(DaemonEnd::Abandoned));
        assert_eq!(exit_code(&Ok(abandoned)), 0);
    }

    #[test]
    fn keep_and_unkeep_give_0_also_when_there_was_nothing_to_remove() {
        use lanectl::domain::cleanup::{DeclaredKeep, KeepEnd, KeepPath};
        use lanectl::domain::ids::{KeepId, OwnerName};
        let keep = DeclaredKeep {
            id: KeepId::new(uuid::Uuid::from_u128(1)),
            path: KeepPath::new("/w/a").unwrap(),
            owner: OwnerName::new("alpha").unwrap(),
            at: testkit::at(1),
            end: KeepEnd::Never,
        };
        let declared = Declaration {
            keep: keep.clone(),
            replaced: Some(keep.clone()),
        };
        assert_eq!(exit_code(&Ok(CliOutcome::Keep(declared))), 0);
        for removed in [Some(keep), None] {
            let report = UnkeepReport {
                path: KeepPath::new("/w/a").unwrap(),
                owner: lanectl::domain::ids::OwnerQuery::new("alpha").unwrap(),
                removed,
                standing: Vec::new(),
            };
            assert_eq!(exit_code(&Ok(CliOutcome::Unkeep(report))), 0);
        }
    }

    #[test]
    fn a_place_with_no_event_is_the_code_wait_has_for_a_job_that_is_not_there_and_an_inbox_is_0() {
        use lanectl::app::InboxReport;
        use lanectl::domain::watch::Seq;
        let none = exit_code(&Ok(CliOutcome::NoSuchWatchEvent(Seq::new(7))));
        let unknown = exit_code(&Ok(CliOutcome::Wait {
            watched: Watched::Owner(lanectl::domain::ids::OwnerQuery::new("beta").unwrap()),
            report: WatchReport::Unknown,
        }));
        assert_eq!(none, unknown);
        assert_eq!(none, 1);
        let inbox = CliOutcome::Inbox(InboxReport {
            owner: lanectl::domain::ids::OwnerQuery::new("beta").unwrap(),
            letters: Vec::new(),
        });
        assert_eq!(exit_code(&Ok(inbox)), 0);
    }

    #[test]
    fn wait_gives_0_when_the_jobs_ended_whatever_their_result_and_2_when_there_was_nothing_to_watch()
     {
        use lanectl::app::HistoryRow;
        use lanectl::domain::job::JobCourse;
        let row = |job: lanectl::domain::job::Job| HistoryRow {
            course: JobCourse::of(&job, testkit::at(100)),
            job,
        };
        let watched = Watched::Owner(lanectl::domain::ids::OwnerQuery::new("beta").unwrap());
        let wait = |report| {
            exit_code(&Ok(CliOutcome::Wait {
                watched: watched.clone(),
                report,
            }))
        };
        let cancelled = testkit::cancelled_job(CancelReason::WaitTimeout, 9);
        assert_eq!(wait(WatchReport::Ended(vec![row(cancelled.clone())])), 0);
        assert_eq!(
            wait(WatchReport::Ended(vec![row(testkit::released_job(9))])),
            0
        );
        // Nothing was watched: that is not the end of a job it followed.
        assert_eq!(wait(WatchReport::NothingLive(row(cancelled))), 2);
    }

    #[test]
    fn wait_gives_1_for_a_name_with_no_record_and_124_or_128_plus_the_signal_when_it_stopped() {
        let watched = Watched::Owner(lanectl::domain::ids::OwnerQuery::new("beta").unwrap());
        let wait = |report| {
            exit_code(&Ok(CliOutcome::Wait {
                watched: watched.clone(),
                report,
            }))
        };
        assert_eq!(wait(WatchReport::Unknown), 1);
        let stopped = |end| WatchReport::Stopped { end, live: 2 };
        assert_eq!(wait(stopped(WaitEnd::Timeout)), 124);
        assert_eq!(wait(stopped(WaitEnd::Signal(Signal::Terminate))), 143);
        assert_eq!(wait(stopped(WaitEnd::Signal(Signal::Interrupt))), 130);
        assert_eq!(wait(stopped(WaitEnd::Signal(Signal::Hangup))), 129);
    }

    #[test]
    fn history_and_log_give_0_also_when_they_list_nothing() {
        let history = HistoryReport {
            rows: Vec::new(),
            count: 0,
            oldest: None,
        };
        assert_eq!(exit_code(&Ok(CliOutcome::History(history))), 0);
        let log = LogReport { lines: Vec::new() };
        assert_eq!(exit_code(&Ok(CliOutcome::Log(log))), 0);
    }

    #[test]
    fn status_config_and_help_give_0() {
        let status = CliOutcome::status(testkit::empty_status());
        assert_eq!(exit_code(&Ok(status)), 0);
        assert_eq!(exit_code(&Ok(CliOutcome::ConfigShow(Vec::new()))), 0);
        assert_eq!(exit_code(&Ok(CliOutcome::Help("usage".into()))), 0);
    }

    #[test]
    fn a_failure_of_lanectl_gives_125_whatever_the_command() {
        let usage = clap::Error::raw(clap::error::ErrorKind::UnknownArgument, "x");
        let io_error = io::Error::other("x");
        let errors = [
            CliError::Usage(usage),
            CliError::Output(io_error),
            CliError::Status(lanectl::app::StatusError::Store(StoreError::Closed)),
        ];
        for error in errors {
            assert_eq!(exit_code(&Err(error)), 125);
        }
    }
}
