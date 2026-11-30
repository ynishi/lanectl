//! The reads of the record, `jobs_since`, `job_events_since` and
//! `watch_events_since`, give the same answer from the store in the file and
//! from the store that tests keep in memory, for the same record and the same
//! filter: owner only, workspace only, both, one kind, several kinds, one job,
//! nothing, and a limit that cuts. The in-memory store is what the other tests
//! of the use cases stand on, so this is what lets them stand on it.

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

use common::store::MemoryStore;
use lanectl_core::app::ports::Store;
use lanectl_core::domain::event::{Event, JobWaiting};
use lanectl_core::domain::guard::{Origin, Place};
use lanectl_core::domain::history::{JobFilter, LogFilter, LogKind, RecordLimit};
use lanectl_core::domain::ids::{
    JobId, LaneName, LeaseId, OwnerName, OwnerQuery, RecipeName, ResourceClass, WorkspaceKey,
};
use lanectl_core::domain::job::{CancelReason, Job, JobSpec, Priority, Work};
use lanectl_core::domain::lane::{Capacity, Lane, LaneKind};
use lanectl_core::domain::lease::LeaseTerms;
use lanectl_core::domain::owner::{Evidence, Owner, ProcessIdentity};
use lanectl_core::domain::queue::{GrantDecision, Queue, ReleaseDecision, WaitKind};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::{Seq, WatchEvent};
use lanectl_core::infra::store_sqlite;
use uuid::Uuid;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_micros(secs * 1_000_000)
}

fn owner(name: &str) -> OwnerName {
    OwnerName::new(name).unwrap()
}

fn workspace(key: &str) -> WorkspaceKey {
    WorkspaceKey::new(key).unwrap()
}

fn spec(who: &str, place: &str) -> JobSpec {
    JobSpec::new(
        Owner::new(owner(who), Evidence::HeartbeatOnly),
        Work::Manual {
            what: "work".into(),
        },
        workspace(place),
        ResourceClass::new("build").unwrap(),
        Priority::default(),
    )
}

/// Everything the record holds in the scenario.
struct Record {
    jobs: Vec<Job>,
    events: Vec<Event>,
    watch: Vec<WatchEvent>,
}

fn job_id(n: u128) -> JobId {
    JobId::new(Uuid::from_u128(n))
}

/// Jobs that ended at 10 (finished), 20 and 30 (cancelled), 40 (finished) and
/// 50 (finished, queued at the same time as the one before), one that waits,
/// and the events they and the daemon left, made by the domain's own
/// transitions.
fn record() -> Record {
    let lane = Lane::new(
        LaneName::new("local").unwrap(),
        LaneKind::Local,
        [(
            ResourceClass::new("build").unwrap(),
            Capacity::new(1).unwrap(),
        )],
        true,
    );
    let mut queue = Queue::new(vec![lane], Vec::new(), Vec::new()).unwrap();
    let (mut jobs, mut events) = (Vec::new(), Vec::new());
    // (who, where, started at, ended at, how)
    let plan: [(u128, &str, &str, i64, i64, bool); 5] = [
        (1, "a", "/w1", 1, 10, true),
        (2, "b", "/w1", 2, 20, false),
        (3, "a", "/w2", 3, 30, false),
        (4, "b", "/w2", 4, 40, true),
        (5, "a", "/w1", 4, 50, true),
    ];
    for (n, who, place, queued, ended, finishes) in plan {
        let enqueued = queue.enqueue(spec(who, place), job_id(n), at(queued));
        events.push(enqueued.event.clone());
        if finishes {
            let granted = enqueued.waiter.try_grant(
                LeaseId::new(Uuid::from_u128(100 + n)),
                at(queued),
                Owner::new(owner(who), Evidence::HeartbeatOnly),
                LeaseTerms::new(Span::from_secs(60)),
            );
            let GrantDecision::Granted { event, .. } = granted else {
                panic!("the slot is free");
            };
            let ReleaseDecision::Released {
                job, event: end, ..
            } = queue.release(
                LeaseId::new(Uuid::from_u128(100 + n)),
                at(ended),
                Some("done".into()),
            )
            else {
                panic!("not released");
            };
            jobs.push(job);
            events.push(event);
            events.push(end);
        } else {
            let cancelled = enqueued.waiter.cancel(at(ended), CancelReason::WaitTimeout);
            jobs.push(cancelled.job);
            events.push(cancelled.event);
        }
    }
    let waiting = queue.enqueue(spec("a", "/w1"), job_id(6), at(60));
    jobs.push(waiting.job);
    events.push(waiting.event);
    events.push(Event::JobWaiting {
        job: job_id(6),
        at: at(61),
        waiting: JobWaiting {
            kind: WaitKind::NoFreeSlot,
            ahead: 1,
        },
    });
    let process = ProcessIdentity::new(4411, at(1));
    let watch = vec![
        WatchEvent::DaemonStarted { at: at(5) },
        WatchEvent::StraySeen {
            at: at(20),
            process,
            recipe: RecipeName::new("cargo").unwrap(),
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::DaemonStopped { at: at(20) },
        WatchEvent::DaemonStarted { at: at(45) },
    ];
    Record {
        jobs,
        events,
        watch,
    }
}

/// What every filter gives from a store: the jobs that ended, the events of
/// jobs and of the daemon.
#[derive(Debug, PartialEq)]
struct Answers {
    jobs: Vec<Job>,
    job_events: Vec<Event>,
    watch_events: Vec<(Seq, WatchEvent)>,
}

async fn fill(store: &impl Store, record: &Record) {
    let (jobs, events, watch) = (
        record.jobs.clone(),
        record.events.clone(),
        record.watch.clone(),
    );
    store
        .write(move |tx| {
            for job in &jobs {
                tx.put_job(job)?;
            }
            for event in &events {
                tx.append_event(event)?;
            }
            for event in &watch {
                tx.append_watch_event(event)?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

async fn ask(
    store: &impl Store,
    since: Timestamp,
    jobs: JobFilter,
    log: LogFilter,
    limit: usize,
) -> Answers {
    let limit = RecordLimit::new(limit).unwrap();
    store
        .read(move |tx| {
            Ok(Answers {
                jobs: tx.jobs_since(since, &jobs, limit)?,
                job_events: tx.job_events_since(since, &log, limit)?,
                watch_events: tx.watch_events_since(since, &log, limit)?,
            })
        })
        .await
        .unwrap()
}

fn kinds(names: &[&str]) -> BTreeSet<LogKind> {
    names
        .iter()
        .map(|name| LogKind::parse(name).unwrap())
        .collect()
}

/// The filters to try, each with a name for the failure message.
fn filters() -> Vec<(&'static str, JobFilter, LogFilter)> {
    let by_owner = JobFilter {
        owner: Some(OwnerQuery::new("a").unwrap()),
        workspace: None,
    };
    let by_workspace = JobFilter {
        owner: None,
        workspace: Some(workspace("/w1")),
    };
    let both = JobFilter {
        owner: Some(OwnerQuery::new("b").unwrap()),
        workspace: Some(workspace("/w2")),
    };
    let of = |job: Option<u128>, names: &[&str]| LogFilter {
        job: job.map(job_id),
        kinds: kinds(names),
    };
    vec![
        ("nothing", JobFilter::default(), LogFilter::default()),
        ("owner only", by_owner, LogFilter::default()),
        ("workspace only", by_workspace, LogFilter::default()),
        ("owner and workspace", both, LogFilter::default()),
        (
            "one kind",
            JobFilter::default(),
            of(None, &["lease_granted"]),
        ),
        (
            "several kinds, of jobs and of the daemon",
            JobFilter::default(),
            of(
                None,
                &[
                    "job_finished",
                    "job_cancelled",
                    "daemon_started",
                    "stray_seen",
                ],
            ),
        ),
        (
            "one kind of the daemon only",
            JobFilter::default(),
            of(None, &["daemon_stopped"]),
        ),
        ("one job", JobFilter::default(), of(Some(3), &[])),
        (
            "one job and one kind",
            JobFilter::default(),
            of(Some(1), &["job_finished"]),
        ),
        (
            "a job that is not there",
            JobFilter::default(),
            of(Some(99), &[]),
        ),
    ]
}

#[tokio::test]
async fn the_store_in_the_file_and_the_store_in_memory_answer_alike_for_every_filter() {
    let record = record();
    let dir = tempfile::tempdir().unwrap();
    let (file, driver) = store_sqlite::open(&dir.path().join("lanectl.db"), Span::from_secs(5))
        .await
        .unwrap();
    let memory = MemoryStore::default();
    fill(&file, &record).await;
    fill(&memory, &record).await;

    for (name, jobs, log) in filters() {
        for since in [0, 20, 45, 1000] {
            for limit in [1, 2, 3, 50] {
                let from_file = ask(&file, at(since), jobs.clone(), log.clone(), limit).await;
                let from_memory = ask(&memory, at(since), jobs.clone(), log.clone(), limit).await;
                assert_eq!(
                    from_file, from_memory,
                    "{name}, since {since}, limit {limit}"
                );
            }
        }
    }
    driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_answers_are_not_empty_where_the_filters_are_meant_to_pick_something() {
    // A contract that compares two empty answers holds nothing: the cases that
    // matter pick what they say they pick.
    let record = record();
    let memory = MemoryStore::default();
    fill(&memory, &record).await;
    let all = |jobs: JobFilter, log: LogFilter| ask(&memory, at(0), jobs, log, 50);

    let nothing = all(JobFilter::default(), LogFilter::default()).await;
    assert_eq!(nothing.jobs.len(), 5, "the job that waits has not ended");
    assert!(nothing.job_events.len() > 10);
    assert_eq!(nothing.watch_events.len(), 4);

    let owner_a = all(
        JobFilter {
            owner: Some(OwnerQuery::new("a").unwrap()),
            workspace: None,
        },
        LogFilter::default(),
    )
    .await;
    assert_eq!(owner_a.jobs.len(), 3);

    let one_job = all(
        JobFilter::default(),
        LogFilter {
            job: Some(job_id(3)),
            kinds: BTreeSet::new(),
        },
    )
    .await;
    assert!(!one_job.job_events.is_empty());
    assert!(one_job.watch_events.is_empty());

    let kinds = all(
        JobFilter::default(),
        LogFilter {
            job: None,
            kinds: kinds(&["daemon_started", "job_finished"]),
        },
    )
    .await;
    assert_eq!(kinds.watch_events.len(), 2);
    assert_eq!(kinds.job_events.len(), 3);

    let cut = ask(
        &memory,
        at(0),
        JobFilter::default(),
        LogFilter::default(),
        2,
    )
    .await;
    assert_eq!(cut.jobs.len(), 2);
    assert_eq!(cut.job_events.len(), 2);
    assert_eq!(cut.watch_events.len(), 2);
}
