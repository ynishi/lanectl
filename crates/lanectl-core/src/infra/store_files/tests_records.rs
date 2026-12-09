//! The record of the file store, read back after the files are opened again:
//! jobs and leases in every state, the events of jobs and of the daemon, the
//! reads of the record (newest first, from a time, at most a limit, by owner,
//! workspace, job and kind), the last job of an owner, the grants above a
//! capacity, the inbox and the push cursor, the last use of each workspace,
//! a write that fails, and a record in the files that does not map.

use std::collections::{BTreeMap, BTreeSet};

use super::codes::RowError;
use super::event_row;
use super::test_fixtures::{
    Opened, active_lease, at, edit_line, edit_state, every_event, every_job, every_lease,
    every_watch_event, finished_lease, job_id, lease_id, lease_key, opened, queued_then_cancelled,
};
use crate::app::ports::{Store, StoreError, Which};
use crate::domain::cleanup::WorkspaceUse;
use crate::domain::event::Event;
use crate::domain::guard::Place;
use crate::domain::history::{JobFilter, LogFilter, LogKind, RecordLimit};
use crate::domain::ids::{
    OwnerName, OwnerQuery, OwnerStanding, PushName, RecipeName, ResourceClass, WorkspaceKey,
};
use crate::domain::inbox::Read;
use crate::domain::job::{
    CancelReason, ChildExit, Job, JobEnd, JobSpec, JobState, Priority, SpawnFailure,
    TerminationSignal, Work,
};
use crate::domain::lane::Slot;
use crate::domain::lease::Lease;
use crate::domain::owner::{Evidence, Owner, ProcessIdentity};
use crate::domain::restore::{self, JobRecord, JobStatus};
use crate::domain::time::Timestamp;
use crate::domain::watch::{PushFailure, Seq, WatchEvent};
use crate::domain::worktree::ProjectName;

// --- jobs, leases and events in every state -------------------------------

#[tokio::test]
async fn every_job_state_and_variant_reads_back_as_written_after_a_reopen() {
    let mut store = opened();
    let jobs = every_job();
    let to_write = jobs.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|job| tx.put_job(job)))
        .await
        .unwrap();
    store.reopen();
    let ids: Vec<_> = jobs.iter().map(Job::id).collect();
    let (read, live) = store
        .handle
        .read(move |tx| {
            let read = ids
                .iter()
                .map(|id| tx.job(*id))
                .collect::<Result<Vec<_>, _>>()?;
            Ok((read, tx.live_jobs()?))
        })
        .await
        .unwrap();
    let read: Vec<Job> = read.into_iter().map(Option::unwrap).collect();
    assert_eq!(read, jobs);
    let expected_live: Vec<Job> = jobs
        .into_iter()
        .filter(|job| {
            matches!(
                job.state(),
                JobState::Queued { .. } | JobState::Running { .. }
            )
        })
        .collect();
    assert_eq!(live.len(), 2);
    assert!(live.iter().all(|job| expected_live.contains(job)));
}

#[tokio::test]
async fn every_lease_state_reads_back_as_written_and_only_active_ones_are_live() {
    let mut store = opened();
    let leases = every_lease();
    let to_write = leases.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|lease| tx.put_lease(lease)))
        .await
        .unwrap();
    store.reopen();
    let ids: Vec<_> = leases.iter().map(lease_key).collect();
    let (read, active) = store
        .handle
        .read(move |tx| {
            let read = ids
                .iter()
                .map(|id| tx.lease(*id))
                .collect::<Result<Vec<_>, _>>()?;
            Ok((read, tx.active_leases()?))
        })
        .await
        .unwrap();
    let read: Vec<Lease> = read.into_iter().map(Option::unwrap).collect();
    assert_eq!(read, leases);
    let mut expected_active: Vec<Lease> = leases
        .into_iter()
        .filter(|lease| matches!(lease, Lease::Active(_)))
        .collect();
    let mut active = active;
    expected_active.sort_by_key(lease_key);
    active.sort_by_key(lease_key);
    assert_eq!(active, expected_active);
}

#[tokio::test]
async fn a_replaced_job_keeps_one_record_with_the_new_state() {
    let mut store = opened();
    let (queued, cancelled) = queued_then_cancelled();
    let id = queued.id();
    let expected = cancelled.clone();
    store
        .handle
        .write(move |tx| tx.put_job(&queued))
        .await
        .unwrap();
    store
        .handle
        .write(move |tx| tx.put_job(&cancelled))
        .await
        .unwrap();
    store.reopen();
    let read = store.handle.read(move |tx| tx.job(id)).await.unwrap();
    assert_eq!(read, Some(expected));
    let live = store.handle.read(|tx| tx.live_jobs()).await.unwrap();
    assert!(live.is_empty());
    let missing = store.handle.read(|tx| tx.job(job_id(999))).await.unwrap();
    assert_eq!(missing, None);
    let state = tokio::fs::read_to_string(store.state_file()).await.unwrap();
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["jobs"], serde_json::json!([]), "no longer live");
    let history = tokio::fs::read_to_string(store.history_file("jobs"))
        .await
        .unwrap();
    assert_eq!(history.lines().count(), 1, "the job as it ended, once");
}

#[tokio::test]
async fn events_are_appended_in_order_and_read_back_in_it() {
    let mut store = opened();
    let events = every_event();
    let (first, rest) = events.split_at(3);
    for batch in [first.to_vec(), rest.to_vec()] {
        store
            .handle
            .write(move |tx| batch.iter().try_for_each(|event| tx.append_event(event)))
            .await
            .unwrap();
    }
    store.reopen();
    let mut read = store
        .handle
        .read(|tx| tx.job_events_since(at(0), &LogFilter::default(), limit(50)))
        .await
        .unwrap();
    read.reverse();
    assert_eq!(read, events);
}

#[tokio::test]
async fn a_write_whose_closure_fails_keeps_neither_state_nor_events() {
    let mut store = opened();
    let job = every_job().remove(0);
    let id = job.id();
    let event = every_event().remove(0);
    let result = store
        .handle
        .write(move |tx| {
            tx.put_job(&job)?;
            tx.append_event(&event)?;
            Err::<(), _>(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(matches!(result, Err(StoreError::Query(_))));
    for _ in 0..2 {
        let (after, events) = store
            .handle
            .read(move |tx| {
                Ok((
                    tx.job(id)?,
                    tx.job_events_since(at(0), &LogFilter::default(), limit(50))?,
                ))
            })
            .await
            .unwrap();
        assert_eq!(after, None);
        assert!(events.is_empty());
        store.reopen();
    }
}

/// Changes that break a job kept in `state.json`, and what they break.
fn broken_jobs() -> Vec<(&'static str, serde_json::Value, &'static str)> {
    use serde_json::json;
    vec![
        ("status", json!("flying"), "an unknown state"),
        ("started_at", json!(5), "a field queued does not own"),
        (
            "owner_evidence",
            json!({"kind": "processes", "processes": []}),
            "an empty process list",
        ),
        ("work", json!("not json"), "a broken document"),
        ("id", json!("not-a-uuid"), "a broken id"),
        ("priority", json!(1000), "a priority out of range"),
    ]
}

#[tokio::test]
async fn a_job_record_that_does_not_map_is_corrupt() {
    for (field, value, what) in broken_jobs() {
        let store = opened();
        let job = every_job().remove(0);
        store
            .handle
            .write(move |tx| tx.put_job(&job))
            .await
            .unwrap();
        edit_state(&store.state_file(), |state| {
            state["jobs"][0][field] = value;
        })
        .await;
        let reopened = super::FileStore::open(store.dir.path());
        assert!(
            matches!(reopened, Err(StoreError::Corrupt(_))),
            "{what}: {reopened:?}"
        );
    }
}

#[tokio::test]
async fn a_lease_record_that_does_not_map_is_corrupt() {
    let store = opened();
    let lease = every_lease().remove(0);
    store
        .handle
        .write(move |tx| tx.put_lease(&lease))
        .await
        .unwrap();
    edit_state(&store.state_file(), |state| {
        state["leases"][0]["heartbeat_at"] = serde_json::Value::Null;
    })
    .await;
    let reopened = super::FileStore::open(store.dir.path());
    assert!(
        matches!(reopened, Err(StoreError::Corrupt(_))),
        "{reopened:?}"
    );
}

#[tokio::test]
async fn an_event_line_or_a_watch_line_that_does_not_map_is_corrupt() {
    let store = opened();
    store
        .handle
        .write(|tx| tx.append_event(&granted(1, 1, Slot::Burst)))
        .await
        .unwrap();
    edit_line(&store.history_file("events"), |line| {
        line["detail"] = serde_json::json!("other");
    })
    .await;
    let reopened = super::FileStore::open(store.dir.path());
    assert!(
        matches!(reopened, Err(StoreError::Corrupt(_))),
        "a grant that is no slot: {reopened:?}"
    );

    let store = opened();
    store
        .handle
        .write(|tx| tx.append_watch_event(&started(1)).map(drop))
        .await
        .unwrap();
    edit_line(&store.history_file("watch"), |line| {
        line["event"]["kind"] = serde_json::json!("no_such_kind");
    })
    .await;
    let reopened = super::FileStore::open(store.dir.path());
    assert!(
        matches!(reopened, Err(StoreError::Corrupt(_))),
        "a kind no event has: {reopened:?}"
    );
}

#[tokio::test]
async fn every_kind_of_watch_event_reads_back_as_written_in_order_after_a_reopen() {
    let mut store = opened();
    let events = every_watch_event();
    let to_write = events.clone();
    let seqs = store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .map(|event| tx.append_watch_event(event))
                .collect::<Result<Vec<Seq>, _>>()
        })
        .await
        .unwrap();
    let expected: Vec<(Seq, WatchEvent)> = seqs.into_iter().zip(events).collect();
    store.reopen();
    let read = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::ZERO, 100))
        .await
        .unwrap();
    assert_eq!(read, expected);
}

// --- the reads of the record ----------------------------------------------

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

/// A job that was queued at `queued`, started at once and ended at `ended`.
fn finished(n: u128, owner: &str, workspace: &str, queued: i64, ended: i64) -> Job {
    let mut r = record(n, owner, workspace, queued, JobStatus::Finished);
    r.started_at = Some(at(queued));
    r.ended_at = Some(at(ended));
    r.end = Some(JobEnd::Released { result: None });
    restore::job(r).unwrap()
}

/// A job that was queued at `queued` and cancelled at `ended`.
fn cancelled(n: u128, owner: &str, queued: i64, ended: i64) -> Job {
    let mut r = record(n, owner, "/work/space", queued, JobStatus::Cancelled);
    r.ended_at = Some(at(ended));
    r.cancel_reason = Some(CancelReason::WaitTimeout);
    restore::job(r).unwrap()
}

/// A job that waits, queued at `queued` and last seen at `seen`.
fn waiting_in(n: u128, owner: &str, workspace: &str, queued: i64, seen: i64) -> Job {
    let mut r = record(n, owner, workspace, queued, JobStatus::Queued);
    r.seen_at = Some(at(seen));
    restore::job(r).unwrap()
}

fn waiting(n: u128, owner: &str, queued: i64) -> Job {
    waiting_in(n, owner, "/work/space", queued, queued)
}

/// A job that runs in `workspace`, since `started`.
fn running_in(n: u128, owner: &str, workspace: &str, queued: i64, started: i64) -> Job {
    let mut r = record(n, owner, workspace, queued, JobStatus::Running);
    r.started_at = Some(at(started));
    r.lease = Some(lease_id(n));
    restore::job(r).unwrap()
}

fn running(n: u128, owner: &str, queued: i64) -> Job {
    running_in(n, owner, "/work/space", queued, queued)
}

/// Writes `jobs` and opens the files again.
async fn put_jobs(store: &mut Opened, jobs: Vec<Job>) {
    store
        .handle
        .write(move |tx| jobs.iter().try_for_each(|job| tx.put_job(job)))
        .await
        .unwrap();
    store.reopen();
}

async fn ended_since(
    store: &Opened,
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
async fn nothing_is_read_from_an_empty_record() {
    let store = opened();
    let (jobs, events, watch) = store
        .handle
        .read(|tx| {
            Ok((
                tx.jobs_since(at(0), &JobFilter::default(), limit(50))?,
                tx.job_events_since(at(0), &LogFilter::default(), limit(50))?,
                tx.watch_events_since(at(0), &LogFilter::default(), limit(50))?,
            ))
        })
        .await
        .unwrap();
    assert!(jobs.is_empty() && events.is_empty() && watch.is_empty());
}

#[tokio::test]
async fn jobs_that_ended_are_read_newest_ended_first_from_the_time_given_and_not_the_others() {
    let mut store = opened();
    put_jobs(
        &mut store,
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
    let ids = ended_since(&store, at(20), JobFilter::default(), 50).await;
    assert_eq!(ids, [4, 3, 2]);
}

#[tokio::test]
async fn at_most_the_limit_of_the_newest_are_read() {
    let mut store = opened();
    put_jobs(
        &mut store,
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
}

#[tokio::test]
async fn jobs_that_ended_at_one_time_come_the_larger_id_first() {
    let mut store = opened();
    put_jobs(
        &mut store,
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
}

#[tokio::test]
async fn the_owner_and_the_workspace_narrow_the_jobs_read() {
    let mut store = opened();
    put_jobs(
        &mut store,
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
}

#[tokio::test]
async fn the_limit_counts_only_the_jobs_of_the_owner_asked_about() {
    let mut store = opened();
    put_jobs(
        &mut store,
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
}

#[tokio::test]
async fn the_last_job_of_an_owner_is_the_one_queued_last_in_whatever_state() {
    let mut store = opened();
    put_jobs(
        &mut store,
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
    assert_eq!(last("a").await.unwrap().unwrap().id(), job_id(2));
    assert!(last("nobody").await.unwrap().is_none());
}

#[tokio::test]
async fn the_last_job_of_an_owner_is_found_under_the_default_name_of_a_run() {
    let mut store = opened();
    put_jobs(
        &mut store,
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
}

#[tokio::test]
async fn the_last_ended_job_of_an_owner_is_the_one_that_ended_last_not_the_one_queued_last() {
    let mut store = opened();
    put_jobs(
        &mut store,
        vec![
            finished(1, "a", "/work/space", 1, 50),
            finished(2, "a", "/work/space", 10, 20),
            cancelled(3, "a", 15, 30),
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
}

/// Appends `events` and opens the files again.
async fn put_events(store: &mut Opened, events: Vec<Event>) {
    store
        .handle
        .write(move |tx| events.iter().try_for_each(|event| tx.append_event(event)))
        .await
        .unwrap();
    store.reopen();
}

async fn job_events(
    store: &Opened,
    since: Timestamp,
    filter: LogFilter,
    count: usize,
) -> Vec<Event> {
    store
        .handle
        .read(move |tx| tx.job_events_since(since, &filter, limit(count)))
        .await
        .unwrap()
}

fn queued(job: u128, secs: i64) -> Event {
    Event::JobQueued {
        job: job_id(job),
        at: at(secs),
    }
}

fn granted(job: u128, secs: i64, slot: Slot) -> Event {
    Event::LeaseGranted {
        job: job_id(job),
        at: at(secs),
        slot,
    }
}

fn grant(job: u128, secs: i64) -> Event {
    granted(job, secs, Slot::Capacity)
}

#[tokio::test]
async fn events_of_jobs_are_read_newest_first_the_one_appended_last_first_among_one_time() {
    let mut store = opened();
    put_events(
        &mut store,
        vec![queued(1, 10), grant(1, 10), queued(2, 5), grant(2, 20)],
    )
    .await;
    let events = job_events(&store, at(0), LogFilter::default(), 50).await;
    assert_eq!(
        events,
        vec![grant(2, 20), grant(1, 10), queued(1, 10), queued(2, 5)]
    );
}

#[tokio::test]
async fn events_of_jobs_are_read_from_the_time_given_at_most_the_limit_and_by_the_filter() {
    let mut store = opened();
    put_events(
        &mut store,
        vec![queued(1, 10), grant(1, 20), queued(2, 30), grant(2, 40)],
    )
    .await;
    let since = job_events(&store, at(20), LogFilter::default(), 50).await;
    assert_eq!(since, vec![grant(2, 40), queued(2, 30), grant(1, 20)]);
    let cut = job_events(&store, at(0), LogFilter::default(), 2).await;
    assert_eq!(cut, vec![grant(2, 40), queued(2, 30)]);
    let of_job = LogFilter {
        job: Some(job_id(1)),
        kinds: BTreeSet::new(),
    };
    let one = job_events(&store, at(0), of_job, 50).await;
    assert_eq!(one, vec![grant(1, 20), queued(1, 10)]);
    let of_kind = LogFilter {
        job: None,
        kinds: BTreeSet::from([LogKind::parse("lease_granted").unwrap()]),
    };
    let kind = job_events(&store, at(0), of_kind, 50).await;
    assert_eq!(kind, vec![grant(2, 40), grant(1, 20)]);
    let of_both = LogFilter {
        job: Some(job_id(2)),
        kinds: BTreeSet::from([LogKind::parse("job_queued").unwrap()]),
    };
    let both = job_events(&store, at(0), of_both, 50).await;
    assert_eq!(both, vec![queued(2, 30)]);
}

#[tokio::test]
async fn a_kind_that_is_only_the_daemons_leaves_no_event_of_a_job() {
    let mut store = opened();
    put_events(&mut store, vec![queued(1, 10)]).await;
    let filter = LogFilter {
        job: None,
        kinds: BTreeSet::from([LogKind::parse("daemon_started").unwrap()]),
    };
    assert!(job_events(&store, at(0), filter, 50).await.is_empty());
}

/// Appends `events` and opens the files again.
async fn put_watch(store: &mut Opened, events: Vec<WatchEvent>) {
    store
        .handle
        .write(move |tx| {
            events
                .iter()
                .try_for_each(|event| tx.append_watch_event(event).map(drop))
        })
        .await
        .unwrap();
    store.reopen();
}

async fn watch_events(
    store: &Opened,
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
    let mut store = opened();
    put_watch(
        &mut store,
        vec![started(10), seen(10), stopped(20), started(30)],
    )
    .await;
    let all = watch_events(&store, at(0), LogFilter::default(), 50).await;
    assert_eq!(all, vec![started(30), stopped(20), seen(10), started(10)]);
    let since = watch_events(&store, at(20), LogFilter::default(), 50).await;
    assert_eq!(since, vec![started(30), stopped(20)]);
    let cut = watch_events(&store, at(0), LogFilter::default(), 3).await;
    assert_eq!(cut, vec![started(30), stopped(20), seen(10)]);
}

#[tokio::test]
async fn events_of_the_daemon_are_read_by_kind_and_not_at_all_for_one_job() {
    let mut store = opened();
    put_watch(&mut store, vec![started(10), seen(20), stopped(30)]).await;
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
}

// --- grants above a capacity -----------------------------------------------

#[tokio::test]
async fn a_grant_reads_back_with_its_slot_and_one_within_the_capacity_has_no_detail() {
    let mut store = opened();
    let written = vec![granted(1, 1, Slot::Capacity), granted(2, 2, Slot::Burst)];
    put_events(&mut store, written.clone()).await;
    let text = tokio::fs::read_to_string(store.history_file("events"))
        .await
        .unwrap();
    let details: Vec<serde_json::Value> = text
        .lines()
        .map(|line| {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            line.get("detail")
                .cloned()
                .unwrap_or(serde_json::Value::Null)
        })
        .collect();
    assert_eq!(details[0], serde_json::Value::Null);
    assert_ne!(details[1], serde_json::Value::Null);
    let mut read = job_events(&store, at(0), LogFilter::default(), 50).await;
    read.reverse();
    assert_eq!(read, written);
}

#[test]
fn a_grant_with_a_detail_that_is_no_slot_is_refused() {
    let job = job_id(1).as_uuid().to_string();
    for text in ["capacity", "other", ""] {
        let read = event_row::read::event(&job, 1, "lease_granted", Some(text));
        assert!(
            matches!(&read, Err(RowError::Tag { column: "detail", value }) if value == text),
            "{text}: {read:?}"
        );
    }
}

#[tokio::test]
async fn the_last_burst_grant_is_the_latest_grant_above_a_capacity_or_none() {
    let mut store = opened();
    let none = store.handle.read(|tx| tx.last_burst_grant()).await.unwrap();
    assert_eq!(none, None);
    put_events(
        &mut store,
        vec![
            granted(1, 9, Slot::Burst),
            granted(2, 5, Slot::Burst),
            granted(3, 20, Slot::Capacity),
            queued(4, 30),
        ],
    )
    .await;
    let last = store.handle.read(|tx| tx.last_burst_grant()).await.unwrap();
    assert_eq!(last, Some(at(9)));
}

#[tokio::test]
async fn the_burst_grants_are_the_jobs_asked_for_whose_grant_was_above_a_capacity() {
    let mut store = opened();
    put_events(
        &mut store,
        vec![
            granted(1, 1, Slot::Capacity),
            granted(2, 2, Slot::Burst),
            granted(3, 3, Slot::Burst),
            queued(4, 4),
        ],
    )
    .await;
    let asked = BTreeSet::from([job_id(1), job_id(2), job_id(4), job_id(5)]);
    let found = store
        .handle
        .read(move |tx| tx.burst_grants(&asked))
        .await
        .unwrap();
    assert_eq!(found, BTreeSet::from([job_id(2)]));
}

// --- the inbox and the push cursor ------------------------------------------

fn owner(name: &str) -> OwnerName {
    OwnerName::restore(name).unwrap()
}

fn query(name: &str) -> OwnerQuery {
    OwnerQuery::new(name).unwrap()
}

fn removed(secs: i64, path: &str) -> WatchEvent {
    WatchEvent::WorktreeRemoved {
        at: at(secs),
        project: ProjectName::new("webapp").unwrap(),
        path: path.to_owned(),
        branch: None,
    }
}

#[tokio::test]
async fn an_appended_event_is_given_its_place_and_can_be_read_by_it() {
    let mut store = opened();
    let events = [removed(1, "/w/a"), removed(2, "/w/b"), removed(3, "/w/c")];
    let to_write = events.to_vec();
    let seqs: Vec<Seq> = store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .map(|event| tx.append_watch_event(event))
                .collect()
        })
        .await
        .unwrap();
    assert_eq!(seqs, [Seq::new(1), Seq::new(2), Seq::new(3)]);
    store.reopen();
    let second = store
        .handle
        .read(|tx| tx.watch_event(Seq::new(2)))
        .await
        .unwrap();
    assert_eq!(second, Some((Seq::new(2), events[1].clone())));
    let none = store
        .handle
        .read(|tx| tx.watch_event(Seq::new(9)))
        .await
        .unwrap();
    assert_eq!(none, None);
    let after = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::new(1), 5))
        .await
        .unwrap();
    assert_eq!(
        after,
        [
            (Seq::new(2), events[1].clone()),
            (Seq::new(3), events[2].clone())
        ]
    );
    let capped = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::ZERO, 2))
        .await
        .unwrap();
    assert_eq!(capped.len(), 2);
    let newest = store.handle.read(|tx| tx.newest_watch_seq()).await.unwrap();
    assert_eq!(newest, Seq::new(3));
    let since = store
        .handle
        .read(|tx| tx.watch_events_since(at(0), &LogFilter::default(), RecordLimit::default()))
        .await
        .unwrap();
    let places: Vec<i64> = since.iter().map(|(seq, _)| seq.get()).collect();
    assert_eq!(places, [3, 2, 1]);
}

#[tokio::test]
async fn with_no_event_the_newest_place_is_zero() {
    let store = opened();
    let newest = store.handle.read(|tx| tx.newest_watch_seq()).await.unwrap();
    assert_eq!(newest, Seq::ZERO);
}

#[tokio::test]
async fn the_last_use_an_owner_has_is_the_time_workspace_uses_gives() {
    let mut store = opened();
    put_jobs(
        &mut store,
        vec![
            finished(1, "agent-a", "/w/one", 10, 50),
            waiting_in(2, "agent-b", "/w/one", 20, 90),
            running_in(3, "agent-a", "/w/two", 30, 70),
            finished(4, "agent-c", "/w/other", 1, 2),
        ],
    )
    .await;
    let (used, uses) = store
        .handle
        .read(|tx| {
            let keys = [
                WorkspaceKey::new("/w/one").unwrap(),
                WorkspaceKey::new("/w/two").unwrap(),
            ];
            Ok((tx.owners_who_used(&keys)?, tx.workspace_uses()?))
        })
        .await
        .unwrap();
    let last: Vec<(String, Timestamp)> = used
        .iter()
        .map(|used| (used.owner.to_string(), used.last))
        .collect();
    assert_eq!(
        last,
        [
            ("agent-a".to_owned(), at(70)),
            ("agent-b".to_owned(), at(90))
        ],
        "in owner order, the newest time of any job in the keys"
    );
    let of = |workspace: &str| {
        uses.iter()
            .find(|use_| use_.workspace.as_str() == workspace)
            .unwrap()
            .last_used
    };
    assert_eq!(of("/w/one"), at(90));
    assert_eq!(of("/w/two"), at(70));
    let none = store
        .handle
        .read(|tx| tx.owners_who_used(&[]))
        .await
        .unwrap();
    assert!(none.is_empty());
}

#[tokio::test]
async fn notes_are_read_oldest_first_marked_once_and_counted() {
    let mut store = opened();
    store
        .handle
        .write(|tx| {
            for index in 0..3 {
                let seq = tx.append_watch_event(&removed(index, &format!("/w/{index}")))?;
                let owners = BTreeSet::from([owner("agent-a"), owner("agent-b")]);
                tx.put_letters(seq, &owners, at(100 + index))?;
            }
            Ok(())
        })
        .await
        .unwrap();
    store.reopen();
    let unread = store
        .handle
        .read(|tx| tx.letters(&query("agent-a"), Which::Unread))
        .await
        .unwrap();
    assert_eq!(unread.len(), 3);
    assert!(unread.windows(2).all(|pair| pair[0].id < pair[1].id));
    assert!(unread.iter().all(|letter| letter.read == Read::Unread));
    assert!(unread.iter().all(|letter| letter.to == owner("agent-a")));
    assert_eq!(unread[0].about, (Seq::new(1), removed(0, "/w/0")));
    assert_eq!(unread[0].at, at(100));
    let unread_of = |name: &'static str| {
        let name = query(name);
        store.handle.read(move |tx| tx.unread(&name))
    };
    assert_eq!(unread_of("agent-a").await.unwrap(), 3);

    let first_two: Vec<_> = unread[..2].iter().map(|letter| letter.id).collect();
    store
        .handle
        .write(move |tx| tx.mark_read(&first_two, at(200)))
        .await
        .unwrap();
    let again: Vec<_> = unread[..1].iter().map(|letter| letter.id).collect();
    store
        .handle
        .write(move |tx| tx.mark_read(&again, at(300)))
        .await
        .unwrap();
    store.reopen();

    let left = store
        .handle
        .read(|tx| tx.letters(&query("agent-a"), Which::Unread))
        .await
        .unwrap();
    assert_eq!(left.len(), 1);
    let newest_two = store
        .handle
        .read(|tx| tx.letters(&query("agent-a"), Which::Newest(2)))
        .await
        .unwrap();
    assert_eq!(newest_two.len(), 2);
    assert_eq!(newest_two[0].read, Read::ReadAt(at(200)));
    assert_eq!(newest_two[1].read, Read::Unread);
    let unread_of = |name: &'static str| {
        let name = query(name);
        store.handle.read(move |tx| tx.unread(&name))
    };
    assert_eq!(unread_of("agent-a").await.unwrap(), 1);
    assert_eq!(
        unread_of("agent-b").await.unwrap(),
        3,
        "another inbox is not touched"
    );
    assert_eq!(unread_of("run-123").await.unwrap(), 0);
    let to = store
        .handle
        .read(|tx| tx.addressees_of(&[Seq::new(1), Seq::new(9)]))
        .await
        .unwrap();
    assert_eq!(
        to.get(&Seq::new(1)),
        Some(&BTreeSet::from([owner("agent-a"), owner("agent-b")]))
    );
    assert!(!to.contains_key(&Seq::new(9)));
}

#[tokio::test]
async fn a_note_reads_the_event_back_whole() {
    let mut store = opened();
    store
        .handle
        .write(|tx| {
            let seq = tx.append_watch_event(&removed(5, "/w/a b"))?;
            tx.put_letters(seq, &BTreeSet::from([owner("agent-a")]), at(6))
        })
        .await
        .unwrap();
    store.reopen();
    let letters = store
        .handle
        .read(|tx| tx.letters(&query("agent-a"), Which::Unread))
        .await
        .unwrap();
    assert_eq!(letters[0].about.1, removed(5, "/w/a b"));
}

#[tokio::test]
async fn the_push_cursor_is_none_until_one_is_stored_and_then_the_last_stored() {
    let mut store = opened();
    assert_eq!(
        store.handle.read(|tx| tx.push_cursor()).await.unwrap(),
        None
    );
    store
        .handle
        .write(|tx| tx.put_push_cursor(Seq::new(4)))
        .await
        .unwrap();
    store
        .handle
        .write(|tx| tx.put_push_cursor(Seq::new(9)))
        .await
        .unwrap();
    store.reopen();
    assert_eq!(
        store.handle.read(|tx| tx.push_cursor()).await.unwrap(),
        Some(Seq::new(9))
    );
    store
        .handle
        .write(|tx| tx.delete_push_cursor())
        .await
        .unwrap();
    store.reopen();
    assert_eq!(
        store.handle.read(|tx| tx.push_cursor()).await.unwrap(),
        None,
        "removed"
    );
    store
        .handle
        .write(|tx| tx.delete_push_cursor())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_failed_push_is_stored_and_read_back_whatever_its_reason() {
    let mut store = opened();
    let signal = ChildExit::Signaled(TerminationSignal::new(15).unwrap());
    let reasons = [
        PushFailure::NotStarted(SpawnFailure::NotFound),
        PushFailure::NotStarted(SpawnFailure::NotExecutable),
        PushFailure::NotStarted(SpawnFailure::Other),
        PushFailure::Failed(ChildExit::Exited(3)),
        PushFailure::Failed(signal),
        PushFailure::TimedOut(ChildExit::Exited(0)),
        PushFailure::TimedOut(signal),
        PushFailure::EndUnknown,
    ];
    let events: Vec<WatchEvent> = reasons
        .iter()
        .zip(1..)
        .map(|(why, secs)| WatchEvent::PushFailed {
            at: at(secs),
            seq: Seq::new(secs),
            rule: PushName::new("tell-agents").unwrap(),
            why: *why,
        })
        .collect();
    put_watch(&mut store, events.clone()).await;
    let read = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::ZERO, 100))
        .await
        .unwrap();
    let read: Vec<WatchEvent> = read.into_iter().map(|(_, event)| event).collect();
    assert_eq!(read, events);
}

#[tokio::test]
async fn a_write_that_fails_after_the_event_keeps_neither_the_event_nor_the_notes() {
    let mut store = opened();
    let written: Result<(), StoreError> = store
        .handle
        .write(|tx| {
            let seq = tx.append_watch_event(&removed(1, "/w/a"))?;
            tx.put_letters(seq, &BTreeSet::from([owner("agent-a")]), at(2))?;
            Err(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(written.is_err());
    for _ in 0..2 {
        let (events, unread) = store
            .handle
            .read(|tx| {
                Ok((
                    tx.watch_events_after(Seq::ZERO, 10)?,
                    tx.unread(&query("agent-a"))?,
                ))
            })
            .await
            .unwrap();
        assert!(events.is_empty());
        assert_eq!(unread, 0);
        store.reopen();
    }
    let seq = store
        .handle
        .write(|tx| tx.append_watch_event(&removed(3, "/w/b")))
        .await
        .unwrap();
    assert_eq!(
        seq,
        Seq::new(1),
        "the place of the event that failed is free"
    );
}

// --- the use of each workspace and the workspaces known ---------------------

#[tokio::test]
async fn a_store_with_no_jobs_has_no_workspace_in_use_and_knows_none() {
    let store = opened();
    let (uses, leases, known) = store
        .handle
        .read(|tx| {
            Ok((
                tx.workspace_uses()?,
                tx.lease_uses()?,
                tx.known_workspaces()?,
            ))
        })
        .await
        .unwrap();
    assert!(uses.is_empty() && leases.is_empty() && known.is_empty());
}

#[tokio::test]
async fn the_last_use_of_each_workspace_is_the_newest_time_any_of_its_jobs_records() {
    let mut store = opened();
    let jobs = every_job();
    put_jobs(&mut store, jobs.clone()).await;
    let mut newest: BTreeMap<WorkspaceKey, Timestamp> = BTreeMap::new();
    for job in &jobs {
        let seen = newest
            .entry(job.workspace().clone())
            .or_insert(job.last_activity());
        *seen = (*seen).max(job.last_activity());
    }
    let expected: Vec<WorkspaceUse> = newest
        .into_iter()
        .map(|(workspace, last_used)| WorkspaceUse {
            workspace,
            last_used,
        })
        .collect();
    let read = store.handle.read(|tx| tx.workspace_uses()).await.unwrap();
    assert_eq!(read, expected);
    assert_eq!(read.len(), 2);
}

#[tokio::test]
async fn each_job_alone_gives_the_time_its_state_says_whatever_the_state() {
    for (n, job) in every_job().into_iter().enumerate() {
        let mut store = opened();
        let (workspace, expected) = (job.workspace().clone(), job.last_activity());
        put_jobs(&mut store, vec![job]).await;
        let read = store.handle.read(|tx| tx.workspace_uses()).await.unwrap();
        assert_eq!(
            read,
            vec![WorkspaceUse {
                workspace,
                last_used: expected
            }],
            "job number {n}"
        );
    }
}

#[tokio::test]
async fn the_use_of_a_workspace_by_leases_is_the_newest_beat_or_end_of_a_lease_held_there() {
    let mut store = opened();
    let jobs = every_job();
    let first = jobs.first().unwrap().clone();
    put_jobs(&mut store, jobs).await;
    let leases = every_lease();
    store
        .handle
        .write(move |tx| leases.iter().try_for_each(|lease| tx.put_lease(lease)))
        .await
        .unwrap();
    store.reopen();
    assert!(
        store
            .handle
            .read(|tx| tx.lease_uses())
            .await
            .unwrap()
            .is_empty(),
        "the leases of the fixture belong to jobs that are not stored"
    );

    let mut active = active_lease(50);
    active.job = first.id();
    let active = restore::lease(active).unwrap();
    store
        .handle
        .write(move |tx| tx.put_lease(&active))
        .await
        .unwrap();
    store.reopen();
    let read = store.handle.read(|tx| tx.lease_uses()).await.unwrap();
    assert_eq!(
        read,
        [WorkspaceUse {
            workspace: first.workspace().clone(),
            last_used: at(21),
        }],
        "an active lease alone: its last beat"
    );

    let mut ended = finished_lease(51);
    ended.job = first.id();
    let ended = restore::lease(ended).unwrap();
    store
        .handle
        .write(move |tx| tx.put_lease(&ended))
        .await
        .unwrap();
    store.reopen();
    let read = store.handle.read(|tx| tx.lease_uses()).await.unwrap();
    assert_eq!(
        read,
        [WorkspaceUse {
            workspace: first.workspace().clone(),
            last_used: at(22),
        }],
        "with an ended lease in the same workspace: the end is newer"
    );
}

#[tokio::test]
async fn the_known_workspaces_are_the_distinct_workspaces_of_every_job_ever_recorded() {
    let mut store = opened();
    put_jobs(&mut store, every_job()).await;
    let known = store.handle.read(|tx| tx.known_workspaces()).await.unwrap();
    assert_eq!(
        known,
        vec![
            WorkspaceKey::new("/other").unwrap(),
            WorkspaceKey::new("/work/space").unwrap()
        ],
        "jobs that ended count too, and each workspace once"
    );
}
