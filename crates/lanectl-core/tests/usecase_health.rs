//! The health check: `health_tick` (what it reads, what it records, what it asks
//! for) and the daemon that runs what an alert asks for in a loop of its own.
//!
//! The clock is moved by the test. A round of the check is `health_tick`, called
//! directly, with the readings of the scripted probe set by the test; the
//! daemon is run beside a driver that moves time, as the other tests of the
//! daemon do, and looks at what it recorded in the store.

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

use std::path::PathBuf;

use common::{
    ChildScript, EARLIER, Failure, Harness, START, StartFailure, acquire_request, ended, owner,
    secs, settings, the_lease,
};
use lanectl_core::app::ports::{Clock, Store, WorkspaceLocation};
use lanectl_core::app::settings::{PartialDisk, PartialHealth, PartialMemory, PartialSwap};
use lanectl_core::app::{AcquireHolder, AcquireReport, DaemonEnd, HealthError, WaitMode};
use lanectl_core::domain::guard::GuardMode;
use lanectl_core::domain::health::{
    Alarm, Bytes, Conditioned, DiskReaction, DiskSlot, GaugeId, GaugeKind, GaugeRecord, GaugeState,
    GaugeView, LadderState, Level, ProbeState, ProbeView, ReactionOrder, ReactionOwner, Reading,
    SkipReason, Subject, VolumeName,
};
use lanectl_core::domain::job::{ChildExit, CommandLine, RunOutcome, Signal, SpawnFailure};
use lanectl_core::domain::lease::{LeaseEnd, LeaseExpiry};
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::{DaemonBeat, WatchEvent};

const GIB: u64 = 1024 * 1024 * 1024;
const TICK: Span = Span::from_secs(10);
const GRACE: Span = Span::from_secs(5);
const PROBE_TIMEOUT: Span = Span::from_secs(3);

/// `n` seconds after the start of the clock.
fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

fn gib(n: u64) -> Bytes {
    Bytes::new(n * GIB)
}

fn command(program: &str, args: &[&str]) -> CommandLine {
    CommandLine::new(program, args.iter().map(|a| (*a).to_owned()).collect())
}

/// A disk rule for `/data`: short below 10 GiB, recovered above 12 GiB, held
/// for `hold` seconds, running `commands` at an alert.
fn disk(hold: u64, commands: Vec<CommandLine>) -> PartialDisk {
    PartialDisk {
        path: Some(PathBuf::from("/data")),
        below: Some(gib(10)),
        recover_above: Some(gib(12)),
        hold: Some(secs(hold)),
        on_alert: Some(
            commands
                .into_iter()
                .map(|line| Conditioned::always(DiskReaction::Command(line)))
                .collect(),
        ),
        critical: None,
    }
}

/// A memory rule: short below 2 GiB, recovered above 3 GiB.
fn memory(hold: u64, commands: Vec<CommandLine>) -> PartialMemory {
    PartialMemory {
        below: Some(gib(2).into()),
        recover_above: Some(gib(3).into()),
        hold: Some(secs(hold)),
        on_alert: Some(commands.into_iter().map(Conditioned::always).collect()),
        critical: None,
    }
}

/// A swap rule: short above 8 GiB, recovered below 6 GiB.
fn swap(hold: u64, commands: Vec<CommandLine>) -> PartialSwap {
    PartialSwap {
        above: Some(gib(8)),
        recover_below: Some(gib(6)),
        hold: Some(secs(hold)),
        on_alert: Some(commands.into_iter().map(Conditioned::always).collect()),
        critical: None,
    }
}

/// A process whose settings have these rules, a daemon tick of 10 s, a grace
/// period of 5 s, a probe timeout of 3 s and the guard off, on a clock moved by
/// the test.
fn watching(edit: impl FnOnce(&mut PartialHealth)) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(GRACE);
        args.timing.probe_timeout = Some(PROBE_TIMEOUT);
        args.guard.mode = Some(GuardMode::Off);
        edit(&mut args.health);
    }));
    h.clock.set_auto(false);
    h
}

fn root() -> VolumeName {
    VolumeName::new("/").unwrap()
}

fn disk_reading(free: Bytes) -> Reading {
    Reading::DiskFree {
        volume: root(),
        free,
    }
}

/// What a rule of `kind` watches: the disk of `[health.disk]`, the memory or
/// the swap.
fn gauge_id(kind: GaugeKind) -> GaugeId {
    match kind {
        GaugeKind::DiskFree => GaugeId::Disk(DiskSlot::Main),
        GaugeKind::MemoryAvailable => GaugeId::Memory,
        GaugeKind::SwapUsed => GaugeId::Swap,
        GaugeKind::ProcessMemory => panic!("a group of processes is named, not picked by kind"),
    }
}

/// The first level of what a rule of `kind` watches.
fn alarm(kind: GaugeKind) -> Alarm {
    Alarm {
        gauge: gauge_id(kind),
        level: Level::Warning,
    }
}

/// Who the orders of the first level of a rule of `kind` answer.
fn owner_of(kind: GaugeKind) -> ReactionOwner {
    ReactionOwner::Gauge(alarm(kind))
}

/// The states of a thing whose first level is `state` and whose second is normal.
fn first_level(state: GaugeState) -> LadderState {
    LadderState::normal().with(Level::Warning, state)
}

fn alert(kind: GaugeKind, reading: Reading, when: u64, repeat: bool) -> WatchEvent {
    WatchEvent::GaugeAlert {
        at: at(when),
        alarm: alarm(kind),
        reading: reading.note(),
        repeat,
    }
}

/// What is stored of `kind`.
fn stored(h: &Harness, kind: GaugeKind) -> GaugeRecord {
    h.store
        .gauge_states()
        .into_iter()
        .find(|record| record.id() == gauge_id(kind))
        .unwrap_or_else(|| panic!("nothing is stored for {kind:?}"))
}

/// What is stored of the state of the first level of `kind`.
fn gauge(h: &Harness, kind: GaugeKind) -> GaugeState {
    *stored(h, kind).ladder.step(Level::Warning)
}

fn probe_state(h: &Harness, kind: GaugeKind) -> ProbeState {
    stored(h, kind).probe
}

fn data() -> Subject {
    Subject::Disk {
        slot: DiskSlot::Main,
        path: "/data".into(),
    }
}

/// The orders `health_tick` made, after moving the clock `by` seconds.
async fn tick_after(h: &Harness, by: u64) -> Vec<ReactionOrder> {
    h.clock.advance(secs(by));
    h.app.health_tick().await.unwrap()
}

fn ran(h: &Harness) -> usize {
    h.store
        .watch_events()
        .iter()
        .filter(|event| matches!(event, WatchEvent::ReactionRan { .. }))
        .count()
}

fn skipped(h: &Harness, why: SkipReason) -> usize {
    h.store
        .watch_events()
        .iter()
        .filter(
            |event| matches!(event, WatchEvent::ReactionSkipped { reason, .. } if *reason == why),
        )
        .count()
}

/// Lets the daemon run until `done` holds.
async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..10_000 {
        if done() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("timed out waiting for {what}");
}

async fn until_sleeps(h: &Harness, n: usize) {
    until(&format!("{n} sleeps"), || h.clock.sleeps().len() >= n).await;
}

// ── health_tick ────────────────────────────────────────────────────────────

#[tokio::test]
async fn with_no_rule_nothing_is_read_and_nothing_is_written() {
    let h = watching(|_| {});
    let (reads, writes) = (h.store.reads(), h.store.writes());

    let orders = h.app.health_tick().await.unwrap();

    assert!(orders.is_empty());
    assert!(h.probe.calls().is_empty(), "{:?}", h.probe.calls());
    assert_eq!((h.store.reads(), h.store.writes()), (reads, writes));
}

#[tokio::test]
async fn only_the_resources_with_a_rule_are_read_and_the_disk_is_read_at_its_path() {
    let h = watching(|health| {
        health.memory = Some(memory(60, vec![]));
        health.disk = Some(disk(60, vec![]));
    });
    h.probe.set_disk_free(50 * GIB);
    h.probe.set_memory_available(8 * GIB);

    h.app.health_tick().await.unwrap();

    assert_eq!(
        h.probe.calls(),
        [GaugeKind::DiskFree, GaugeKind::MemoryAvailable],
        "the swap has no rule, so it is not read"
    );
    assert_eq!(h.probe.disk_paths(), [PathBuf::from("/data")]);
}

#[tokio::test]
async fn a_shortage_that_lasts_the_hold_is_one_alert_with_the_order_the_rule_asks_for() {
    let notify = command("notify", &["disk is low"]);
    let h = watching(|health| health.disk = Some(disk(60, vec![notify.clone()])));
    h.probe.set_disk_free(5 * GIB);

    assert!(h.app.health_tick().await.unwrap().is_empty());
    assert_eq!(
        gauge(&h, GaugeKind::DiskFree),
        GaugeState::Pending { since: at(0) }
    );
    assert!(tick_after(&h, 59).await.is_empty());
    assert!(
        h.store.watch_events().is_empty(),
        "nothing before the hold is over"
    );

    let orders = tick_after(&h, 1).await;

    assert_eq!(
        orders,
        [ReactionOrder::Disk {
            alarm: alarm(GaugeKind::DiskFree),
            volume: root(),
            since: at(0),
            reactions: vec![Conditioned::always(DiskReaction::Command(notify))],
        }]
    );
    assert_eq!(
        h.store.watch_events(),
        [alert(GaugeKind::DiskFree, disk_reading(gib(5)), 60, false)]
    );
    assert_eq!(
        gauge(&h, GaugeKind::DiskFree),
        GaugeState::Alerting {
            since: at(0),
            notified_at: at(60)
        }
    );
}

#[tokio::test]
async fn a_shortage_that_ends_before_the_hold_records_nothing() {
    let h = watching(|health| health.disk = Some(disk(60, vec![command("notify", &[])])));
    h.probe.set_disk_free(5 * GIB);
    h.app.health_tick().await.unwrap();
    tick_after(&h, 30).await;

    h.probe.set_disk_free(20 * GIB);
    let orders = tick_after(&h, 10).await;

    assert!(orders.is_empty());
    assert_eq!(gauge(&h, GaugeKind::DiskFree), GaugeState::Normal);
    h.probe.set_disk_free(5 * GIB);
    tick_after(&h, 100).await;
    assert!(
        h.store.watch_events().is_empty(),
        "and the next shortage counts its hold from its own start"
    );
    assert_eq!(
        gauge(&h, GaugeKind::DiskFree),
        GaugeState::Pending { since: at(140) }
    );
}

#[tokio::test]
async fn a_hold_of_zero_alerts_at_the_first_short_reading() {
    let h = watching(|health| health.memory = Some(memory(0, vec![command("vm_stat", &[])])));
    h.probe.set_memory_available(GIB);

    let orders = h.app.health_tick().await.unwrap();

    assert_eq!(
        orders,
        [ReactionOrder::Other {
            alarm: alarm(GaugeKind::MemoryAvailable),
            since: at(0),
            commands: vec![Conditioned::always(command("vm_stat", &[]))]
        }]
    );
    assert_eq!(h.store.watch_events().len(), 1);
}

#[tokio::test]
async fn the_recovery_is_recorded_once_and_between_the_limits_nothing_changes() {
    let h = watching(|health| health.disk = Some(disk(0, vec![command("notify", &[])])));
    h.probe.set_disk_free(5 * GIB);
    h.app.health_tick().await.unwrap();

    h.probe.set_disk_free(11 * GIB);
    assert!(tick_after(&h, 10).await.is_empty());
    assert_eq!(
        h.store.watch_events().len(),
        1,
        "between the limits: no event"
    );
    assert!(matches!(
        gauge(&h, GaugeKind::DiskFree),
        GaugeState::Alerting { .. }
    ));

    h.probe.set_disk_free(13 * GIB);
    let orders = tick_after(&h, 10).await;
    tick_after(&h, 10).await;

    assert!(orders.is_empty(), "a recovery asks for nothing");
    let recoveries = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::GaugeRecovered { .. }))
        .count();
    assert_eq!(recoveries, 1);
    assert_eq!(
        h.store.watch_events()[1],
        WatchEvent::GaugeRecovered {
            at: at(20),
            alarm: alarm(GaugeKind::DiskFree),
            reading: disk_reading(gib(13)).note(),
        }
    );
    assert_eq!(gauge(&h, GaugeKind::DiskFree), GaugeState::Normal);
}

#[tokio::test]
async fn a_shortage_that_goes_on_is_reported_again_at_the_interval_with_the_order_again() {
    let h = watching(|health| {
        health.repeat_after = Some(secs(300));
        health.swap = Some(swap(0, vec![command("purge", &[])]));
    });
    h.probe.set_swap_used(9 * GIB);

    assert_eq!(h.app.health_tick().await.unwrap().len(), 1);
    assert!(tick_after(&h, 299).await.is_empty());
    let again = tick_after(&h, 1).await;

    assert_eq!(again.len(), 1);
    let swap_reading = Reading::SwapUsed(gib(9));
    assert_eq!(
        h.store.watch_events(),
        [
            alert(GaugeKind::SwapUsed, swap_reading.clone(), 0, false),
            alert(GaugeKind::SwapUsed, swap_reading, 300, true),
        ]
    );
}

#[tokio::test]
async fn a_failed_read_changes_no_gauge_state_and_is_reported_once_then_the_return_once() {
    let h = watching(|health| {
        health.repeat_after = Some(secs(100));
        health.swap = Some(swap(60, vec![]));
    });
    h.probe.set_swap_used(9 * GIB);
    h.app.health_tick().await.unwrap();
    tick_after(&h, 60).await;
    let alerting = GaugeState::Alerting {
        since: at(0),
        notified_at: at(60),
    };
    assert_eq!(gauge(&h, GaugeKind::SwapUsed), alerting);

    h.probe.fail(GaugeKind::SwapUsed);
    tick_after(&h, 10).await;
    assert_eq!(
        probe_state(&h, GaugeKind::SwapUsed),
        ProbeState::Failing { since: at(70) }
    );
    assert_eq!(h.store.watch_events().len(), 1, "no report before the hold");
    tick_after(&h, 60).await;
    tick_after(&h, 60).await;
    tick_after(&h, 60).await;

    assert_eq!(
        gauge(&h, GaugeKind::SwapUsed),
        alerting,
        "a failed read moves nothing"
    );
    let failing: Vec<_> = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::ProbeFailing { .. }))
        .collect();
    assert_eq!(
        failing,
        [WatchEvent::ProbeFailing {
            at: at(130),
            gauge: gauge_id(GaugeKind::SwapUsed)
        }],
        "reported once, when the hold was over"
    );
    assert_eq!(
        h.store.watch_events().len(),
        2,
        "no repeat of the alert while the resource cannot be read"
    );

    h.probe.set_swap_used(9 * GIB);
    tick_after(&h, 10).await;

    let events = h.store.watch_events();
    assert_eq!(
        events[2],
        WatchEvent::ProbeBack {
            at: at(260),
            gauge: gauge_id(GaugeKind::SwapUsed)
        }
    );
    assert!(
        matches!(events[3], WatchEvent::GaugeAlert { repeat: true, .. }),
        "the repeat that was due comes after the return: {events:?}"
    );
    assert_eq!(probe_state(&h, GaugeKind::SwapUsed), ProbeState::Readable);
}

#[tokio::test]
async fn a_resource_that_cannot_be_read_does_not_keep_the_others_from_being_judged() {
    let h = watching(|health| {
        health.disk = Some(disk(0, vec![command("a", &[])]));
        health.memory = Some(memory(0, vec![command("b", &[])]));
    });
    h.probe.fail(GaugeKind::DiskFree);
    h.probe.set_memory_available(GIB);

    let orders = h.app.health_tick().await.unwrap();

    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].owner(), owner_of(GaugeKind::MemoryAvailable));
    assert_eq!(gauge(&h, GaugeKind::DiskFree), GaugeState::Normal);
    assert!(matches!(
        gauge(&h, GaugeKind::MemoryAvailable),
        GaugeState::Alerting { .. }
    ));
}

#[tokio::test]
async fn the_orders_of_one_round_come_in_the_order_of_the_resources() {
    let h = watching(|health| {
        health.swap = Some(swap(0, vec![command("c", &[])]));
        health.disk = Some(disk(0, vec![command("a", &[])]));
        health.memory = Some(memory(0, vec![command("b", &[])]));
    });
    h.probe.set_disk_free(GIB);
    h.probe.set_memory_available(GIB);
    h.probe.set_swap_used(20 * GIB);

    let kinds: Vec<GaugeKind> = h
        .app
        .health_tick()
        .await
        .unwrap()
        .iter()
        .filter_map(|order| order.owner().alarm().map(|alarm| alarm.gauge.kind()))
        .collect();

    assert_eq!(
        kinds,
        [
            GaugeKind::DiskFree,
            GaugeKind::MemoryAvailable,
            GaugeKind::SwapUsed
        ]
    );
}

#[tokio::test]
async fn a_round_whose_write_fails_keeps_nothing_and_the_next_one_reads_again() {
    let h = watching(|health| health.disk = Some(disk(60, vec![])));
    h.probe.set_disk_free(GIB);
    h.store.fail_write(1, Failure::Query);

    let failed = h.app.health_tick().await;

    assert!(matches!(failed, Err(HealthError::Store(_))), "{failed:?}");
    assert!(h.store.gauge_states().is_empty());
    assert!(h.store.watch_events().is_empty());
    h.clock.advance(secs(5));
    h.app.health_tick().await.unwrap();
    assert_eq!(
        gauge(&h, GaugeKind::DiskFree),
        GaugeState::Pending { since: at(5) }
    );
}

#[tokio::test]
async fn a_read_that_never_returns_is_given_up_after_the_probe_timeout_as_a_failed_read() {
    let h = watching(|health| {
        health.memory = Some(memory(0, vec![command("a", &[])]));
        health.swap = Some(swap(0, vec![]));
    });
    h.probe.hang(GaugeKind::MemoryAvailable);
    h.probe.set_swap_used(GIB);
    let driver = async {
        until_sleeps(&h, 1).await;
        assert_eq!(h.clock.sleeps(), [PROBE_TIMEOUT]);
        h.clock.advance(PROBE_TIMEOUT);
    };

    let (orders, ()) = tokio::join!(h.app.health_tick(), driver);

    assert!(orders.unwrap().is_empty());
    let memory = stored(&h, GaugeKind::MemoryAvailable);
    assert_eq!(
        memory.ladder,
        first_level(GaugeState::Normal),
        "a failed read moves nothing"
    );
    assert_eq!(memory.probe, ProbeState::FailingReported { since: at(3) });
    assert_eq!(memory.gauge_view(), GaugeView::NotRead);
    assert!(h.store.watch_events().contains(&WatchEvent::ProbeFailing {
        at: at(3),
        gauge: gauge_id(GaugeKind::MemoryAvailable)
    }));
    assert_eq!(
        stored(&h, GaugeKind::SwapUsed).gauge_view(),
        GaugeView::Ok,
        "the other resource was read and judged"
    );
}

#[tokio::test]
async fn a_read_that_is_ready_waits_for_nothing_and_does_not_move_the_clock() {
    let h = watching(|health| health.memory = Some(memory(60, vec![])));
    h.clock.set_auto(true);
    h.probe.set_memory_available(8 * GIB);

    h.app.health_tick().await.unwrap();

    assert!(h.clock.sleeps().is_empty(), "{:?}", h.clock.sleeps());
    assert_eq!(h.clock.now(), START);
}

#[tokio::test]
async fn a_state_judged_for_another_path_is_not_the_rules_and_starts_again_without_a_recovery() {
    let h = watching(|health| health.disk = Some(disk(60, vec![])));
    h.probe.set_disk_free(50 * GIB);
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/old".into(),
        },
        ladder: first_level(GaugeState::Alerting {
            since: at(0),
            notified_at: at(0),
        }),
        probe: ProbeState::Readable,
        read_at: Some(at(0)),
    });

    let orders = tick_after(&h, 20).await;

    assert!(orders.is_empty());
    assert_eq!(
        stored(&h, GaugeKind::DiskFree),
        GaugeRecord {
            subject: data(),
            ladder: first_level(GaugeState::Normal),
            probe: ProbeState::Readable,
            read_at: Some(at(20)),
        }
    );
    assert!(
        h.store.watch_events().is_empty(),
        "the shortage of another volume is not recovered here: {:?}",
        h.store.watch_events()
    );
}

#[tokio::test]
async fn a_state_judged_for_the_same_path_is_kept_and_recovers() {
    let h = watching(|health| health.disk = Some(disk(60, vec![])));
    h.probe.set_disk_free(50 * GIB);
    h.store.plant_gauge_state(GaugeRecord {
        subject: data(),
        ladder: first_level(GaugeState::Alerting {
            since: at(0),
            notified_at: at(0),
        }),
        probe: ProbeState::Readable,
        read_at: Some(at(0)),
    });

    tick_after(&h, 20).await;

    assert_eq!(gauge(&h, GaugeKind::DiskFree), GaugeState::Normal);
    assert!(matches!(
        h.store.watch_events()[..],
        [WatchEvent::GaugeRecovered { .. }]
    ));
}

#[tokio::test]
async fn a_record_of_a_resource_whose_rule_is_gone_is_deleted_and_the_others_are_kept() {
    let h = watching(|health| health.memory = Some(memory(60, vec![])));
    h.probe.set_memory_available(8 * GIB);
    let pending = |subject| GaugeRecord {
        ladder: first_level(GaugeState::Pending { since: at(0) }),
        read_at: Some(at(0)),
        ..GaugeRecord::new(subject)
    };
    h.store.plant_gauge_state(pending(Subject::Swap));
    h.store.plant_gauge_state(pending(data()));
    h.store.plant_gauge_state(pending(Subject::Memory));

    h.app.health_tick().await.unwrap();

    let kinds: Vec<GaugeKind> = h
        .store
        .gauge_states()
        .iter()
        .map(|record| record.id().kind())
        .collect();
    assert_eq!(kinds, [GaugeKind::MemoryAvailable]);
    assert_eq!(gauge(&h, GaugeKind::MemoryAvailable), GaugeState::Normal);
}

// ── status ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn status_lists_only_the_resources_with_a_rule_and_says_not_read_before_a_round() {
    let none = watching(|_| {});
    let status = none.app.status().await.unwrap();
    assert!(status.health.watched.is_empty());

    let h = watching(|health| {
        health.disk = Some(disk(0, vec![]));
        health.swap = Some(swap(0, vec![]));
    });
    let before = h.app.status().await.unwrap().health;
    let subjects: Vec<&Subject> = before.watched.iter().map(|w| &w.subject).collect();
    assert_eq!(subjects, [&data(), &Subject::Swap]);
    assert!(before.watched.iter().all(|w| w.gauge == GaugeView::NotRead));
    assert!(!before.is_stale(), "there is no round to be as of");
}

#[tokio::test]
async fn status_shows_where_each_resource_stands_and_that_a_stopped_daemon_is_not_current() {
    let h = watching(|health| {
        health.disk = Some(disk(0, vec![]));
        health.memory = Some(memory(60, vec![]));
        health.swap = Some(swap(0, vec![]));
    });
    h.probe.set_disk_free(GIB);
    h.probe.set_memory_available(GIB);
    h.probe.fail(GaugeKind::SwapUsed);
    h.app.health_tick().await.unwrap();
    h.clock.advance(secs(5));
    h.app.health_tick().await.unwrap();
    let writes = h.store.writes();

    let health = h.app.status().await.unwrap().health;

    assert!(!health.current, "no daemon runs");
    assert!(health.is_stale(), "and the states are from its last round");
    assert_eq!(
        health.watched[0].gauge,
        GaugeView::Short {
            level: Level::Warning,
            since: at(0),
            reported: true
        }
    );
    assert_eq!(health.watched[0].probe, ProbeView::Readable);
    assert_eq!(
        health.watched[1].gauge,
        GaugeView::Short {
            level: Level::Warning,
            since: at(0),
            reported: false
        }
    );
    assert_eq!(
        health.watched[2].gauge,
        GaugeView::NotRead,
        "a resource whose first read failed was never read, and is not ok"
    );
    assert_eq!(health.watched[2].probe, ProbeView::Failing { since: at(0) });
    assert_eq!(h.store.writes(), writes, "status writes nothing");
}

#[tokio::test]
async fn status_is_current_while_the_daemon_runs() {
    let h = watching(|health| health.memory = Some(memory(0, vec![])));
    let beat = DaemonBeat::start(
        owner("lanectl-daemon"),
        ProcessIdentity::new(700, EARLIER),
        START,
    );
    Store::write(&h.store, move |tx| tx.put_daemon_beat(&beat))
        .await
        .unwrap();
    h.processes.set_present(700, EARLIER);

    assert!(h.app.status().await.unwrap().health.current);
    h.processes.set_absent(700);
    assert!(!h.app.status().await.unwrap().health.current);
}

#[tokio::test]
async fn status_does_not_show_the_state_of_another_path_as_the_rules() {
    let h = watching(|health| health.disk = Some(disk(0, vec![])));
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/old".into(),
        },
        ladder: first_level(GaugeState::Alerting {
            since: at(0),
            notified_at: at(0),
        }),
        probe: ProbeState::Failing { since: at(0) },
        read_at: Some(at(0)),
    });

    let health = h.app.status().await.unwrap().health;

    assert_eq!(health.watched.len(), 1);
    assert_eq!(health.watched[0].subject, data());
    assert_eq!(health.watched[0].gauge, GaugeView::NotRead);
    assert_eq!(health.watched[0].probe, ProbeView::Readable);
}

#[tokio::test]
async fn a_record_of_a_resource_nobody_watches_any_more_is_not_listed() {
    let h = watching(|_| {});
    h.store.plant_gauge_state(GaugeRecord {
        ladder: first_level(GaugeState::Pending { since: at(0) }),
        read_at: Some(at(0)),
        ..GaugeRecord::new(data())
    });

    assert!(h.app.status().await.unwrap().health.watched.is_empty());
}

// ── the daemon ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_daemon_with_no_rule_never_reads_a_resource() {
    let h = watching(|_| {});
    let driver = async {
        until_sleeps(&h, 1).await;
        h.clock.advance(TICK);
        until_sleeps(&h, 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(h.probe.calls().is_empty());
    assert!(h.store.gauge_states().is_empty());
}

#[tokio::test]
async fn a_daemon_that_starts_with_no_rule_deletes_the_records_an_earlier_rule_left() {
    let h = watching(|_| {});
    for subject in [data(), Subject::Memory, Subject::Swap] {
        h.store.plant_gauge_state(GaugeRecord {
            ladder: first_level(GaugeState::Alerting {
                since: at(0),
                notified_at: at(0),
            }),
            read_at: Some(at(0)),
            ..GaugeRecord::new(subject)
        });
    }
    let driver = async {
        until_sleeps(&h, 1).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(h.store.gauge_states().is_empty());
    assert!(h.probe.calls().is_empty());
}

#[tokio::test]
async fn a_daemon_that_starts_under_another_path_starts_that_resource_again() {
    let h = watching(|health| health.disk = Some(disk(60, vec![])));
    h.probe.set_disk_free(GIB);
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/old".into(),
        },
        ladder: first_level(GaugeState::Alerting {
            since: at(0),
            notified_at: at(0),
        }),
        probe: ProbeState::FailingReported { since: at(0) },
        read_at: Some(at(0)),
    });
    let driver = async {
        until_sleeps(&h, 1).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        stored(&h, GaugeKind::DiskFree),
        GaugeRecord {
            subject: data(),
            ladder: first_level(GaugeState::Pending { since: START }),
            probe: ProbeState::Readable,
            read_at: Some(START),
        },
        "the first reading of the new rule starts its hold"
    );
    assert_eq!(skipped(&h, SkipReason::Busy), 0);
    assert!(
        !h.store.watch_events().iter().any(|event| matches!(
            event,
            WatchEvent::GaugeAlert { .. } | WatchEvent::ProbeBack { .. }
        )),
        "nothing of the old rule is reported again: {:?}",
        h.store.watch_events()
    );
}

/// A lease held by the process `pid`, which exists.
async fn hold(h: &Harness, name: &str, pid: u32) {
    h.processes.set_present(pid, EARLIER);
    let request = acquire_request(name, AcquireHolder::Process { pid }, WaitMode::No);
    match h.app.acquire(request).await.unwrap() {
        AcquireReport::Granted { .. } => {}
        other => panic!("not granted: {other:?}"),
    }
}

#[tokio::test]
async fn a_read_that_never_returns_does_not_stop_the_rounds_or_the_end_of_the_daemon() {
    let h = watching(|health| health.disk = Some(disk(0, vec![command("never", &[])])));
    h.probe.hang(GaugeKind::DiskFree);
    hold(&h, "holder", 300).await;
    let driver = async {
        // Round 1 reclaims nothing and waits for the read, which never comes.
        until_sleeps(&h, 1).await;
        assert_eq!(h.clock.sleeps(), [PROBE_TIMEOUT]);
        h.clock.advance(PROBE_TIMEOUT);
        // The read was given up, the round ended, and the next one waits for its tick.
        until_sleeps(&h, 2).await;
        assert_eq!(h.clock.sleeps()[1], TICK);
        h.processes.set_absent(300);
        h.clock.advance(TICK);
        // Round 2 reclaimed the slot, and then waits for the read that never comes.
        until_sleeps(&h, 3).await;
        assert!(matches!(
            ended(&the_lease(&h.store, "holder")).end(),
            LeaseEnd::Expired(LeaseExpiry::OwnerGone)
        ));
        // A signal that comes while a read hangs ends the daemon once it is given up.
        h.signals.push(Signal::Terminate);
        h.clock.advance(PROBE_TIMEOUT);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(h.probe.calls(), [GaugeKind::DiskFree, GaugeKind::DiskFree]);
    assert_eq!(
        probe_state(&h, GaugeKind::DiskFree),
        ProbeState::FailingReported { since: at(3) },
        "failing, reported once"
    );
    assert_eq!(
        h.store
            .watch_events()
            .iter()
            .filter(|event| matches!(event, WatchEvent::ProbeFailing { .. }))
            .count(),
        1
    );
    assert_eq!(
        h.store.watch_events().last(),
        Some(&WatchEvent::DaemonStopped { at: at(16) })
    );
}

#[tokio::test]
async fn an_alert_runs_its_command_once_and_records_how_it_ended() {
    let notify = command("notify", &["disk is low"]);
    let h = watching(|health| health.disk = Some(disk(0, vec![notify.clone()])));
    h.probe.set_disk_free(5 * GIB);
    h.runner.script_child(ChildScript::exits(900, secs(0), 3));
    let driver = async {
        until("the command to be recorded", || ran(&h) == 1).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        h.store.watch_events(),
        [
            WatchEvent::DaemonStarted { at: START },
            alert(GaugeKind::DiskFree, disk_reading(gib(5)), 0, false),
            WatchEvent::ReactionRan {
                at: START,
                owner: owner_of(GaugeKind::DiskFree),
                command: notify.clone(),
                outcome: RunOutcome::Completed(ChildExit::Exited(3)),
            },
            WatchEvent::DaemonStopped { at: START },
        ]
    );
    let spawned = h.runner.spawned();
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].command, notify);
    assert_eq!(
        spawned[0].location,
        WorkspaceLocation::new(PathBuf::from(".")),
        "in the directory the daemon runs in"
    );
    assert!(spawned[0].env.is_empty(), "no recipe's environment");
}

#[tokio::test]
async fn the_commands_of_an_order_run_in_turn_and_a_failure_does_not_stop_the_next() {
    let h = watching(|health| {
        health.disk = Some(disk(
            0,
            vec![
                command("one", &[]),
                command("two", &[]),
                command("three", &[]),
            ],
        ));
    });
    h.probe.set_disk_free(GIB);
    h.runner.script_failure(StartFailure::NotFound);
    h.runner.script_child(ChildScript::exits(900, secs(0), 1));
    h.runner.script_child(ChildScript::exits(901, secs(0), 0));
    let driver = async {
        until("three commands", || ran(&h) == 3).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let outcomes: Vec<(String, RunOutcome)> = h
        .store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ReactionRan {
                command, outcome, ..
            } => Some((command.program().to_owned(), outcome)),
            _ => None,
        })
        .collect();
    assert_eq!(
        outcomes,
        [
            (
                "one".to_owned(),
                RunOutcome::NotStarted(SpawnFailure::NotFound)
            ),
            (
                "two".to_owned(),
                RunOutcome::Completed(ChildExit::Exited(1))
            ),
            (
                "three".to_owned(),
                RunOutcome::Completed(ChildExit::Exited(0))
            ),
        ]
    );
    let programs: Vec<String> = h
        .runner
        .spawned()
        .iter()
        .map(|s| s.command.program().to_owned())
        .collect();
    assert_eq!(programs, ["one", "two", "three"]);
}

#[tokio::test]
async fn an_alert_that_is_repeated_runs_the_command_again() {
    let h = watching(|health| {
        health.repeat_after = Some(secs(30));
        health.disk = Some(disk(0, vec![command("notify", &[])]));
    });
    h.probe.set_disk_free(GIB);
    h.runner.script_child(ChildScript::exits(900, secs(0), 0));
    h.runner.script_child(ChildScript::exits(901, secs(0), 0));
    let driver = async {
        until("the first command", || ran(&h) == 1).await;
        for n in 2..=4 {
            h.clock.advance(TICK);
            until_sleeps(&h, n).await;
        }
        until("the second command", || ran(&h) == 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(h.runner.spawned().len(), 2);
    let repeats: Vec<bool> = h
        .store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::GaugeAlert { repeat, .. } => Some(repeat),
            _ => None,
        })
        .collect();
    assert_eq!(repeats, [false, true]);
}

#[tokio::test]
async fn an_order_made_while_a_command_still_runs_is_skipped_as_busy_and_not_run_later() {
    let h = watching(|health| {
        health.repeat_after = Some(secs(20));
        health.disk = Some(disk(0, vec![command("slow", &[])]));
    });
    h.probe.set_disk_free(GIB);
    h.runner.script_child(ChildScript::exits(900, secs(30), 0));
    let driver = async {
        until("the command to start", || h.runner.spawned().len() == 1).await;
        h.clock.advance(TICK);
        until_sleeps(&h, 2).await;
        h.clock.advance(TICK);
        until_sleeps(&h, 3).await;
        assert_eq!(
            skipped(&h, SkipReason::Busy),
            1,
            "the repeat at 20 s found it busy"
        );
        assert_eq!(ran(&h), 0, "still running");
        h.clock.advance(TICK);
        until_sleeps(&h, 4).await;
        until("the command to end", || ran(&h) == 1).await;
        // The order that was skipped is not kept: nothing runs at 30 s.
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        h.runner.spawned().len(),
        1,
        "the skipped order was not run later"
    );
    let kinds: Vec<&str> = h
        .store
        .watch_events()
        .iter()
        .map(|event| match event {
            WatchEvent::DaemonStarted { .. } => "started",
            WatchEvent::GaugeAlert { repeat: false, .. } => "alert",
            WatchEvent::GaugeAlert { repeat: true, .. } => "repeat",
            WatchEvent::ReactionSkipped {
                reason: SkipReason::Busy,
                ..
            } => "busy",
            WatchEvent::ReactionRan { .. } => "ran",
            WatchEvent::DaemonStopped { .. } => "stopped",
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        ["started", "alert", "repeat", "busy", "ran", "stopped"]
    );
}

#[tokio::test]
async fn of_two_orders_made_in_one_round_the_second_is_skipped_as_busy() {
    let h = watching(|health| {
        health.disk = Some(disk(0, vec![command("disk", &[])]));
        health.memory = Some(memory(0, vec![command("memory", &[])]));
    });
    h.probe.set_disk_free(GIB);
    h.probe.set_memory_available(GIB);
    h.runner.script_child(ChildScript::exits(900, secs(0), 0));
    let driver = async {
        until("the command", || ran(&h) == 1).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(h.runner.spawned().len(), 1);
    assert_eq!(h.runner.spawned()[0].command.program(), "disk");
    assert!(
        h.store
            .watch_events()
            .contains(&WatchEvent::ReactionSkipped {
                at: START,
                owner: owner_of(GaugeKind::MemoryAvailable),
                reason: SkipReason::Busy,
            })
    );
}

#[tokio::test]
async fn an_order_that_is_taken_after_the_stop_is_skipped_as_shutting_down_and_not_run() {
    let h = watching(|health| health.disk = Some(disk(0, vec![command("late", &[])])));
    h.probe.set_disk_free(GIB);
    let gate = h.processes.hold_observations();
    let driver = async {
        // The first round is held where the process table is read.
        gate.arrived().await;
        h.signals.push(Signal::Terminate);
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        gate.open();
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(
        h.runner.spawned().is_empty(),
        "nothing was started after the stop"
    );
    assert_eq!(skipped(&h, SkipReason::ShuttingDown), 1);
    assert_eq!(ran(&h), 0);
    assert_eq!(
        h.store.watch_events().last(),
        Some(&WatchEvent::DaemonStopped { at: START })
    );
}

#[tokio::test]
async fn a_stop_while_a_command_runs_passes_a_signal_on_and_waits_for_it() {
    let h = watching(|health| health.disk = Some(disk(0, vec![command("long", &[])])));
    h.probe.set_disk_free(GIB);
    h.runner
        .script_child(ChildScript::exits(900, secs(1000), 0).dies_on_signal(common::signaled(15)));
    let driver = async {
        until("the command to start", || h.runner.spawned().len() == 1).await;
        h.clock.advance(secs(2));
        h.signals.push(Signal::Hangup);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let child = &h.runner.children()[0];
    assert_eq!(
        child.signals(),
        [(Signal::Terminate, at(2))],
        "asked to stop with SIGTERM, whichever signal ended the daemon"
    );
    assert_eq!(child.killed_at(), None, "it ended inside the grace period");
    assert!(h.store.watch_events().contains(&WatchEvent::ReactionRan {
        at: at(2),
        owner: owner_of(GaugeKind::DiskFree),
        command: command("long", &[]),
        outcome: RunOutcome::Completed(ChildExit::Signaled(
            lanectl_core::domain::job::TerminationSignal::new(15).unwrap()
        )),
    }));
}

#[tokio::test]
async fn a_command_that_ignores_the_signal_is_killed_when_the_grace_period_is_over() {
    let h = watching(|health| health.disk = Some(disk(0, vec![command("stubborn", &[])])));
    h.probe.set_disk_free(GIB);
    h.runner
        .script_child(ChildScript::exits(900, secs(1000), 0));
    let driver = async {
        until("the command to start", || h.runner.spawned().len() == 1).await;
        h.signals.push(Signal::Terminate);
        until("the signal to be passed on", || {
            !h.runner.children()[0].signals().is_empty()
        })
        .await;
        until("the grace period to be waited for", || {
            h.clock.sleeps().contains(&GRACE)
        })
        .await;
        assert_eq!(
            h.runner.children()[0].killed_at(),
            None,
            "not before the grace is over"
        );
        assert_eq!(ran(&h), 0);
        h.clock.advance(GRACE);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let child = &h.runner.children()[0];
    assert_eq!(child.signals(), [(Signal::Terminate, at(0))]);
    assert_eq!(
        child.killed_at(),
        Some(at(5)),
        "killed after the grace period"
    );
    assert!(h.store.watch_events().contains(&WatchEvent::ReactionRan {
        at: at(5),
        owner: owner_of(GaugeKind::DiskFree),
        command: command("stubborn", &[]),
        outcome: RunOutcome::Completed(common::killed()),
    }));
}

#[tokio::test]
async fn the_commands_of_an_order_that_have_not_started_when_the_daemon_stops_are_not_run() {
    let h = watching(|health| {
        health.disk = Some(disk(0, vec![command("first", &[]), command("second", &[])]));
    });
    h.probe.set_disk_free(GIB);
    // Only one child is scripted: starting a second would fail the test.
    h.runner
        .script_child(ChildScript::exits(900, secs(1000), 0).dies_on_signal(common::signaled(15)));
    let driver = async {
        until("the first command to start", || {
            h.runner.spawned().len() == 1
        })
        .await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(h.runner.spawned().len(), 1);
    assert_eq!(ran(&h), 1);
    assert_eq!(skipped(&h, SkipReason::ShuttingDown), 1);
}

#[tokio::test]
async fn the_guard_goes_on_at_its_own_tick_while_a_command_runs() {
    let h = Harness::with_settings(settings(|args| {
        args.timing.guard_tick = Some(secs(5));
        args.timing.daemon_tick = Some(secs(600));
        args.guard.mode = Some(GuardMode::Shadow);
        args.health.disk = Some(disk(0, vec![command("long", &[])]));
    }));
    h.clock.set_auto(false);
    h.processes.set_listing(Vec::new());
    h.probe.set_disk_free(GIB);
    h.runner
        .script_child(ChildScript::exits(900, secs(1000), 0).dies_on_signal(common::signaled(15)));
    let driver = async {
        until("the command to start", || h.runner.spawned().len() == 1).await;
        until("the first round of the guard", || {
            h.processes.list_calls() >= 1
        })
        .await;
        let mut rounds = h.processes.list_calls();
        for _ in 0..3 {
            h.clock.advance(secs(5));
            until("another round of the guard", || {
                h.processes.list_calls() > rounds
            })
            .await;
            rounds = h.processes.list_calls();
            assert_eq!(ran(&h), 0, "the command is still running");
            assert!(h.runner.children()[0].signals().is_empty());
        }
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(h.processes.list_calls() >= 4);
}
