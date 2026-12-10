//! The two measures the health check learned, through `health_tick` and
//! `status`: a memory rule written as a share of the total, and a group of
//! processes whose resident memory is summed and watched.
//!
//! The clock is moved by the test, the probe says what memory reads (with its
//! total) and the process table says which processes there are and how much
//! memory each holds. The memory rule of the share tests is short below 15%
//! and recovered above 20% of a total of 1000 bytes (150 and 200 bytes).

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

use common::{Harness, START, secs, settings};
use lanectl_core::app::settings::{PartialHealth, PartialMemory, PartialProcesses};
use lanectl_core::domain::guard::{
    Command, ProcessOwner, ProcessPattern, ProcessSeen, ProcessUsage, Resident,
};
use lanectl_core::domain::health::{
    Alarm, Amount, Bytes, Conditioned, GaugeId, GaugeKind, GaugeRecord, GaugeState, GaugeView,
    GroupName, LadderState, Level, Percent, ProbeState, ProbeView, ReactionOrder, ReadingNote,
    Selection, Subject,
};
use lanectl_core::domain::job::CommandLine;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const PROBE_TIMEOUT: Span = Span::from_secs(3);

/// `n` seconds after the start of the clock.
fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

/// `n` seconds before the start of the clock.
fn before(n: u64) -> Timestamp {
    START.saturating_sub(secs(n))
}

fn gib(n: u64) -> Bytes {
    Bytes::new(n * GIB)
}

fn mib(n: u64) -> Bytes {
    Bytes::new(n * MIB)
}

fn command(program: &str) -> CommandLine {
    CommandLine::new(program, vec![])
}

fn share(n: u8) -> Amount {
    Amount::Share(Percent::new(n).unwrap())
}

fn group(name: &str) -> GroupName {
    GroupName::new(name).unwrap()
}

fn list(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn pattern(program: &[&str], any_arg: &[&str]) -> ProcessPattern {
    ProcessPattern::new(list(program), list(any_arg), Vec::new()).unwrap()
}

/// A process of the table with this command, started at `started`, holding
/// `resident`.
fn process(
    pid: u32,
    started: Timestamp,
    program: &str,
    args: &[&str],
    resident: Resident,
) -> ProcessUsage {
    ProcessUsage {
        seen: ProcessSeen {
            identity: ProcessIdentity::new(pid, started),
            parent: None,
            command: Command::Read {
                program: program.to_owned(),
                args: list(args),
            },
            owner: ProcessOwner::Other,
        },
        resident,
    }
}

fn holding(bytes: Bytes) -> Resident {
    Resident::Read(bytes)
}

/// A group counting the processes that one of `patterns` matches: short above
/// `above` and recovered below `recover_below`, with no holding time, running
/// `notify` at an alert.
fn counting(patterns: Vec<ProcessPattern>, above: Bytes, recover_below: Bytes) -> PartialProcesses {
    PartialProcesses {
        patterns: Some(patterns),
        above: Some(above),
        recover_below: Some(recover_below),
        hold: Some(secs(0)),
        on_alert: Some(vec![Conditioned::always(command("notify"))]),
        ..PartialProcesses::default()
    }
}

/// A process whose settings have these rules, on a clock moved by the test.
fn watching(edit: impl FnOnce(&mut PartialHealth)) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.probe_timeout = Some(PROBE_TIMEOUT);
        edit(&mut args.health);
    }));
    h.clock.set_auto(false);
    h
}

fn watching_groups(groups: Vec<(&str, PartialProcesses)>) -> Harness {
    watching(|health| {
        for (name, rule) in groups {
            health.processes.insert(group(name), rule);
        }
    })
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

fn first_level(h: &Harness, name: &str) -> GaugeState {
    *stored(h, name).ladder.step(Level::Warning)
}

fn alerting(since: u64) -> GaugeState {
    GaugeState::Alerting {
        since: at(since),
        notified_at: at(since),
    }
}

fn owners(orders: &[ReactionOrder]) -> Vec<String> {
    orders.iter().map(|order| order.owner().name()).collect()
}

fn memory_alarm() -> Alarm {
    Alarm {
        gauge: GaugeId::Memory,
        level: Level::Warning,
    }
}

fn group_alarm(name: &str, level: Level) -> Alarm {
    Alarm {
        gauge: GaugeId::Processes(group(name)),
        level,
    }
}

fn note(name: &str, resident: Bytes, count: u32, unread: u32) -> ReadingNote {
    ReadingNote::ProcessMemory {
        group: group(name),
        resident,
        count,
        unread,
    }
}

// ── memory as a share of the total ─────────────────────────────────────────

/// Memory short below 15% and recovered above 20%, no holding time.
fn memory_in_shares() -> Harness {
    watching(|health| {
        health.memory = Some(PartialMemory {
            below: Some(share(15)),
            recover_above: Some(share(20)),
            hold: Some(secs(0)),
            on_alert: Some(vec![Conditioned::always(command("free-memory"))]),
            critical: None,
        });
    })
}

fn alert_of(available: u64, when: u64) -> WatchEvent {
    WatchEvent::GaugeAlert {
        at: at(when),
        alarm: memory_alarm(),
        reading: ReadingNote::MemoryAvailable(Bytes::new(available)),
        repeat: false,
    }
}

#[tokio::test]
async fn a_share_of_the_total_is_short_strictly_below_the_entering_share_and_recovers_strictly_above_the_leaving_one()
 {
    let h = memory_in_shares();

    // Exactly 15% of 1000 bytes is not short.
    h.probe.set_memory(150, 1000);
    assert!(h.app.health_tick().await.unwrap().is_empty());
    assert_eq!(first_level(&h, "memory"), GaugeState::Normal);
    assert!(h.store.watch_events().is_empty());

    // One byte below it is.
    h.probe.set_memory(149, 1000);
    let orders = tick_after(&h, 10).await;
    assert_eq!(owners(&orders), ["memory"]);
    assert_eq!(first_level(&h, "memory"), alerting(10));
    assert_eq!(h.store.watch_events(), [alert_of(149, 10)]);

    // Exactly at the entering share and above it, up to the leaving share,
    // nothing changes: the shortage stays, orders at each reading and is not
    // recovered.
    for (available, when) in [(150, 20), (151, 30), (199, 40), (200, 50)] {
        h.probe.set_memory(available, 1000);
        assert_eq!(
            owners(&tick_after(&h, 10).await),
            ["memory"],
            "{available} of 1000 at {when}"
        );
        assert_eq!(
            first_level(&h, "memory"),
            alerting(10),
            "{available} of 1000"
        );
        assert_eq!(h.store.watch_events().len(), 1, "{available} of 1000");
    }

    // One byte above 20% recovers it, once.
    h.probe.set_memory(201, 1000);
    assert!(tick_after(&h, 10).await.is_empty());
    assert_eq!(first_level(&h, "memory"), GaugeState::Normal);
    assert_eq!(
        h.store.watch_events(),
        [
            alert_of(149, 10),
            WatchEvent::GaugeRecovered {
                at: at(60),
                alarm: memory_alarm(),
                reading: ReadingNote::MemoryAvailable(Bytes::new(201)),
            }
        ]
    );
}

#[tokio::test]
async fn a_share_follows_the_total_of_each_reading() {
    let h = memory_in_shares();
    // 299 of 2000 is below 15%: 300 bytes.
    h.probe.set_memory(299, 2000);
    assert_eq!(owners(&h.app.health_tick().await.unwrap()), ["memory"]);
    // 300 of 2000 is exactly 15%, and 401 of 2000 is above 20%.
    h.probe.set_memory(300, 2000);
    assert_eq!(owners(&tick_after(&h, 10).await), ["memory"]);
    assert_eq!(first_level(&h, "memory"), alerting(0));
    h.probe.set_memory(401, 2000);
    tick_after(&h, 10).await;
    assert_eq!(first_level(&h, "memory"), GaugeState::Normal);
    // The same 299 bytes are short of 1000 bytes too, but not of 100.
    h.probe.set_memory(299, 100);
    assert!(tick_after(&h, 10).await.is_empty());
    assert_eq!(first_level(&h, "memory"), GaugeState::Normal);
}

#[tokio::test]
async fn the_event_of_a_memory_rule_in_shares_writes_down_the_available_memory_only() {
    let h = memory_in_shares();
    h.probe.set_memory(100, 1000);
    h.app.health_tick().await.unwrap();
    match &h.store.watch_events()[..] {
        [WatchEvent::GaugeAlert { reading, .. }] => {
            assert_eq!(reading, &ReadingNote::MemoryAvailable(Bytes::new(100)));
        }
        other => panic!("one alert was expected: {other:?}"),
    }
}

#[tokio::test]
async fn memory_written_in_sizes_is_still_judged_in_bytes_whatever_the_total_is() {
    let h = watching(|health| {
        health.memory = Some(PartialMemory {
            below: Some(gib(2).into()),
            recover_above: Some(gib(3).into()),
            hold: Some(secs(0)),
            ..PartialMemory::default()
        });
    });
    h.probe.set_memory(2 * GIB - 1, 4 * GIB);
    h.app.health_tick().await.unwrap();
    assert_eq!(first_level(&h, "memory"), alerting(0));
    h.probe.set_memory(3 * GIB + 1, 64 * GIB);
    tick_after(&h, 10).await;
    assert_eq!(first_level(&h, "memory"), GaugeState::Normal);
}

#[tokio::test]
async fn the_critical_level_of_a_share_rule_is_judged_by_its_own_shares() {
    let h = watching(|health| {
        health.memory = Some(PartialMemory {
            below: Some(share(15)),
            recover_above: Some(share(20)),
            hold: Some(secs(0)),
            on_alert: Some(vec![Conditioned::always(command("warn"))]),
            critical: Some(lanectl_core::app::settings::PartialLevel {
                enter: Some(share(5)),
                leave: Some(share(8)),
                hold: Some(secs(0)),
                on_alert: Some(vec![Conditioned::always(command("crit"))]),
            }),
        });
    });
    h.probe.set_memory(49, 1000);
    let orders = h.app.health_tick().await.unwrap();
    assert_eq!(owners(&orders), ["memory critical"]);
    h.probe.set_memory(100, 1000);
    tick_after(&h, 10).await;
    let record = stored(&h, "memory");
    assert_eq!(*record.ladder.step(Level::Critical), GaugeState::Normal);
    assert!(matches!(
        record.ladder.step(Level::Warning),
        GaugeState::Pending { .. } | GaugeState::Alerting { .. }
    ));
}

// ── a group of processes ───────────────────────────────────────────────────

#[tokio::test]
async fn a_group_alerts_when_the_sum_of_its_processes_passes_the_limit_and_recovers_below_the_leaving_limit()
 {
    let h = watching_groups(vec![(
        "java",
        counting(vec![pattern(&["java"], &[])], gib(10), gib(8)),
    )]);
    let usage = |a: u64, b: u64| {
        vec![
            process(10, before(100), "java", &["-jar", "a.jar"], holding(gib(a))),
            process(11, before(100), "java", &["-jar", "b.jar"], holding(gib(b))),
            process(12, before(100), "python", &[], holding(gib(50))),
        ]
    };

    // 5 + 5 GiB is exactly the limit: not short.
    h.processes.set_usage(usage(5, 5));
    assert!(h.app.health_tick().await.unwrap().is_empty());
    assert_eq!(first_level(&h, "processes:java"), GaugeState::Normal);

    // 6 + 5 GiB is past it: the group alerts, with its count, and its order.
    h.processes.set_usage(usage(6, 5));
    let orders = tick_after(&h, 10).await;
    assert_eq!(owners(&orders), ["processes:java"]);
    assert_eq!(orders[0].commands(), [&command("notify")]);
    assert_eq!(first_level(&h, "processes:java"), alerting(10));
    assert_eq!(
        h.store.watch_events(),
        [WatchEvent::GaugeAlert {
            at: at(10),
            alarm: group_alarm("java", Level::Warning),
            reading: note("java", gib(11), 2, 0),
            repeat: false,
        }]
    );

    // Between the limits it stays alerting and orders; below the leaving limit
    // it recovers.
    h.processes.set_usage(usage(4, 4));
    assert_eq!(owners(&tick_after(&h, 10).await), ["processes:java"]);
    assert_eq!(first_level(&h, "processes:java"), alerting(10));
    h.processes.set_usage(usage(3, 4));
    assert!(tick_after(&h, 10).await.is_empty());
    assert_eq!(first_level(&h, "processes:java"), GaugeState::Normal);
    assert_eq!(
        h.store.watch_events().last(),
        Some(&WatchEvent::GaugeRecovered {
            at: at(30),
            alarm: group_alarm("java", Level::Warning),
            reading: note("java", gib(7), 2, 0),
        })
    );
}

#[tokio::test]
async fn a_process_whose_memory_could_not_be_read_is_counted_apart_and_does_not_make_a_shortage() {
    let h = watching_groups(vec![(
        "java",
        counting(vec![pattern(&["java"], &[])], gib(10), gib(8)),
    )]);
    h.processes.set_usage(vec![
        process(10, before(100), "java", &[], holding(gib(11))),
        process(11, before(100), "java", &[], Resident::Unreadable),
        process(12, before(100), "java", &[], Resident::Unreadable),
    ]);
    h.app.health_tick().await.unwrap();
    assert_eq!(
        h.store.watch_events(),
        [WatchEvent::GaugeAlert {
            at: at(0),
            alarm: group_alarm("java", Level::Warning),
            reading: note("java", gib(11), 1, 2),
            repeat: false,
        }],
        "the alert says how many could not be read"
    );
    // Only unreadable ones: a sum of nothing, recovered, with the count kept.
    h.processes.set_usage(vec![process(
        11,
        before(100),
        "java",
        &[],
        Resident::Unreadable,
    )]);
    tick_after(&h, 10).await;
    assert_eq!(first_level(&h, "processes:java"), GaugeState::Normal);
    assert_eq!(
        h.store.watch_events().last(),
        Some(&WatchEvent::GaugeRecovered {
            at: at(10),
            alarm: group_alarm("java", Level::Warning),
            reading: note("java", Bytes::new(0), 0, 1),
        })
    );
}

#[tokio::test]
async fn a_group_has_a_critical_level_with_its_own_limits() {
    let h = watching_groups(vec![(
        "java",
        PartialProcesses {
            critical: Some(lanectl_core::app::settings::PartialLevel {
                enter: Some(gib(20)),
                leave: Some(gib(16)),
                hold: Some(secs(0)),
                on_alert: Some(vec![Conditioned::always(command("crit"))]),
            }),
            ..counting(vec![pattern(&["java"], &[])], gib(10), gib(8))
        },
    )]);
    h.processes.set_usage(vec![process(
        10,
        before(100),
        "java",
        &[],
        holding(gib(21)),
    )]);
    let orders = h.app.health_tick().await.unwrap();
    assert_eq!(owners(&orders), ["processes:java critical"]);
    assert_eq!(orders[0].commands(), [&command("crit")]);
}

#[tokio::test]
async fn two_groups_are_judged_apart_by_their_own_names_and_their_own_processes() {
    let h = watching_groups(vec![
        (
            "java",
            counting(vec![pattern(&["java"], &[])], gib(10), gib(8)),
        ),
        (
            "node",
            counting(vec![pattern(&["node"], &[])], gib(10), gib(8)),
        ),
    ]);
    h.processes.set_usage(vec![
        process(10, before(100), "java", &[], holding(gib(20))),
        process(11, before(100), "node", &[], holding(gib(1))),
    ]);
    let orders = h.app.health_tick().await.unwrap();
    assert_eq!(owners(&orders), ["processes:java"]);
    assert_eq!(first_level(&h, "processes:node"), GaugeState::Normal);
    assert_eq!(h.store.watch_events().len(), 1);
    // The table is listed once for both.
    assert_eq!(h.processes.usage_calls(), 1);
}

#[tokio::test]
async fn the_old_and_large_daemons_alert_when_one_is_left_after_the_filters_and_recover_when_none_is()
 {
    let h = watching_groups(vec![(
        "old-daemons",
        PartialProcesses {
            older_than: Some(secs(10_800)),
            larger_than: Some(gib(1)),
            ..counting(
                vec![pattern(&["java"], &["GradleDaemon", "KotlinCompileDaemon"])],
                mib(512),
                mib(512),
            )
        },
    )]);
    let young = process(1, before(600), "java", &["GradleDaemon"], holding(gib(4)));
    let small = process(
        2,
        before(20_000),
        "java",
        &["GradleDaemon"],
        holding(mib(900)),
    );
    let other = process(3, before(20_000), "java", &["Main"], holding(gib(8)));
    let old_and_large = process(
        4,
        before(20_000),
        "java",
        &["KotlinCompileDaemon"],
        holding(gib(2)),
    );

    // None passes both filters: the sum is nothing, which is not above 512 MiB.
    h.processes
        .set_usage(vec![young.clone(), small.clone(), other.clone()]);
    assert!(h.app.health_tick().await.unwrap().is_empty());
    assert_eq!(first_level(&h, "processes:old-daemons"), GaugeState::Normal);

    // One that is old and large makes it short.
    h.processes.set_usage(vec![
        young.clone(),
        small.clone(),
        other.clone(),
        old_and_large,
    ]);
    let orders = tick_after(&h, 10).await;
    assert_eq!(owners(&orders), ["processes:old-daemons"]);
    assert_eq!(
        h.store.watch_events(),
        [WatchEvent::GaugeAlert {
            at: at(10),
            alarm: group_alarm("old-daemons", Level::Warning),
            reading: note("old-daemons", gib(2), 1, 0),
            repeat: false,
        }]
    );

    // It ends: none is left, and the group recovers.
    h.processes.set_usage(vec![young, small, other]);
    assert!(tick_after(&h, 10).await.is_empty());
    assert_eq!(first_level(&h, "processes:old-daemons"), GaugeState::Normal);
    assert!(matches!(
        h.store.watch_events().last(),
        Some(WatchEvent::GaugeRecovered { .. })
    ));
}

#[tokio::test]
async fn the_record_of_a_group_is_judged_for_what_its_selection_picks_out() {
    let selection = Selection::new(vec![pattern(&["java"], &[])], None, None).unwrap();
    let h = watching_groups(vec![(
        "java",
        counting(vec![pattern(&["java"], &[])], gib(10), gib(8)),
    )]);
    h.processes.set_usage(vec![process(
        10,
        before(100),
        "java",
        &[],
        holding(gib(20)),
    )]);
    h.app.health_tick().await.unwrap();
    assert_eq!(
        stored(&h, "processes:java").subject,
        Subject::Processes {
            name: group("java"),
            selection: selection.mark(),
        }
    );
}

#[tokio::test]
async fn a_changed_selection_starts_the_record_again_with_no_recovery_event() {
    let h = watching_groups(vec![(
        "java",
        counting(vec![pattern(&["java"], &[])], gib(10), gib(8)),
    )]);
    h.processes.set_usage(vec![process(
        10,
        before(100),
        "java",
        &[],
        holding(gib(20)),
    )]);
    h.app.health_tick().await.unwrap();
    assert_eq!(first_level(&h, "processes:java"), alerting(0));
    assert_eq!(h.store.watch_events().len(), 1);

    // The same name, written to pick another program out; nothing it picks out
    // is large, so a record that was kept would recover.
    let changed = settings(|args| {
        args.timing.probe_timeout = Some(PROBE_TIMEOUT);
        args.health.processes.insert(
            group("java"),
            counting(vec![pattern(&["java", "kotlin"], &[])], gib(10), gib(8)),
        );
    });
    let next = h.another_process_with(200, changed);
    next.processes
        .set_usage(vec![process(10, before(100), "java", &[], holding(gib(1)))]);
    next.clock.advance(secs(10));
    next.app.health_tick().await.unwrap();

    assert_eq!(
        h.store.watch_events().len(),
        1,
        "no recovery of what the old selection had: {:?}",
        h.store.watch_events()
    );
    let record = stored(&h, "processes:java");
    assert_eq!(*record.ladder.step(Level::Warning), GaugeState::Normal);
    assert_eq!(record.subject, {
        let selection = Selection::new(vec![pattern(&["java", "kotlin"], &[])], None, None);
        Subject::Processes {
            name: group("java"),
            selection: selection.unwrap().mark(),
        }
    });
}

#[tokio::test]
async fn limits_hold_and_commands_are_not_part_of_what_a_group_is_judged_for() {
    let h = watching_groups(vec![(
        "java",
        counting(vec![pattern(&["java"], &[])], gib(10), gib(8)),
    )]);
    h.processes.set_usage(vec![process(
        10,
        before(100),
        "java",
        &[],
        holding(gib(20)),
    )]);
    h.app.health_tick().await.unwrap();

    let changed = settings(|args| {
        args.timing.probe_timeout = Some(PROBE_TIMEOUT);
        let mut rule = counting(vec![pattern(&["java"], &[])], gib(15), gib(12));
        rule.hold = Some(secs(30));
        rule.on_alert = Some(vec![Conditioned::always(command("other"))]);
        args.health.processes.insert(group("java"), rule);
    });
    let next = h.another_process_with(200, changed);
    next.processes.set_usage(vec![process(
        10,
        before(100),
        "java",
        &[],
        holding(gib(20)),
    )]);
    next.clock.advance(secs(10));
    next.app.health_tick().await.unwrap();

    assert_eq!(
        first_level(&h, "processes:java"),
        alerting(0),
        "the shortage is the same shortage"
    );
}

// ── the listing of the process table ───────────────────────────────────────

fn two_groups_with_a_hold_of_zero() -> Harness {
    watching_groups(vec![
        (
            "java",
            counting(vec![pattern(&["java"], &[])], gib(10), gib(8)),
        ),
        (
            "node",
            counting(vec![pattern(&["node"], &[])], gib(10), gib(8)),
        ),
    ])
}

#[tokio::test]
async fn a_listing_that_fails_is_a_failed_read_of_every_group_and_changes_no_state() {
    let h = two_groups_with_a_hold_of_zero();
    h.processes.set_usage(vec![
        process(10, before(100), "java", &[], holding(gib(20))),
        process(11, before(100), "node", &[], holding(gib(20))),
    ]);
    h.app.health_tick().await.unwrap();
    assert_eq!(first_level(&h, "processes:java"), alerting(0));
    assert_eq!(first_level(&h, "processes:node"), alerting(0));

    h.processes.fail_usage();
    let orders = tick_after(&h, 10).await;
    assert!(orders.is_empty());
    for name in ["processes:java", "processes:node"] {
        let record = stored(&h, name);
        assert_eq!(*record.ladder.step(Level::Warning), alerting(0), "{name}");
        assert_eq!(
            record.probe,
            ProbeState::FailingReported { since: at(10) },
            "{name}"
        );
    }
    let failing: Vec<_> = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::ProbeFailing { .. }))
        .collect();
    assert_eq!(
        failing.len(),
        2,
        "each group says it could not be read, once"
    );
    assert_eq!(h.processes.usage_calls(), 2, "one listing for each round");

    // It reads again: the return is said once for each.
    h.processes.set_usage(vec![
        process(10, before(100), "java", &[], holding(gib(20))),
        process(11, before(100), "node", &[], holding(gib(20))),
    ]);
    tick_after(&h, 10).await;
    let back = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::ProbeBack { .. }))
        .count();
    assert_eq!(back, 2);
    assert_eq!(stored(&h, "processes:java").probe, ProbeState::Readable);
}

#[tokio::test]
async fn a_listing_that_does_not_return_is_given_up_after_the_probe_timeout_as_a_failed_read() {
    let h = two_groups_with_a_hold_of_zero();
    let _held = h.processes.hold_usage();
    let driver = async {
        for _ in 0..10_000 {
            if !h.clock.sleeps().is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(h.clock.sleeps(), [PROBE_TIMEOUT]);
        h.clock.advance(PROBE_TIMEOUT);
    };

    let (orders, ()) = tokio::join!(h.app.health_tick(), driver);

    assert!(orders.unwrap().is_empty());
    for name in ["processes:java", "processes:node"] {
        let record = stored(&h, name);
        assert_eq!(*record.ladder.step(Level::Warning), GaugeState::Normal);
        assert_eq!(
            record.probe,
            ProbeState::FailingReported { since: at(3) },
            "{name}"
        );
    }
    assert_eq!(h.processes.usage_calls(), 1);
}

#[tokio::test]
async fn the_process_table_is_not_listed_when_no_group_is_watched() {
    let h = watching(|health| {
        health.memory = Some(PartialMemory {
            below: Some(gib(2).into()),
            recover_above: Some(gib(3).into()),
            ..PartialMemory::default()
        });
    });
    h.probe.set_memory(GIB, 8 * GIB);
    h.app.health_tick().await.unwrap();
    tick_after(&h, 10).await;
    assert_eq!(h.processes.usage_calls(), 0);
    assert_eq!(h.processes.list_calls(), 0);
}

#[tokio::test]
async fn the_process_table_is_listed_once_for_each_round_that_watches_a_group() {
    let h = two_groups_with_a_hold_of_zero();
    h.app.health_tick().await.unwrap();
    assert_eq!(h.processes.usage_calls(), 1);
    tick_after(&h, 10).await;
    tick_after(&h, 10).await;
    assert_eq!(h.processes.usage_calls(), 3);
    assert_eq!(
        h.processes.list_calls(),
        0,
        "the guard's listing is not asked for"
    );
}

#[tokio::test]
async fn a_round_with_no_rule_lists_nothing() {
    let h = watching(|_| {});
    assert!(h.app.health_tick().await.unwrap().is_empty());
    assert_eq!(h.processes.usage_calls(), 0);
}

// ── status ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn status_lists_a_group_after_the_disks_memory_and_swap_by_its_name() {
    let h = watching(|health| {
        health.memory = Some(PartialMemory {
            below: Some(share(15)),
            recover_above: Some(share(20)),
            hold: Some(secs(0)),
            ..PartialMemory::default()
        });
        health.processes.insert(
            group("java"),
            counting(vec![pattern(&["java"], &[])], gib(10), gib(8)),
        );
        health.processes.insert(
            group("another"),
            counting(vec![pattern(&["node"], &[])], gib(10), gib(8)),
        );
    });
    h.probe.set_memory(500, 1000);
    h.processes.set_usage(vec![process(
        10,
        before(100),
        "java",
        &[],
        holding(gib(20)),
    )]);
    h.app.health_tick().await.unwrap();

    let health = h.status().await.unwrap().health;

    let names: Vec<String> = health
        .watched
        .iter()
        .map(|watched| watched.subject.id().name())
        .collect();
    assert_eq!(names, ["memory", "processes:another", "processes:java"]);
    assert_eq!(health.watched[0].gauge, GaugeView::Ok);
    assert_eq!(health.watched[1].gauge, GaugeView::Ok);
    assert_eq!(
        health.watched[2].gauge,
        GaugeView::Short {
            level: Level::Warning,
            since: at(0),
            reported: true
        }
    );
    assert_eq!(health.watched[2].probe, ProbeView::Readable);
    assert_eq!(
        health.watched[2].subject.id().kind(),
        GaugeKind::ProcessMemory
    );
}

#[tokio::test]
async fn a_record_of_a_group_that_nobody_watches_any_more_is_deleted() {
    let h = watching_groups(vec![(
        "java",
        counting(vec![pattern(&["java"], &[])], gib(10), gib(8)),
    )]);
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Processes {
            name: group("gone"),
            selection: Selection::new(vec![pattern(&["x"], &[])], None, None)
                .unwrap()
                .mark(),
        },
        ladder: LadderState::normal().with(Level::Warning, alerting(0)),
        probe: ProbeState::Readable,
        read_at: Some(at(0)),
    });
    h.app.health_tick().await.unwrap();
    let names: Vec<String> = h
        .store
        .gauge_states()
        .iter()
        .map(|record| record.id().name())
        .collect();
    assert_eq!(names, ["processes:java"]);
    assert!(h.store.watch_events().is_empty());
}
