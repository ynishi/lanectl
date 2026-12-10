//! The terms of the reactions of an alert, run by the daemon: a level that
//! stays short orders its reactions at every round, a reaction runs unless its
//! cooldown (`min_interval`, from its last run) is still on, nothing on the
//! machine (a lease, a waiting job, a cleaning, a build) holds a reaction back,
//! a restart or a change of the settings does not hold firing back, how a
//! cooldown is recorded and what happens when its record cannot be read or
//! written, and the environment `[health.env]` gives a command.
//!
//! The clock is moved by the test and the daemon runs beside a driver, as in the
//! other tests of the health check. The disk is short from the start, so each
//! round of the daemon makes an order, and what the reaction loop does with it
//! is read from the store and the runner.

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

use common::listing::mine;
use common::{
    ChildScript, EARLIER, Failure, Harness, START, StartFailure, acquire_request, leave_waiting,
    run_request, secs, settings,
};
use lanectl_core::app::settings::{
    PartialDisk, PartialHealth, PartialMemory, PartialSpace, SourcedSettings,
};
use lanectl_core::app::{AcquireHolder, AcquireReport, DaemonEnd, WaitMode};
use lanectl_core::domain::cleanup::WorkspaceGroup;
use lanectl_core::domain::guard::GuardMode;
use lanectl_core::domain::health::{
    Alarm, Bytes, Conditioned, DiskReaction, DiskSlot, GaugeId, Level, ReactionKey, ReactionRecord,
    SkipReason,
};
use lanectl_core::domain::ids::{EnvName, OwnerName, WorkspaceKey};
use lanectl_core::domain::job::{ChildExit, CommandLine, RunOutcome, Signal, SpawnFailure};
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::queue::{HoldDecision, Queue};
use lanectl_core::domain::space::Kind;
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const GIB: u64 = 1024 * 1024 * 1024;
const TICK: Span = Span::from_secs(10);
const HOUR: u64 = 3600;

/// `n` seconds after the start of the clock.
fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

fn gib(n: u64) -> Bytes {
    Bytes::new(n * GIB)
}

fn command(program: &str) -> CommandLine {
    CommandLine::new(program, vec!["--now".to_owned()])
}

/// A command reaction with this cooldown in seconds, if any.
fn run(program: &str, min_interval: Option<u64>) -> Conditioned<DiskReaction> {
    Conditioned::new(
        DiskReaction::Command(command(program)),
        min_interval.map(secs),
    )
}

/// A disk rule for `path` that alerts at the first short reading and stays
/// alerting while it is short, with these reactions.
fn disk_at(path: &str, reactions: Vec<Conditioned<DiskReaction>>) -> PartialDisk {
    PartialDisk {
        path: Some(PathBuf::from(path)),
        below: Some(gib(10)),
        recover_above: Some(gib(12)),
        hold: Some(secs(0)),
        on_alert: Some(reactions),
        critical: None,
    }
}

fn disk(reactions: Vec<Conditioned<DiskReaction>>) -> PartialDisk {
    disk_at("/data", reactions)
}

/// A process that watches the disk with these reactions, short from the start,
/// on a clock moved by the test.
fn watching(reactions: Vec<Conditioned<DiskReaction>>) -> Harness {
    watching_with(|health| health.disk = Some(disk(reactions)))
}

fn watching_with(edit: impl FnOnce(&mut PartialHealth)) -> Harness {
    let h = Harness::with_settings(health_settings(edit));
    h.probe.set_disk_free(GIB);
    h.clock.set_auto(false);
    h
}

/// The settings of [`watching_with`]: a ten-second tick and no guard.
fn health_settings(edit: impl FnOnce(&mut PartialHealth)) -> SourcedSettings {
    settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(secs(5));
        args.timing.probe_timeout = Some(secs(3));
        args.timing.waiter_stale_after = Some(secs(100_000));
        args.guard.mode = Some(GuardMode::Off);
        args.health.repeat_after = Some(TICK);
        edit(&mut args.health);
    })
}

/// The alarm of the first level of the disk of `[health.disk]`.
fn alarm() -> Alarm {
    Alarm {
        gauge: GaugeId::Disk(DiskSlot::Main),
        level: Level::Warning,
    }
}

fn key(program: &str) -> ReactionKey {
    ReactionKey::of(&alarm(), &command(program))
}

/// What is kept of the reaction that runs `program`.
fn record(h: &Harness, program: &str) -> Option<ReactionRecord> {
    h.store
        .reaction_runs()
        .into_iter()
        .find(|(name, _)| *name == key(program))
        .map(|(_, record)| record)
}

fn spawned(h: &Harness) -> Vec<String> {
    h.runner
        .spawned()
        .iter()
        .map(|s| s.command.program().to_owned())
        .collect()
}

/// The reasons the reactions were left out for, in order.
fn skips(h: &Harness) -> Vec<SkipReason> {
    h.store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ReactionSkipped { reason, .. } => Some(reason),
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

async fn until_sleeps(h: &Harness, n: usize) {
    until(&format!("{n} sleeps"), || h.clock.sleeps().len() >= n).await;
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
    until_sleeps(h, base + n).await;
    let_the_loops_run().await;
}

/// Runs one daemon through `rounds` rounds, a tick apart, calling `between`
/// with the number of the round that is over before the clock moves on.
async fn drive(h: &Harness, base: usize, rounds: usize, mut between: impl FnMut(usize)) {
    for n in 1..=rounds {
        round_done(h, base, n).await;
        between(n);
        if n < rounds {
            h.clock.advance(TICK);
        }
    }
    h.signals.push(Signal::Terminate);
}

/// Runs the daemon for `rounds` rounds.
async fn daemon_rounds(h: &Harness, rounds: usize) {
    daemon_rounds_with(h, rounds, |_| {}).await;
}

async fn daemon_rounds_with(h: &Harness, rounds: usize, between: impl FnMut(usize)) {
    // The sleeps asked for before this daemon starts are not its rounds.
    let base = h.clock.sleeps().len();
    let (end, ()) = tokio::join!(h.daemon(), drive(h, base, rounds, between));
    assert_eq!(end.unwrap(), DaemonEnd::Finished);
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

/// A hold for a cleaning of `workspace`, taken by the process `holder`, which
/// exists, and in force for a day.
fn plant_cleaning(h: &Harness, workspace: &str, holder: u32) {
    h.processes.set_present(holder, EARLIER);
    let mut queue = Queue::new(Vec::new(), Vec::new(), Vec::new()).unwrap();
    let group = WorkspaceGroup::alone(WorkspaceKey::new(workspace).unwrap());
    let name = OwnerName::new("lanectl-clean").unwrap();
    let until = at(86_400);
    match queue.hold_for_cleaning(
        group,
        name,
        ProcessIdentity::new(holder, EARLIER),
        at(0),
        until,
    ) {
        HoldDecision::Held(cleaning) => h.store.plant_cleaning(cleaning),
        HoldDecision::InUse(why) => panic!("not held: {why:?}"),
    }
}

/// A job for `workspace` that waits (a cleaning holds the workspace) with
/// nobody polling for it.
async fn leave_a_job_waiting(h: &Harness, workspace: &str) {
    leave_waiting(h, {
        let mut waiting = run_request("cargo", &["build"]);
        waiting.workspace = Some(PathBuf::from(workspace));
        waiting
    })
    .await;
    h.clock.set_auto(false);
}

fn script_runs(h: &Harness, n: u32) {
    for pid in 0..n {
        h.runner
            .script_child(ChildScript::exits(900 + pid, secs(0), 0));
    }
}

// ── a short level orders at every round ───────────────────────────────────

#[tokio::test]
async fn a_reaction_without_a_cooldown_runs_at_every_round_while_the_level_alerts() {
    let h = watching(vec![run("free", None)]);
    script_runs(&h, 4);
    let mut after_round: Vec<usize> = Vec::new();

    daemon_rounds_with(&h, 4, |_| after_round.push(h.runner.spawned().len())).await;

    assert_eq!(after_round, [1, 2, 3, 4], "once a round, every round");
    assert!(skips(&h).is_empty());
    assert_eq!(
        record(&h, "free"),
        None,
        "a reaction without a cooldown keeps no record"
    );
}

#[tokio::test]
async fn a_reaction_with_a_cooldown_runs_again_at_the_first_round_after_it_is_over() {
    let h = watching(vec![run("free", Some(30))]);
    script_runs(&h, 2);
    let mut after_round: Vec<usize> = Vec::new();

    // Rounds at 0, 10, 20, 30 and 40 seconds.
    daemon_rounds_with(&h, 5, |_| after_round.push(h.runner.spawned().len())).await;

    assert_eq!(after_round, [1, 1, 1, 2, 2]);
    assert!(
        skips(&h).is_empty(),
        "a reaction in its cooldown is not due, and nothing is said of it"
    );
    assert_eq!(
        record(&h, "free"),
        Some(ReactionRecord {
            last_attempt_at: Some(at(30)),
        }),
        "the cooldown counts from the last run"
    );
}

#[tokio::test]
async fn a_reaction_that_could_not_be_started_keeps_to_its_cooldown() {
    let h = watching(vec![run("broken", Some(HOUR))]);
    h.runner.script_failure(StartFailure::NotFound);

    daemon_rounds(&h, 3).await;

    assert_eq!(spawned(&h), ["broken"], "it was tried once");
    let outcomes: Vec<RunOutcome> = h
        .store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ReactionRan { outcome, .. } => Some(outcome),
            _ => None,
        })
        .collect();
    assert_eq!(outcomes, [RunOutcome::NotStarted(SpawnFailure::NotFound)]);
    assert!(skips(&h).is_empty());
    assert_eq!(
        record(&h, "broken").unwrap().last_attempt_at,
        Some(START),
        "the time of the try was written though the program did not start"
    );
}

#[tokio::test]
async fn a_reaction_in_its_cooldown_does_not_hold_back_one_without() {
    let h = watching(vec![run("free", Some(HOUR)), run("notify", None)]);
    script_runs(&h, 3);

    daemon_rounds(&h, 2).await;

    assert_eq!(spawned(&h), ["free", "notify", "notify"]);
}

// ── nothing on the machine holds a reaction back ───────────────────────────

#[tokio::test]
async fn a_lease_a_waiting_job_a_cleaning_and_a_build_do_not_hold_a_reaction_back() {
    let h = watching(vec![run("free", Some(HOUR))]);
    hold(&h, "holder", 300).await;
    plant_cleaning(&h, "/work/a", 777);
    leave_a_job_waiting(&h, "/work/a").await;
    h.processes
        .set_listing(vec![mine(10, None, "cargo", &["build"])]);
    script_runs(&h, 1);

    daemon_rounds(&h, 1).await;

    assert_eq!(spawned(&h), ["free"]);
    assert!(skips(&h).is_empty());
}

/// The output of the workspace a job ran in.
const TARGET: &str = "/work/a/target";

/// A `run` of `cargo build` in `/work/a` that ends at once, so the workspace
/// is one lanectl has run a job in, then lets it rest.
async fn ran_in_workspace(h: &Harness) {
    h.processes.set_present(4001, EARLIER);
    h.runner.script_child(ChildScript::exits(4001, secs(1), 0));
    let mut request = run_request("cargo", &["build"]);
    request.workspace = Some(PathBuf::from("/work/a"));
    h.app.run(request).await.unwrap();
    h.clock.advance(secs(1));
}

#[tokio::test]
async fn a_held_lease_does_not_stop_a_clean_and_the_event_says_what_it_freed() {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(secs(5));
        args.guard.mode = Some(GuardMode::Off);
        args.space = Some(PartialSpace {
            root: Some(PathBuf::from("/work")),
            allow: vec!["/work".to_owned()],
            recover_above: Some(gib(100)),
            ..PartialSpace::default()
        });
        args.health.disk = Some(disk_at(
            "/work",
            vec![Conditioned::always(DiskReaction::Clean)],
        ));
    }));
    ran_in_workspace(&h).await;
    h.clock.set_auto(false);
    h.space.plant(TARGET, Kind::CargoTarget, 4242, EARLIER);
    h.probe.set_disk_free(GIB);
    hold(&h, "holder", 300).await;

    let driver = async {
        until("the reclaim", || {
            h.store
                .watch_events()
                .iter()
                .any(|event| matches!(event, WatchEvent::SpaceReclaimed { .. }))
        })
        .await;
        h.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        h.space.removed(),
        [TARGET.to_owned()],
        "the lease held nothing back"
    );
    let reclaimed: Vec<(u32, Option<Span>)> = h
        .store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::SpaceReclaimed { picked, took, .. } => Some((picked, took)),
            _ => None,
        })
        .collect();
    assert_eq!(reclaimed.len(), 1);
    assert_eq!(reclaimed[0].0, 1, "it says what it picked");
    assert!(reclaimed[0].1.is_some(), "and how long it took");
    assert!(skips(&h).is_empty());
}

// ── a restart and a change of the settings ────────────────────────────────

#[tokio::test]
async fn after_a_restart_a_level_that_is_still_short_orders_at_the_first_round() {
    let h = watching(vec![run("free", None)]);
    script_runs(&h, 2);
    daemon_rounds(&h, 2).await;
    assert_eq!(spawned(&h), ["free", "free"]);

    // The same shortage, a new run of the daemon.
    h.clock.advance(TICK);
    let second = h.another_process(101);
    second.probe.set_disk_free(GIB);
    second.clock.set_auto(false);
    script_runs(&second, 1);
    daemon_rounds(&second, 1).await;

    assert_eq!(spawned(&second), ["free"], "it fired at its first round");
}

#[tokio::test]
async fn a_restart_keeps_a_cooldown_and_a_change_of_the_settings_does_not_hold_firing_back() {
    let h = watching(vec![run("free", Some(HOUR))]);
    script_runs(&h, 1);
    daemon_rounds(&h, 1).await;
    assert_eq!(spawned(&h), ["free"]);

    h.clock.advance(TICK);
    let same = h.another_process(101);
    same.probe.set_disk_free(GIB);
    same.clock.set_auto(false);
    daemon_rounds(&same, 1).await;
    assert!(
        spawned(&same).is_empty(),
        "the cooldown is in the store, not the process"
    );

    // The settings drop the cooldown: the next run fires at its first round.
    h.clock.advance(TICK);
    let changed = health_settings(|health| health.disk = Some(disk(vec![run("free", None)])));
    let third = h.another_process_with(102, changed);
    third.probe.set_disk_free(GIB);
    third.clock.set_auto(false);
    script_runs(&third, 1);
    daemon_rounds(&third, 1).await;
    assert_eq!(spawned(&third), ["free"]);
}

// ── what reads and writes a record ─────────────────────────────────────────

/// What one round of the daemon read and wrote with this reaction.
struct Footprint {
    store_reads: usize,
    lists: usize,
    records: usize,
}

async fn footprint(reaction: Conditioned<DiskReaction>) -> Footprint {
    let h = watching(vec![reaction]);
    script_runs(&h, 1);
    daemon_rounds(&h, 1).await;
    assert_eq!(spawned(&h), ["free"], "it ran either way");
    Footprint {
        store_reads: h.store.reads(),
        lists: h.processes.list_calls(),
        records: h.store.reaction_runs().len(),
    }
}

#[tokio::test]
async fn a_reaction_without_a_cooldown_keeps_no_record_and_one_with_a_cooldown_reads_it_once() {
    let plain = footprint(run("free", None)).await;
    assert_eq!(plain.lists, 0, "the process table was not listed");
    assert_eq!(plain.records, 0, "and nothing was recorded");

    let cooled = footprint(run("free", Some(HOUR))).await;
    assert_eq!(cooled.lists, 0, "a cooldown asks nothing of the builds");
    assert_eq!(cooled.records, 1);
    assert_eq!(
        cooled.store_reads,
        plain.store_reads + 1,
        "the record, read once more by the reaction loop"
    );
}

#[tokio::test]
async fn the_round_of_the_check_never_writes_a_record() {
    let h = watching(vec![run("free", Some(HOUR))]);
    let planted = ReactionRecord {
        last_attempt_at: Some(at(1)),
    };
    h.store.plant_reaction_run(key("free"), planted);

    // An alert, a reading that stays short and the recovery: the first two
    // make an order and none of them touches the record.
    let first = h.app.health_tick().await.unwrap();
    h.clock.advance(TICK);
    let again = h.app.health_tick().await.unwrap();
    h.probe.set_disk_free(20 * GIB);
    h.clock.advance(TICK);
    let recovered = h.app.health_tick().await.unwrap();

    assert_eq!((first.len(), again.len(), recovered.len()), (1, 1, 0));
    assert_eq!(h.store.reaction_runs(), [(key("free"), planted)]);
}

#[tokio::test]
async fn a_reaction_in_its_cooldown_is_left_out_silently_and_its_record_stays() {
    let h = watching(vec![run("free", Some(HOUR))]);
    let planted = ReactionRecord {
        last_attempt_at: Some(START),
    };
    h.store.plant_reaction_run(key("free"), planted);

    daemon_rounds(&h, 3).await;

    assert!(spawned(&h).is_empty());
    assert!(skips(&h).is_empty(), "a cooldown is no skip");
    assert_eq!(record(&h, "free"), Some(planted));
}

// ── a record that could not be read or written ─────────────────────────────

/// How many reads and writes of the store one round of a daemon makes with a
/// reaction that has a cooldown, when nothing fails. The read of its record is
/// the last read; its write comes before the record of the run and the stop.
async fn counts_of_a_round() -> (usize, usize) {
    let h = watching(vec![run("free", Some(HOUR))]);
    script_runs(&h, 1);
    daemon_rounds(&h, 1).await;
    assert_eq!(spawned(&h), ["free"]);
    (h.store.reads(), h.store.writes())
}

#[tokio::test]
async fn a_reaction_whose_record_cannot_be_read_is_not_run_and_the_event_says_so() {
    let (reads, _) = counts_of_a_round().await;
    let h = watching(vec![run("free", Some(HOUR))]);
    h.store.fail_read(reads, Failure::Query);

    daemon_rounds(&h, 1).await;

    assert!(spawned(&h).is_empty(), "not knowing is not a reason to run");
    assert_eq!(skips(&h), [SkipReason::Unchecked]);
    assert_eq!(record(&h, "free"), None, "nothing could be recorded either");
}

#[tokio::test]
async fn a_reaction_whose_record_cannot_be_written_is_not_run_and_the_event_says_so() {
    let (_, writes) = counts_of_a_round().await;
    let h = watching(vec![run("free", Some(HOUR))]);
    h.store.fail_write(writes - 2, Failure::Query);

    daemon_rounds(&h, 1).await;

    assert!(
        spawned(&h).is_empty(),
        "a reaction that cannot keep its record is not run"
    );
    assert_eq!(skips(&h), [SkipReason::Unchecked]);
    assert_eq!(record(&h, "free"), None);
}

// ── the environment ────────────────────────────────────────────────────────

#[tokio::test]
async fn the_variables_of_health_env_reach_a_command_with_a_cooldown_and_one_without() {
    let h = watching_with(|health| {
        health.env = tools_env();
        health.disk = Some(disk(vec![
            run("with-cooldown", Some(HOUR)),
            run("without", None),
        ]));
    });
    script_runs(&h, 2);

    daemon_rounds(&h, 1).await;

    assert_eq!(spawned(&h), ["with-cooldown", "without"]);
    for spawn in h.runner.spawned() {
        assert_eq!(env_of(&spawn), TOOLS, "{}", spawn.command.program());
    }
}

#[tokio::test]
async fn the_variables_of_health_env_reach_the_command_of_a_memory_alert_too() {
    let h = watching_with(|health| {
        health.env = tools_env();
        health.memory = Some(PartialMemory {
            below: Some(gib(2).into()),
            recover_above: Some(gib(3).into()),
            hold: Some(secs(0)),
            on_alert: Some(vec![Conditioned::always(command("from-memory"))]),
            critical: None,
        });
    });
    h.probe.set_memory_available(GIB);
    script_runs(&h, 1);

    daemon_rounds(&h, 1).await;

    assert_eq!(spawned(&h), ["from-memory"]);
    assert_eq!(env_of(&h.runner.spawned()[0]), TOOLS);
}

const TOOLS: [(&str, &str); 2] = [("LANG", "en_US.UTF-8"), ("PATH", "/opt/tools/bin:/usr/bin")];

fn tools_env() -> std::collections::BTreeMap<EnvName, String> {
    TOOLS
        .iter()
        .map(|(name, value)| (EnvName::new(*name).unwrap(), (*value).to_owned()))
        .collect()
}

fn env_of(spawn: &common::runner::Spawned) -> Vec<(&str, &str)> {
    spawn
        .env
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

#[tokio::test]
async fn without_health_env_a_command_gets_no_variable_of_its_own() {
    let h = watching(vec![run("free", None)]);
    script_runs(&h, 1);

    daemon_rounds(&h, 1).await;

    assert!(h.runner.spawned()[0].env.is_empty());
}

#[tokio::test]
async fn a_finished_command_is_recorded_as_before() {
    let h = watching(vec![run("free", None)]);
    h.runner.script_child(ChildScript::exits(900, secs(0), 3));

    daemon_rounds(&h, 1).await;

    let ran: Vec<RunOutcome> = h
        .store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ReactionRan { outcome, .. } => Some(outcome),
            _ => None,
        })
        .collect();
    assert_eq!(ran, [RunOutcome::Completed(ChildExit::Exited(3))]);
}
