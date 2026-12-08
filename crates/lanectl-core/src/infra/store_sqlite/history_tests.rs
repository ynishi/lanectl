//! Reading the record back from the file: the jobs that ended since a time,
//! the last job of an owner, and the events of jobs and of the daemon since a
//! time, newest first and at most as many as asked.

use std::collections::BTreeSet;

use super::test_fixtures::{at, every_event, job_id, lease_id, opened, stored_events};
use crate::app::ports::{Store, StoreError};
use crate::domain::event::Event;
use crate::domain::guard::Place;
use crate::domain::history::{JobFilter, LogFilter, LogKind, RecordLimit};
use crate::domain::ids::{
    OwnerName, OwnerQuery, OwnerStanding, RecipeName, ResourceClass, WorkspaceKey,
};
use crate::domain::job::{CancelReason, Job, JobEnd, JobSpec, Priority, Work};
use crate::domain::owner::{Evidence, Owner, ProcessIdentity};
use crate::domain::restore::{self, JobRecord, JobStatus};
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn limit(count: usize) -> RecordLimit {
    RecordLimit::new(count).unwrap()
}

fn spec(owner: &str, workspace: &str) -> JobSpec {
    JobSpec::new(
        Owner::new(OwnerName::restore(owner).unwrap(), Evidence::HeartbeatOnly),
        Work::Manual {
            what: "work".into(),
        },
        WorkspaceKey::new(workspace).unwrap(),
        ResourceClass::new("build").unwrap(),
        Priority::default(),
    )
}

fn record(n: u128, owner: &str, workspace: &str, queued: i64, status: JobStatus) -> JobRecord {
    JobRecord {
        id: job_id(n),
        spec: spec(owner, workspace),
        status,
        queued_at: at(queued),
        seen_at: None,
        started_at: None,
        ended_at: None,
        lease: None,
        end: None,
        cancel_reason: None,
        waiter_expiry: None,
        lease_expiry: None,
    }
}

fn job(record: JobRecord) -> Job {
    restore::job(record).unwrap()
}

/// A job that was queued at `queued`, started at once and ended at `ended`.
fn finished(n: u128, owner: &str, workspace: &str, queued: i64, ended: i64) -> Job {
    let mut r = record(n, owner, workspace, queued, JobStatus::Finished);
    r.started_at = Some(at(queued));
    r.ended_at = Some(at(ended));
    r.end = Some(JobEnd::Released { result: None });
    job(r)
}

/// A job that was queued at `queued` and cancelled at `ended`.
fn cancelled(n: u128, owner: &str, queued: i64, ended: i64) -> Job {
    let mut r = record(n, owner, "/work/space", queued, JobStatus::Cancelled);
    r.ended_at = Some(at(ended));
    r.cancel_reason = Some(CancelReason::WaitTimeout);
    job(r)
}

fn waiting(n: u128, owner: &str, queued: i64) -> Job {
    let mut r = record(n, owner, "/work/space", queued, JobStatus::Queued);
    r.seen_at = Some(at(queued));
    job(r)
}

fn running(n: u128, owner: &str, queued: i64) -> Job {
    let mut r = record(n, owner, "/work/space", queued, JobStatus::Running);
    r.started_at = Some(at(queued));
    r.lease = Some(lease_id(n));
    job(r)
}

async fn put_jobs(store: &super::test_fixtures::Opened, jobs: Vec<Job>) {
    store
        .handle
        .write(move |tx| jobs.iter().try_for_each(|job| tx.put_job(job)))
        .await
        .unwrap();
}

async fn ended_since(
    store: &super::test_fixtures::Opened,
    since: Timestamp,
    filter: JobFilter,
    count: usize,
) -> Vec<u128> {
    store
        .handle
        .read(move |tx| tx.jobs_since(since, &filter, limit(count)))
        .await
        .unwrap()
        .into_iter()
        .map(|job| job.id().as_uuid().as_u128())
        .collect()
}

fn by_owner(name: &str) -> JobFilter {
    JobFilter {
        owner: Some(OwnerQuery::new(name).unwrap()),
        workspace: None,
    }
}

#[tokio::test]
async fn jobs_that_ended_are_read_newest_ended_first_from_the_time_given_and_not_the_others() {
    let store = opened(BUSY).await;
    put_jobs(
        &store,
        vec![
            finished(1, "a", "/work/space", 1, 10),
            finished(2, "a", "/work/space", 1, 20),
            cancelled(3, "a", 5, 25),
            finished(4, "a", "/work/space", 1, 30),
            waiting(5, "a", 2),
            running(6, "a", 3),
        ],
    )
    .await;

    // The time given counts: the job that ended at 20 is the oldest read.
    let ids = ended_since(&store, at(20), JobFilter::default(), 50).await;

    assert_eq!(ids, [4, 3, 2]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn at_most_the_limit_of_the_newest_are_read() {
    let store = opened(BUSY).await;
    put_jobs(
        &store,
        vec![
            finished(1, "a", "/work/space", 1, 10),
            finished(2, "a", "/work/space", 1, 20),
            finished(3, "a", "/work/space", 1, 30),
        ],
    )
    .await;

    assert_eq!(
        ended_since(&store, at(0), JobFilter::default(), 2).await,
        [3, 2]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn jobs_that_ended_at_one_time_come_the_larger_id_first() {
    let store = opened(BUSY).await;
    put_jobs(
        &store,
        vec![
            finished(1, "a", "/work/space", 1, 10),
            finished(3, "a", "/work/space", 1, 10),
            finished(2, "a", "/work/space", 1, 10),
        ],
    )
    .await;

    assert_eq!(
        ended_since(&store, at(0), JobFilter::default(), 50).await,
        [3, 2, 1]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_owner_and_the_workspace_narrow_the_jobs_read() {
    let store = opened(BUSY).await;
    put_jobs(
        &store,
        vec![
            finished(1, "a", "/work/one", 1, 10),
            finished(2, "b", "/work/one", 1, 20),
            finished(3, "a", "/work/two", 1, 30),
        ],
    )
    .await;
    let workspace = |key: &str| JobFilter {
        owner: None,
        workspace: Some(WorkspaceKey::new(key).unwrap()),
    };

    assert_eq!(ended_since(&store, at(0), by_owner("a"), 50).await, [3, 1]);
    assert_eq!(
        ended_since(&store, at(0), workspace("/work/one"), 50).await,
        [2, 1]
    );
    let both = JobFilter {
        owner: Some(OwnerQuery::new("a").unwrap()),
        workspace: Some(WorkspaceKey::new("/work/one").unwrap()),
    };
    assert_eq!(ended_since(&store, at(0), both, 50).await, [1]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_last_job_of_an_owner_is_the_one_queued_last_in_whatever_state() {
    let store = opened(BUSY).await;
    put_jobs(
        &store,
        vec![
            finished(1, "a", "/work/space", 10, 11),
            waiting(2, "a", 30),
            cancelled(3, "a", 20, 21),
            finished(4, "b", "/work/space", 40, 41),
        ],
    )
    .await;
    let last = |name: &'static str| {
        let name = OwnerQuery::new(name).unwrap();
        store.handle.read(move |tx| tx.last_job_of_owner(&name))
    };

    let of_a = last("a").await.unwrap().unwrap();
    assert_eq!(of_a.id(), job_id(2));
    assert!(last("nobody").await.unwrap().is_none());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_last_job_of_an_owner_is_found_under_the_default_name_of_a_run() {
    let store = opened(BUSY).await;
    put_jobs(
        &store,
        vec![
            finished(1, "run-4242", "/work/space", 10, 11),
            finished(2, "a", "/work/space", 20, 21),
        ],
    )
    .await;
    let name = OwnerQuery::new("run-4242").unwrap();
    let found = store
        .handle
        .read(move |tx| tx.last_job_of_owner(&name))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.id(), job_id(1));
    assert_eq!(found.owner().name().standing(), OwnerStanding::Unnamed);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_last_ended_job_of_an_owner_is_the_one_that_ended_last_not_the_one_queued_last() {
    let store = opened(BUSY).await;
    put_jobs(
        &store,
        vec![
            // Queued first, ended last.
            finished(1, "a", "/work/space", 1, 50),
            finished(2, "a", "/work/space", 10, 20),
            cancelled(3, "a", 15, 30),
            // Not ended: never the answer.
            waiting(4, "a", 60),
            running(5, "a", 70),
            finished(6, "b", "/work/space", 5, 99),
            waiting(7, "c", 5),
        ],
    )
    .await;
    let last = |name: &'static str| {
        let name = OwnerQuery::new(name).unwrap();
        store
            .handle
            .read(move |tx| tx.last_ended_job_of_owner(&name))
    };

    assert_eq!(last("a").await.unwrap().unwrap().id(), job_id(1));
    assert_eq!(last("b").await.unwrap().unwrap().id(), job_id(6));
    assert!(
        last("c").await.unwrap().is_none(),
        "a job that waits has not ended"
    );
    assert!(last("nobody").await.unwrap().is_none());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_limit_counts_only_the_jobs_of_the_owner_asked_about() {
    let store = opened(BUSY).await;
    put_jobs(
        &store,
        vec![
            finished(1, "a", "/work/space", 1, 10),
            finished(2, "b", "/work/space", 2, 20),
            finished(3, "a", "/work/space", 3, 30),
            finished(4, "b", "/work/space", 4, 40),
            finished(5, "a", "/work/space", 5, 50),
            finished(6, "b", "/work/space", 6, 60),
        ],
    )
    .await;
    assert_eq!(ended_since(&store, at(0), by_owner("a"), 2).await, [5, 3]);
    store.driver.shutdown().await.unwrap();
}

async fn put_events(store: &super::test_fixtures::Opened, events: Vec<Event>) {
    store
        .handle
        .write(move |tx| events.iter().try_for_each(|event| tx.append_event(event)))
        .await
        .unwrap();
}

async fn job_events(
    store: &super::test_fixtures::Opened,
    since: Timestamp,
    filter: LogFilter,
    count: usize,
) -> Result<Vec<Event>, StoreError> {
    store
        .handle
        .read(move |tx| tx.job_events_since(since, &filter, limit(count)))
        .await
}

fn queued(job: u128, secs: i64) -> Event {
    Event::JobQueued {
        job: job_id(job),
        at: at(secs),
    }
}

fn granted(job: u128, secs: i64) -> Event {
    Event::LeaseGranted {
        job: job_id(job),
        at: at(secs),
        slot: crate::domain::lane::Slot::Capacity,
    }
}

#[tokio::test]
async fn events_of_jobs_are_read_newest_first_the_one_appended_last_first_among_one_time() {
    let store = opened(BUSY).await;
    put_events(
        &store,
        vec![queued(1, 10), granted(1, 10), queued(2, 5), granted(2, 20)],
    )
    .await;

    let events = job_events(&store, at(0), LogFilter::default(), 50)
        .await
        .unwrap();

    assert_eq!(
        events,
        vec![granted(2, 20), granted(1, 10), queued(1, 10), queued(2, 5)]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn events_of_jobs_are_read_from_the_time_given_at_most_the_limit_and_by_the_filter() {
    let store = opened(BUSY).await;
    put_events(
        &store,
        vec![queued(1, 10), granted(1, 20), queued(2, 30), granted(2, 40)],
    )
    .await;

    let since = job_events(&store, at(20), LogFilter::default(), 50)
        .await
        .unwrap();
    assert_eq!(since, vec![granted(2, 40), queued(2, 30), granted(1, 20)]);

    let cut = job_events(&store, at(0), LogFilter::default(), 2)
        .await
        .unwrap();
    assert_eq!(cut, vec![granted(2, 40), queued(2, 30)]);

    let of_job = LogFilter {
        job: Some(job_id(1)),
        kinds: BTreeSet::new(),
    };
    let one = job_events(&store, at(0), of_job, 50).await.unwrap();
    assert_eq!(one, vec![granted(1, 20), queued(1, 10)]);

    let of_kind = LogFilter {
        job: None,
        kinds: BTreeSet::from([LogKind::parse("lease_granted").unwrap()]),
    };
    let kind = job_events(&store, at(0), of_kind, 50).await.unwrap();
    assert_eq!(kind, vec![granted(2, 40), granted(1, 20)]);

    let of_both = LogFilter {
        job: Some(job_id(2)),
        kinds: BTreeSet::from([LogKind::parse("job_queued").unwrap()]),
    };
    let both = job_events(&store, at(0), of_both, 50).await.unwrap();
    assert_eq!(both, vec![queued(2, 30)]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_kind_that_is_only_the_daemons_leaves_no_event_of_a_job() {
    let store = opened(BUSY).await;
    put_events(&store, vec![queued(1, 10)]).await;
    let filter = LogFilter {
        job: None,
        kinds: BTreeSet::from([LogKind::parse("daemon_started").unwrap()]),
    };

    assert!(
        job_events(&store, at(0), filter, 50)
            .await
            .unwrap()
            .is_empty()
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn every_kind_of_event_of_a_job_reads_back_as_it_was_written() {
    let store = opened(BUSY).await;
    let written = every_event();
    put_events(&store, written.clone()).await;

    let mut read = job_events(&store, at(0), LogFilter::default(), 50)
        .await
        .unwrap();

    read.reverse();
    assert_eq!(read, written);
    assert_eq!(read, stored_events(&store.db()));
    store.driver.shutdown().await.unwrap();
}

async fn put_watch(store: &super::test_fixtures::Opened, events: Vec<WatchEvent>) {
    store
        .handle
        .write(move |tx| {
            events
                .iter()
                .try_for_each(|event| tx.append_watch_event(event).map(drop))
        })
        .await
        .unwrap();
}

async fn watch_events(
    store: &super::test_fixtures::Opened,
    since: Timestamp,
    filter: LogFilter,
    count: usize,
) -> Vec<WatchEvent> {
    let found = store
        .handle
        .read(move |tx| tx.watch_events_since(since, &filter, limit(count)))
        .await
        .unwrap();
    found.into_iter().map(|(_, event)| event).collect()
}

fn started(secs: i64) -> WatchEvent {
    WatchEvent::DaemonStarted { at: at(secs) }
}

fn stopped(secs: i64) -> WatchEvent {
    WatchEvent::DaemonStopped { at: at(secs) }
}

fn seen(secs: i64) -> WatchEvent {
    WatchEvent::StraySeen {
        at: at(secs),
        process: ProcessIdentity::new(4411, at(1)),
        recipe: RecipeName::new("cargo").unwrap(),
        place: Place::NotRecorded,
        origin: crate::domain::guard::Origin::Itself,
    }
}

#[tokio::test]
async fn events_of_the_daemon_are_read_newest_first_from_the_time_given_at_most_the_limit() {
    let store = opened(BUSY).await;
    put_watch(
        &store,
        vec![started(10), seen(10), stopped(20), started(30)],
    )
    .await;

    let all = watch_events(&store, at(0), LogFilter::default(), 50).await;
    assert_eq!(all, vec![started(30), stopped(20), seen(10), started(10)]);

    let since = watch_events(&store, at(20), LogFilter::default(), 50).await;
    assert_eq!(since, vec![started(30), stopped(20)]);

    let cut = watch_events(&store, at(0), LogFilter::default(), 3).await;
    assert_eq!(cut, vec![started(30), stopped(20), seen(10)]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_event_of_the_daemon_with_a_detail_reads_back_as_it_was_written() {
    let store = opened(BUSY).await;
    put_watch(&store, vec![seen(10)]).await;

    assert_eq!(
        watch_events(&store, at(0), LogFilter::default(), 50).await,
        vec![seen(10)]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn events_of_the_daemon_are_read_by_kind_and_not_at_all_for_one_job() {
    let store = opened(BUSY).await;
    put_watch(&store, vec![started(10), seen(20), stopped(30)]).await;
    let kinds = LogFilter {
        job: None,
        kinds: ["stray_seen", "daemon_stopped"]
            .into_iter()
            .map(|name| LogKind::parse(name).unwrap())
            .collect(),
    };
    let of_job = LogFilter {
        job: Some(job_id(1)),
        kinds: BTreeSet::new(),
    };

    assert_eq!(
        watch_events(&store, at(0), kinds, 50).await,
        vec![stopped(30), seen(20)]
    );
    assert!(watch_events(&store, at(0), of_job, 50).await.is_empty());
    store.driver.shutdown().await.unwrap();
}

const INDEXES: [&str; 3] = ["events_by_at", "watch_events_by_at", "jobs_by_ended"];

fn indexes(db: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = super::test_fixtures::raw(db)
        .prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_new_store_has_the_indexes_for_reading_the_record_back() {
    let store = opened(BUSY).await;
    let db = store.db();
    store.driver.shutdown().await.unwrap();

    let names = indexes(&db);

    for index in INDEXES {
        assert!(
            names.contains(&index.to_owned()),
            "{index} missing: {names:?}"
        );
    }
}

#[tokio::test]
async fn a_store_made_by_the_seventh_migration_is_given_the_indexes_and_keeps_its_rows() {
    use rusqlite_migration::{M, Migrations};
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    {
        let mut conn = rusqlite::Connection::open(&db).unwrap();
        Migrations::new(vec![
            M::up(include_str!("migrations/0001_initial.sql")),
            M::up(include_str!("migrations/0002_watch.sql")),
            M::up(include_str!("migrations/0003_guard.sql")),
            M::up(include_str!("migrations/0004_health.sql")),
            M::up(include_str!("migrations/0005_cleanup.sql")),
            M::up(include_str!("migrations/0006_guard_enforce.sql")),
            M::up(include_str!("migrations/0007_keeps.sql")),
        ])
        .to_latest(&mut conn)
        .unwrap();
        conn.execute(
            "INSERT INTO events (job_id, at, kind, detail) VALUES \
             ('00000000-0000-0000-0000-000000000001', 7_000_000, 'job_queued', NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO watch_events (at, kind, detail) VALUES (8_000_000, 'daemon_started', NULL)",
            [],
        )
        .unwrap();
        assert!(!indexes(&db).contains(&"events_by_at".to_owned()));
    }

    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let events = handle
        .read(|tx| tx.job_events_since(at(0), &LogFilter::default(), limit(10)))
        .await
        .unwrap();
    let watch = handle
        .read(|tx| tx.watch_events_since(at(0), &LogFilter::default(), limit(10)))
        .await
        .unwrap();
    driver.shutdown().await.unwrap();

    assert_eq!(events.len(), 1);
    let watch: Vec<WatchEvent> = watch.into_iter().map(|(_, event)| event).collect();
    assert_eq!(
        watch,
        vec![WatchEvent::DaemonStarted {
            at: Timestamp::from_micros(8_000_000)
        }]
    );
    let names = indexes(&db);
    for index in INDEXES {
        assert!(
            names.contains(&index.to_owned()),
            "{index} missing: {names:?}"
        );
    }
}

#[tokio::test]
async fn the_reads_use_the_indexes() {
    let store = opened(BUSY).await;
    let db = store.db();
    store.driver.shutdown().await.unwrap();
    let plan = |sql: &str| -> String {
        super::test_fixtures::raw(&db)
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect::<Vec<_>>()
            .join("; ")
    };

    let events = plan(
        "SELECT job_id, at, kind, detail FROM events WHERE at >= 5 ORDER BY at DESC, seq DESC LIMIT 5",
    );
    let watch = plan(
        "SELECT at, kind, detail FROM watch_events WHERE at >= 5 ORDER BY at DESC, seq DESC LIMIT 5",
    );
    let jobs = plan(
        "SELECT id FROM jobs WHERE status NOT IN ('queued', 'running') AND ended_at >= 5 ORDER BY ended_at DESC, id DESC LIMIT 5",
    );

    assert!(events.contains("events_by_at"), "{events}");
    assert!(watch.contains("watch_events_by_at"), "{watch}");
    assert!(jobs.contains("jobs_by_ended"), "{jobs}");
}

#[tokio::test]
async fn nothing_is_read_from_an_empty_record() {
    let store = opened(BUSY).await;

    assert!(
        ended_since(&store, at(0), JobFilter::default(), 50)
            .await
            .is_empty()
    );
    assert!(
        job_events(&store, at(0), LogFilter::default(), 50)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        watch_events(&store, at(0), LogFilter::default(), 50)
            .await
            .is_empty()
    );
    store.driver.shutdown().await.unwrap();
}
