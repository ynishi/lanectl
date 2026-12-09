//! Reading the record back: which jobs and events to show, and in what order
//! (rules R-H4 and R-H5).
//!
//! The record has three parts: the jobs (the ones that ended stay), the events
//! of each job, and the events of the daemon, which belong to no job. `history`
//! shows jobs and `log` shows events; this module says what each asks for and
//! how the two kinds of event become one list.
//!
//! ```text
//!   history:  JobFilter ──admits(job)──> a live job is shown whatever the limit says
//!             RecordLimit ───────────> how many jobs that ended are read, the newest first
//!
//!   log:      LogFilter ──admits_job_event / admits_watch_event──> what is read
//!             job events (newest first) ┐
//!                                       ├─ Log::merge(limit) ──> Vec<LogLine>, oldest first
//!             watch events (newest first; a WatchLine: the event, its Seq, and the owners a note was written for) ┘
//!                 same time: a job's event before the daemon's, then in the order they were appended
//! ```
//!
//! # Invariants
//!
//! - A limit is at least 1 and at most [`RecordLimit::MAX`]; the default is
//!   [`RecordLimit::DEFAULT`]. A request for more is refused, not cut.
//! - [`Log::merge`] is the only code that orders events of both kinds and cuts
//!   them: it keeps the newest `limit` of all of them. Reading the newest
//!   `limit` of each kind and merging gives the newest `limit` of the whole,
//!   so a reader never has to read more than `limit` of either.
//! - A filter on one job leaves the daemon's events out: they are about no
//!   job ([`LogFilter::includes_watch`]).
//! - A job that has not ended is shown whatever the limit and the window say
//!   (the filter on its owner and workspace still applies): the limit counts
//!   jobs that ended.
//! - A kind of event is named once, by [`EventKind::name`] or
//!   [`WatchKind::name`]; [`LogKind`] is one of the two kinds, and no name is
//!   both (a check that fails to compile when two are the same).

use std::cmp::Ordering;
use std::collections::BTreeSet;

use thiserror::Error;

use super::event::{Event, EventKind};
use super::ids::{JobId, OwnerName, OwnerQuery, WorkspaceKey};
use super::job::Job;
use super::names::disjoint;
use super::time::{Span, Timestamp};
use super::watch::{Seq, WatchEvent, WatchKind};

/// How far back `history` and `log` look when asked nothing: 24 hours.
pub const DEFAULT_BACK: Span = Span::from_secs(24 * 60 * 60);

/// A limit outside 1 to [`RecordLimit::MAX`] was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a limit must be from 1 to {max}, not {asked}", max = RecordLimit::MAX)]
pub struct InvalidLimit {
    /// What was asked for.
    pub asked: usize,
}

/// How many records to read, counted from the newest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordLimit(usize);

impl RecordLimit {
    /// The limit when none is asked for.
    pub const DEFAULT: usize = 50;
    /// The most that can be asked for.
    pub const MAX: usize = 1000;

    /// A limit of `count`.
    ///
    /// # Errors
    ///
    /// [`InvalidLimit`] when `count` is 0 or more than [`RecordLimit::MAX`].
    pub const fn new(count: usize) -> Result<Self, InvalidLimit> {
        if count == 0 || count > Self::MAX {
            Err(InvalidLimit { asked: count })
        } else {
            Ok(Self(count))
        }
    }

    /// The number.
    pub const fn get(self) -> usize {
        self.0
    }
}

impl Default for RecordLimit {
    fn default() -> Self {
        Self(Self::DEFAULT)
    }
}

/// Which jobs `history` shows: every one, or those of one owner and one
/// workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobFilter {
    /// Only the jobs asked for under this name.
    pub owner: Option<OwnerQuery>,
    /// Only the jobs that ran, or were to run, in this workspace.
    pub workspace: Option<WorkspaceKey>,
}

impl JobFilter {
    /// Whether `job` is one that is asked for.
    pub fn admits(&self, job: &Job) -> bool {
        self.owner
            .as_ref()
            .is_none_or(|owner| owner.matches(job.owner().name()))
            && self
                .workspace
                .as_ref()
                .is_none_or(|workspace| job.workspace() == workspace)
    }
}

/// The kind of an event `log` shows: one of a job ([`EventKind`]) or one of the
/// daemon ([`WatchKind`]). The names of the two sets are never the same, so a
/// name says which it is.
///
/// Kinds are ordered by their names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum LogKind {
    /// The kind of an event of a job.
    Job(EventKind),
    /// The kind of an event of the daemon.
    Daemon(WatchKind),
}

const _: () = assert!(disjoint(&EventKind::NAMES, &WatchKind::NAMES));

impl PartialOrd for LogKind {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LogKind {
    fn cmp(&self, other: &Self) -> Ordering {
        self.name().cmp(other.name())
    }
}

/// A name that is no kind of event.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("`{0}` is not a kind of event")]
pub struct UnknownLogKind(pub String);

impl LogKind {
    /// The kind called `name`.
    ///
    /// # Errors
    ///
    /// [`UnknownLogKind`] when no event has that kind.
    pub fn parse(name: &str) -> Result<Self, UnknownLogKind> {
        if let Some(kind) = EventKind::from_name(name) {
            Ok(Self::Job(kind))
        } else if let Some(kind) = WatchKind::from_name(name) {
            Ok(Self::Daemon(kind))
        } else {
            Err(UnknownLogKind(name.to_owned()))
        }
    }

    /// The name, as the record keeps it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Job(kind) => kind.name(),
            Self::Daemon(kind) => kind.name(),
        }
    }

    /// The kind of event of the daemon this is, or `None` for the kind of an
    /// event of a job.
    pub const fn watch(self) -> Option<WatchKind> {
        match self {
            Self::Job(_) => None,
            Self::Daemon(kind) => Some(kind),
        }
    }

    /// Every kind there is, the events of jobs first.
    pub fn all() -> impl Iterator<Item = Self> {
        EventKind::ALL
            .into_iter()
            .map(Self::Job)
            .chain(WatchKind::ALL.into_iter().map(Self::Daemon))
    }
}

/// Which events `log` shows: every one, those of one job, or those of some
/// kinds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct LogFilter {
    /// Only the events of this job (and none of the daemon's).
    pub job: Option<JobId>,
    /// Only these kinds; every kind when empty.
    pub kinds: BTreeSet<LogKind>,
}

impl LogFilter {
    /// Whether the events of the daemon are asked for at all: they are about
    /// no job, so a filter on one job leaves them out.
    pub fn includes_watch(&self) -> bool {
        self.job.is_none()
    }

    fn admits_kind(&self, kind: LogKind) -> bool {
        self.kinds.is_empty() || self.kinds.contains(&kind)
    }

    /// Whether `event`, an event of a job, is asked for.
    pub fn admits_job_event(&self, event: &Event) -> bool {
        self.job.is_none_or(|job| event.job() == job)
            && self.admits_kind(LogKind::Job(event.kind()))
    }

    /// Whether `event`, an event of the daemon, is asked for.
    pub fn admits_watch_event(&self, event: &WatchEvent) -> bool {
        self.includes_watch() && self.admits_kind(LogKind::Daemon(event.kind()))
    }
}

/// An event of the daemon as the log shows it: the event, its place in the
/// record, and the owners a note about it was written for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct WatchLine {
    /// Where the event is in the record of the daemon.
    pub seq: Seq,
    /// The event.
    pub event: WatchEvent,
    /// The owners whose inbox holds a note about it; none for an event that
    /// had no addressee.
    pub to: BTreeSet<OwnerName>,
}

impl WatchLine {
    /// An event with no note written for anybody.
    pub fn new(seq: Seq, event: WatchEvent) -> Self {
        Self {
            seq,
            event,
            to: BTreeSet::new(),
        }
    }
}

/// One line of the log: an event of a job, or one of the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum LogLine {
    /// Something that happened to a job.
    Job(Event),
    /// Something the daemon did or saw.
    Watch(WatchLine),
}

impl LogLine {
    /// When it happened.
    pub fn at(&self) -> Timestamp {
        match self {
            Self::Job(event) => event.at(),
            Self::Watch(line) => line.event.at(),
        }
    }
}

/// The log as one list.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Log;

impl Log {
    /// The newest `limit` of the events of both kinds, oldest first.
    ///
    /// Each list is as a store gives it: the newest first, and the one appended
    /// last first among those of one time. The result is in the order of time;
    /// events of one time are a job's before the daemon's, and in the order
    /// they were appended within each.
    pub fn merge(
        job_events: Vec<Event>,
        watch_events: Vec<WatchLine>,
        limit: RecordLimit,
    ) -> Vec<LogLine> {
        let mut lines: Vec<LogLine> = job_events
            .into_iter()
            .rev()
            .map(LogLine::Job)
            .chain(watch_events.into_iter().rev().map(LogLine::Watch))
            .collect();
        // Stable: a job's event stays before the daemon's of its time, and the
        // order of appending stays within each kind.
        lines.sort_by_key(LogLine::at);
        let surplus = lines.len().saturating_sub(limit.get());
        lines.drain(..surplus);
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, job_id, owner_query, waiting_job};

    fn queued(job: u8, secs: i64) -> Event {
        Event::JobQueued {
            job: job_id(job),
            at: at(secs),
        }
    }

    fn granted(job: u8, secs: i64) -> Event {
        Event::LeaseGranted {
            job: job_id(job),
            at: at(secs),
            slot: crate::domain::lane::Slot::Capacity,
        }
    }

    fn started(secs: i64) -> WatchEvent {
        WatchEvent::DaemonStarted { at: at(secs) }
    }

    fn stopped(secs: i64) -> WatchEvent {
        WatchEvent::DaemonStopped { at: at(secs) }
    }

    /// The event as the log lists it; its place is its time, which is enough
    /// to tell the lines of these tests apart.
    fn line(event: WatchEvent) -> WatchLine {
        WatchLine::new(Seq::new(event.at().as_micros()), event)
    }

    fn limit(count: usize) -> RecordLimit {
        RecordLimit::new(count).unwrap()
    }

    #[test]
    fn a_limit_is_from_one_to_a_thousand_and_defaults_to_fifty() {
        assert_eq!(RecordLimit::default().get(), 50);
        assert_eq!(RecordLimit::new(1).unwrap().get(), 1);
        assert_eq!(RecordLimit::new(1000).unwrap().get(), 1000);
        assert_eq!(RecordLimit::new(0), Err(InvalidLimit { asked: 0 }));
        assert_eq!(RecordLimit::new(1001), Err(InvalidLimit { asked: 1001 }));
    }

    #[test]
    fn the_events_of_both_kinds_are_one_list_in_the_order_of_time() {
        // Each list is newest first, as a store gives it.
        let lines = Log::merge(
            vec![granted(1, 30), queued(1, 10)],
            vec![line(stopped(20)), line(started(5))],
            limit(10),
        );
        assert_eq!(
            lines,
            vec![
                LogLine::Watch(line(started(5))),
                LogLine::Job(queued(1, 10)),
                LogLine::Watch(line(stopped(20))),
                LogLine::Job(granted(1, 30)),
            ]
        );
    }

    #[test]
    fn events_of_one_time_put_the_job_first_and_keep_the_order_they_were_appended_in() {
        // Appended in this order: queued 1, queued 2 (both at 10); started,
        // stopped (both at 10). A store gives each list the last one first.
        let lines = Log::merge(
            vec![queued(2, 10), queued(1, 10)],
            vec![line(stopped(10)), line(started(10))],
            limit(10),
        );
        assert_eq!(
            lines,
            vec![
                LogLine::Job(queued(1, 10)),
                LogLine::Job(queued(2, 10)),
                LogLine::Watch(line(started(10))),
                LogLine::Watch(line(stopped(10))),
            ]
        );
    }

    #[test]
    fn the_newest_of_all_are_kept_when_there_are_more_than_the_limit() {
        let lines = Log::merge(
            vec![granted(1, 30), queued(1, 10)],
            vec![line(stopped(20)), line(started(5))],
            limit(2),
        );
        assert_eq!(
            lines,
            vec![
                LogLine::Watch(line(stopped(20))),
                LogLine::Job(granted(1, 30))
            ]
        );
    }

    #[test]
    fn reading_the_newest_limit_of_each_kind_gives_the_newest_limit_of_the_whole() {
        let jobs = vec![granted(1, 50), granted(2, 40), queued(1, 30), queued(2, 10)];
        let watch = vec![
            line(stopped(45)),
            line(started(35)),
            line(started(20)),
            line(started(5)),
        ];
        let whole = Log::merge(jobs.clone(), watch.clone(), limit(3));
        let cut = Log::merge(
            jobs.into_iter().take(3).collect(),
            watch.into_iter().take(3).collect(),
            limit(3),
        );
        assert_eq!(whole, cut);
        assert_eq!(whole.len(), 3);
    }

    #[test]
    fn a_limit_larger_than_the_record_keeps_it_all() {
        let lines = Log::merge(vec![queued(1, 10)], vec![line(started(5))], limit(50));
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn a_filter_on_a_job_leaves_the_daemon_out() {
        let filter = LogFilter {
            job: Some(job_id(1)),
            kinds: BTreeSet::new(),
        };
        assert!(!filter.includes_watch());
        assert!(filter.admits_job_event(&queued(1, 10)));
        assert!(!filter.admits_job_event(&queued(2, 10)));
        assert!(!filter.admits_watch_event(&started(10)));
    }

    #[test]
    fn a_filter_on_kinds_admits_those_kinds_of_both_parts() {
        let filter = LogFilter {
            job: None,
            kinds: BTreeSet::from([
                LogKind::parse("job_queued").unwrap(),
                LogKind::parse("daemon_started").unwrap(),
            ]),
        };
        assert!(filter.admits_job_event(&queued(1, 10)));
        assert!(!filter.admits_job_event(&granted(1, 10)));
        assert!(filter.admits_watch_event(&started(10)));
        assert!(!filter.admits_watch_event(&stopped(10)));
    }

    #[test]
    fn a_filter_that_names_nothing_admits_everything() {
        let filter = LogFilter::default();
        assert!(filter.admits_job_event(&granted(3, 1)));
        assert!(filter.admits_watch_event(&stopped(1)));
    }

    #[test]
    fn a_kind_is_one_of_the_names_the_events_have() {
        assert_eq!(LogKind::parse("job_waiting").unwrap().name(), "job_waiting");
        assert_eq!(LogKind::parse("stray_seen").unwrap().name(), "stray_seen");
        assert_eq!(
            LogKind::parse("queued"),
            Err(UnknownLogKind("queued".to_owned()))
        );
    }

    #[test]
    fn every_kind_reads_back_from_its_name() {
        for kind in LogKind::all() {
            assert_eq!(LogKind::parse(kind.name()), Ok(kind));
        }
        assert_eq!(
            LogKind::parse("job_queued"),
            Ok(LogKind::Job(EventKind::JobQueued))
        );
        assert_eq!(
            LogKind::parse("daemon_started"),
            Ok(LogKind::Daemon(WatchKind::DaemonStarted))
        );
    }

    #[test]
    fn kinds_are_ordered_by_name() {
        let ordered: BTreeSet<LogKind> = LogKind::all().collect();
        let names: Vec<&str> = ordered.iter().map(|kind| kind.name()).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
        assert_eq!(names.len(), EventKind::ALL.len() + WatchKind::ALL.len());
    }

    #[test]
    fn a_filter_compares_the_kind_of_an_event_with_the_kinds_asked_for() {
        let filter = LogFilter {
            job: None,
            kinds: BTreeSet::from([LogKind::Job(EventKind::LeaseGranted)]),
        };
        assert!(filter.admits_job_event(&granted(1, 10)));
        assert!(!filter.admits_job_event(&queued(1, 10)));
        assert!(!filter.admits_watch_event(&started(10)));
    }

    #[test]
    fn every_name_of_a_watch_kind_is_a_log_kind() {
        for kind in WatchKind::ALL {
            assert_eq!(LogKind::parse(kind.name()).unwrap().name(), kind.name());
        }
    }

    #[test]
    fn a_log_kind_of_the_daemon_is_a_watch_kind_and_one_of_a_job_is_not() {
        assert_eq!(
            LogKind::parse("worktree_removed").unwrap().watch(),
            Some(WatchKind::WorktreeRemoved)
        );
        assert_eq!(LogKind::parse("job_queued").unwrap().watch(), None);
    }

    #[test]
    fn a_job_filter_admits_by_owner_and_workspace() {
        // `waiting_job` is asked for by `agent` in one fixed workspace.
        let job = waiting_job(1, at(0));
        assert!(JobFilter::default().admits(&job));
        let by_owner = |owner: &str| JobFilter {
            owner: Some(owner_query(owner)),
            workspace: None,
        };
        assert!(by_owner("agent").admits(&job));
        assert!(!by_owner("other").admits(&job));
        let in_workspace = |key: &str| JobFilter {
            owner: None,
            workspace: Some(WorkspaceKey::new(key).unwrap()),
        };
        assert!(in_workspace(job.workspace().as_str()).admits(&job));
        assert!(!in_workspace("/srv/u/elsewhere").admits(&job));
    }
}
