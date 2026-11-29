//! The two levels of a health rule and the disks that can be added, through
//! `health_tick`, `status` and the daemon: which level alerts and which is
//! covered, that a thing alerts at one level at most in a round, that a failed
//! read moves neither level, how a record is fitted to the rule of now, which
//! waiting reactions `status` shows, and that two disks are judged apart.
//!
//! The clock is moved by the test and the probe says what each disk reads. The
//! first level of the disk is short below 30 GiB (recovered above 32) and the
//! critical level below 10 GiB (recovered above 12).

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

use common::{Harness, START, secs, settings};
use lanectl_core::app::settings::{PartialDisk, PartialHealth, PartialLevel};
use lanectl_core::domain::guard::GuardMode;
use lanectl_core::domain::health::{
    Alarm, Bytes, Conditioned, DiskName, DiskReaction, DiskSlot, GaugeId, GaugeRecord, GaugeState,
    GaugeView, LadderState, Level, ProbeState, ReactionKey, ReactionOrder, ReactionRecord,
    ReactionTerms, Reading, SkipKind, Subject, VolumeName, Waiting, When,
};
use lanectl_core::domain::job::{CommandLine, Signal};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const GIB: u64 = 1024 * 1024 * 1024;
const TICK: Span = Span::from_secs(10);

/// `n` seconds after the start of the clock.
fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

fn gib(n: u64) -> Bytes {
    Bytes::new(n * GIB)
}

fn command(program: &str) -> CommandLine {
    CommandLine::new(program, vec![])
}

fn notify(program: &str) -> Vec<Conditioned<DiskReaction>> {
    vec![Conditioned::always(DiskReaction::Command(command(program)))]
}

fn root() -> VolumeName {
    VolumeName::new("/").unwrap()
}

fn disk_alarm(level: Level) -> Alarm {
    Alarm {
        gauge: GaugeId::Disk(DiskSlot::Main),
        level,
    }
}

fn added() -> DiskName {
    DiskName::new("data").unwrap()
}

fn added_alarm(level: Level) -> Alarm {
    Alarm {
        gauge: GaugeId::Disk(DiskSlot::Named(added())),
        level,
    }
}

/// A disk rule for `/data`: the first level short below 30 GiB (held for
/// `warning_hold` seconds, running `warn`), the critical level below 10 GiB
/// (held for `critical_hold` seconds, running `crit`).
fn two_levels(warning_hold: u64, critical_hold: u64) -> PartialDisk {
    PartialDisk {
        path: Some(PathBuf::from("/data")),
        below: Some(gib(30)),
        recover_above: Some(gib(32)),
        hold: Some(secs(warning_hold)),
        on_alert: Some(notify("warn")),
        critical: Some(PartialLevel {
            enter: Some(gib(10)),
            leave: Some(gib(12)),
            hold: Some(secs(critical_hold)),
            on_alert: Some(notify("crit")),
        }),
    }
}

/// A process whose settings have these rules, on a clock moved by the test.
fn watching(edit: impl FnOnce(&mut PartialHealth)) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(secs(5));
        args.timing.probe_timeout = Some(secs(3));
        args.guard.mode = Some(GuardMode::Off);
        edit(&mut args.health);
    }));
    h.clock.set_auto(false);
    h
}

/// A process that watches `two_levels` of the given holds.
fn watching_two_levels(warning_hold: u64, critical_hold: u64) -> Harness {
    watching(|health| health.disk = Some(two_levels(warning_hold, critical_hold)))
}

/// The orders `health_tick` made, after moving the clock `by` seconds.
async fn tick_after(h: &Harness, by: u64) -> Vec<ReactionOrder> {
    h.clock.advance(secs(by));
    h.app.health_tick().await.unwrap()
}

fn stored(h: &Harness, name: &str) -> GaugeRecord {
    let id = GaugeId::from_name(name).unwrap();
    h.store
        .gauge_states()
        .into_iter()
        .find(|record| record.id() == id)
        .unwrap_or_else(|| panic!("nothing is stored for {name}"))
}

/// The states of the two levels of what is stored of `name`.
fn ladder(h: &Harness, name: &str) -> (GaugeState, GaugeState) {
    let ladder = stored(h, name).ladder;
    (*ladder.step(Level::Warning), *ladder.step(Level::Critical))
}

fn pending(since: u64) -> GaugeState {
    GaugeState::Pending { since: at(since) }
}

fn alerting(since: u64, notified_at: u64) -> GaugeState {
    GaugeState::Alerting {
        since: at(since),
        notified_at: at(notified_at),
    }
}

fn disk_reading(free: u64) -> Reading {
    Reading::DiskFree {
        volume: root(),
        free: gib(free),
    }
}

fn alert(alarm: Alarm, free: u64, when: u64, repeat: bool) -> WatchEvent {
    WatchEvent::GaugeAlert {
        at: at(when),
        alarm,
        reading: disk_reading(free).note(),
        repeat,
    }
}

fn recovered(alarm: Alarm, free: u64, when: u64) -> WatchEvent {
    WatchEvent::GaugeRecovered {
        at: at(when),
        alarm,
        reading: disk_reading(free).note(),
    }
}

/// Lets the daemon run until it has slept `n` times.
async fn until_sleeps(h: &Harness, n: usize) {
    for _ in 0..10_000 {
        if h.clock.sleeps().len() >= n {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("timed out waiting for {n} sleeps");
}

/// The names of the owners of `orders`, in order.
fn owners(orders: &[ReactionOrder]) -> Vec<String> {
    orders.iter().map(|order| order.owner().name()).collect()
}

/// The programs `orders` run, in order.
fn programs(orders: &[ReactionOrder]) -> Vec<String> {
    orders
        .iter()
        .flat_map(|order| order.commands().into_iter().map(|c| c.program().to_owned()))
        .collect()
}

// ── covering ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_straight_drop_alerts_the_critical_level_and_the_first_alerts_when_the_critical_ends_in_its_band()
 {
    let h = watching_two_levels(60, 0);
    h.probe.set_disk_free(5 * GIB);

    // Below the critical limit at once: the critical level alerts (no hold)
    // and the first level, covered, only starts counting.
    let orders = h.app.health_tick().await.unwrap();
    assert_eq!(owners(&orders), ["disk critical"]);
    assert_eq!(programs(&orders), ["crit"]);
    assert_eq!(ladder(&h, "disk"), (pending(0), alerting(0, 0)));
    assert_eq!(
        h.store.watch_events(),
        [alert(disk_alarm(Level::Critical), 5, 0, false)]
    );

    // Back in the band of the first level after 30 s: the critical level
    // recovers, and the first level has not held for its 60 s yet.
    h.probe.set_disk_free(20 * GIB);
    let orders = tick_after(&h, 30).await;
    assert!(orders.is_empty());
    assert_eq!(ladder(&h, "disk"), (pending(0), GaugeState::Normal));

    // After 60 s in all it alerts, in the round it holds long enough.
    let orders = tick_after(&h, 30).await;
    assert_eq!(owners(&orders), ["disk"]);
    assert_eq!(programs(&orders), ["warn"]);
    assert_eq!(ladder(&h, "disk"), (alerting(0, 60), GaugeState::Normal));
    assert_eq!(
        h.store.watch_events(),
        [
            alert(disk_alarm(Level::Critical), 5, 0, false),
            recovered(disk_alarm(Level::Critical), 20, 30),
            alert(disk_alarm(Level::Warning), 20, 60, false),
        ]
    );
}

#[tokio::test]
async fn leaving_the_critical_level_into_the_first_band_alerts_the_first_level_in_that_round_when_its_hold_has_passed()
 {
    let h = watching_two_levels(60, 0);
    h.probe.set_disk_free(5 * GIB);
    h.app.health_tick().await.unwrap();
    // The critical level goes on, covering; the first level's hold passes.
    let orders = tick_after(&h, 100).await;
    assert!(orders.is_empty(), "the critical alert is not due again");
    assert_eq!(ladder(&h, "disk"), (pending(0), alerting(0, 0)));

    h.probe.set_disk_free(40 * GIB);
    let orders = tick_after(&h, 10).await;
    assert!(orders.is_empty());
    assert_eq!(ladder(&h, "disk"), (GaugeState::Normal, GaugeState::Normal));

    // Again: critical, then straight back into the band after the hold of the
    // first level had passed while it was covered.
    h.probe.set_disk_free(5 * GIB);
    tick_after(&h, 10).await;
    tick_after(&h, 70).await;
    h.probe.set_disk_free(20 * GIB);
    let orders = tick_after(&h, 10).await;
    assert_eq!(
        owners(&orders),
        ["disk"],
        "alerted in the round it was left"
    );
    let events = h.store.watch_events();
    let last_two = &events[events.len() - 2..];
    assert_eq!(
        last_two,
        [
            recovered(disk_alarm(Level::Critical), 20, 200),
            alert(disk_alarm(Level::Warning), 20, 200, false),
        ],
        "the recovery of the critical level comes before the alert of the first"
    );
}

#[tokio::test]
async fn a_critical_hold_longer_than_the_first_levels_lets_the_first_level_alert_first() {
    let h = watching_two_levels(60, 300);
    h.probe.set_disk_free(5 * GIB);

    assert!(h.app.health_tick().await.unwrap().is_empty());
    assert_eq!(ladder(&h, "disk"), (pending(0), pending(0)));
    let orders = tick_after(&h, 60).await;
    assert_eq!(owners(&orders), ["disk"]);
    assert_eq!(ladder(&h, "disk"), (alerting(0, 60), pending(0)));
    let orders = tick_after(&h, 240).await;
    assert_eq!(owners(&orders), ["disk critical"]);
    assert_eq!(ladder(&h, "disk"), (alerting(0, 60), alerting(0, 300)));
    // While the critical level alerts, the first level, covered, does not
    // repeat when its interval is due (900 s after its alert at 60 s).
    let orders = tick_after(&h, 900).await;
    assert_eq!(
        owners(&orders),
        ["disk critical"],
        "the critical repeat only"
    );
    assert_eq!(ladder(&h, "disk"), (alerting(0, 60), alerting(0, 1200)));
    assert_eq!(
        h.store.watch_events(),
        [
            alert(disk_alarm(Level::Warning), 5, 60, false),
            alert(disk_alarm(Level::Critical), 5, 300, false),
            alert(disk_alarm(Level::Critical), 5, 1200, true),
        ]
    );
}

#[tokio::test]
async fn a_thing_alerts_at_one_level_at_most_in_a_round_whatever_the_readings_and_holds() {
    // The readings go through every band, in every order a few times over.
    let readings = [5, 20, 40, 5, 5, 20, 20, 5, 40, 20, 5, 20, 40, 40, 5];
    for (warning_hold, critical_hold) in [(0, 0), (60, 0), (0, 60), (60, 300), (300, 60), (30, 30)]
    {
        let h = watching_two_levels(warning_hold, critical_hold);
        let mut seen = 0;
        for (round, free) in readings.iter().enumerate() {
            h.probe.set_disk_free(free * GIB);
            let orders = if round == 0 {
                h.app.health_tick().await.unwrap()
            } else {
                tick_after(&h, 40).await
            };
            let events = h.store.watch_events();
            let alerts = events[seen..]
                .iter()
                .filter(|event| matches!(event, WatchEvent::GaugeAlert { .. }))
                .count();
            seen = events.len();
            assert!(
                alerts <= 1,
                "two alerts in round {round} with holds {warning_hold}/{critical_hold}: {events:?}"
            );
            assert_eq!(
                orders.len(),
                alerts,
                "an order for each alert, round {round}, holds {warning_hold}/{critical_hold}"
            );
        }
    }
}

#[tokio::test]
async fn the_levels_alert_and_repeat_at_the_one_interval_of_the_rule() {
    let h = watching(|health| {
        health.repeat_after = Some(secs(100));
        health.disk = Some(two_levels(0, 0));
    });
    h.probe.set_disk_free(5 * GIB);
    h.app.health_tick().await.unwrap();
    let orders = tick_after(&h, 100).await;
    assert_eq!(owners(&orders), ["disk critical"]);
    assert_eq!(
        h.store.watch_events().last(),
        Some(&alert(disk_alarm(Level::Critical), 5, 100, true))
    );
}

// ── a read that failed ─────────────────────────────────────────────────────

#[tokio::test]
async fn a_failed_read_moves_neither_level_and_is_said_after_the_hold_of_the_first_level() {
    let h = watching_two_levels(60, 0);
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/data".into(),
        },
        ladder: LadderState::new(pending(0), alerting(0, 0)),
        probe: ProbeState::Readable,
        read_at: Some(at(0)),
    });
    h.probe
        .fail(lanectl_core::domain::health::GaugeKind::DiskFree);

    // A critical hold of zero would say it at once; the first level's is 60 s.
    let orders = tick_after(&h, 10).await;
    assert!(orders.is_empty());
    assert!(h.store.watch_events().is_empty(), "not yet said");
    for later in [100, 1000] {
        let orders = tick_after(&h, later).await;
        assert!(orders.is_empty());
    }
    assert_eq!(ladder(&h, "disk"), (pending(0), alerting(0, 0)));
    let failing: Vec<WatchEvent> = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::ProbeFailing { .. }))
        .collect();
    assert_eq!(
        failing,
        [WatchEvent::ProbeFailing {
            at: at(110),
            gauge: GaugeId::Disk(DiskSlot::Main)
        }]
    );
    assert!(
        h.store.watch_events().iter().all(|event| !matches!(
            event,
            WatchEvent::GaugeAlert { .. } | WatchEvent::GaugeRecovered { .. }
        )),
        "no level moved: {:?}",
        h.store.watch_events()
    );
}

// ── the rule of now ────────────────────────────────────────────────────────

#[tokio::test]
async fn a_critical_level_that_the_settings_no_longer_have_is_normal_in_the_next_round_with_no_event()
 {
    let h = watching(|health| {
        health.disk = Some(PartialDisk {
            critical: None,
            ..two_levels(60, 0)
        });
    });
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/data".into(),
        },
        ladder: LadderState::new(alerting(0, 0), alerting(0, 0)),
        probe: ProbeState::Readable,
        read_at: Some(at(0)),
    });
    h.probe.set_disk_free(5 * GIB);

    let orders = tick_after(&h, 10).await;

    assert!(
        orders.is_empty(),
        "the first level alerted at 0 and is not due"
    );
    assert_eq!(ladder(&h, "disk"), (alerting(0, 0), GaugeState::Normal));
    assert!(
        h.store.watch_events().is_empty(),
        "the critical alert is not recovered, it is dropped: {:?}",
        h.store.watch_events()
    );
    assert_eq!(
        stored(&h, "disk").gauge_view(),
        GaugeView::Short {
            level: Level::Warning,
            since: at(0),
            reported: true
        }
    );
}

#[tokio::test]
async fn a_daemon_that_starts_takes_over_each_level_apart_and_a_level_the_rule_lacks_is_normal() {
    let h = watching_two_levels(60, 60);
    let long_ago = Timestamp::from_micros(START.as_micros() - 1_000_000_000);
    let planted = |ladder| GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/data".into(),
        },
        ladder,
        probe: ProbeState::Readable,
        read_at: Some(long_ago),
    };
    // Both levels were counting their holds when the last run ended; the first
    // would alert at the first reading of this run if it were kept.
    h.store.plant_gauge_state(planted(LadderState::new(
        GaugeState::Pending { since: long_ago },
        GaugeState::Pending { since: long_ago },
    )));
    h.probe.set_disk_free(5 * GIB);
    let driver = async {
        until_sleeps(&h, 1).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    end.unwrap();
    assert_eq!(
        ladder(&h, "disk"),
        (
            GaugeState::Pending { since: START },
            GaugeState::Pending { since: START }
        ),
        "the holds count again from this run's first reading"
    );
    assert!(
        h.store
            .watch_events()
            .iter()
            .all(|event| !matches!(event, WatchEvent::GaugeAlert { .. })),
        "{:?}",
        h.store.watch_events()
    );
}

#[tokio::test]
async fn a_daemon_that_starts_keeps_an_alert_of_either_level() {
    let h = watching_two_levels(60, 60);
    let kept = LadderState::new(alerting(0, 0), alerting(0, 0));
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/data".into(),
        },
        ladder: kept,
        probe: ProbeState::Readable,
        read_at: Some(at(0)),
    });
    h.probe.set_disk_free(5 * GIB);
    let driver = async {
        until_sleeps(&h, 1).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    end.unwrap();
    assert_eq!(stored(&h, "disk").ladder, kept);
}

// ── two disks ──────────────────────────────────────────────────────────────

fn two_disks() -> Harness {
    watching(|health| {
        health.disk = Some(PartialDisk {
            on_alert: Some(notify("main")),
            ..two_levels(0, 0)
        });
        health.disks.insert(
            added(),
            PartialDisk {
                path: Some(PathBuf::from("/vol/data")),
                below: Some(gib(30)),
                recover_above: Some(gib(32)),
                hold: Some(secs(0)),
                on_alert: Some(notify("added")),
                ..PartialDisk::default()
            },
        );
    })
}

#[tokio::test]
async fn two_disks_are_read_at_their_own_paths_and_judged_apart() {
    let h = two_disks();
    h.probe.set_disk_free_at("/data", "/", 50 * GIB);
    h.probe
        .set_disk_free_at("/vol/data", "/Volumes/data", 20 * GIB);

    let orders = h.app.health_tick().await.unwrap();

    assert_eq!(owners(&orders), ["disk:data"]);
    assert_eq!(programs(&orders), ["added"]);
    assert_eq!(
        h.probe.disk_paths(),
        [PathBuf::from("/data"), PathBuf::from("/vol/data")]
    );
    assert_eq!(ladder(&h, "disk"), (GaugeState::Normal, GaugeState::Normal));
    assert_eq!(
        ladder(&h, "disk:data"),
        (alerting(0, 0), GaugeState::Normal)
    );
    let events = h.store.watch_events();
    let [WatchEvent::GaugeAlert { alarm, reading, .. }] = &events[..] else {
        panic!("one alert was expected: {events:?}");
    };
    assert_eq!(alarm, &added_alarm(Level::Warning));
    assert_eq!(
        reading,
        &Reading::DiskFree {
            volume: VolumeName::new("/Volumes/data").unwrap(),
            free: gib(20)
        }
        .note()
    );

    // The other disk falls short at the critical level; the first recovers.
    h.probe.set_disk_free_at("/data", "/", 5 * GIB);
    h.probe
        .set_disk_free_at("/vol/data", "/Volumes/data", 40 * GIB);
    let orders = tick_after(&h, 10).await;
    assert_eq!(owners(&orders), ["disk critical"]);
    assert_eq!(ladder(&h, "disk"), (pending(10), alerting(10, 10)));
    assert_eq!(
        ladder(&h, "disk:data"),
        (GaugeState::Normal, GaugeState::Normal)
    );
    let names: Vec<String> = h
        .store
        .gauge_states()
        .iter()
        .map(|record| record.id().name())
        .collect();
    assert_eq!(names, ["disk", "disk:data"]);
}

#[tokio::test]
async fn two_alerts_of_two_disks_in_one_round_are_two_orders_in_the_order_of_the_names() {
    let h = two_disks();
    h.probe.set_disk_free_at("/data", "/", 25 * GIB);
    h.probe
        .set_disk_free_at("/vol/data", "/Volumes/data", 25 * GIB);

    let orders = h.app.health_tick().await.unwrap();

    assert_eq!(owners(&orders), ["disk", "disk:data"]);
    assert_eq!(programs(&orders), ["main", "added"]);
}

#[tokio::test]
async fn a_record_of_an_added_disk_the_settings_dropped_is_deleted_with_its_levels() {
    let h = watching(|health| {
        health.disk = Some(two_levels(0, 0));
    });
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Named(added()),
            path: "/vol/data".into(),
        },
        ladder: LadderState::new(alerting(0, 0), alerting(0, 0)),
        probe: ProbeState::Readable,
        read_at: Some(at(0)),
    });
    h.probe.set_disk_free(50 * GIB);

    h.app.health_tick().await.unwrap();

    let names: Vec<String> = h
        .store
        .gauge_states()
        .iter()
        .map(|record| record.id().name())
        .collect();
    assert_eq!(names, ["disk"]);
}

#[tokio::test]
async fn an_added_disk_that_is_renamed_starts_again_without_a_recovery() {
    let h = watching(|health| {
        health.disks.insert(
            DiskName::new("big").unwrap(),
            PartialDisk {
                path: Some(PathBuf::from("/vol/data")),
                below: Some(gib(30)),
                recover_above: Some(gib(32)),
                hold: Some(secs(0)),
                ..PartialDisk::default()
            },
        );
    });
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Named(added()),
            path: "/vol/data".into(),
        },
        ladder: LadderState::new(alerting(0, 0), GaugeState::Normal),
        probe: ProbeState::Readable,
        read_at: Some(at(0)),
    });
    h.probe.set_disk_free(50 * GIB);

    h.app.health_tick().await.unwrap();

    let names: Vec<String> = h
        .store
        .gauge_states()
        .iter()
        .map(|record| record.id().name())
        .collect();
    assert_eq!(names, ["disk:big"], "the old name's record is gone");
    assert!(
        h.store.watch_events().is_empty(),
        "no recovery of what the old name had: {:?}",
        h.store.watch_events()
    );
}

// ── status ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn status_shows_one_state_for_a_thing_with_two_levels_the_most_serious_that_was_reported() {
    let h = watching_two_levels(0, 0);
    h.probe.set_disk_free(5 * GIB);
    h.app.health_tick().await.unwrap();

    let health = h.app.status().await.unwrap().health;

    assert_eq!(health.watched.len(), 1);
    assert_eq!(
        health.watched[0].gauge,
        GaugeView::Short {
            level: Level::Critical,
            since: at(0),
            reported: true
        }
    );

    // The critical level recovers: the first level is what is shown.
    h.probe.set_disk_free(20 * GIB);
    tick_after(&h, 10).await;
    let health = h.app.status().await.unwrap().health;
    assert_eq!(
        health.watched[0].gauge,
        GaugeView::Short {
            level: Level::Warning,
            since: at(0),
            reported: true
        },
        "its shortage began in the round it was covered in"
    );
}

#[tokio::test]
async fn status_lists_the_added_disks_with_their_names_and_paths_in_the_order_of_the_names() {
    let h = two_disks();

    let health = h.app.status().await.unwrap().health;

    let names: Vec<String> = health
        .watched
        .iter()
        .map(|watched| watched.subject.id().name())
        .collect();
    assert_eq!(names, ["disk", "disk:data"]);
    assert!(health.watched.iter().all(|w| w.gauge == GaugeView::NotRead));
}

/// A waiting reaction of the quiet kind under every level.
fn quiet_clean() -> Vec<Conditioned<DiskReaction>> {
    vec![Conditioned::new(
        DiskReaction::Clean,
        ReactionTerms {
            when: When::Quiet,
            min_interval: None,
        },
    )]
}

fn waiting(kind: SkipKind, since: u64) -> ReactionRecord {
    ReactionRecord {
        last_attempt_at: None,
        waiting: Some(Waiting {
            kind,
            since: at(since),
        }),
    }
}

#[tokio::test]
async fn a_waiting_reaction_of_the_first_level_is_judged_by_that_levels_shortage_and_not_by_the_line_status_shows()
 {
    let h = watching(|health| {
        health.disk = Some(PartialDisk {
            on_alert: Some(quiet_clean()),
            critical: Some(PartialLevel {
                on_alert: Some(quiet_clean()),
                ..two_levels(0, 0).critical.unwrap()
            }),
            ..two_levels(0, 0)
        });
    });
    // The first level has been short since 5 s and the critical one since
    // 50 s: the line says the critical level, the first level's waiting (said
    // at 6 s) is still of its own shortage.
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/data".into(),
        },
        ladder: LadderState::new(alerting(5, 5), alerting(50, 50)),
        probe: ProbeState::Readable,
        read_at: Some(at(50)),
    });
    let clean = |level| ReactionKey::of(&disk_alarm(level), &DiskReaction::Clean);
    h.store
        .plant_reaction_run(clean(Level::Warning), waiting(SkipKind::Leases, 6));
    h.store
        .plant_reaction_run(clean(Level::Critical), waiting(SkipKind::BuildsRunning, 51));

    let health = h.app.status().await.unwrap().health;

    assert_eq!(
        health.watched[0].gauge,
        GaugeView::Short {
            level: Level::Critical,
            since: at(50),
            reported: true
        }
    );
    let shown: Vec<(String, SkipKind, Timestamp)> = health
        .waiting
        .iter()
        .map(|w| (w.alarm.name(), w.why, w.since))
        .collect();
    assert_eq!(
        shown,
        [
            ("disk".to_owned(), SkipKind::Leases, at(6)),
            ("disk critical".to_owned(), SkipKind::BuildsRunning, at(51)),
        ]
    );
}

#[tokio::test]
async fn a_waiting_reaction_said_before_its_levels_shortage_or_while_that_level_is_not_short_is_not_shown()
 {
    let h = watching(|health| {
        health.disk = Some(PartialDisk {
            on_alert: Some(quiet_clean()),
            critical: Some(PartialLevel {
                on_alert: Some(quiet_clean()),
                ..two_levels(0, 0).critical.unwrap()
            }),
            ..two_levels(0, 0)
        });
    });
    // Only the critical level is short (the first, covered, is normal).
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/data".into(),
        },
        ladder: LadderState::new(GaugeState::Normal, alerting(50, 50)),
        probe: ProbeState::Readable,
        read_at: Some(at(50)),
    });
    let clean = |level| ReactionKey::of(&disk_alarm(level), &DiskReaction::Clean);
    // Said while the first level was short, which it is not now.
    h.store
        .plant_reaction_run(clean(Level::Warning), waiting(SkipKind::Leases, 60));
    // Said before the critical shortage began.
    h.store
        .plant_reaction_run(clean(Level::Critical), waiting(SkipKind::Leases, 49));

    let health = h.app.status().await.unwrap().health;

    assert!(health.waiting.is_empty(), "{:?}", health.waiting);
}

#[tokio::test]
async fn the_record_of_a_level_the_rule_dropped_is_not_shown_by_status() {
    let h = watching(|health| {
        health.disk = Some(PartialDisk {
            critical: None,
            ..two_levels(0, 0)
        });
    });
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/data".into(),
        },
        ladder: LadderState::new(GaugeState::Normal, alerting(50, 50)),
        probe: ProbeState::Readable,
        read_at: Some(at(50)),
    });

    let health = h.app.status().await.unwrap().health;

    assert_eq!(health.watched[0].gauge, GaugeView::Ok);
}
