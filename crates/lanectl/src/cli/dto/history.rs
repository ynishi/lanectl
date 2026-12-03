//! The JSON of `history`, `log`, `inbox` and `wait`.
//!
//! ```text
//!   {"outcome":"history","jobs":[JOB..],"count":2,"oldest_queued_at_micros":0}
//!   {"outcome":"log","lines":[{"source":"job","at_micros":0,"job":"<uuid>","kind":"job_waiting",
//!                              "detail":{"reason":"no_free_slot","ahead":0}},
//!                             {"source":"watch","seq":7,"at_micros":0,"kind":"stray_seen","detail":"cargo pid 4411","to":[]}]}
//!   {"outcome":"no_such_event","seq":7}                  (`log --watch-seq`: no event is at that place)
//!   {"outcome":"inbox","owner":"agent-a","notes":[{"source":"watch","seq":7,"at_micros":0,"kind":"worktree_removed",
//!                                                  "detail":"webapp: /abs/path/trees/a","to":["agent-a"],"read_at_micros":null}]}
//!   {"outcome":"ended","jobs":[JOB..]}                  (`wait`: every job followed has ended)
//!   {"outcome":"nothing_to_wait_for","job":JOB}         (`wait`: the last job had ended already)
//!   {"outcome":"unknown"}                               (`wait`: no record of what was named)
//!   {"outcome":"stopped","reason":{"kind":"timeout"},"live":1}
//!
//!   JOB  {"job":"<uuid>","owner":"..","class":"build","workspace":"..","work":{"kind":"command",..},
//!         "queued_at_micros":0,"waited":{"state":"done","micros":0},"ran":{"state":"not_started"},
//!         "end":{"kind":"waiting"}}
//! ```
//!
//! The lengths are the ones [`JobCourse`](lanectl::domain::job::JobCourse)
//! gave: `done` for one that is over and `so_far` for one that still grows.
//! An event of the daemon has its words as one string in `detail`, the words
//! the text of `log` uses; an event of a job has its parts as fields. An event
//! of the daemon also has its place in the record (`seq`, which `log --watch-seq`
//! takes) and the owners whose inbox holds a note about it (`to`, empty when
//! none does). A `reaction_ran` event also has how its command ended as fields
//! (`outcome`, the same object as a job's `outcome`: `{"kind":"completed",
//! "child":{"state":"exited","code":0}}` or `{"kind":"not_started",
//! "failure":"not_found"}`); any other event leaves it out. A note of an inbox
//! is the event as `log` shows it, with `read_at_micros`: null for a note that
//! was unread when it was listed.

use std::collections::BTreeSet;

use lanectl::app::{HistoryReport, HistoryRow, InboxReport, LogReport, WatchReport};
use lanectl::domain::event::Event;
use lanectl::domain::history::{LogLine, WatchLine};
use lanectl::domain::ids::OwnerName;
use lanectl::domain::inbox::{Letter, Read};
use lanectl::domain::job::{CancelReason, JobEnd, JobOutcome, RunOutcome, RunSpan, WaitSpan};
use lanectl::domain::lane::Slot;
use lanectl::domain::queue::WaitKind;
use lanectl::domain::watch::{Seq, WatchEvent};
use serde::Serialize;

use super::guard::PlaceDto;
use super::report::WorkDto;
use super::results::{ChildDto, FailureDto};
use super::{LeaseExpiryDto, SignalDto, WaitEndDto, WaiterExpiryDto};
use crate::cli::text::watch_event_detail;

#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum WaitedDto {
    Done { micros: u64 },
    SoFar { micros: u64 },
}

impl From<WaitSpan> for WaitedDto {
    fn from(waited: WaitSpan) -> Self {
        match waited {
            WaitSpan::Done(span) => Self::Done {
                micros: span.as_micros(),
            },
            WaitSpan::SoFar(span) => Self::SoFar {
                micros: span.as_micros(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum RanDto {
    Done { micros: u64 },
    SoFar { micros: u64 },
    NotStarted,
}

impl From<RunSpan> for RanDto {
    fn from(ran: RunSpan) -> Self {
        match ran {
            RunSpan::Done(span) => Self::Done {
                micros: span.as_micros(),
            },
            RunSpan::SoFar(span) => Self::SoFar {
                micros: span.as_micros(),
            },
            RunSpan::NotStarted => Self::NotStarted,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum RunOutcomeDto {
    Completed { child: ChildDto },
    NotStarted { failure: FailureDto },
}

impl From<RunOutcome> for RunOutcomeDto {
    fn from(outcome: RunOutcome) -> Self {
        match outcome {
            RunOutcome::Completed(child) => Self::Completed {
                child: child.into(),
            },
            RunOutcome::NotStarted(failure) => Self::NotStarted {
                failure: failure.into(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum JobEndDto {
    Ran { outcome: RunOutcomeDto },
    Released { result: Option<String> },
}

impl From<&JobEnd> for JobEndDto {
    fn from(end: &JobEnd) -> Self {
        match end {
            JobEnd::Ran(outcome) => Self::Ran {
                outcome: (*outcome).into(),
            },
            JobEnd::Released { result } => Self::Released {
                result: result.clone(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum CancelReasonDto {
    NoWait,
    WaitTimeout,
    Signal { signal: SignalDto },
    Unservable,
}

impl From<CancelReason> for CancelReasonDto {
    fn from(reason: CancelReason) -> Self {
        match reason {
            CancelReason::NoWait => Self::NoWait,
            CancelReason::WaitTimeout => Self::WaitTimeout,
            CancelReason::Signal(signal) => Self::Signal {
                signal: signal.into(),
            },
            CancelReason::Unservable => Self::Unservable,
        }
    }
}

/// How a job stands or ended: what [`JobOutcome`] says.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum EndDto {
    Waiting,
    Running,
    Finished { end: JobEndDto },
    Cancelled { reason: CancelReasonDto },
    Dropped { why: WaiterExpiryDto },
    Expired { why: LeaseExpiryDto },
}

impl From<&JobOutcome> for EndDto {
    fn from(outcome: &JobOutcome) -> Self {
        match outcome {
            JobOutcome::Waiting => Self::Waiting,
            JobOutcome::Running => Self::Running,
            JobOutcome::Finished(end) => Self::Finished { end: end.into() },
            JobOutcome::Cancelled(reason) => Self::Cancelled {
                reason: (*reason).into(),
            },
            JobOutcome::Dropped(why) => Self::Dropped { why: (*why).into() },
            JobOutcome::Expired(why) => Self::Expired { why: (*why).into() },
        }
    }
}

/// One job, with how long it waited and ran and how it stands or ended.
#[derive(Debug, Serialize)]
pub(super) struct JobDto {
    job: String,
    owner: String,
    class: String,
    workspace: String,
    work: WorkDto,
    queued_at_micros: i64,
    waited: WaitedDto,
    ran: RanDto,
    end: EndDto,
}

impl From<&HistoryRow> for JobDto {
    fn from(row: &HistoryRow) -> Self {
        let job = &row.job;
        Self {
            job: job.id().to_string(),
            owner: job.owner().name().to_string(),
            class: job.class().to_string(),
            workspace: job.workspace().to_string(),
            work: job.work().into(),
            queued_at_micros: job.queued_at().as_micros(),
            waited: row.course.waited.into(),
            ran: row.course.ran.into(),
            end: (&row.course.outcome).into(),
        }
    }
}

/// The JSON of `history`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum HistoryDto {
    History {
        jobs: Vec<JobDto>,
        count: usize,
        oldest_queued_at_micros: Option<i64>,
    },
}

impl From<&HistoryReport> for HistoryDto {
    fn from(report: &HistoryReport) -> Self {
        Self::History {
            jobs: report.rows.iter().map(JobDto::from).collect(),
            count: report.count,
            oldest_queued_at_micros: report.oldest.map(|oldest| oldest.as_micros()),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum WaitKindDto {
    NoFreeSlot,
    BehindOthers,
    NoCapableLane,
    LaneOff,
    WorkspaceBeingCleaned,
    ResourcesShort,
    ResourcesUnknown,
    BurstSettling,
}

impl From<WaitKind> for WaitKindDto {
    fn from(kind: WaitKind) -> Self {
        match kind {
            WaitKind::NoFreeSlot => Self::NoFreeSlot,
            WaitKind::BehindOthers => Self::BehindOthers,
            WaitKind::NoCapableLane => Self::NoCapableLane,
            WaitKind::LaneOff => Self::LaneOff,
            WaitKind::WorkspaceBeingCleaned => Self::WorkspaceBeingCleaned,
            WaitKind::ResourcesShort => Self::ResourcesShort,
            WaitKind::ResourcesUnknown => Self::ResourcesUnknown,
            WaitKind::BurstSettling => Self::BurstSettling,
        }
    }
}

/// What an event of a job says beyond its kind and its time. A grant within
/// the capacity says nothing, as it always did; a grant above it says
/// `{"slot": "burst"}`.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(super) enum JobEventDetailDto {
    None(()),
    Granted { slot: &'static str },
    Waiting { reason: WaitKindDto, ahead: usize },
    Finished { end: JobEndDto },
    Expired { why: LeaseExpiryDto },
    Cancelled { reason: CancelReasonDto },
    Dropped { why: WaiterExpiryDto },
}

impl From<&Event> for JobEventDetailDto {
    fn from(event: &Event) -> Self {
        match event {
            Event::JobQueued { .. }
            | Event::LeaseGranted {
                slot: Slot::Capacity,
                ..
            } => Self::None(()),
            Event::LeaseGranted {
                slot: slot @ Slot::Burst,
                ..
            } => Self::Granted { slot: slot.name() },
            Event::JobWaiting { waiting, .. } => Self::Waiting {
                reason: waiting.kind.into(),
                ahead: waiting.ahead,
            },
            Event::JobFinished { end, .. } => Self::Finished { end: end.into() },
            Event::LeaseExpired { reason, .. } => Self::Expired {
                why: (*reason).into(),
            },
            Event::JobCancelled { reason, .. } => Self::Cancelled {
                reason: (*reason).into(),
            },
            Event::WaiterDropped { reason, .. } => Self::Dropped {
                why: (*reason).into(),
            },
        }
    }
}

/// One line of the log.
#[derive(Debug, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub(super) enum LogLineDto {
    Job {
        at_micros: i64,
        job: String,
        kind: &'static str,
        detail: JobEventDetailDto,
    },
    Watch(WatchLineDto),
}

/// An event of the daemon: what `log --json` shows of it and what `inbox
/// --json` shows of a note about it.
#[derive(Debug, Serialize)]
pub(super) struct WatchLineDto {
    /// Where the event is in the record of the daemon.
    seq: i64,
    at_micros: i64,
    kind: &'static str,
    detail: String,
    /// The owners whose inbox holds a note about the event; empty when none
    /// does.
    to: Vec<String>,
    /// Where the process of a guard event was found (`place`, `cwd` and
    /// `workspace`): set for the guard's events and for no other.
    #[serde(flatten)]
    place: Option<PlaceDto>,
    /// `below` and the pid of the stray, for the event of a process below
    /// one; left out for a stray of its own and for any other event.
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    root_pid: Option<u32>,
    /// How the command of a reaction ended, as `run --json` and a job's end
    /// say it: set for `reaction_ran` and left out for any other event.
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<RunOutcomeDto>,
}

impl WatchLineDto {
    /// The event at `seq`, with the owners it was written for.
    fn of(seq: Seq, event: &WatchEvent, to: &BTreeSet<OwnerName>) -> Self {
        Self {
            seq: seq.get(),
            at_micros: event.at().as_micros(),
            kind: event.kind().name(),
            detail: watch_event_detail(event),
            to: to.iter().map(ToString::to_string).collect(),
            place: event.place().map(PlaceDto::from),
            origin: event
                .origin()
                .filter(|origin| origin.root().is_some())
                .map(|origin| origin.name()),
            root_pid: event
                .origin()
                .and_then(|origin| origin.root())
                .map(|root| root.pid()),
            outcome: match event {
                WatchEvent::ReactionRan { outcome, .. } => Some((*outcome).into()),
                _ => None,
            },
        }
    }
}

impl From<&WatchLine> for WatchLineDto {
    fn from(line: &WatchLine) -> Self {
        Self::of(line.seq, &line.event, &line.to)
    }
}

impl From<&LogLine> for LogLineDto {
    fn from(line: &LogLine) -> Self {
        match line {
            LogLine::Job(event) => Self::Job {
                at_micros: event.at().as_micros(),
                job: event.job().to_string(),
                kind: event.kind().name(),
                detail: event.into(),
            },
            LogLine::Watch(line) => Self::Watch(line.into()),
        }
    }
}

/// One note of an inbox: the event as `log --json` shows it, but with `to`
/// holding only the owner of this inbox (not every owner a note about the
/// event was written for, which `log` lists), and when the note was read (null
/// when it was not, as it was when it was listed).
#[derive(Debug, Serialize)]
pub(super) struct NoteDto {
    source: &'static str,
    #[serde(flatten)]
    event: WatchLineDto,
    read_at_micros: Option<i64>,
}

impl From<&Letter> for NoteDto {
    fn from(letter: &Letter) -> Self {
        let (seq, event) = &letter.about;
        Self {
            source: "watch",
            event: WatchLineDto::of(*seq, event, &BTreeSet::from([letter.to.clone()])),
            read_at_micros: match letter.read {
                Read::Unread => None,
                Read::ReadAt(at) => Some(at.as_micros()),
            },
        }
    }
}

/// The JSON of `inbox`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum InboxDto {
    Inbox { owner: String, notes: Vec<NoteDto> },
}

impl From<&InboxReport> for InboxDto {
    fn from(report: &InboxReport) -> Self {
        Self::Inbox {
            owner: report.owner.to_string(),
            notes: report.letters.iter().map(NoteDto::from).collect(),
        }
    }
}

/// The JSON of `log --watch-seq` when no event is at that place.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum NoSuchEventDto {
    NoSuchEvent { seq: i64 },
}

impl From<Seq> for NoSuchEventDto {
    fn from(seq: Seq) -> Self {
        Self::NoSuchEvent { seq: seq.get() }
    }
}

/// The JSON of `log`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum LogDto {
    Log { lines: Vec<LogLineDto> },
}

impl From<&LogReport> for LogDto {
    fn from(report: &LogReport) -> Self {
        Self::Log {
            lines: report.lines.iter().map(LogLineDto::from).collect(),
        }
    }
}

/// The JSON of `wait`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum WaitDto {
    Ended { jobs: Vec<JobDto> },
    NothingToWaitFor { job: JobDto },
    Unknown,
    Stopped { reason: WaitEndDto, live: usize },
}

impl From<&WatchReport> for WaitDto {
    fn from(report: &WatchReport) -> Self {
        match report {
            WatchReport::Ended(rows) => Self::Ended {
                jobs: rows.iter().map(JobDto::from).collect(),
            },
            WatchReport::NothingLive(row) => Self::NothingToWaitFor { job: row.into() },
            WatchReport::Unknown => Self::Unknown,
            WatchReport::Stopped { end, live } => Self::Stopped {
                reason: (*end).into(),
                live: *live,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::json_of;
    use super::*;
    use crate::cli::exit::CliOutcome;
    use crate::cli::testkit;
    use lanectl::app::WaitEnd;
    use lanectl::domain::event::JobWaiting;
    use lanectl::domain::ids::{JobId, OwnerQuery};
    use lanectl::domain::job::{CancelReason, JobCourse, Signal};
    use lanectl::domain::watch::WatchEvent;
    use lanectl::domain::watched::Watched;
    use serde_json::json;
    use uuid::Uuid;

    fn row(job: lanectl::domain::job::Job, now: i64) -> HistoryRow {
        HistoryRow {
            course: JobCourse::of(&job, testkit::at(now)),
            job,
        }
    }

    fn wait(report: WatchReport) -> CliOutcome {
        CliOutcome::Wait {
            watched: Watched::Owner(OwnerQuery::new("beta").unwrap()),
            report,
        }
    }

    #[test]
    fn history_has_each_job_with_its_lengths_and_its_end_and_how_many_and_how_old() {
        let released = row(testkit::released_job(193), 1_000);
        let cancelled = row(testkit::cancelled_job(CancelReason::WaitTimeout, 65), 1_000);
        let report = HistoryReport {
            rows: vec![released, cancelled],
            count: 2,
            oldest: Some(testkit::at(1)),
        };

        let json = json_of(CliOutcome::History(report));

        assert_eq!(json["outcome"], "history");
        assert_eq!(json["count"], 2);
        assert_eq!(json["oldest_queued_at_micros"], 1_000_000);
        let first = &json["jobs"][0];
        assert_eq!(first["owner"], "alpha");
        assert_eq!(first["class"], "build");
        assert_eq!(first["workspace"], "/work");
        assert_eq!(first["work"], json!({"kind": "manual", "what": "building"}));
        assert_eq!(first["queued_at_micros"], 1_000_000);
        assert_eq!(first["waited"], json!({"state": "done", "micros": 0}));
        assert_eq!(
            first["ran"],
            json!({"state": "done", "micros": 192_000_000})
        );
        assert_eq!(
            first["end"],
            json!({"kind": "finished", "end": {"kind": "released", "result": "fine"}})
        );
        let second = &json["jobs"][1];
        assert_eq!(second["ran"], json!({"state": "not_started"}));
        assert_eq!(
            second["end"],
            json!({"kind": "cancelled", "reason": {"kind": "wait_timeout"}})
        );
    }

    #[test]
    fn the_json_name_of_a_kind_of_wait_is_the_name_the_domain_gives_it() {
        for kind in WaitKind::ALL {
            assert_eq!(
                serde_json::to_value(WaitKindDto::from(kind)).unwrap(),
                json!(kind.name())
            );
        }
    }

    #[test]
    fn a_grant_above_the_capacity_says_so_and_one_within_it_says_nothing() {
        let job = JobId::new(Uuid::from_u128(7));
        let granted = |slot| {
            serde_json::to_value(JobEventDetailDto::from(&Event::LeaseGranted {
                job,
                at: testkit::at(10),
                slot,
            }))
            .unwrap()
        };
        assert_eq!(granted(Slot::Capacity), json!(null));
        assert_eq!(granted(Slot::Burst), json!({"slot": "burst"}));
    }

    #[test]
    fn a_job_that_waits_has_a_time_so_far() {
        let (mut queue, _) = testkit::granted();
        let waiting = testkit::waiting_behind(&mut queue);
        let report = HistoryReport {
            rows: vec![row(waiting, 183)],
            count: 1,
            oldest: Some(testkit::at(5)),
        };

        let json = json_of(CliOutcome::History(report));

        let job = &json["jobs"][0];
        assert_eq!(
            job["waited"],
            json!({"state": "so_far", "micros": 178_000_000})
        );
        assert_eq!(job["end"], json!({"kind": "waiting"}));
    }

    #[test]
    fn an_empty_history_has_no_oldest_time() {
        let report = HistoryReport {
            rows: Vec::new(),
            count: 0,
            oldest: None,
        };
        assert_eq!(
            json_of(CliOutcome::History(report)),
            json!({"outcome": "history", "jobs": [], "count": 0, "oldest_queued_at_micros": null})
        );
    }

    #[test]
    fn a_log_has_the_parts_of_an_event_of_a_job_and_the_words_of_an_event_of_the_daemon() {
        let job = JobId::new(Uuid::from_u128(7));
        let report = LogReport {
            lines: vec![
                LogLine::Job(Event::JobQueued {
                    job,
                    at: testkit::at(10),
                }),
                LogLine::Job(Event::JobWaiting {
                    job,
                    at: testkit::at(11),
                    waiting: JobWaiting {
                        kind: WaitKind::NoFreeSlot,
                        ahead: 2,
                    },
                }),
                LogLine::Watch(WatchLine::new(
                    Seq::new(3),
                    WatchEvent::DaemonStarted {
                        at: testkit::at(12),
                    },
                )),
            ],
        };

        let json = json_of(CliOutcome::Log(report));

        assert_eq!(json["outcome"], "log");
        assert_eq!(
            json["lines"][0],
            json!({"source": "job", "at_micros": 10_000_000, "job": job.to_string(),
                   "kind": "job_queued", "detail": null})
        );
        assert_eq!(
            json["lines"][1]["detail"],
            json!({"reason": "no_free_slot", "ahead": 2})
        );
        assert_eq!(
            json["lines"][2],
            json!({"source": "watch", "seq": 3, "at_micros": 12_000_000, "kind": "daemon_started",
                   "detail": "", "to": []})
        );
    }

    #[test]
    fn a_reaction_that_ran_has_how_its_command_ended_and_no_other_event_has_it() {
        use lanectl::domain::health::{ReactionOwner, ScheduleName};
        use lanectl::domain::job::{ChildExit, CommandLine, RunOutcome, SpawnFailure};
        let ran = |seq, outcome| {
            LogLine::Watch(WatchLine::new(
                Seq::new(seq),
                WatchEvent::ReactionRan {
                    at: testkit::at(5),
                    owner: ReactionOwner::Schedule(ScheduleName::new("free-disk").unwrap()),
                    command: CommandLine::new("free-disk", Vec::new()),
                    outcome,
                },
            ))
        };
        let report = LogReport {
            lines: vec![
                ran(1, RunOutcome::Completed(ChildExit::Exited(3))),
                ran(2, RunOutcome::NotStarted(SpawnFailure::NotFound)),
                LogLine::Watch(WatchLine::new(
                    Seq::new(3),
                    WatchEvent::DaemonStarted { at: testkit::at(6) },
                )),
            ],
        };

        let json = json_of(CliOutcome::Log(report));

        assert_eq!(
            json["lines"][0],
            json!({"source": "watch", "seq": 1, "at_micros": 5_000_000, "kind": "reaction_ran",
                   "detail": "schedule:free-disk: free-disk, exited 3", "to": [],
                   "outcome": {"kind": "completed", "child": {"state": "exited", "code": 3}}})
        );
        assert_eq!(
            json["lines"][1]["outcome"],
            json!({"kind": "not_started", "failure": "not_found"})
        );
        assert!(json["lines"][2].get("outcome").is_none());
    }

    #[test]
    fn a_wait_that_ended_and_a_wait_with_nothing_to_wait_for_are_told_apart_by_the_outcome() {
        let ended = wait(WatchReport::Ended(vec![row(testkit::released_job(9), 20)]));
        let json = json_of(ended);
        assert_eq!(json["outcome"], "ended");
        assert_eq!(json["jobs"].as_array().unwrap().len(), 1);

        let nothing = wait(WatchReport::NothingLive(row(testkit::released_job(9), 20)));
        let json = json_of(nothing);
        assert_eq!(json["outcome"], "nothing_to_wait_for");
        assert_eq!(json["job"]["owner"], "alpha");
    }

    fn note(read: Read) -> Letter {
        Letter {
            id: lanectl::domain::inbox::LetterId::new(1),
            to: OwnerName::new("agent-a").unwrap(),
            about: (
                Seq::new(9),
                WatchEvent::WorktreeRemoved {
                    at: testkit::at(5),
                    project: lanectl::domain::worktree::ProjectName::new("webapp").unwrap(),
                    path: "/abs/path/trees/a".to_owned(),
                    branch: None,
                },
            ),
            at: testkit::at(6),
            read,
        }
    }

    #[test]
    fn an_inbox_is_the_events_of_log_with_when_each_note_was_read() {
        let report = InboxReport {
            owner: lanectl::domain::ids::OwnerQuery::new("agent-a").unwrap(),
            letters: vec![note(Read::Unread), note(Read::ReadAt(testkit::at(20)))],
        };

        let json = json_of(CliOutcome::Inbox(report));

        assert_eq!(json["outcome"], "inbox");
        assert_eq!(json["owner"], "agent-a");
        assert_eq!(
            json["notes"][0],
            json!({"source": "watch", "seq": 9, "at_micros": 5_000_000, "kind": "worktree_removed",
                   "detail": "webapp: /abs/path/trees/a", "to": ["agent-a"], "read_at_micros": null})
        );
        assert_eq!(json["notes"][1]["read_at_micros"], 20_000_000);
    }

    #[test]
    fn a_place_with_no_event_is_an_outcome_of_its_own() {
        assert_eq!(
            json_of(CliOutcome::NoSuchWatchEvent(Seq::new(7))),
            json!({"outcome": "no_such_event", "seq": 7})
        );
    }

    #[test]
    fn a_wait_with_no_record_and_a_wait_that_stopped_say_so() {
        assert_eq!(
            json_of(wait(WatchReport::Unknown)),
            json!({"outcome": "unknown"})
        );
        let timeout = WatchReport::Stopped {
            end: WaitEnd::Timeout,
            live: 2,
        };
        assert_eq!(
            json_of(wait(timeout)),
            json!({"outcome": "stopped", "reason": {"kind": "timeout"}, "live": 2})
        );
        let signal = WatchReport::Stopped {
            end: WaitEnd::Signal(Signal::Terminate),
            live: 1,
        };
        assert_eq!(
            json_of(wait(signal)),
            json!({"outcome": "stopped",
                   "reason": {"kind": "signal", "signal": "terminate"}, "live": 1})
        );
    }
}
