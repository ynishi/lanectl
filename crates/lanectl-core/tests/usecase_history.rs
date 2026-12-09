//! `history` and `log`: the window and the limit, the jobs that have not ended
//! always shown, the order of the record and where it is cut, and the filters.
//! Both read the record and write nothing.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

#[allow(
    dead_code,
    unused_imports,
    reason = "each test crate uses a different part of the shared fakes"
)]
mod common;

use std::collections::BTreeSet;
use std::path::PathBuf;

use common::listing::mine;
use common::{
    EARLIER, Harness, START, acquire_request, leave_waiting, owner, run_request, secs,
    settings_with_capacity, the_job,
};
use lanectl_core::app::ports::Store;
use lanectl_core::app::{
    AcquireHolder, AcquireReport, AcquireRequest, HistoryReport, HistoryRequest, LogRequest,
    RunRequest, WaitMode,
};
use lanectl_core::domain::history::{LogFilter, LogKind, LogLine, RecordLimit};
use lanectl_core::domain::ids::{LeaseId, OwnerQuery};
use lanectl_core::domain::job::{JobEnd, JobOutcome, JobState, RunSpan, WaitSpan, WaiterExpiry};
use lanectl_core::domain::lease::LeaseExpiry;
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::watch::WatchEvent;

const HOUR: u64 = 3600;

fn harness() -> Harness {
    let h = Harness::new();
    h.processes
        .set_listing(vec![mine(100, None, "lanectl", &["run"])]);
    h
}

fn after(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

fn request(name: &str, workspace: Option<&str>) -> AcquireRequest {
    AcquireRequest {
        workspace: workspace.map(PathBuf::from),
        ..acquire_request(
            name,
            AcquireHolder::Heartbeat {
                ttl: secs(1000 * HOUR),
            },
            WaitMode::No,
        )
    }
}

/// A slot held by `name` in `workspace`, until it is released.
async fn hold(h: &Harness, name: &str, workspace: Option<&str>) -> LeaseId {
    match h.app.acquire(request(name, workspace)).await.unwrap() {
        AcquireReport::Granted { lease } => lease,
        other => panic!("the slot was not free: {other:?}"),
    }
}

/// A job of `name` that ran for `ran` seconds and ended.
async fn ran_for(h: &Harness, name: &str, workspace: Option<&str>, ran: u64) {
    let lease = hold(h, name, workspace).await;
    h.clock.advance(secs(ran));
    h.app.release(lease, Some("done".to_owned())).await.unwrap();
}

fn history(back: u64, limit: usize) -> HistoryRequest {
    HistoryRequest {
        back: secs(back),
        limit: RecordLimit::new(limit).unwrap(),
        owner: None,
        workspace: None,
    }
}

fn owners(report: &HistoryReport) -> Vec<String> {
    report
        .rows
        .iter()
        .map(|row| row.job.owner().name().to_string())
        .collect()
}

fn log(back: u64, limit: usize, filter: LogFilter) -> LogRequest {
    LogRequest {
        back: secs(back),
        limit: RecordLimit::new(limit).unwrap(),
        filter,
    }
}

/// What the daemon wrote, put in the store as it would have.
async fn plant(h: &Harness, events: Vec<WatchEvent>) {
    h.store
        .write(move |tx| {
            for event in &events {
                tx.append_watch_event(event)?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

fn started(at: Timestamp) -> WatchEvent {
    WatchEvent::DaemonStarted { at }
}

fn stopped(at: Timestamp) -> WatchEvent {
    WatchEvent::DaemonStopped { at }
}

fn kinds(lines: &[LogLine]) -> Vec<&'static str> {
    lines
        .iter()
        .map(|line| match line {
            LogLine::Job(event) => event.kind().name(),
            LogLine::Watch(line) => line.event.kind().name(),
        })
        .collect()
}

#[tokio::test]
async fn each_job_is_shown_with_how_long_it_waited_and_ran_and_how_it_stands_oldest_queued_first() {
    let h = harness();
    ran_for(&h, "a", None, 10).await;
    h.clock.advance(secs(5));
    hold(&h, "b", None).await;
    leave_waiting(
        &h,
        RunRequest {
            owner: owner("c"),
            ..run_request("cargo", &["build"])
        },
    )
    .await;
    h.clock.advance(secs(20));

    let report = h.app.history(history(HOUR, 50)).await.unwrap();

    assert_eq!(owners(&report), ["a", "b", "c"]);
    let [a, b, c] = &report.rows[..] else {
        panic!("{report:?}");
    };
    assert_eq!(a.course.waited, WaitSpan::Done(secs(0)));
    assert_eq!(a.course.ran, RunSpan::Done(secs(10)));
    assert_eq!(
        a.course.outcome,
        JobOutcome::Finished(JobEnd::Released {
            result: Some("done".to_owned())
        })
    );
    assert_eq!(b.course.waited, WaitSpan::Done(secs(0)));
    assert_eq!(b.course.ran, RunSpan::SoFar(secs(20)));
    assert_eq!(b.course.outcome, JobOutcome::Running);
    assert_eq!(c.course.waited, WaitSpan::SoFar(secs(20)));
    assert_eq!(c.course.ran, RunSpan::NotStarted);
    assert_eq!(c.course.outcome, JobOutcome::Waiting);
    assert_eq!(report.count, 3);
    assert_eq!(report.oldest, Some(START));
}

#[tokio::test]
async fn a_job_that_ended_before_the_window_is_not_shown_and_one_inside_it_is() {
    let h = harness();
    ran_for(&h, "old", None, 10).await;
    h.clock.advance(secs(3 * HOUR));
    ran_for(&h, "new", None, 10).await;

    let report = h.app.history(history(2 * HOUR, 50)).await.unwrap();

    assert_eq!(owners(&report), ["new"]);
}

#[tokio::test]
async fn a_job_that_has_not_ended_is_shown_whatever_the_window_and_the_limit() {
    let h = Harness::with_settings(settings_with_capacity(2));
    h.processes
        .set_listing(vec![mine(100, None, "lanectl", &["run"])]);
    hold(&h, "long", None).await;
    h.clock.advance(secs(10 * HOUR));
    ran_for(&h, "short", None, 1).await;
    // `long` holds one of the two slots, and `blocker` the other, so more jobs
    // wait for a slot, and nobody polls for them.
    hold(&h, "blocker", None).await;
    for name in ["w1", "w2"] {
        leave_waiting(
            &h,
            RunRequest {
                owner: owner(name),
                ..run_request("cargo", &["build"])
            },
        )
        .await;
    }

    let report = h.app.history(history(HOUR, 1)).await.unwrap();

    // `long` was queued ten hours ago and is still running; the others that
    // have not ended are shown too, and `short` is the one job that ended.
    assert_eq!(owners(&report), ["long", "short", "blocker", "w1", "w2"]);
}

#[tokio::test]
async fn the_limit_counts_the_jobs_that_ended_and_keeps_the_newest() {
    let h = harness();
    for name in ["e1", "e2", "e3", "e4"] {
        ran_for(&h, name, None, 10).await;
        h.clock.advance(secs(5));
    }
    hold(&h, "live", None).await;

    let report = h.app.history(history(HOUR, 2)).await.unwrap();

    assert_eq!(owners(&report), ["e3", "e4", "live"]);
    assert_eq!(report.count, 3);
}

#[tokio::test]
async fn the_owner_and_the_workspace_narrow_the_live_jobs_and_the_ended_ones() {
    let h = harness();
    ran_for(&h, "a", Some("/work/one"), 10).await;
    ran_for(&h, "b", Some("/work/two"), 10).await;
    ran_for(&h, "a", Some("/work/two"), 10).await;
    hold(&h, "a", Some("/work/one")).await;

    let by_owner = HistoryRequest {
        owner: Some(OwnerQuery::new("a").unwrap()),
        ..history(HOUR, 50)
    };
    let report = h.app.history(by_owner).await.unwrap();
    assert_eq!(owners(&report), ["a", "a", "a"]);

    let by_workspace = HistoryRequest {
        workspace: Some(PathBuf::from("/work/two")),
        ..history(HOUR, 50)
    };
    let report = h.app.history(by_workspace).await.unwrap();
    assert_eq!(owners(&report), ["b", "a"]);

    let both = HistoryRequest {
        owner: Some(OwnerQuery::new("a").unwrap()),
        workspace: Some(PathBuf::from("/work/one")),
        ..history(HOUR, 50)
    };
    let report = h.app.history(both).await.unwrap();
    assert_eq!(owners(&report), ["a", "a"]);
    assert_eq!(report.count, 2);
}

/// A slot held by `name` while the process `pid` lives.
async fn hold_by_process(h: &Harness, name: &str, pid: u32) {
    h.processes.set_present(pid, EARLIER);
    let request = acquire_request(name, AcquireHolder::Process { pid }, WaitMode::No);
    let report = h.app.acquire(request).await.unwrap();
    assert!(
        matches!(report, AcquireReport::Granted { .. }),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_running_job_whose_owner_died_is_shown_as_recorded_until_the_writer_reaps_it() {
    let h = harness();
    hold_by_process(&h, "mortal", 300).await;
    h.clock.advance(secs(30));
    h.processes.set_absent(300);
    let before = h.store.snapshot();
    let writes = h.store.writes();

    let report = h.app.history(history(HOUR, 50)).await.unwrap();

    // Not reaped yet: the record says the job runs, and `history` writes nothing.
    assert_eq!(owners(&report), ["mortal"]);
    assert_eq!(report.rows[0].course.outcome, JobOutcome::Running);
    assert_eq!(h.store.snapshot(), before);
    assert_eq!(h.store.writes(), writes);
    assert!(matches!(
        the_job(&h.store, "mortal").state(),
        JobState::Running { .. }
    ));

    // The writer (the daemon) reaps it as it writes: it is shown as ended.
    hold(&h, "next", None).await;
    let report = h.app.history(history(HOUR, 50)).await.unwrap();

    let course = &report
        .rows
        .iter()
        .find(|row| row.job.owner().name().as_str() == "mortal")
        .unwrap()
        .course;
    assert_eq!(course.outcome, JobOutcome::Expired(LeaseExpiry::OwnerGone));
    assert_eq!(course.ran, RunSpan::Done(secs(30)));
}

#[tokio::test]
async fn a_waiting_job_whose_owner_died_is_shown_as_recorded_until_the_writer_reaps_it() {
    let h = harness();
    let held = hold(&h, "holder", None).await;
    leave_waiting(
        &h,
        RunRequest {
            owner: owner("late"),
            ..run_request("cargo", &["build"])
        },
    )
    .await;
    // The process that waited is gone: it is lanectl's own, number 100.
    h.processes.set_absent(100);
    let before = h.store.snapshot();
    let writes = h.store.writes();

    let report = h.app.history(history(HOUR, 50)).await.unwrap();

    // Not reaped yet: the record says the job waits, and `history` writes nothing.
    assert_eq!(owners(&report), ["holder", "late"]);
    assert_eq!(report.rows[1].course.outcome, JobOutcome::Waiting);
    assert_eq!(report.rows[0].course.outcome, JobOutcome::Running);
    assert_eq!(h.store.snapshot(), before);
    assert_eq!(h.store.writes(), writes);
    assert!(matches!(
        the_job(&h.store, "late").state(),
        JobState::Queued { .. }
    ));

    // The writer (the daemon) reaps it as it writes: it is shown as dropped,
    // and the slot given back goes to nobody.
    h.app.release(held, None).await.unwrap();
    let report = h.app.history(history(HOUR, 50)).await.unwrap();

    let late = report
        .rows
        .iter()
        .find(|row| row.job.owner().name().as_str() == "late")
        .unwrap();
    assert_eq!(
        late.course.outcome,
        JobOutcome::Dropped(WaiterExpiry::OwnerGone)
    );
}

#[tokio::test]
async fn a_job_the_reaping_ended_is_in_the_window_and_the_filter_applies_to_it() {
    let h = harness();
    hold_by_process(&h, "mortal", 300).await;
    h.processes.set_absent(300);
    let by_other = HistoryRequest {
        owner: Some(OwnerQuery::new("someone").unwrap()),
        ..history(HOUR, 50)
    };
    let by_it = HistoryRequest {
        owner: Some(OwnerQuery::new("mortal").unwrap()),
        ..history(HOUR, 50)
    };

    assert!(h.app.history(by_other).await.unwrap().rows.is_empty());
    assert_eq!(h.app.history(by_it).await.unwrap().rows.len(), 1);
    // It ended now, and now is inside any window.
    assert_eq!(h.app.history(history(1, 50)).await.unwrap().rows.len(), 1);
}

#[tokio::test]
async fn an_empty_record_has_no_rows_and_no_oldest_time() {
    let h = harness();

    let report = h.app.history(history(HOUR, 50)).await.unwrap();

    assert!(report.rows.is_empty());
    assert_eq!(report.count, 0);
    assert_eq!(report.oldest, None);
}

#[tokio::test]
async fn history_and_log_write_nothing() {
    let h = harness();
    ran_for(&h, "a", None, 10).await;
    hold(&h, "b", None).await;
    let before = h.store.snapshot();
    let writes = h.store.writes();

    h.app.history(history(HOUR, 50)).await.unwrap();
    h.app
        .log(log(HOUR, 50, LogFilter::default()))
        .await
        .unwrap();

    assert_eq!(h.store.snapshot(), before);
    assert_eq!(h.store.writes(), writes);
}

#[tokio::test]
async fn the_log_is_one_list_in_the_order_of_time_with_a_jobs_event_before_the_daemons_of_one_time()
{
    let h = harness();
    plant(&h, vec![started(after(0))]).await;
    ran_for(&h, "a", None, 10).await;
    plant(&h, vec![stopped(after(10))]).await;

    let report = h
        .app
        .log(log(HOUR, 50, LogFilter::default()))
        .await
        .unwrap();

    // At time 0: the job's events (queued, granted), then the daemon's start;
    // at time 10: the end of the job, then the daemon's stop.
    assert_eq!(
        kinds(&report.lines),
        [
            "job_queued",
            "lease_granted",
            "daemon_started",
            "job_finished",
            "daemon_stopped"
        ]
    );
}

#[tokio::test]
async fn the_log_keeps_the_newest_events_of_both_kinds_when_it_is_cut() {
    let h = harness();
    plant(&h, vec![started(after(0))]).await;
    ran_for(&h, "a", None, 10).await;
    plant(&h, vec![stopped(after(10))]).await;

    let report = h.app.log(log(HOUR, 3, LogFilter::default())).await.unwrap();

    assert_eq!(
        kinds(&report.lines),
        ["daemon_started", "job_finished", "daemon_stopped"]
    );
}

#[tokio::test]
async fn the_log_leaves_out_what_is_older_than_the_window() {
    let h = harness();
    plant(&h, vec![started(after(0))]).await;
    ran_for(&h, "old", None, 10).await;
    h.clock.advance(secs(3 * HOUR));
    ran_for(&h, "new", None, 10).await;

    let report = h
        .app
        .log(log(2 * HOUR, 50, LogFilter::default()))
        .await
        .unwrap();

    assert_eq!(
        kinds(&report.lines),
        ["job_queued", "lease_granted", "job_finished"]
    );
    assert!(
        report
            .lines
            .iter()
            .all(|line| line_at(line) >= after(HOUR + 10))
    );
}

fn line_at(line: &LogLine) -> Timestamp {
    match line {
        LogLine::Job(event) => event.at(),
        LogLine::Watch(line) => line.event.at(),
    }
}

#[tokio::test]
async fn a_log_of_one_job_has_that_jobs_events_and_none_of_the_daemons() {
    let h = harness();
    plant(&h, vec![started(after(0))]).await;
    ran_for(&h, "a", None, 10).await;
    ran_for(&h, "b", None, 10).await;
    let job = the_job(&h.store, "a").id();
    let filter = LogFilter {
        job: Some(job),
        kinds: BTreeSet::new(),
    };

    let report = h.app.log(log(HOUR, 50, filter)).await.unwrap();

    assert_eq!(
        kinds(&report.lines),
        ["job_queued", "lease_granted", "job_finished"]
    );
    assert!(report.lines.iter().all(|line| match line {
        LogLine::Job(event) => event.job() == job,
        LogLine::Watch(_) => false,
    }));
}

#[tokio::test]
async fn a_log_of_some_kinds_has_those_kinds_of_jobs_and_of_the_daemon() {
    let h = harness();
    plant(&h, vec![started(after(0)), stopped(after(5))]).await;
    ran_for(&h, "a", None, 10).await;
    let filter = LogFilter {
        job: None,
        kinds: ["job_finished", "daemon_stopped"]
            .into_iter()
            .map(|name| LogKind::parse(name).unwrap())
            .collect(),
    };

    let report = h.app.log(log(HOUR, 50, filter)).await.unwrap();

    assert_eq!(kinds(&report.lines), ["daemon_stopped", "job_finished"]);
}

#[tokio::test]
async fn a_job_that_waited_has_its_waiting_event_in_the_log() {
    let h = harness();
    hold(&h, "holder", None).await;
    leave_waiting(
        &h,
        RunRequest {
            owner: owner("late"),
            ..run_request("cargo", &["build"])
        },
    )
    .await;
    let job = the_job(&h.store, "late").id();
    let filter = LogFilter {
        job: Some(job),
        kinds: BTreeSet::new(),
    };

    let report = h.app.log(log(HOUR, 50, filter)).await.unwrap();

    assert_eq!(kinds(&report.lines), ["job_queued", "job_waiting"]);
}
