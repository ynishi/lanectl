//! `wait`: follow other jobs until they end. The jobs ended by the use cases
//! that give a slot back, a job whose owner died (seen as ended once the
//! writer has reaped it, and never written by `wait`), jobs that are not followed,
//! the time that runs out, a signal, and what a store that fails does.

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

use common::{
    EARLIER, Failure, Harness, Recorder, START, acquire_request, secs, the_job, the_lease,
};
use lanectl_core::app::ports::{Clock, Store, StoreError, WaitNote};
use lanectl_core::app::{
    AcquireHolder, AcquireReport, WaitEnd, WaitMode, WatchError, WatchReport, WatchRequest,
};
use lanectl_core::domain::ids::{JobId, LeaseId, OwnerQuery};
use lanectl_core::domain::job::{JobEnd, JobOutcome, JobState, RunSpan, Signal, WaitSpan};
use lanectl_core::domain::lease::LeaseExpiry;
use lanectl_core::domain::queue::WaitLimit;
use lanectl_core::domain::watched::Watched;
use uuid::Uuid;

const HOUR: u64 = 3600;

fn request(watched: Watched) -> WatchRequest {
    WatchRequest {
        watched,
        wait_timeout: None,
    }
}

fn owned_by(name: &str) -> Watched {
    Watched::Owner(OwnerQuery::new(name).unwrap())
}

fn limited(watched: Watched, limit: WaitLimit) -> WatchRequest {
    WatchRequest {
        watched,
        wait_timeout: Some(limit),
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..10_000 {
        if done() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("timed out waiting for {what}");
}

fn ended(report: WatchReport) -> Vec<lanectl_core::app::HistoryRow> {
    match report {
        WatchReport::Ended(rows) => rows,
        other => panic!("not ended: {other:?}"),
    }
}

/// A slot held by `name` until it is released.
async fn hold(h: &Harness, name: &str) -> LeaseId {
    h.occupy(name, 1000 * HOUR).await
}

/// A slot held by `name` while the process `pid` lives.
async fn hold_by_process(h: &Harness, name: &str, pid: u32) -> LeaseId {
    h.processes.set_present(pid, EARLIER);
    let report = h
        .app
        .acquire(acquire_request(
            name,
            AcquireHolder::Process { pid },
            WaitMode::No,
        ))
        .await
        .unwrap();
    match report {
        AcquireReport::Granted { lease } => lease,
        other => panic!("the slot was not free: {other:?}"),
    }
}

#[tokio::test]
async fn a_wait_ends_when_the_job_it_follows_ends_and_says_that_it_follows() {
    let h = Harness::new();
    let lease = hold(&h, "holder").await;
    h.clock.set_auto(false);
    let notices = Recorder::default();
    let wait = h.app.wait(request(owned_by("holder")), &notices);
    let driver = async {
        until("the first note", || notices.notes().len() == 1).await;
        h.clock.advance(secs(2));
        h.app.release(lease, Some("done".to_owned())).await.unwrap();
        h.clock.advance(secs(2));
    };

    let (report, ()) = tokio::join!(wait, driver);

    let rows = ended(report.unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].course.outcome,
        JobOutcome::Finished(JobEnd::Released {
            result: Some("done".to_owned())
        })
    );
    assert_eq!(rows[0].course.waited, WaitSpan::Done(secs(0)));
    assert_eq!(rows[0].course.ran, RunSpan::Done(secs(2)));
    assert_eq!(notices.notes(), vec![WaitNote::Watching { live: 1 }]);
}

#[tokio::test]
async fn a_job_that_had_ended_before_the_wait_began_is_nothing_to_wait_for() {
    let h = Harness::new();
    let lease = hold(&h, "holder").await;
    h.clock.advance(secs(10));
    h.app.release(lease, None).await.unwrap();
    let job = the_job(&h.store, "holder").id();
    let notices = Recorder::default();

    for watched in [owned_by("holder"), Watched::Job(job), Watched::Lease(lease)] {
        let report = h.app.wait(request(watched), &notices).await.unwrap();

        let WatchReport::NothingLive(row) = report else {
            panic!("{report:?}");
        };
        assert_eq!(row.job.id(), job);
        assert_eq!(row.course.ran, RunSpan::Done(secs(10)));
    }
    assert!(notices.notes().is_empty());
    assert_eq!(h.clock.now(), START.saturating_add(secs(10)));
}

#[tokio::test]
async fn a_name_with_no_record_is_unknown() {
    let h = Harness::new();
    hold(&h, "someone").await;
    let notices = Recorder::default();
    let nobody = Uuid::from_u128(0x0bad);

    for watched in [
        owned_by("nobody"),
        Watched::Job(JobId::new(nobody)),
        Watched::Lease(LeaseId::new(nobody)),
    ] {
        let report = h.app.wait(request(watched), &notices).await.unwrap();

        assert_eq!(report, WatchReport::Unknown);
    }
    assert!(notices.notes().is_empty());
}

#[tokio::test]
async fn the_lease_of_a_job_is_followed_as_that_job_is() {
    let h = Harness::new();
    let lease = hold(&h, "holder").await;
    h.clock.set_auto(false);
    let notices = Recorder::default();
    let wait = h.app.wait(request(Watched::Lease(lease)), &notices);
    let driver = async {
        until("the first note", || notices.notes().len() == 1).await;
        h.app.release(lease, None).await.unwrap();
        h.clock.advance(secs(2));
    };

    let (report, ()) = tokio::join!(wait, driver);

    let rows = ended(report.unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].job.owner().name().as_str(), "holder");
}

#[tokio::test]
async fn a_job_whose_owner_died_is_seen_as_ended_once_the_writer_that_reaps_has_recorded_it() {
    let h = Harness::new();
    hold_by_process(&h, "holder", 300).await;
    h.clock.set_auto(false);
    let notices = Recorder::default();
    let wait = h.app.wait(request(owned_by("holder")), &notices);
    let driver = async {
        until("the first note", || notices.notes().len() == 1).await;
        h.processes.set_absent(300);
        // The writer (the daemon) reaps the dead owner as it writes.
        hold(&h, "next").await;
        h.clock.advance(secs(2));
    };

    let (report, ()) = tokio::join!(wait, driver);

    let rows = ended(report.unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].course.outcome,
        JobOutcome::Expired(LeaseExpiry::OwnerGone)
    );
    assert!(!matches!(
        the_job(&h.store, "holder").state(),
        JobState::Running { .. }
    ));
}

#[tokio::test]
async fn a_job_whose_owner_died_is_followed_as_recorded_until_a_writer_reaps_it_and_wait_writes_nothing()
 {
    let h = Harness::new();
    hold_by_process(&h, "holder", 300).await;
    h.processes.set_absent(300);
    let writes = h.store.writes();

    // Not reaped yet: the record says it runs, and `wait` does not reap.
    let report = h
        .app
        .wait(
            limited(owned_by("holder"), WaitLimit::Within(secs(10))),
            &Recorder::default(),
        )
        .await
        .unwrap();

    assert_eq!(
        report,
        WatchReport::Stopped {
            end: WaitEnd::Timeout,
            live: 1
        }
    );
    assert_eq!(h.store.writes(), writes);

    // Reaped by a writer: nothing is left to wait for.
    hold(&h, "next").await;
    let report = h
        .app
        .wait(request(owned_by("holder")), &Recorder::default())
        .await
        .unwrap();

    let WatchReport::NothingLive(row) = report else {
        panic!("{report:?}");
    };
    assert_eq!(
        row.course.outcome,
        JobOutcome::Expired(LeaseExpiry::OwnerGone)
    );
}

#[tokio::test]
async fn a_job_of_the_same_owner_that_comes_later_is_not_followed() {
    let h = Harness::new();
    let first = hold(&h, "agent").await;
    let first_job = the_job(&h.store, "agent").id();
    h.clock.set_auto(false);
    let notices = Recorder::default();
    let wait = h.app.wait(request(owned_by("agent")), &notices);
    let driver = async {
        until("the first note", || notices.notes().len() == 1).await;
        h.app.release(first, None).await.unwrap();
        // The same name asks for a slot again, and gets it.
        hold(&h, "agent").await;
        h.clock.advance(secs(2));
    };

    let (report, ()) = tokio::join!(wait, driver);

    let rows = ended(report.unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].job.id(), first_job);
}

#[tokio::test]
async fn an_owner_with_several_jobs_that_have_not_ended_is_followed_until_all_have() {
    let h = Harness::with_settings(common::settings_with_capacity(2));
    let (a, b) = (hold(&h, "agent").await, hold(&h, "agent").await);
    h.clock.set_auto(false);
    let notices = Recorder::default();
    let wait = h.app.wait(request(owned_by("agent")), &notices);
    let driver = async {
        until("the first note", || notices.notes().len() == 1).await;
        h.app.release(a, None).await.unwrap();
        h.clock.advance(secs(2));
        // One of the two is still held: the wait goes on.
        h.clock.advance(secs(2));
        h.app.release(b, None).await.unwrap();
        h.clock.advance(secs(2));
    };

    let (report, ()) = tokio::join!(wait, driver);

    let rows = ended(report.unwrap());
    assert_eq!(rows.len(), 2);
    assert_eq!(notices.notes(), vec![WaitNote::Watching { live: 2 }]);
}

#[tokio::test]
async fn a_wait_ends_when_its_time_runs_out_and_says_how_many_had_not_ended() {
    let h = Harness::new();
    hold(&h, "holder").await;

    let report = h
        .app
        .wait(
            limited(owned_by("holder"), WaitLimit::Within(secs(10))),
            &Recorder::default(),
        )
        .await
        .unwrap();

    assert_eq!(
        report,
        WatchReport::Stopped {
            end: WaitEnd::Timeout,
            live: 1
        }
    );
    assert_eq!(h.clock.now(), START.saturating_add(secs(10)));
}

#[tokio::test]
async fn a_wait_with_no_limit_given_uses_the_default_limit() {
    let h = Harness::new();
    hold(&h, "holder").await;

    let report = h
        .app
        .wait(request(owned_by("holder")), &Recorder::default())
        .await
        .unwrap();

    assert!(
        matches!(
            report,
            WatchReport::Stopped {
                end: WaitEnd::Timeout,
                ..
            }
        ),
        "{report:?}"
    );
    assert_eq!(h.clock.now(), START.saturating_add(secs(HOUR)));
}

#[tokio::test]
async fn a_wait_with_no_limit_at_all_goes_past_the_default_limit_and_ends_by_a_signal() {
    let h = Harness::new();
    hold(&h, "holder").await;
    h.signals.push_after(secs(5 * HOUR), Signal::Terminate);

    let report = h
        .app
        .wait(
            limited(owned_by("holder"), WaitLimit::Unlimited),
            &Recorder::default(),
        )
        .await
        .unwrap();

    assert_eq!(
        report,
        WatchReport::Stopped {
            end: WaitEnd::Signal(Signal::Terminate),
            live: 1
        }
    );
    assert_eq!(h.clock.now(), START.saturating_add(secs(5 * HOUR)));
}

#[tokio::test]
async fn a_signal_stops_the_wait_and_the_job_is_left_as_it_was() {
    let h = Harness::new();
    hold(&h, "holder").await;
    h.signals.push_after(secs(30), Signal::Interrupt);
    let writes = h.store.writes();

    let report = h
        .app
        .wait(request(owned_by("holder")), &Recorder::default())
        .await
        .unwrap();

    assert_eq!(
        report,
        WatchReport::Stopped {
            end: WaitEnd::Signal(Signal::Interrupt),
            live: 1
        }
    );
    assert_eq!(h.store.writes(), writes);
}

#[tokio::test]
async fn a_wait_says_that_it_goes_on_at_every_interval_whether_or_not_it_has_a_limit() {
    let h = Harness::new();
    hold(&h, "holder").await;
    h.signals.push_after(secs(150), Signal::Terminate);
    let notices = Recorder::default();

    h.app
        .wait(limited(owned_by("holder"), WaitLimit::Unlimited), &notices)
        .await
        .unwrap();

    assert_eq!(
        notices.notes(),
        vec![
            WaitNote::Watching { live: 1 },
            WaitNote::StillWatching {
                live: 1,
                waited: secs(60)
            },
            WaitNote::StillWatching {
                live: 1,
                waited: secs(120)
            },
        ]
    );
}

#[tokio::test]
async fn a_wait_never_sleeps_longer_than_one_poll_interval() {
    let h = Harness::new();
    hold(&h, "holder").await;
    h.signals.push_after(secs(30), Signal::Terminate);

    h.app
        .wait(
            limited(owned_by("holder"), WaitLimit::Unlimited),
            &Recorder::default(),
        )
        .await
        .unwrap();

    let sleeps = h.clock.sleeps();
    assert!(!sleeps.is_empty());
    assert!(sleeps.iter().all(|nap| *nap == secs(2)), "{sleeps:?}");
}

#[tokio::test]
async fn a_lease_whose_job_is_not_stored_is_a_corrupt_record() {
    let h = Harness::new();
    let lease_id = hold(&h, "holder").await;
    let lease = the_lease(&h.store, "holder");
    h.store.forget_jobs_and_leases();
    h.store.write(move |tx| tx.put_lease(&lease)).await.unwrap();

    let result = h
        .app
        .wait(request(Watched::Lease(lease_id)), &Recorder::default())
        .await;

    assert!(
        matches!(result, Err(WatchError::Store(StoreError::Corrupt(_)))),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_store_that_is_busy_at_a_poll_does_not_end_the_wait() {
    let h = Harness::new();
    hold(&h, "holder").await;
    h.signals.push_after(secs(20), Signal::Terminate);
    // The first look takes two reads (the owners to observe, the jobs); the
    // first poll's jobs are the fourth read from here.
    h.store.fail_read(h.store.reads() + 4, Failure::Busy);

    let report = h
        .app
        .wait(request(owned_by("holder")), &Recorder::default())
        .await
        .unwrap();

    assert_eq!(
        report,
        WatchReport::Stopped {
            end: WaitEnd::Signal(Signal::Terminate),
            live: 1
        }
    );
}

#[tokio::test]
async fn a_store_that_is_busy_at_the_first_read_is_read_again_after_a_poll_interval() {
    let h = Harness::new();
    hold(&h, "holder").await;
    h.signals.push_after(secs(20), Signal::Terminate);
    // The first look takes two reads; the second of them is the jobs.
    h.store.fail_read(h.store.reads() + 2, Failure::Busy);
    let notices = Recorder::default();

    let report = h
        .app
        .wait(request(owned_by("holder")), &notices)
        .await
        .unwrap();

    assert_eq!(
        report,
        WatchReport::Stopped {
            end: WaitEnd::Signal(Signal::Terminate),
            live: 1
        }
    );
    // It waited one poll interval and went on.
    assert_eq!(h.clock.sleeps().first(), Some(&secs(2)));
    assert_eq!(
        notices.notes().first(),
        Some(&WaitNote::Watching { live: 1 })
    );
}

#[tokio::test]
async fn a_store_that_stays_busy_until_the_time_is_up_ends_the_wait_with_the_busy_error() {
    let h = Harness::new();
    hold(&h, "holder").await;
    let first = h.store.reads();
    for n in 1..=40 {
        h.store.fail_read(first + n, Failure::Busy);
    }

    let result = h
        .app
        .wait(
            limited(owned_by("holder"), WaitLimit::Within(secs(5))),
            &Recorder::default(),
        )
        .await;

    assert!(
        matches!(result, Err(WatchError::Store(StoreError::Busy(_)))),
        "{result:?}"
    );
    assert_eq!(h.clock.now(), START.saturating_add(secs(5)));
}

#[tokio::test]
async fn a_signal_before_the_first_read_has_worked_ends_the_wait_with_the_busy_error() {
    let h = Harness::new();
    hold(&h, "holder").await;
    let first = h.store.reads();
    for n in 1..=40 {
        h.store.fail_read(first + n, Failure::Busy);
    }
    h.signals.push(Signal::Terminate);

    let result = h
        .app
        .wait(request(owned_by("holder")), &Recorder::default())
        .await;

    assert!(
        matches!(result, Err(WatchError::Store(StoreError::Busy(_)))),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_store_that_fails_at_a_poll_for_another_reason_ends_the_wait_with_the_error() {
    let h = Harness::new();
    hold(&h, "holder").await;
    h.store.fail_read(h.store.reads() + 4, Failure::Query);

    let result = h
        .app
        .wait(request(owned_by("holder")), &Recorder::default())
        .await;

    assert!(
        matches!(result, Err(WatchError::Store(StoreError::Query(_)))),
        "{result:?}"
    );
}
