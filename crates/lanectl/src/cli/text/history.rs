//! The words of `history`, `log` and `wait`: a table of jobs, a list of events,
//! and the sentences about what a wait followed.
//!
//! ```text
//!   history  queued          owner    class  waited  ran    end      work
//!            11-29 07:02:11  agent-a  build  0s      3m12s  exit 0   cargo test
//!            11-29 07:03:40  agent-b  build  2m58s+  -      waiting  cargo build
//!            record: 2 jobs, the oldest queued 2026-11-29T07:02:11Z        (or `record: no jobs`)
//!   wait     the same lines of the jobs it followed, without the head and the last line
//!   log      11-29 07:03:40  job    <job id>  job_queued
//!            11-29 07:03:40  job    <job id>  job_waiting  no_free_slot ahead=0
//!            11-29 07:04:02  watch            stray_seen   cargo pid 4411, in /opt/u/ws
//!            11-29 07:04:30  watch            reaction_ran  schedule:free-disk: free-disk --now, exited 0
//!   inbox    11-29 07:05:10Z  worktree_removed  webapp: /abs/path/trees/a (branch wt-a)
//!            no notes for agent-a                                   (when there is none)
//! ```
//!
//! A line of `inbox` is made of the parts of a line of `log`: the time of the
//! event, its kind, and [`watch_event_detail`], the one function that words an
//! event of the daemon.
//!
//! A guard event says where its process was found, in the words of
//! [`place_text`](super::place_text): the workspace, or the directory outside
//! every workspace, or why it is not known. The event of a process below a
//! stray says `below pid N` first, as `status` does ([`origin_text`](super::origin_text)).
//!
//! # Invariants
//!
//! - Every length and every end is the value [`JobCourse`] gave; nothing here
//!   subtracts two times. A length that is still growing ends with `+`, and a
//!   run that never began is `-`.
//! - Every time is UTC and says so with a `Z`, as `MM-DD HH:MM:SSZ`, in the
//!   table of `history`, in the lines of `wait` and in `log`, by one function;
//!   the line below the table gives the full time of the oldest.
//! - The columns of a table are as wide as their widest cell, so a line is
//!   aligned with the others of the same output.
//! - The id of a job is written in full in the log, because `log --job` takes
//!   it; the table has none, as it is read by people.

use std::fmt::Write as _;

use lanectl::app::{HistoryReport, HistoryRow, InboxReport, LogReport, signal_name};
use lanectl::domain::event::Event;
use lanectl::domain::health::SkipReason;
use lanectl::domain::history::LogLine;
use lanectl::domain::holding::WarnChange;
use lanectl::domain::ids::SweepName;
use lanectl::domain::job::{
    CancelReason, ChildExit, JobEnd, JobOutcome, RunOutcome, RunSpan, SpawnFailure, WaitSpan,
    WaiterExpiry, Work,
};
use lanectl::domain::lane::Slot;
use lanectl::domain::lease::LeaseExpiry;
use lanectl::domain::time::Timestamp;
use lanectl::domain::watch::{PushFailure, SkipRecord, SweepPath, WatchEvent};
use lanectl::domain::watched::Watched;

use super::{BUILDS_UNKNOWN_TEXT, origin_text, place_text, sweep_skip_text, utc};
use crate::cli::notices::span_text;

/// The text of `history`: the table, and the line that says how many jobs there
/// are in it and when the oldest was queued.
pub fn history_text(report: &HistoryReport) -> String {
    let mut text = rows_text(&report.rows, true);
    match report.oldest {
        Some(oldest) => {
            let _ = writeln!(
                text,
                "record: {}, the oldest queued {}",
                jobs_text(report.count),
                utc(oldest)
            );
        }
        None => text.push_str("record: no jobs\n"),
    }
    text
}

/// The lines of the jobs of `rows`, one for each, with the heads of the columns
/// above them when `head` is asked for.
pub fn rows_text(rows: &[HistoryRow], head: bool) -> String {
    let mut cells: Vec<[String; 7]> = rows.iter().map(cells_of).collect();
    if head && !rows.is_empty() {
        cells.insert(0, HEAD.map(str::to_owned));
    }
    let mut widths = [0; 7];
    for line in &cells {
        for (width, cell) in widths.iter_mut().zip(line) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut text = String::new();
    for line in &cells {
        let padded: Vec<String> = line
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{cell:<width$}"))
            .collect();
        let _ = writeln!(text, "{}", padded.join("  ").trim_end());
    }
    text
}

const HEAD: [&str; 7] = ["queued", "owner", "class", "waited", "ran", "end", "work"];

fn cells_of(row: &HistoryRow) -> [String; 7] {
    let job = &row.job;
    [
        short_utc(job.queued_at()),
        job.owner().name().to_string(),
        job.class().to_string(),
        waited_text(row.course.waited),
        ran_text(row.course.ran),
        outcome_text(&row.course.outcome),
        work_text(job.work()),
    ]
}

/// `1 job` or `3 jobs`.
pub fn jobs_text(count: usize) -> String {
    if count == 1 {
        "1 job".to_owned()
    } else {
        format!("{count} jobs")
    }
}

/// A time as `MM-DD HH:MM:SSZ`, in UTC. The `Z` says so wherever the time is,
/// in the table of `history`, in the lines of `wait` (which have no head) and
/// in `log`; this is the one function that writes it.
fn short_utc(at: Timestamp) -> String {
    let full = utc(at);
    full.get(5..10)
        .zip(full.get(11..19))
        .map_or(full.clone(), |(date, time)| format!("{date} {time}Z"))
}

fn waited_text(waited: WaitSpan) -> String {
    match waited {
        WaitSpan::Done(span) => span_text(span),
        WaitSpan::SoFar(span) => format!("{}+", span_text(span)),
    }
}

fn ran_text(ran: RunSpan) -> String {
    match ran {
        RunSpan::Done(span) => span_text(span),
        RunSpan::SoFar(span) => format!("{}+", span_text(span)),
        RunSpan::NotStarted => "-".to_owned(),
    }
}

/// How a job stands or ended, in a few words.
pub fn outcome_text(outcome: &JobOutcome) -> String {
    match outcome {
        JobOutcome::Waiting => "waiting".to_owned(),
        JobOutcome::Running => "running".to_owned(),
        JobOutcome::Finished(end) => end_text(end),
        JobOutcome::Cancelled(reason) => format!("cancelled: {}", cancel_text(*reason)),
        JobOutcome::Dropped(reason) => format!("dropped: {}", waiter_expiry_text(*reason)),
        JobOutcome::Expired(reason) => format!("expired: {}", expiry_text(*reason)),
    }
}

fn end_text(end: &JobEnd) -> String {
    match end {
        JobEnd::Ran(RunOutcome::Completed(ChildExit::Exited(code))) => format!("exit {code}"),
        JobEnd::Ran(RunOutcome::Completed(ChildExit::Signaled(signal))) => {
            format!("signal {}", signal.get())
        }
        JobEnd::Ran(RunOutcome::NotStarted(_)) => "not started".to_owned(),
        JobEnd::Released { .. } => "released".to_owned(),
    }
}

fn cancel_text(reason: CancelReason) -> &'static str {
    match reason {
        CancelReason::NoWait => "no wait",
        CancelReason::WaitTimeout => "wait timeout",
        CancelReason::Signal(signal) => signal_name(signal),
        CancelReason::Unservable => "unservable",
    }
}

fn waiter_expiry_text(reason: WaiterExpiry) -> &'static str {
    match reason {
        WaiterExpiry::OwnerGone => "owner gone",
        WaiterExpiry::OwnerReplaced => "owner replaced",
        WaiterExpiry::SeenStale => "not seen waiting",
    }
}

fn expiry_text(reason: LeaseExpiry) -> &'static str {
    match reason {
        LeaseExpiry::OwnerGone => "owner gone",
        LeaseExpiry::OwnerReplaced => "owner replaced",
        LeaseExpiry::HeartbeatOverdue => "heartbeat overdue",
    }
}

/// What a job is to do, as one cell: the command line, or what the holder said.
pub fn work_text(work: &Work) -> String {
    match work {
        Work::Command(line) => {
            let mut words = vec![line.program().to_owned()];
            words.extend(line.args().iter().cloned());
            words.join(" ")
        }
        Work::Manual { what } => what.clone(),
    }
}

/// What `wait` was asked to follow, in words.
pub fn followed_text(watched: &Watched) -> String {
    match watched {
        Watched::Job(id) => format!("job {id}"),
        Watched::Lease(id) => format!("the job of lease {id}"),
        Watched::Owner(name) => format!("the jobs asked for under the name {name}"),
    }
}

/// The text of `log`: one line for each event, oldest first.
pub fn log_text(report: &LogReport) -> String {
    let lines: Vec<[String; 4]> = report.lines.iter().map(log_cells).collect();
    let mut widths = [0; 3];
    for line in &lines {
        for (width, cell) in widths.iter_mut().zip(line) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut text = String::new();
    for [at, whose, kind, detail] in &lines {
        let [w_at, w_whose, w_kind] = widths;
        let line = format!("{at:<w_at$}  {whose:<w_whose$}  {kind:<w_kind$}  {detail}");
        let _ = writeln!(text, "{}", line.trim_end());
    }
    text
}

/// The time, who it is about, the kind and what it says, of one line.
fn log_cells(line: &LogLine) -> [String; 4] {
    match line {
        LogLine::Job(event) => [
            short_utc(event.at()),
            format!("job  {}", event.job()),
            event.kind().name().to_owned(),
            job_event_detail(event),
        ],
        LogLine::Watch(line) => [
            short_utc(line.event.at()),
            "watch".to_owned(),
            line.event.kind().name().to_owned(),
            watch_event_detail(&line.event),
        ],
    }
}

/// The text of `inbox`: one line for each note, oldest first, made of the same
/// parts as a line of `log` (the time of the event, its kind and what it says;
/// `watch_event_detail` is the one place that words it), or that there is none.
pub fn inbox_text(report: &InboxReport) -> String {
    if report.letters.is_empty() {
        return format!("no notes for {}\n", report.owner);
    }
    let lines: Vec<[String; 3]> = report
        .letters
        .iter()
        .map(|letter| {
            let event = &letter.about.1;
            [
                short_utc(event.at()),
                event.kind().name().to_owned(),
                watch_event_detail(event),
            ]
        })
        .collect();
    let mut widths = [0; 2];
    for line in &lines {
        for (width, cell) in widths.iter_mut().zip(line) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut text = String::new();
    for [at, kind, detail] in &lines {
        let [w_at, w_kind] = widths;
        let line = format!("{at:<w_at$}  {kind:<w_kind$}  {detail}");
        let _ = writeln!(text, "{}", line.trim_end());
    }
    text
}

/// What an event of a job says beyond its kind and its time.
pub fn job_event_detail(event: &Event) -> String {
    match event {
        Event::JobQueued { .. }
        | Event::LeaseGranted {
            slot: Slot::Capacity,
            ..
        } => String::new(),
        // A grant above the capacity names its slot; one within it reads as
        // it always did.
        Event::LeaseGranted {
            slot: slot @ Slot::Burst,
            ..
        } => slot.name().to_owned(),
        Event::JobWaiting { waiting, .. } => {
            format!("{} ahead={}", waiting.kind.name(), waiting.ahead)
        }
        Event::JobFinished { end, .. } => end_text(end),
        Event::LeaseExpired { reason, .. } => expiry_text(*reason).to_owned(),
        Event::JobCancelled { reason, .. } => cancel_text(*reason).to_owned(),
        Event::WaiterDropped { reason, .. } => waiter_expiry_text(*reason).to_owned(),
    }
}

/// Why a sweep did not run, as the record kept it: in the words of `clean`, or,
/// for a record that kept no doubt, that it could not be told whether a build
/// runs.
fn skip_record_text(why: &SkipRecord) -> String {
    match why {
        SkipRecord::Known(skip) => sweep_skip_text(skip),
        SkipRecord::BuildsUnknownUnrecorded => BUILDS_UNKNOWN_TEXT.to_owned(),
    }
}

/// Why an order or one reaction of it was not run, as `log` words it: the
/// name of the reason, and what it carries (when the interval is over, or what
/// keeps the machine from being quiet and how many there are of it).
fn skip_reason_detail(reason: SkipReason) -> String {
    let name = reason.label().name();
    match reason {
        SkipReason::Busy
        | SkipReason::ShuttingDown
        | SkipReason::Unchecked
        | SkipReason::Preempted => name.to_owned(),
        SkipReason::TooSoon { again_at } => format!("{name} until {}", utc(again_at)),
        SkipReason::NotQuiet(why) => match why.count() {
            Some(count) => format!("{name} {}={count}", why.kind().name()),
            None => format!("{name} {}", why.kind().name()),
        },
    }
}

/// What an event of the daemon says beyond its kind and its time.
pub fn watch_event_detail(event: &WatchEvent) -> String {
    match event {
        WatchEvent::DaemonStarted { .. } | WatchEvent::DaemonStopped { .. } => String::new(),
        WatchEvent::StraySeen {
            process,
            recipe,
            place,
            origin,
            ..
        } => format!(
            "{recipe} pid {}, {}{}",
            process.pid(),
            origin_text(*origin),
            place_text(place)
        ),
        WatchEvent::StrayCleared {
            process,
            reason,
            place,
            origin,
            ..
        } => format!(
            "pid {} {}, {}{}",
            process.pid(),
            reason.name(),
            origin_text(*origin),
            place_text(place)
        ),
        WatchEvent::StopAsked {
            process,
            kind,
            place,
            origin,
            ..
        }
        | WatchEvent::StopDenied {
            process,
            kind,
            place,
            origin,
            ..
        } => {
            format!(
                "pid {} {}, {}{}",
                process.pid(),
                kind.name(),
                origin_text(*origin),
                place_text(place)
            )
        }
        WatchEvent::ProcessStopped {
            process,
            by,
            place,
            origin,
            ..
        } => {
            format!(
                "pid {} {}, {}{}",
                process.pid(),
                by.name(),
                origin_text(*origin),
                place_text(place)
            )
        }
        WatchEvent::GaugeAlert { alarm, repeat, .. } => {
            format!("{}{}", alarm.name(), if *repeat { " again" } else { "" })
        }
        WatchEvent::GaugeRecovered { alarm, .. } => alarm.name(),
        WatchEvent::ProbeFailing { gauge, .. } | WatchEvent::ProbeBack { gauge, .. } => {
            gauge.name()
        }
        WatchEvent::ReactionAbandoned { owner, .. } => owner.name(),
        WatchEvent::ReactionPreempted { owner, by, .. } => {
            format!("{}: cut short by {}", owner.name(), by.name())
        }
        WatchEvent::ReactionSkipped { owner, reason, .. } => {
            format!("{}: {}", owner.name(), skip_reason_detail(*reason))
        }
        WatchEvent::ReactionRan {
            owner,
            command,
            outcome,
            ..
        } => {
            let mut words = vec![command.program().to_owned()];
            words.extend(command.args().iter().cloned());
            format!(
                "{}: {}, {}",
                owner.name(),
                words.join(" "),
                reaction_end_text(*outcome)
            )
        }
        WatchEvent::ReactionTimedOut { owner, what, .. } => {
            let mut words = vec![what.name().to_owned()];
            if let Some(command) = what.command() {
                words.push(command.program().to_owned());
                words.extend(command.args().iter().cloned());
            }
            if let Some(project) = what.project() {
                words.push(project.to_string());
            }
            format!("{}: timed out, {}", owner.name(), words.join(" "))
        }
        WatchEvent::ArtifactsPurged {
            workspace,
            removed,
            dry_run,
            ..
        } => format!(
            "{workspace}: {} removed{}",
            removed.len(),
            if *dry_run { " (dry run)" } else { "" }
        ),
        WatchEvent::ArtifactKept { workspace, .. } => workspace.to_string(),
        WatchEvent::CleanToolRan {
            workspace, program, ..
        } => format!("{workspace}: {}", program.as_str()),
        WatchEvent::SweepRan { name, path, .. } | WatchEvent::SweepRemoved { name, path, .. } => {
            sweep_label(name, path)
        }
        WatchEvent::SweepSkipped {
            name, path, why, ..
        } => {
            format!("{}: {}", sweep_label(name, path), skip_record_text(why))
        }
        WatchEvent::WorkspaceKept { path, by, .. }
        | WatchEvent::WorkspaceUnkept {
            path,
            by,
            lapsed: None,
            ..
        } => format!("{} by {by}", path.as_str()),
        WatchEvent::WorkspaceUnkept {
            path,
            by,
            lapsed: Some(idle),
            ..
        } => format!(
            "{} by {by}, lapsed after {} unused",
            path.as_str(),
            span_text(*idle)
        ),
        WatchEvent::WorktreeRemoved {
            project,
            path,
            branch,
            ..
        } => match branch {
            Some(branch) => format!("{project}: {path} (branch {branch})"),
            None => format!("{project}: {path}"),
        },
        WatchEvent::PushFailed { seq, rule, why, .. } => {
            format!("{rule}: event {seq}, {}", push_failure_text(*why))
        }
        WatchEvent::DiskUnaccounted {
            dir,
            residual,
            reported_before,
            ..
        } => match reported_before {
            Some(before) => format!(
                "{dir}: {residual} that no holding accounts for, {before} when last reported"
            ),
            None => format!("{dir}: {residual} that no holding accounts for"),
        },
        WatchEvent::HoldingWarned {
            holding, change, ..
        } => match change {
            WarnChange::Entered { size, cap } => {
                format!("{holding}: {size} is above {}", cap.high())
            }
            WarnChange::Left { size, cap } => {
                format!("{holding}: {size} is back to {} or under", cap.low())
            }
        },
        WatchEvent::WorkCopyRemoved {
            holding,
            root,
            size,
            ..
        } => format!("{holding}: {root} removed, {size}"),
    }
}

/// A sweep by its name, and by the holding that names it when one does.
fn sweep_label(name: &SweepName, path: &SweepPath) -> String {
    match path.holding() {
        Some(holding) => format!("{name} (holding {holding})"),
        None => name.to_string(),
    }
}

/// How the command of a reaction ended, in a few words: `exited 0`, `killed by
/// signal 9`, or `could not start` and why.
fn reaction_end_text(outcome: RunOutcome) -> String {
    match outcome {
        RunOutcome::Completed(ChildExit::Exited(code)) => format!("exited {code}"),
        RunOutcome::Completed(ChildExit::Signaled(signal)) => {
            format!("killed by signal {}", signal.get())
        }
        RunOutcome::NotStarted(SpawnFailure::NotFound) => {
            "could not start: the program was not found".to_owned()
        }
        RunOutcome::NotStarted(SpawnFailure::NotExecutable) => {
            "could not start: the program cannot be executed".to_owned()
        }
        RunOutcome::NotStarted(SpawnFailure::Other) => "could not start".to_owned(),
    }
}

/// Why a push did not deliver, in a few words.
fn push_failure_text(why: PushFailure) -> String {
    let exit_text = |exit: ChildExit| match exit {
        ChildExit::Exited(code) => format!("exit {code}"),
        ChildExit::Signaled(signal) => format!("signal {}", signal.get()),
    };
    match why {
        PushFailure::NotStarted(_) => "not started".to_owned(),
        PushFailure::Failed(exit) => exit_text(exit),
        PushFailure::TimedOut(exit) => format!("timed out, {}", exit_text(exit)),
        PushFailure::EndUnknown => "end unknown".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::testkit;
    use lanectl::domain::event::JobWaiting;
    use lanectl::domain::ids::JobId;
    use lanectl::domain::job::{CancelReason, JobCourse};
    use lanectl::domain::queue::WaitKind;
    use uuid::Uuid;

    fn row(job: lanectl::domain::job::Job, now: i64) -> HistoryRow {
        HistoryRow {
            course: JobCourse::of(&job, testkit::at(now)),
            job,
        }
    }

    #[test]
    fn a_job_that_ended_has_its_waiting_and_running_times_and_how_it_ended() {
        let report = HistoryReport {
            rows: vec![row(testkit::released_job(193), 1_000)],
            count: 1,
            oldest: Some(testkit::at(1)),
        };

        let text = history_text(&report);

        assert_eq!(
            text,
            "queued           owner  class  waited  ran    end       work\n\
             01-01 00:00:01Z  alpha  build  0s      3m12s  released  building\n\
             record: 1 job, the oldest queued 1970-01-01T00:00:01Z\n"
        );
    }

    #[test]
    fn a_job_that_waits_has_its_time_so_far_with_a_plus_and_no_run() {
        let (mut queue, _) = testkit::granted();
        let waiting = testkit::waiting_behind(&mut queue);
        let report = HistoryReport {
            rows: vec![row(waiting, 183)],
            count: 1,
            oldest: Some(testkit::at(5)),
        };

        let text = history_text(&report);

        let line = text.lines().nth(1).unwrap();
        assert!(line.starts_with("01-01 00:00:05Z  beta"), "{line}");
        assert!(line.contains("2m58s+  -  "), "{line}");
        assert!(line.ends_with("waiting  testing"), "{line}");
    }

    #[test]
    fn a_job_cancelled_in_the_line_says_how_long_it_waited_and_why_it_ended() {
        let cancelled = row(testkit::cancelled_job(CancelReason::WaitTimeout, 65), 100);

        let text = rows_text(&[cancelled], false);

        assert_eq!(
            text,
            "01-01 00:00:05Z  beta  build  1m  -  cancelled: wait timeout  testing\n"
        );
    }

    #[test]
    fn no_job_is_said_in_the_last_line_and_has_no_table() {
        let report = HistoryReport {
            rows: Vec::new(),
            count: 0,
            oldest: None,
        };
        assert_eq!(history_text(&report), "record: no jobs\n");
    }

    #[test]
    fn the_lines_of_a_wait_have_no_head_and_no_record_line() {
        let text = rows_text(&[row(testkit::released_job(10), 20)], false);
        assert_eq!(text.lines().count(), 1);
        assert!(text.starts_with("01-01 00:00:01Z  alpha"), "{text}");
    }

    #[test]
    fn one_job_is_said_in_the_singular() {
        assert_eq!(jobs_text(1), "1 job");
        assert_eq!(jobs_text(0), "0 jobs");
        assert_eq!(jobs_text(12), "12 jobs");
    }

    #[test]
    fn a_grant_above_the_capacity_is_marked_burst_in_the_log() {
        let job = JobId::new(Uuid::from_u128(7));
        let granted = |slot| Event::LeaseGranted {
            job,
            at: testkit::at(10),
            slot,
        };
        assert_eq!(job_event_detail(&granted(Slot::Capacity)), "");
        assert_eq!(job_event_detail(&granted(Slot::Burst)), "burst");
        let waiting = Event::JobWaiting {
            job,
            at: testkit::at(10),
            waiting: JobWaiting {
                kind: WaitKind::ResourcesShort,
                ahead: 0,
            },
        };
        assert_eq!(job_event_detail(&waiting), "resources_short ahead=0");
    }

    #[test]
    fn a_log_line_says_when_whose_what_kind_and_what_it_says() {
        let job = JobId::new(Uuid::from_u128(7));
        let report = LogReport {
            lines: vec![
                LogLine::Job(Event::JobQueued {
                    job,
                    at: testkit::at(10),
                }),
                LogLine::Job(Event::JobWaiting {
                    job,
                    at: testkit::at(10),
                    waiting: JobWaiting {
                        kind: WaitKind::NoFreeSlot,
                        ahead: 0,
                    },
                }),
                LogLine::Watch(lanectl::domain::history::WatchLine::new(
                    lanectl::domain::watch::Seq::new(3),
                    WatchEvent::DaemonStarted {
                        at: testkit::at(12),
                    },
                )),
            ],
        };

        let text = log_text(&report);

        let words: Vec<Vec<&str>> = text
            .lines()
            .map(|line| line.split_whitespace().collect())
            .collect();
        let id = job.to_string();
        assert_eq!(
            words,
            vec![
                vec!["01-01", "00:00:10Z", "job", id.as_str(), "job_queued"],
                vec![
                    "01-01",
                    "00:00:10Z",
                    "job",
                    id.as_str(),
                    "job_waiting",
                    "no_free_slot",
                    "ahead=0"
                ],
                vec!["01-01", "00:00:12Z", "watch", "daemon_started"],
            ]
        );
        // The kinds start in one column.
        let columns: Vec<usize> = text
            .lines()
            .zip(["job_queued", "job_waiting", "daemon_started"])
            .map(|(line, kind)| line.find(kind).unwrap())
            .collect();
        assert!(columns.windows(2).all(|pair| pair[0] == pair[1]), "{text}");
    }

    fn note(id: i64, seq: i64, path: &str, branch: Option<&str>) -> lanectl::domain::inbox::Letter {
        use lanectl::domain::ids::OwnerName;
        use lanectl::domain::inbox::{Letter, LetterId, Read};
        use lanectl::domain::watch::Seq;
        use lanectl::domain::worktree::{BranchName, ProjectName};
        Letter {
            id: LetterId::new(id),
            to: OwnerName::new("agent-a").unwrap(),
            about: (
                Seq::new(seq),
                WatchEvent::WorktreeRemoved {
                    at: testkit::at(5),
                    project: ProjectName::new("webapp").unwrap(),
                    path: path.to_owned(),
                    branch: branch.map(|branch| BranchName::new(branch).unwrap()),
                },
            ),
            at: testkit::at(6),
            read: Read::Unread,
        }
    }

    #[test]
    fn an_inbox_has_a_line_for_each_note_made_of_the_parts_of_a_line_of_log() {
        let report = InboxReport {
            owner: lanectl::domain::ids::OwnerQuery::new("agent-a").unwrap(),
            letters: vec![
                note(1, 3, "/abs/path/trees/a", Some("wt-a")),
                note(2, 4, "/abs/path/trees/b", None),
            ],
        };

        let text = inbox_text(&report);

        assert_eq!(
            text,
            "01-01 00:00:05Z  worktree_removed  webapp: /abs/path/trees/a (branch wt-a)\n\
             01-01 00:00:05Z  worktree_removed  webapp: /abs/path/trees/b\n"
        );
        // The words after the kind are what `log` says of the event.
        let event = &report.letters[0].about.1;
        assert!(text.contains(&watch_event_detail(event)));
    }

    #[test]
    fn an_inbox_with_no_note_says_so_with_the_owner() {
        let report = InboxReport {
            owner: lanectl::domain::ids::OwnerQuery::new("agent-a").unwrap(),
            letters: Vec::new(),
        };
        assert_eq!(inbox_text(&report), "no notes for agent-a\n");
    }

    #[test]
    fn a_keep_the_daemon_removed_because_it_went_unused_says_so_and_after_how_long() {
        use lanectl::domain::cleanup::KeepPath;
        use lanectl::domain::ids::OwnerName;
        use lanectl::domain::time::Span;
        let said = |lapsed| {
            watch_event_detail(&WatchEvent::WorkspaceUnkept {
                at: testkit::at(1),
                path: KeepPath::new("/w/a").unwrap(),
                by: OwnerName::new("alpha").unwrap(),
                lapsed,
            })
        };
        assert_eq!(said(None), "/w/a by alpha");
        assert_eq!(
            said(Some(Span::from_secs(3600))),
            "/w/a by alpha, lapsed after 1h unused"
        );
    }

    #[test]
    fn a_push_that_failed_says_the_rule_the_event_and_why() {
        use lanectl::domain::ids::PushName;
        use lanectl::domain::job::{ChildExit, SpawnFailure};
        use lanectl::domain::watch::Seq;
        let said = |why| {
            watch_event_detail(&WatchEvent::PushFailed {
                at: testkit::at(1),
                seq: Seq::new(7),
                rule: PushName::new("tell-agents").unwrap(),
                why,
            })
        };
        assert_eq!(
            said(PushFailure::Failed(ChildExit::Exited(3))),
            "tell-agents: event 7, exit 3"
        );
        assert_eq!(
            said(PushFailure::TimedOut(ChildExit::Exited(0))),
            "tell-agents: event 7, timed out, exit 0"
        );
        assert_eq!(
            said(PushFailure::NotStarted(SpawnFailure::NotFound)),
            "tell-agents: event 7, not started"
        );
        assert_eq!(
            said(PushFailure::EndUnknown),
            "tell-agents: event 7, end unknown"
        );
    }

    #[test]
    fn a_sweep_that_did_not_run_says_why_in_the_words_of_clean_and_the_json_has_the_same_detail() {
        use crate::cli::dto::to_json;
        use crate::cli::exit::CliOutcome;
        use lanectl::domain::cleanup::SweepSkip;
        use lanectl::domain::guard::{TableName, Unsure, Unsures};
        use lanectl::domain::history::{LogLine, WatchLine};
        use lanectl::domain::ids::SweepName;
        use lanectl::domain::owner::ProcessIdentity;
        use lanectl::domain::watch::Seq;
        let skipped = |why| WatchEvent::SweepSkipped {
            at: testkit::at(1),
            name: SweepName::new("caches").unwrap(),
            path: SweepPath::Free,
            why,
        };
        let known = skipped(SkipRecord::Known(SweepSkip::BuildsUnknown(
            Unsures::of(vec![Unsure::Command {
                process: ProcessIdentity::new(9711, testkit::at(1)),
                name: TableName::of("rustc"),
            }])
            .unwrap(),
        )));
        let earlier = skipped(SkipRecord::BuildsUnknownUnrecorded);
        let ran_out = skipped(SkipRecord::Known(SweepSkip::BuildsRunning(2)));
        assert_eq!(
            watch_event_detail(&known),
            "caches: whether a build runs on the machine could not be told: the command of pid 9711 (rustc) could not be read"
        );
        assert_eq!(
            watch_event_detail(&earlier),
            "caches: whether a build runs on the machine could not be told"
        );
        assert_eq!(
            watch_event_detail(&ran_out),
            "caches: 2 builds run on the machine"
        );
        let json = serde_json::from_str::<serde_json::Value>(
            &to_json(&CliOutcome::Log(LogReport {
                lines: vec![LogLine::Watch(WatchLine::new(Seq::new(1), known))],
            }))
            .unwrap()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            json["lines"][0]["detail"],
            "caches: whether a build runs on the machine could not be told: the command of pid 9711 (rustc) could not be read"
        );
    }

    #[test]
    fn a_sweep_of_a_holding_says_which_holding_names_it() {
        use lanectl::domain::cleanup::ToolEnd;
        use lanectl::domain::ids::HoldingName;
        let ran = WatchEvent::SweepRan {
            at: testkit::at(1),
            name: SweepName::new("docker-volumes").unwrap(),
            path: SweepPath::Holding(HoldingName::new("docker").unwrap()),
            end: ToolEnd::Exited(0),
        };
        assert_eq!(watch_event_detail(&ran), "docker-volumes (holding docker)");
    }

    #[test]
    fn a_sweep_that_removed_itself_is_named_like_one_that_ran_and_one_not_placed_says_why() {
        use lanectl::domain::cleanup::{RemovalEnd, RemovalStop, SweepSkip};
        use lanectl::domain::holding::PlaceProblem;
        let removed = WatchEvent::SweepRemoved {
            at: testkit::at(1),
            name: SweepName::new("gradle").unwrap(),
            path: SweepPath::Free,
            end: RemovalEnd::Stopped {
                why: RemovalStop::NoRoom,
                removed: 0,
            },
        };
        assert_eq!(watch_event_detail(&removed), "gradle");
        let unplaced = WatchEvent::SweepSkipped {
            at: testkit::at(2),
            name: SweepName::new("gradle").unwrap(),
            path: SweepPath::Free,
            why: SkipRecord::Known(SweepSkip::Unplaced(PlaceProblem::Missing)),
        };
        assert_eq!(
            watch_event_detail(&unplaced),
            "gradle: nothing is at the directory it frees space on"
        );
    }

    #[test]
    fn what_the_census_found_and_the_warnings_are_worded_with_their_sizes() {
        use lanectl::domain::census::DirPath;
        use lanectl::domain::health::Bytes;
        use lanectl::domain::holding::SizeCap;
        use lanectl::domain::ids::HoldingName;
        const GIB: u64 = 1024 * 1024 * 1024;
        let found = |reported_before| WatchEvent::DiskUnaccounted {
            at: testkit::at(1),
            dir: DirPath::new("/home/me/.cache").unwrap(),
            residual: Bytes::new(3 * GIB),
            reported_before,
        };
        assert_eq!(
            watch_event_detail(&found(None)),
            "/home/me/.cache: 3 GiB that no holding accounts for"
        );
        assert_eq!(
            watch_event_detail(&found(Some(Bytes::new(2 * GIB)))),
            "/home/me/.cache: 3 GiB that no holding accounts for, 2 GiB when last reported"
        );
        let cap = SizeCap::new(Bytes::new(30 * GIB), Bytes::new(20 * GIB)).unwrap();
        let warned = |change| WatchEvent::HoldingWarned {
            at: testkit::at(1),
            holding: HoldingName::new("claude").unwrap(),
            change,
        };
        assert_eq!(
            watch_event_detail(&warned(WarnChange::Entered {
                size: Bytes::new(31 * GIB),
                cap
            })),
            "claude: 31 GiB is above 30 GiB"
        );
        assert_eq!(
            watch_event_detail(&warned(WarnChange::Left {
                size: Bytes::new(19 * GIB),
                cap
            })),
            "claude: 19 GiB is back to 20 GiB or under"
        );
    }

    #[test]
    fn a_work_copy_that_was_removed_says_which_root_and_how_much_it_took() {
        use lanectl::domain::health::Bytes;
        use lanectl::domain::holding::HoldingRoot;
        use lanectl::domain::ids::HoldingName;
        let removed = WatchEvent::WorkCopyRemoved {
            at: testkit::at(1),
            holding: HoldingName::new("agent-copy").unwrap(),
            root: HoldingRoot::new("/work/copies/agent-1").unwrap(),
            size: Bytes::new(3 << 30),
        };
        assert_eq!(
            watch_event_detail(&removed),
            "agent-copy: /work/copies/agent-1 removed, 3 GiB"
        );
    }

    #[test]
    fn a_reaction_that_ran_says_how_its_command_ended() {
        use lanectl::domain::health::{ReactionOwner, ScheduleName};
        use lanectl::domain::job::{CommandLine, TerminationSignal};
        let said = |outcome| {
            watch_event_detail(&WatchEvent::ReactionRan {
                at: testkit::at(1),
                owner: ReactionOwner::Schedule(ScheduleName::new("free-disk").unwrap()),
                command: CommandLine::new("free-disk", vec!["--now".into()]),
                outcome,
            })
        };
        assert_eq!(
            said(RunOutcome::Completed(ChildExit::Exited(0))),
            "schedule:free-disk: free-disk --now, exited 0"
        );
        assert_eq!(
            said(RunOutcome::Completed(ChildExit::Exited(3))),
            "schedule:free-disk: free-disk --now, exited 3"
        );
        let nine = TerminationSignal::new(9).unwrap();
        assert_eq!(
            said(RunOutcome::Completed(ChildExit::Signaled(nine))),
            "schedule:free-disk: free-disk --now, killed by signal 9"
        );
        assert_eq!(
            said(RunOutcome::NotStarted(SpawnFailure::NotFound)),
            "schedule:free-disk: free-disk --now, could not start: the program was not found"
        );
        assert_eq!(
            said(RunOutcome::NotStarted(SpawnFailure::NotExecutable)),
            "schedule:free-disk: free-disk --now, could not start: the program cannot be executed"
        );
        assert_eq!(
            said(RunOutcome::NotStarted(SpawnFailure::Other)),
            "schedule:free-disk: free-disk --now, could not start"
        );
    }

    #[test]
    fn what_wait_followed_is_said_by_the_name_it_was_given() {
        let owner = lanectl::domain::ids::OwnerQuery::new("beta").unwrap();
        assert_eq!(
            followed_text(&Watched::Owner(owner)),
            "the jobs asked for under the name beta"
        );
    }
}
