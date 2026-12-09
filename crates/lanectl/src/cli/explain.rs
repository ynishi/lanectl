//! What stderr says when the work did not go as asked.
//!
//! A refused slot, a lease that could not be released, a command that could not
//! start and a wait that ended are results, not failures of lanectl, so they
//! are not [`CliError`](super::error::CliError)s. The exit code says which
//! happened; this module says why, once, in words, on stderr. A failure of
//! lanectl itself is printed from its error (see [`super::error::report`]).
//!
//! # Invariants
//!
//! - Every line starts with `lanectl: `, so it is told apart from the output of
//!   a command that `run` ran.
//! - A cause is printed with its whole chain, from the failure down to its root.
//! - A result that went as asked says nothing.

use lanectl::app::{
    AcquireReport, CleanReport, DaemonEnd, RunReport, Untracked, WaitEnd, WaiterGone, WatchReport,
    signal_name,
};
use lanectl::domain::cleanup::CleanMode;
use lanectl::domain::job::{ChildExit, WaiterExpiry};
use lanectl::domain::lease::LeaseEnd;
use lanectl::domain::queue::{HeartbeatDecision, LinePosition, ReleaseDecision};
use lanectl::domain::watched::Watched;

use super::error::chain;
use super::exit::{CliOutcome, DaemonOutcome};
use super::notices::position_text;
use super::text::{followed_text, jobs_text, lease_expiry_text, outcome_text, wait_reason_text};

/// The lines for stderr, each ending with a newline; empty when there is
/// nothing to explain.
pub fn stderr_text(outcome: &CliOutcome) -> String {
    let message = match outcome {
        CliOutcome::Shown(shown) => return shown.said.clone(),
        CliOutcome::Run(report) => run_message(report),
        CliOutcome::Acquire(report) => acquire_message(report),
        CliOutcome::Release(decision) => release_message(decision),
        CliOutcome::Heartbeat(decision) => heartbeat_message(decision),
        CliOutcome::Wait { watched, report } => wait_message(watched, report),
        CliOutcome::Daemon(outcome) => daemon_message(outcome),
        CliOutcome::Clean(report) => clean_message(report),
        CliOutcome::CleanCancelled { signal, .. } => Some(format!(
            "cleaning stopped: received {}; what was being removed was finished or its tool asked to end, and every hold was released",
            signal_name(*signal)
        )),
        CliOutcome::WorktreesCancelled { signal, .. } => Some(format!(
            "removing worktrees stopped: received {}; the worktree being removed was finished, and every hold was released",
            signal_name(*signal)
        )),
        CliOutcome::NoSuchWatchEvent(seq) => {
            Some(format!("no event of the daemon is recorded at seq {seq}"))
        }
        CliOutcome::Help(_)
        | CliOutcome::Status(_)
        | CliOutcome::History(_)
        | CliOutcome::Log(_)
        | CliOutcome::Inbox(_)
        | CliOutcome::Worktrees(_)
        | CliOutcome::Keep(_)
        | CliOutcome::Unkeep(_)
        | CliOutcome::ConfigShow(_)
        | CliOutcome::ConfigShowDaemon(_)
        | CliOutcome::ServiceInstall(_)
        | CliOutcome::ServiceUninstall(_)
        | CliOutcome::ServiceStatus(_) => None,
    };
    message.map_or_else(String::new, |text| format!("lanectl: {text}\n"))
}

fn run_message(report: &RunReport) -> Option<String> {
    match report {
        RunReport::Ran(_) => None,
        RunReport::NotStarted { source, .. } => Some(format!(
            "the command could not be started: {}",
            chain(source)
        )),
        RunReport::Cancelled { end, last } => Some(wait_end_message(*end, last)),
        RunReport::Unservable(position) => Some(unservable_message(position)),
        RunReport::WaiterGone(gone) => Some(gone_message(*gone)),
        RunReport::ChildUntracked(untracked) => Some(format!(
            "the command was stopped because it could not be recorded: {}",
            untracked_message(untracked)
        )),
        RunReport::OverLimit { exit, overrun } => Some(format!(
            "the command was stopped: it had held its slot for {}, past its limit of {} (max_hold); {}",
            span_words(overrun.held),
            span_words(overrun.limit),
            stopped_words(*exit)
        )),
    }
}

/// A length of time in whole seconds, as the stop line says it.
fn span_words(span: lanectl::domain::time::Span) -> String {
    format!("{}s", span.as_micros() / 1_000_000)
}

/// How a command that was stopped ended.
fn stopped_words(exit: ChildExit) -> String {
    match exit {
        ChildExit::Exited(code) => format!("it exited with {code}"),
        ChildExit::Signaled(signal) => format!("it ended by signal {}", signal.get()),
    }
}

fn acquire_message(report: &AcquireReport) -> Option<String> {
    match report {
        AcquireReport::Granted { .. } => None,
        AcquireReport::Busy { ahead, reason } => Some(format!(
            "no slot is free: {}; {ahead} ahead",
            wait_reason_text(reason)
        )),
        AcquireReport::Unservable(position) => Some(unservable_message(position)),
        AcquireReport::Cancelled { end, last } => Some(wait_end_message(*end, last)),
        AcquireReport::WaiterGone(gone) => Some(gone_message(*gone)),
    }
}

/// What a `wait` that did not simply follow jobs to their end says: that there
/// was nothing to wait for (the exit code is 2, and the `outcome` of the JSON
/// says it too), that nothing is known of the name, or why the wait stopped.
fn wait_message(watched: &Watched, report: &WatchReport) -> Option<String> {
    match report {
        WatchReport::Ended(_) => None,
        WatchReport::NothingLive(row) => Some(format!(
            "nothing to wait for: {} had ended already ({})",
            followed_text(watched),
            outcome_text(&row.course.outcome)
        )),
        WatchReport::Unknown => Some(format!("no record of {}", followed_text(watched))),
        WatchReport::Stopped { end, live } => Some(match end {
            WaitEnd::Timeout => format!(
                "gave up waiting for {} to end: the wait timed out",
                jobs_text(*live)
            ),
            WaitEnd::Signal(signal) => format!(
                "stopped waiting for {} to end: received {}",
                jobs_text(*live),
                signal_name(*signal)
            ),
        }),
    }
}

fn release_message(decision: &ReleaseDecision) -> Option<String> {
    match decision {
        ReleaseDecision::Released { .. } | ReleaseDecision::AlreadyReleased => None,
        ReleaseDecision::AlreadyExpired(reason) => Some(format!(
            "the lease had already expired: {}",
            lease_expiry_text(*reason)
        )),
        ReleaseDecision::NotReleasable => Some(
            "the lease belongs to a command that lanectl runs; only the run ends it".to_owned(),
        ),
        ReleaseDecision::NotFound => Some("no such lease".to_owned()),
    }
}

fn heartbeat_message(decision: &HeartbeatDecision) -> Option<String> {
    match decision {
        HeartbeatDecision::Renewed(_) => None,
        HeartbeatDecision::Ended(end) => {
            Some(format!("the lease is over: {}", lease_end_text(*end)))
        }
        HeartbeatDecision::NotFound => Some("no such lease".to_owned()),
    }
}

/// What a cleaning that removed nothing by design says: why, and how to have
/// it remove.
fn clean_message(report: &CleanReport) -> Option<String> {
    match report.mode {
        CleanMode::On => None,
        CleanMode::DryRun => Some(
            "dry run: nothing was removed; set cleanup.mode = \"on\" (and leave out --dry-run) to remove what is listed"
                .to_owned(),
        ),
        CleanMode::Off => Some(
            "cleanup is off (cleanup.mode = \"off\"): nothing was removed".to_owned(),
        ),
    }
}

fn daemon_message(outcome: &DaemonOutcome) -> Option<String> {
    match outcome {
        DaemonOutcome::Ended(DaemonEnd::Finished) => None,
        DaemonOutcome::Ended(DaemonEnd::Abandoned) => Some(
            "stopped while a cleaning was still running and gave it up; the workspace it holds is released by itself when cleanup.max_hold is over"
                .to_owned(),
        ),
        DaemonOutcome::AlreadyRunning { state_dir } => Some(format!(
            "a daemon is already running for {}",
            state_dir.display()
        )),
    }
}

/// Why a wait ended, and where the job stood when it did.
fn wait_end_message(end: WaitEnd, last: &LinePosition) -> String {
    let position = position_text(last);
    match end {
        WaitEnd::Timeout => {
            format!("gave up waiting for a slot: the wait timed out: {position}")
        }
        WaitEnd::Signal(signal) => format!(
            "stopped waiting for a slot: received {}: {position}",
            signal_name(signal)
        ),
    }
}

/// A slot that waiting cannot give: the reason only, as there is no line.
fn unservable_message(position: &LinePosition) -> String {
    format!(
        "no slot can be had by waiting: {}",
        wait_reason_text(&position.reason)
    )
}

fn gone_message(gone: WaiterGone) -> String {
    let why = match gone {
        WaiterGone::Dropped(WaiterExpiry::OwnerGone) => "its owner's process is gone",
        WaiterGone::Dropped(WaiterExpiry::OwnerReplaced) => {
            "its owner's process id was taken by another process"
        }
        WaiterGone::Dropped(WaiterExpiry::SeenStale) => "it was not seen waiting for too long",
        WaiterGone::NotFound => "the store holds no such waiting job",
    };
    format!("the place in the line is gone: {why}; the request is not put back, run it again")
}

fn untracked_message(untracked: &Untracked) -> String {
    match untracked {
        Untracked::Unidentified(error) => {
            format!(
                "the command's process could not be identified: {}",
                chain(error)
            )
        }
        Untracked::LeaseEnded(end) => {
            format!("the lease had already ended: {}", lease_end_text(*end))
        }
        Untracked::LeaseNotFound => "the store holds no such lease".to_owned(),
        Untracked::NotWritten(error) => {
            format!("the store did not take the record: {}", chain(error))
        }
        Untracked::NotRecorded(error) => {
            format!("the daemon did not take the record: {}", chain(error))
        }
    }
}

fn lease_end_text(end: LeaseEnd) -> String {
    match end {
        LeaseEnd::Finished => "its command finished".to_owned(),
        LeaseEnd::Released => "it was released".to_owned(),
        LeaseEnd::Expired(reason) => format!("it expired: {}", lease_expiry_text(reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanectl::app::ports::RunnerError;
    use lanectl::domain::job::{ChildExit, Signal, SpawnFailure};
    use lanectl::domain::queue::WaitReason;
    use std::io;

    #[test]
    fn a_command_that_did_not_start_explains_with_its_whole_chain() {
        let report = RunReport::NotStarted {
            failure: SpawnFailure::NotFound,
            source: RunnerError::NotFound(Box::new(io::Error::other("No such file"))),
        };
        assert_eq!(
            stderr_text(&CliOutcome::Run(report)),
            "lanectl: the command could not be started: the program was not found: No such file\n"
        );
    }

    #[test]
    fn a_clean_that_removes_nothing_by_design_says_how_to_have_it_remove() {
        let report = |mode| {
            CliOutcome::Clean(CleanReport {
                holdings: Vec::new(),
                work_copies: Vec::new(),
                sweeps: Vec::new(),
                end: lanectl::app::CleanEnd::Finished,
                mode,
                workspaces: Vec::new(),
                unreadable: Vec::new(),
            })
        };
        let dry = stderr_text(&report(CleanMode::DryRun));
        assert!(
            dry.starts_with("lanectl: dry run: nothing was removed"),
            "{dry}"
        );
        assert!(dry.contains("cleanup.mode = \"on\""), "{dry}");
        let off = stderr_text(&report(CleanMode::Off));
        assert!(off.contains("cleanup is off"), "{off}");
        assert_eq!(stderr_text(&report(CleanMode::On)), "");
    }

    #[test]
    fn a_cleaning_that_a_signal_cancelled_says_which_and_that_it_closed() {
        use lanectl::domain::job::Signal;
        let cancelled = CliOutcome::CleanCancelled {
            report: CleanReport {
                holdings: Vec::new(),
                work_copies: Vec::new(),
                sweeps: Vec::new(),
                end: lanectl::app::CleanEnd::Cancelled,
                mode: CleanMode::On,
                workspaces: Vec::new(),
                unreadable: Vec::new(),
            },
            signal: Signal::Interrupt,
        };
        let text = stderr_text(&cancelled);
        assert!(
            text.starts_with("lanectl: cleaning stopped: received SIGINT"),
            "{text}"
        );
        assert!(text.contains("every hold was released"), "{text}");
    }

    #[test]
    fn a_daemon_that_gave_up_a_cleaning_says_so_and_the_hold_ending_by_itself() {
        let abandoned = CliOutcome::Daemon(DaemonOutcome::Ended(DaemonEnd::Abandoned));
        let text = stderr_text(&abandoned);
        assert!(text.contains("gave it up"), "{text}");
        assert!(text.contains("cleanup.max_hold"), "{text}");
        let finished = CliOutcome::Daemon(DaemonOutcome::Ended(DaemonEnd::Finished));
        assert_eq!(stderr_text(&finished), "");
    }

    #[test]
    fn a_run_stopped_at_its_limit_says_the_limit_and_the_time_held_in_one_line() {
        let overrun = lanectl::domain::queue::Overrun {
            limit: lanectl::domain::time::Span::from_secs(3600),
            held: lanectl::domain::time::Span::from_secs(3610),
        };
        let exit = ChildExit::Signaled(lanectl::domain::job::TerminationSignal::new(15).unwrap());
        let text = stderr_text(&CliOutcome::Run(RunReport::OverLimit { exit, overrun }));
        assert_eq!(
            text,
            "lanectl: the command was stopped: it had held its slot for 3610s, past its limit of 3600s (max_hold); it ended by signal 15\n"
        );
    }

    #[test]
    fn a_result_that_went_as_asked_says_nothing() {
        let ran = CliOutcome::Run(RunReport::Ran(ChildExit::Exited(3)));
        assert_eq!(stderr_text(&ran), "");
        assert_eq!(
            stderr_text(&CliOutcome::Release(ReleaseDecision::AlreadyReleased)),
            ""
        );
    }

    #[test]
    fn a_refused_slot_says_why_and_how_many_are_ahead() {
        let busy = AcquireReport::Busy {
            ahead: 1,
            reason: WaitReason::BehindOthers,
        };
        assert_eq!(
            stderr_text(&CliOutcome::Acquire(busy)),
            "lanectl: no slot is free: free slots are taken by the jobs ahead; 1 ahead\n"
        );
    }

    #[test]
    fn a_wait_that_ended_names_its_cause_and_where_it_stood() {
        let last = LinePosition::new(
            1,
            WaitReason::NoFreeSlot {
                holders: vec![lanectl::domain::ids::OwnerName::new("agent-b").unwrap()],
            },
        );
        let timeout = CliOutcome::Acquire(AcquireReport::Cancelled {
            end: WaitEnd::Timeout,
            last: last.clone(),
        });
        assert_eq!(
            stderr_text(&timeout),
            "lanectl: gave up waiting for a slot: the wait timed out: every slot is held (by agent-b); 1 ahead\n"
        );
        let signal = CliOutcome::Run(RunReport::Cancelled {
            end: WaitEnd::Signal(Signal::Terminate),
            last,
        });
        let text = stderr_text(&signal);
        assert!(text.contains("SIGTERM"), "{text}");
        assert!(
            text.contains("every slot is held (by agent-b); 1 ahead"),
            "{text}"
        );
    }

    #[test]
    fn a_place_with_no_event_is_said_on_stderr_and_an_inbox_says_nothing_there() {
        use lanectl::app::InboxReport;
        use lanectl::domain::watch::Seq;
        assert_eq!(
            stderr_text(&CliOutcome::NoSuchWatchEvent(Seq::new(7))),
            "lanectl: no event of the daemon is recorded at seq 7\n"
        );
        let inbox = CliOutcome::Inbox(InboxReport {
            owner: lanectl::domain::ids::OwnerQuery::new("agent-a").unwrap(),
            letters: Vec::new(),
        });
        assert_eq!(stderr_text(&inbox), "");
    }

    fn wait_of(report: WatchReport) -> CliOutcome {
        CliOutcome::Wait {
            watched: Watched::Owner(lanectl::domain::ids::OwnerQuery::new("beta").unwrap()),
            report,
        }
    }

    #[test]
    fn a_wait_whose_jobs_ended_while_it_waited_says_nothing() {
        let row = lanectl::app::HistoryRow {
            course: lanectl::domain::job::JobCourse::of(
                &crate::cli::testkit::released_job(9),
                crate::cli::testkit::at(20),
            ),
            job: crate::cli::testkit::released_job(9),
        };
        assert_eq!(stderr_text(&wait_of(WatchReport::Ended(vec![row]))), "");
    }

    #[test]
    fn a_wait_with_nothing_to_wait_for_says_that_the_last_job_had_ended_already_and_how() {
        let job =
            crate::cli::testkit::cancelled_job(lanectl::domain::job::CancelReason::WaitTimeout, 9);
        let row = lanectl::app::HistoryRow {
            course: lanectl::domain::job::JobCourse::of(&job, crate::cli::testkit::at(20)),
            job,
        };

        assert_eq!(
            stderr_text(&wait_of(WatchReport::NothingLive(row))),
            "lanectl: nothing to wait for: the jobs asked for under the name beta had ended already (cancelled: wait timeout)\n"
        );
    }

    #[test]
    fn a_wait_for_a_name_with_no_record_says_so() {
        assert_eq!(
            stderr_text(&wait_of(WatchReport::Unknown)),
            "lanectl: no record of the jobs asked for under the name beta\n"
        );
    }

    #[test]
    fn a_wait_that_stopped_says_why_and_how_many_jobs_had_not_ended() {
        let timeout = WatchReport::Stopped {
            end: WaitEnd::Timeout,
            live: 2,
        };
        assert_eq!(
            stderr_text(&wait_of(timeout)),
            "lanectl: gave up waiting for 2 jobs to end: the wait timed out\n"
        );
        let signal = WatchReport::Stopped {
            end: WaitEnd::Signal(Signal::Terminate),
            live: 1,
        };
        assert_eq!(
            stderr_text(&wait_of(signal)),
            "lanectl: stopped waiting for 1 job to end: received SIGTERM\n"
        );
    }

    #[test]
    fn a_slot_that_waiting_cannot_give_says_why_for_run_and_acquire() {
        let position = LinePosition::new(0, WaitReason::NoCapableLane);
        let expected = "lanectl: no slot can be had by waiting: no lane runs this class\n";
        assert_eq!(
            stderr_text(&CliOutcome::Run(RunReport::Unservable(position.clone()))),
            expected
        );
        assert_eq!(
            stderr_text(&CliOutcome::Acquire(AcquireReport::Unservable(position))),
            expected
        );
    }
}
