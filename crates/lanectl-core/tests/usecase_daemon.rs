//! `daemon`: what it records, what it reclaims at the start and at each tick, that a failing
//! round does not end it, that one signal does, and what `status` says about it.
//!
//! The clock is in the manual mode: a sleep stays pending until the test moves
//! time, so the test decides when a tick comes and watches the daemon through
//! the store.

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
    EARLIER, Failure, Harness, START, acquire_request, active, ended, event_kinds, owner, settings,
    the_lease,
};
use lanectl_core::app::{
    AcquireHolder, AcquireReport, DaemonEnd, DaemonError, DaemonStatus, WaitMode,
};
use lanectl_core::domain::guard::GuardMode;
use lanectl_core::domain::ids::LeaseId;
use lanectl_core::domain::job::Signal;
use lanectl_core::domain::lease::{LeaseEnd, LeaseExpiry};
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::Span;
use lanectl_core::domain::watch::{DaemonBeat, WatchEvent};

const TICK: Span = Span::from_secs(5);

/// A process with a tick short enough to read, on a clock moved by the test.
/// The guard is off, so that the reads, writes and sleeps these tests count are
/// the ones of the slow loop; the guard loop has its own tests in
/// `usecase_guard`.
fn manual_daemon() -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.guard.mode = Some(GuardMode::Off);
    }));
    h.clock.set_auto(false);
    h
}

/// Lets the daemon run until it has asked for its `n`th sleep.
async fn until_sleeps(h: &Harness, n: usize) {
    for _ in 0..10_000 {
        if h.clock.sleeps().len() >= n {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!(
        "the daemon did not ask for {n} sleeps: {:?}",
        h.clock.sleeps()
    );
}

/// A lease held by the process `pid`, which exists.
async fn hold(h: &Harness, name: &str, pid: u32) -> LeaseId {
    h.processes.set_present(pid, EARLIER);
    let request = acquire_request(name, AcquireHolder::Process { pid }, WaitMode::No);
    match h.app.acquire(request).await.unwrap() {
        AcquireReport::Granted { lease } => lease,
        other => panic!("not granted: {other:?}"),
    }
}

fn expired_by_owner_gone(h: &Harness, name: &str) -> bool {
    let lease = the_lease(&h.store, name);
    matches!(
        ended(&lease).end(),
        LeaseEnd::Expired(LeaseExpiry::OwnerGone)
    )
}

#[tokio::test]
async fn it_records_that_it_started_with_a_beat_naming_its_own_process() {
    let h = manual_daemon();
    let driver = async {
        until_sleeps(&h, 1).await;
        assert_eq!(
            h.store.watch_events(),
            vec![WatchEvent::DaemonStarted { at: START }]
        );
        let beat = h.store.daemon_beat().unwrap();
        assert_eq!(beat.holder().name().as_str(), "lanectl-daemon");
        assert_eq!(beat.process(), Some(ProcessIdentity::new(100, EARLIER)));
        assert_eq!(beat.started_at(), START);
        assert_eq!(beat.beat_at(), START);
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
}

#[tokio::test]
async fn it_sleeps_for_the_daemon_tick_of_the_settings() {
    let h = manual_daemon();
    let driver = async {
        until_sleeps(&h, 1).await;
        h.clock.advance(TICK);
        until_sleeps(&h, 2).await;
        h.signals.push(Signal::Hangup);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(h.clock.sleeps(), vec![TICK, TICK]);
}

#[tokio::test]
async fn at_a_tick_it_frees_the_slot_of_a_holder_that_is_gone_and_moves_the_beat() {
    let h = manual_daemon();
    let lease = hold(&h, "holder", 300).await;
    let driver = async {
        until_sleeps(&h, 1).await;
        assert_eq!(h.store.daemon_beat().unwrap().beat_at(), START);
        active(&h.store.lease(lease).unwrap());
        h.processes.set_absent(300);
        h.clock.advance(TICK);
        until_sleeps(&h, 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(expired_by_owner_gone(&h, "holder"));
    assert_eq!(event_kinds(&h.store), ["queued", "granted", "expired"]);
    let beat = h.store.daemon_beat().unwrap();
    assert_eq!(beat.started_at(), START);
    assert_eq!(beat.beat_at(), START.saturating_add(TICK));
}

#[tokio::test]
async fn a_holder_that_was_already_gone_when_the_daemon_started_loses_its_slot_at_once() {
    let h = manual_daemon();
    hold(&h, "holder", 300).await;
    h.processes.set_absent(300);
    let driver = async {
        until_sleeps(&h, 1).await;
        // The clock was never moved: no tick of the daemon has passed.
        assert_eq!(h.clock.sleeps(), vec![TICK]);
        assert!(expired_by_owner_gone(&h, "holder"));
        assert_eq!(event_kinds(&h.store), ["queued", "granted", "expired"]);
        assert_eq!(h.store.daemon_beat().unwrap().beat_at(), START);
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
}

#[tokio::test]
async fn a_holder_that_is_alive_keeps_its_slot_through_a_tick() {
    let h = manual_daemon();
    let lease = hold(&h, "holder", 300).await;
    let driver = async {
        until_sleeps(&h, 1).await;
        h.clock.advance(TICK);
        until_sleeps(&h, 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    active(&h.store.lease(lease).unwrap());
    assert_eq!(
        h.store.daemon_beat().unwrap().beat_at(),
        START.saturating_add(TICK)
    );
}

#[tokio::test]
async fn a_round_whose_write_fails_does_not_end_the_daemon_and_the_next_one_works() {
    let h = manual_daemon();
    let lease = hold(&h, "holder", 300).await;
    h.processes.set_absent(300);
    // After the acquire, the daemon's start is the next write and the first
    // round's (at the start) is the one after.
    h.store.fail_write(h.store.writes() + 2, Failure::Query);
    let driver = async {
        until_sleeps(&h, 1).await;
        // The round failed: nothing of it was kept, and the daemon sleeps.
        active(&h.store.lease(lease).unwrap());
        assert_eq!(h.store.daemon_beat().unwrap().beat_at(), START);
        h.clock.advance(TICK);
        until_sleeps(&h, 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(expired_by_owner_gone(&h, "holder"));
    assert_eq!(
        h.store.daemon_beat().unwrap().beat_at(),
        START.saturating_add(TICK)
    );
    assert_eq!(
        h.store.watch_events().last(),
        Some(&WatchEvent::DaemonStopped {
            at: START.saturating_add(TICK)
        })
    );
}

#[tokio::test]
async fn a_round_whose_read_fails_does_not_end_the_daemon_either() {
    let h = manual_daemon();
    // The daemon's start is a write; the first read is the first round's.
    h.store.fail_read(1, Failure::Busy);
    let driver = async {
        until_sleeps(&h, 1).await;
        assert_eq!(h.store.daemon_beat().unwrap().beat_at(), START);
        h.clock.advance(TICK);
        until_sleeps(&h, 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        h.store.daemon_beat().unwrap().beat_at(),
        START.saturating_add(TICK)
    );
}

#[tokio::test]
async fn one_signal_ends_it_with_the_stop_recorded() {
    let h = manual_daemon();
    let driver = async {
        until_sleeps(&h, 1).await;
        h.clock.advance(Span::from_secs(2));
        h.signals.push(Signal::Interrupt);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let stopped_at = START.saturating_add(Span::from_secs(2));
    assert_eq!(
        h.store.watch_events(),
        vec![
            WatchEvent::DaemonStarted { at: START },
            WatchEvent::DaemonStopped { at: stopped_at },
        ]
    );
    let beat = h.store.daemon_beat().unwrap();
    assert_eq!(
        beat.beat_at(),
        START,
        "only the round at the start ran, and the clock was at the start"
    );
}

#[tokio::test]
async fn a_signal_that_comes_during_a_round_lets_the_round_finish_first() {
    let h = manual_daemon();
    hold(&h, "holder", 300).await;
    h.processes.set_absent(300);
    let gate = h.processes.hold_observations();
    let driver = async {
        // The round at the start is in its second step, held where the process
        // table is read.
        gate.arrived().await;
        h.signals.push(Signal::Terminate);
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            h.store.watch_events().len(),
            1,
            "the daemon stopped in the middle of a round"
        );
        gate.open();
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(
        expired_by_owner_gone(&h, "holder"),
        "the round did not finish"
    );
    let beat = h.store.daemon_beat().unwrap();
    assert_eq!(beat.beat_at(), START);
    assert_eq!(h.store.watch_events().len(), 2);
}

#[tokio::test]
async fn a_signal_that_came_before_it_looked_for_one_still_ends_it() {
    let h = manual_daemon();
    h.signals.push(Signal::Terminate);

    let end = h.daemon().await;

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(h.store.watch_events().len(), 2);
}

#[tokio::test]
async fn when_it_cannot_read_its_own_process_it_returns_the_error_and_records_nothing() {
    let h = manual_daemon();
    h.processes.clear_current();

    let end = h.daemon().await;

    assert!(
        matches!(end, Err(DaemonError::OwnProcessUnreadable)),
        "{end:?}"
    );
    assert_eq!(h.store.writes(), 0);
    assert!(h.store.watch_events().is_empty());
    assert_eq!(h.store.daemon_beat(), None);
}

async fn put_beat(h: &Harness, pid: u32) -> DaemonBeat {
    let beat = DaemonBeat::start(
        owner("lanectl-daemon"),
        ProcessIdentity::new(pid, EARLIER),
        START,
    );
    let stored = beat.clone();
    lanectl_core::app::ports::Store::write(&h.store, move |tx| tx.put_daemon_beat(&stored))
        .await
        .unwrap();
    beat
}

/// What `status` says of the daemon, as the name of the state and the beat it
/// names. The record of a running daemon is looked at by its own tests.
fn state_of(status: &DaemonStatus) -> (&'static str, Option<DaemonBeat>) {
    match status {
        DaemonStatus::NeverRan => ("never_ran", None),
        DaemonStatus::Running { beat, .. } => ("running", Some(beat.clone())),
        DaemonStatus::NotRunning { beat } => ("not_running", Some(beat.clone())),
        DaemonStatus::Unknown { beat } => ("unknown", Some(beat.clone())),
    }
}

#[tokio::test]
async fn status_says_the_daemon_never_ran_when_no_beat_was_ever_written() {
    let h = Harness::new();

    let status = h.status().await.unwrap();

    assert_eq!(state_of(&status.daemon), ("never_ran", None));
}

#[tokio::test]
async fn status_says_running_when_the_process_of_the_beat_is_there() {
    let h = Harness::new();
    let beat = put_beat(&h, 700).await;
    h.processes.set_present(700, EARLIER);

    let status = h.status().await.unwrap();

    assert_eq!(state_of(&status.daemon), ("running", Some(beat)));
}

#[tokio::test]
async fn status_says_not_running_when_the_process_is_gone_or_its_id_is_another_process() {
    let h = Harness::new();
    let beat = put_beat(&h, 700).await;
    h.processes.set_absent(700);
    let gone = h.status().await.unwrap();
    h.processes.set_present(700, START);
    let reused = h.status().await.unwrap();

    assert_eq!(state_of(&gone.daemon), ("not_running", Some(beat.clone())));
    assert_eq!(state_of(&reused.daemon), ("not_running", Some(beat)));
}

#[tokio::test]
async fn status_says_unknown_when_the_process_of_the_beat_cannot_be_read() {
    let h = Harness::new();
    let beat = put_beat(&h, 700).await;
    h.processes.set_unreadable(700);

    let status = h.status().await.unwrap();

    assert_eq!(state_of(&status.daemon), ("unknown", Some(beat)));
}

#[tokio::test]
async fn status_reads_the_beat_and_writes_nothing() {
    let h = Harness::new();
    put_beat(&h, 700).await;
    h.processes.set_present(700, EARLIER);
    let writes = h.store.writes();
    let before = (
        h.store.snapshot(),
        h.store.daemon_beat(),
        h.store.watch_events(),
    );

    h.status().await.unwrap();

    assert_eq!(h.store.writes(), writes);
    assert_eq!(
        (
            h.store.snapshot(),
            h.store.daemon_beat(),
            h.store.watch_events()
        ),
        before
    );
}

#[tokio::test]
async fn a_daemon_that_stopped_is_not_running_for_status_once_its_process_is_gone() {
    let h = manual_daemon();
    let driver = async {
        until_sleeps(&h, 1).await;
        h.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(h.daemon(), driver);
    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let beat = h.store.daemon_beat().unwrap();

    h.processes.set_absent(100);
    let status = h.status().await.unwrap();

    assert_eq!(state_of(&status.daemon), ("not_running", Some(beat)));
}
