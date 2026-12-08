//! What happens to an alert's order when the reaction loop is busy: it waits
//! and is not dropped, an order of a critical alert cuts short the running order
//! of a schedule or a warning, the order that was cut short comes back (an
//! alert's) or waits for its next period (a schedule's), and a waiting order of
//! an alert that has cleared is not run.
//!
//! The clock is moved by the test and the daemon runs beside a driver, as in the
//! other tests of the health check. A round is ten seconds of the fake clock.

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

use common::{ChildScript, EARLIER, Harness, START, run_request, secs, settings, signaled};
use lanectl_core::app::DaemonEnd;
use lanectl_core::app::ports::Clock;
use lanectl_core::app::settings::{
    PartialDisk, PartialHealth, PartialLevel, PartialMemory, PartialSchedule,
};
use lanectl_core::domain::cleanup::CleanMode;
use lanectl_core::domain::guard::GuardMode;
use lanectl_core::domain::health::{
    Alarm, Bytes, Cadence, Conditioned, DiskReaction, DiskSlot, GaugeId, GaugeKind, Level,
    ReactionOwner, ScheduleName, ScheduledReaction, SkipReason, When,
};
use lanectl_core::domain::job::{ChildExit, CommandLine, Signal};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const GIB: u64 = 1024 * 1024 * 1024;
const TICK: Span = Span::from_secs(10);
const GRACE: Span = Span::from_secs(5);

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

fn name(text: &str) -> ScheduleName {
    ScheduleName::new(text).unwrap()
}

fn schedule_owner(text: &str) -> ReactionOwner {
    ReactionOwner::Schedule(name(text))
}

fn memory_owner() -> ReactionOwner {
    ReactionOwner::Gauge(Alarm {
        gauge: GaugeId::Memory,
        level: Level::Warning,
    })
}

fn critical_disk() -> Alarm {
    Alarm {
        gauge: GaugeId::Disk(DiskSlot::Main),
        level: Level::Critical,
    }
}

/// A schedule that runs `programs` in turn, due at the first round, each with
/// a limit of `timeout` seconds.
fn limited_schedule(programs: &[&str], timeout: u64) -> PartialSchedule {
    PartialSchedule {
        name: name("slow"),
        cadence: Cadence::Every(secs(1000)),
        when: When::Always,
        timeout: secs(timeout),
        run: programs
            .iter()
            .map(|program| ScheduledReaction::Command(command(program)))
            .collect(),
    }
}

/// A schedule that runs `programs` in turn, due at the first round, with a
/// long limit.
fn slow_schedule(programs: &[&str]) -> PartialSchedule {
    limited_schedule(programs, 3600)
}

/// A disk rule for `/data` with a critical level below 10 GiB that runs `crit`.
fn disk_with_critical() -> PartialDisk {
    PartialDisk {
        path: Some(PathBuf::from("/data")),
        below: Some(gib(30)),
        recover_above: Some(gib(32)),
        hold: Some(secs(0)),
        on_alert: Some(vec![Conditioned::always(DiskReaction::Command(command(
            "warn",
        )))]),
        critical: Some(PartialLevel {
            enter: Some(gib(10)),
            leave: Some(gib(12)),
            hold: Some(secs(0)),
            on_alert: Some(vec![Conditioned::always(DiskReaction::Command(command(
                "crit",
            )))]),
        }),
    }
}

/// A memory rule: short below 2 GiB, running `warnmem`.
fn memory_rule() -> PartialMemory {
    PartialMemory {
        below: Some(gib(2).into()),
        recover_above: Some(gib(3).into()),
        hold: Some(secs(0)),
        on_alert: Some(vec![Conditioned::always(command("warnmem"))]),
        critical: None,
    }
}

/// A process whose rules are edited by `edit`, a round every ten seconds, and
/// no repeat of an alert that holds.
fn watching(edit: impl FnOnce(&mut PartialHealth)) -> Harness {
    watching_with_grace(GRACE, edit)
}

/// The same, with a grace period of `grace`.
fn watching_with_grace(grace: Span, edit: impl FnOnce(&mut PartialHealth)) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(grace);
        args.timing.probe_timeout = Some(secs(3));
        args.timing.waiter_stale_after = Some(secs(100_000));
        args.guard.mode = Some(GuardMode::Off);
        args.health.repeat_after = Some(secs(1_000_000));
        edit(&mut args.health);
    }));
    h.clock.set_auto(false);
    h
}

/// A child that runs for a long time and ends when it is sent a signal.
fn long_running(pid: u32) -> ChildScript {
    ChildScript::exits(pid, secs(100_000), 0).dies_on_signal(signaled(15))
}

fn quick(pid: u32) -> ChildScript {
    ChildScript::exits(pid, secs(0), 0)
}

fn spawned(h: &Harness) -> Vec<String> {
    h.runner
        .spawned()
        .iter()
        .map(|s| s.command.program().to_owned())
        .collect()
}

fn preempted(h: &Harness) -> Vec<(Timestamp, ReactionOwner, Alarm)> {
    h.store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ReactionPreempted { at, owner, by } => Some((at, owner, by)),
            _ => None,
        })
        .collect()
}

/// How many times a time limit stopped a reaction.
fn timed_out(h: &Harness) -> usize {
    h.store
        .watch_events()
        .iter()
        .filter(|event| matches!(event, WatchEvent::ReactionTimedOut { .. }))
        .count()
}

fn skips(h: &Harness) -> Vec<(ReactionOwner, SkipReason)> {
    h.store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ReactionSkipped { owner, reason, .. } => Some((owner, reason)),
            _ => None,
        })
        .collect()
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

/// Lets the tasks of the daemon run until none can go on without the clock.
async fn let_the_loops_run() {
    for _ in 0..300 {
        tokio::task::yield_now().await;
    }
}

/// Waits until the daemon has made its `n`th round (`base` sleeps were asked
/// for before it started) and the reaction loop has dealt with its order.
async fn round_done(h: &Harness, base: usize, n: usize) {
    until(&format!("{} sleeps", base + n), || {
        h.clock.sleeps().len() >= base + n
    })
    .await;
    let_the_loops_run().await;
}

/// Runs one daemon through `rounds` rounds, ten seconds apart, calling
/// `between` with the number of the round that is over before the clock moves.
async fn rounds(h: &Harness, rounds: usize, mut between: impl FnMut(usize)) {
    let base = h.clock.sleeps().len();
    let driver = async {
        for n in 1..=rounds {
            round_done(h, base, n).await;
            between(n);
            if n < rounds {
                h.clock.advance(TICK);
            }
        }
        h.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(h.daemon(), driver);
    assert_eq!(end.unwrap(), DaemonEnd::Finished);
}

#[tokio::test]
async fn a_critical_alert_cuts_a_running_schedule_short_and_its_order_runs_in_the_next_round() {
    let h = watching(|health| {
        health.schedules = Some(vec![slow_schedule(&["slow", "after"])]);
        health.disk = Some(disk_with_critical());
    });
    h.store.plant_schedule(name("slow"), EARLIER);
    h.probe.set_disk_free(50 * GIB);
    h.runner.script_child(long_running(900));
    h.runner.script_child(quick(901));

    rounds(&h, 3, |n| {
        if n == 1 {
            h.probe.set_disk_free(GIB);
        }
    })
    .await;

    assert_eq!(spawned(&h), ["slow", "crit"], "`after` was left out");
    let child = &h.runner.children()[0];
    assert_eq!(
        child.signals(),
        [(Signal::Terminate, at(10))],
        "stopped the way a stop of the daemon stops it"
    );
    assert_eq!(
        preempted(&h),
        [(at(10), schedule_owner("slow"), critical_disk())]
    );
    assert_eq!(
        skips(&h),
        [(schedule_owner("slow"), SkipReason::Preempted)],
        "the steps that were left are said once"
    );
}

#[tokio::test]
async fn a_critical_alert_cuts_a_warning_order_short_and_the_warning_runs_again_after_it() {
    let h = watching(|health| {
        health.memory = Some(memory_rule());
        health.disk = Some(disk_with_critical());
    });
    h.probe.set_disk_free(50 * GIB);
    h.probe.set_memory_available(GIB);
    h.runner.script_child(long_running(900));
    h.runner.script_child(quick(901));
    h.runner.script_child(quick(902));

    rounds(&h, 4, |n| {
        if n == 1 {
            h.probe.set_disk_free(GIB);
        }
    })
    .await;

    assert_eq!(
        spawned(&h),
        ["warnmem", "crit", "warnmem"],
        "the critical order goes first, and the order it cut comes back"
    );
    assert_eq!(
        preempted(&h),
        [(at(10), memory_owner(), critical_disk())],
        "said once, and who cut it"
    );
    assert!(
        skips(&h)
            .iter()
            .all(|(_, reason)| *reason != SkipReason::Busy),
        "nothing was dropped as busy"
    );
}

#[tokio::test]
async fn a_warning_does_not_cut_a_running_order_short_and_waits_for_it() {
    let h = watching(|health| {
        health.schedules = Some(vec![slow_schedule(&["slow"])]);
        health.memory = Some(memory_rule());
    });
    h.store.plant_schedule(name("slow"), EARLIER);
    h.probe.set_memory_available(8 * GIB);
    h.runner.script_child(long_running(900));
    h.runner.script_child(quick(901));

    rounds(&h, 4, |n| match n {
        1 => h.probe.set_memory_available(GIB),
        2 => h.runner.children()[0].finish(ChildExit::Exited(0)),
        _ => {}
    })
    .await;

    assert_eq!(spawned(&h), ["slow", "warnmem"]);
    assert!(h.runner.children()[0].signals().is_empty(), "not stopped");
    assert!(preempted(&h).is_empty());
    assert!(skips(&h).is_empty());
}

#[tokio::test]
async fn a_waiting_order_of_an_alert_that_has_cleared_is_not_run() {
    let h = watching(|health| {
        health.schedules = Some(vec![slow_schedule(&["slow"])]);
        health.memory = Some(memory_rule());
    });
    h.store.plant_schedule(name("slow"), EARLIER);
    h.probe.set_memory_available(8 * GIB);
    h.runner.script_child(long_running(900));
    h.runner.script_child(quick(901));

    rounds(&h, 4, |n| match n {
        1 => h.probe.set_memory_available(GIB),
        2 => h.probe.set_memory_available(8 * GIB),
        3 => h.runner.children()[0].finish(ChildExit::Exited(0)),
        _ => {}
    })
    .await;

    assert_eq!(
        spawned(&h),
        ["slow"],
        "the memory recovered while the order waited"
    );
}

#[tokio::test]
async fn a_waiting_order_is_kept_when_the_reading_of_the_round_fails() {
    let h = watching(|health| {
        health.schedules = Some(vec![slow_schedule(&["slow"])]);
        health.memory = Some(memory_rule());
    });
    h.store.plant_schedule(name("slow"), EARLIER);
    h.probe.set_memory_available(8 * GIB);
    h.runner.script_child(long_running(900));
    h.runner.script_child(quick(901));

    rounds(&h, 4, |n| match n {
        1 => h.probe.set_memory_available(GIB),
        2 => h.probe.fail(GaugeKind::MemoryAvailable),
        3 => h.runner.children()[0].finish(ChildExit::Exited(0)),
        _ => {}
    })
    .await;

    assert_eq!(
        spawned(&h),
        ["slow", "warnmem"],
        "a reading that failed says nothing about the alert"
    );
}

#[tokio::test]
async fn a_critical_alert_after_a_limit_came_leaves_the_steps_left_out_once_and_they_do_not_run() {
    // A grace period longer than a round, and a command that ignores SIGTERM:
    // the critical alert is said while the first step is still in its grace
    // period, after its limit came.
    let h = watching_with_grace(secs(25), |health| {
        health.schedules = Some(vec![limited_schedule(&["slow", "after"], 15)]);
        health.disk = Some(disk_with_critical());
    });
    h.store.plant_schedule(name("slow"), EARLIER);
    h.probe.set_disk_free(50 * GIB);
    h.runner
        .script_child(ChildScript::exits(900, secs(100_000), 0));
    h.runner.script_child(quick(901));
    let driver = async {
        until("the first command", || spawned(&h).len() == 1).await;
        until("the limit to be waited for", || {
            h.clock.sleeps().contains(&secs(15))
        })
        .await;
        h.clock.advance(secs(15));
        until("the signal of the limit", || {
            !h.runner.children()[0].signals().is_empty()
        })
        .await;
        let_the_loops_run().await;
        h.probe.set_disk_free(GIB);
        h.clock.advance(TICK);
        let_the_loops_run().await;
        assert!(
            preempted(&h).is_empty(),
            "the step is still in its grace period: nothing is said yet"
        );
        // The grace period is over: the step is killed, the order ends.
        h.clock.advance(secs(15));
        until("the cut to be said", || !preempted(&h).is_empty()).await;
        for _ in 0..3 {
            if spawned(&h).len() == 2 {
                break;
            }
            h.clock.advance(TICK);
            let_the_loops_run().await;
        }
        until("the critical command", || spawned(&h).len() == 2).await;
        let_the_loops_run().await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(spawned(&h), ["slow", "crit"], "`after` did not run");
    assert_eq!(timed_out(&h), 1);
    let said = preempted(&h);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].1, schedule_owner("slow"));
    assert_eq!(said[0].2, critical_disk());
    assert_eq!(
        skips(&h),
        [(schedule_owner("slow"), SkipReason::Preempted)],
        "the steps that were left out are said once"
    );
}

#[tokio::test]
async fn a_step_that_a_limit_stopped_is_followed_by_the_next_when_nothing_cut_the_order() {
    let h = watching(|health| {
        health.schedules = Some(vec![limited_schedule(&["slow", "after"], 15)]);
    });
    h.store.plant_schedule(name("slow"), EARLIER);
    h.runner.script_child(long_running(900));
    h.runner.script_child(quick(901));
    let driver = async {
        until("the first command", || spawned(&h).len() == 1).await;
        until("the limit to be waited for", || {
            h.clock.sleeps().contains(&secs(15))
        })
        .await;
        h.clock.advance(secs(15));
        until("the next step", || spawned(&h).len() == 2).await;
        let_the_loops_run().await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(spawned(&h), ["slow", "after"]);
    assert_eq!(timed_out(&h), 1);
    assert!(preempted(&h).is_empty());
    assert!(skips(&h).is_empty());
}

/// A process that cleans for real and runs a schedule that cleans every
/// volume, due at the first round, beside a disk rule with a critical level.
async fn watching_a_cleaning_schedule() -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(GRACE);
        args.timing.probe_timeout = Some(secs(3));
        args.timing.waiter_stale_after = Some(secs(100_000));
        args.guard.mode = Some(GuardMode::Off);
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.cleanup.max_hold = Some(secs(900));
        args.health.repeat_after = Some(secs(1_000_000));
        args.health.schedules = Some(vec![PartialSchedule {
            name: name("everything"),
            cadence: Cadence::Every(secs(1000)),
            when: When::Always,
            timeout: secs(3600),
            run: vec![ScheduledReaction::CleanAll],
        }]);
        args.health.disk = Some(disk_with_critical());
    }));
    // A workspace that lanectl has run a job in, so there is output to remove.
    h.processes.set_present(4001, EARLIER);
    h.runner.script_child(ChildScript::exits(4001, secs(1), 0));
    let mut request = run_request("cargo", &["build"]);
    request.workspace = Some(PathBuf::from("/work/a"));
    h.app.run(request).await.unwrap();
    h.clock.advance(secs(1));
    h.clock.set_auto(false);
    h.cleaner.plant_output("/work/a", "cargo", "target", 4242);
    h.store.plant_schedule(name("everything"), EARLIER);
    h.probe.set_disk_free(50 * GIB);
    h
}

#[tokio::test]
async fn a_cleaning_that_a_critical_alert_cut_is_given_up_after_the_grace_when_the_daemon_stops() {
    let h = watching_a_cleaning_schedule().await;
    let gate = h.cleaner.hold_removals();
    let driver = async {
        gate.arrived().await;
        let_the_loops_run().await;
        // The critical alert cuts the cleaning, which is waited for: it is
        // held at the removal, and its hold stays.
        h.probe.set_disk_free(GIB);
        h.clock.advance(TICK);
        let_the_loops_run().await;
        assert_eq!(
            h.store.cleanings().len(),
            1,
            "the cleaning is waited for, not dropped"
        );
        h.signals.push(Signal::Terminate);
        until("the grace period", || h.clock.sleeps().contains(&GRACE)).await;
        h.clock.advance(GRACE);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Abandoned);
    assert!(h.cleaner.removed().is_empty(), "the removal never ended");
    assert!(
        h.store
            .watch_events()
            .contains(&WatchEvent::ReactionAbandoned {
                at: h.clock.now(),
                owner: schedule_owner("everything"),
            })
    );
    assert!(
        !spawned(&h).contains(&"crit".to_owned()),
        "the critical order did not run: the daemon was stopping"
    );
    assert!(
        preempted(&h).is_empty(),
        "an order that was given up says no more"
    );
}
