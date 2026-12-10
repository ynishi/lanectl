//! The terms of the reactions of an alert, run by the daemon: a reaction that
//! asks for a quiet machine, one with a minimum interval, how each is recorded
//! and when a skip is said, that a reaction without terms reads no fact, and
//! the environment `[health.env]` gives a command.
//!
//! The clock is moved by the test and the daemon runs beside a driver, as in the
//! other tests of the health check. The alert repeats at every round (the
//! repeat interval is the tick), so each round of the daemon makes an order,
//! and what the reaction loop does with it is read from the store and the runner.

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
use lanectl_core::app::settings::{PartialDisk, PartialHealth, PartialMemory};
use lanectl_core::app::{AcquireHolder, AcquireReport, DaemonEnd, WaitMode};
use lanectl_core::domain::cleanup::WorkspaceGroup;
use lanectl_core::domain::guard::GuardMode;
use lanectl_core::domain::health::{
    Alarm, BusyWhy, Bytes, Conditioned, DiskReaction, DiskSlot, GaugeId, GaugeKind, GaugeRecord,
    GaugeState, LadderState, Level, ProbeState, ReactionKey, ReactionRecord, ReactionTerms,
    SkipKind, SkipReason, Subject, Waiting, When,
};
use lanectl_core::domain::ids::{EnvName, OwnerName, WorkspaceKey};
use lanectl_core::domain::job::{ChildExit, CommandLine, RunOutcome, Signal, SpawnFailure};
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::queue::{HoldDecision, Queue};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const GIB: u64 = 1024 * 1024 * 1024;
const TICK: Span = Span::from_secs(10);
const HOUR: u64 = 3600;
/// How long a look at the process table that could not be told waits before it
/// is made again (the cleanup's own constant, which a reaction's look shares).
const LOOK_AGAIN: Span = Span::from_micros(250_000);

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

fn terms(when: When, min_interval: Option<u64>) -> ReactionTerms {
    ReactionTerms {
        when,
        min_interval: min_interval.map(secs),
    }
}

fn quiet() -> ReactionTerms {
    terms(When::Quiet, None)
}

fn run(program: &str, terms: ReactionTerms) -> Conditioned<DiskReaction> {
    Conditioned::new(DiskReaction::Command(command(program)), terms)
}

/// A disk rule for `/data` that alerts at the first short reading and again at
/// every round, with these reactions.
fn disk(reactions: Vec<Conditioned<DiskReaction>>) -> PartialDisk {
    PartialDisk {
        path: Some(PathBuf::from("/data")),
        below: Some(gib(10)),
        recover_above: Some(gib(12)),
        hold: Some(secs(0)),
        on_alert: Some(reactions),
        critical: None,
    }
}

/// A process that watches the disk with these reactions, short from the start,
/// on a clock moved by the test.
fn watching(reactions: Vec<Conditioned<DiskReaction>>) -> Harness {
    watching_with(|health| health.disk = Some(disk(reactions)))
}

fn watching_with(edit: impl FnOnce(&mut PartialHealth)) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(secs(5));
        args.timing.probe_timeout = Some(secs(3));
        args.timing.waiter_stale_after = Some(secs(100_000));
        args.guard.mode = Some(GuardMode::Off);
        args.health.repeat_after = Some(TICK);
        edit(&mut args.health);
    }));
    h.probe.set_disk_free(GIB);
    h.clock.set_auto(false);
    h
}

/// The alarm of the first level of the disk of `[health.disk]`, or of memory.
fn alarm(kind: GaugeKind) -> Alarm {
    Alarm {
        gauge: match kind {
            GaugeKind::DiskFree => GaugeId::Disk(DiskSlot::Main),
            GaugeKind::MemoryAvailable => GaugeId::Memory,
            GaugeKind::SwapUsed => GaugeId::Swap,
            GaugeKind::MemoryPressure => GaugeId::Pressure,
            GaugeKind::ProcessMemory => {
                panic!("a group of processes is named, not picked by kind")
            }
        },
        level: Level::Warning,
    }
}

fn key(program: &str) -> ReactionKey {
    ReactionKey::of(&alarm(GaugeKind::DiskFree), &command(program))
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

fn not_quiet(why: BusyWhy) -> SkipReason {
    SkipReason::NotQuiet(why)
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

// ── when quiet ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_reaction_that_asks_for_a_quiet_machine_runs_when_the_machine_is_quiet() {
    let h = watching(vec![run("free", quiet())]);
    script_runs(&h, 1);

    daemon_rounds(&h, 1).await;

    assert_eq!(spawned(&h), ["free"]);
    assert!(skips(&h).is_empty());
    assert_eq!(
        record(&h, "free"),
        Some(ReactionRecord {
            last_attempt_at: Some(START),
            waiting: None
        }),
        "the time it was started is kept"
    );
    assert!(
        h.store
            .watch_events()
            .iter()
            .any(|event| matches!(event, WatchEvent::ReactionRan { .. }))
    );
}

/// The reaction was left out once, for `why`, and no start was recorded for
/// it; its waiting began at `since`.
fn said_once_since(h: &Harness, why: BusyWhy, since: Timestamp) {
    assert_eq!(skips(h), [not_quiet(why)]);
    assert_eq!(
        record(h, "free"),
        Some(ReactionRecord {
            last_attempt_at: None,
            waiting: Some(Waiting {
                kind: why.kind(),
                since
            })
        }),
        "no start is recorded for a reaction that did not run"
    );
}

fn said_once(h: &Harness, why: BusyWhy) {
    said_once_since(h, why, START);
}

#[tokio::test]
async fn a_reaction_is_left_out_while_a_lease_is_active() {
    let h = watching(vec![run("free", quiet())]);
    hold(&h, "holder", 300).await;
    daemon_rounds(&h, 1).await;

    assert!(spawned(&h).is_empty());
    said_once(&h, BusyWhy::Leases(1));
}

#[tokio::test]
async fn a_reaction_is_left_out_while_a_job_waits() {
    let h = watching(vec![run("free", quiet())]);
    // A cleaning holds the workspace, so the job waits with no lease behind it.
    plant_cleaning(&h, "/work/a", 777);
    leave_a_job_waiting(&h, "/work/a").await;
    daemon_rounds(&h, 1).await;

    assert!(spawned(&h).is_empty());
    said_once(&h, BusyWhy::Waiting(1));
}

#[tokio::test]
async fn a_reaction_is_left_out_while_a_cleaning_holds_a_workspace() {
    let h = watching(vec![run("free", quiet())]);
    plant_cleaning(&h, "/work/a", 777);
    daemon_rounds(&h, 1).await;

    assert!(spawned(&h).is_empty());
    said_once(&h, BusyWhy::Cleaning(1));
}

#[tokio::test]
async fn a_reaction_is_left_out_while_a_build_runs_anywhere() {
    let h = watching(vec![run("free", quiet())]);
    h.processes
        .set_listing(vec![mine(10, None, "cargo", &["build"])]);
    daemon_rounds(&h, 1).await;

    assert!(spawned(&h).is_empty());
    said_once(&h, BusyWhy::BuildsRunning(1));
}

#[tokio::test]
async fn a_reaction_is_not_run_when_it_cannot_be_told_whether_a_build_runs() {
    let h = watching(vec![run("free", quiet())]);
    h.processes.fail_listing();
    let driver = async {
        // The look is made again twice, a moment apart, before it gives up.
        for looks in 1..=2 {
            until("a look to wait", || {
                h.clock
                    .sleeps()
                    .iter()
                    .filter(|s| **s == LOOK_AGAIN)
                    .count()
                    >= looks
            })
            .await;
            h.clock.advance(LOOK_AGAIN);
        }
        let_the_loops_run().await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(spawned(&h).is_empty(), "not knowing is not quiet");
    // The two looks took half a second of the clock before it was decided.
    said_once_since(
        &h,
        BusyWhy::BuildsUnknown,
        START.saturating_add(Span::from_micros(500_000)),
    );
}

#[tokio::test]
async fn a_reaction_that_is_left_out_does_not_stop_the_ones_after_it() {
    let h = watching(vec![
        run("free", quiet()),
        run("notify", ReactionTerms::ALWAYS),
    ]);
    hold(&h, "holder", 300).await;
    script_runs(&h, 1);

    daemon_rounds(&h, 1).await;

    assert_eq!(spawned(&h), ["notify"]);
}

// ── min_interval ───────────────────────────────────────────────────────────

#[tokio::test]
async fn a_reaction_within_its_interval_is_left_out_until_the_interval_is_over() {
    let h = watching(vec![run("free", terms(When::Always, Some(HOUR)))]);
    script_runs(&h, 2);
    let driver = async {
        round_done(&h, 0, 1).await;
        assert_eq!(spawned(&h), ["free"], "the first order runs it");
        h.clock.advance(TICK);
        round_done(&h, 0, 2).await;
        assert_eq!(spawned(&h), ["free"], "ten seconds later it is too soon");
        h.clock.advance(secs(HOUR));
        round_done(&h, 0, 3).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        spawned(&h),
        ["free", "free"],
        "and an hour on it runs again"
    );
    assert_eq!(skips(&h), [SkipReason::TooSoon { again_at: at(HOUR) }]);
    assert_eq!(
        record(&h, "free"),
        Some(ReactionRecord {
            last_attempt_at: Some(at(HOUR + 10)),
            waiting: None
        })
    );
}

#[tokio::test]
async fn a_reaction_that_could_not_be_started_keeps_to_its_interval() {
    let h = watching(vec![run("broken", terms(When::Always, Some(HOUR)))]);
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
    assert_eq!(
        skips(&h),
        [SkipReason::TooSoon { again_at: at(HOUR) }],
        "the later rounds found it too soon, and said so once"
    );
    assert_eq!(
        record(&h, "broken").unwrap().last_attempt_at,
        Some(START),
        "the time of the try was written though the program did not start"
    );
}

#[tokio::test]
async fn the_interval_comes_before_quietness_in_the_reason() {
    let h = watching(vec![run("free", terms(When::Quiet, Some(HOUR)))]);
    script_runs(&h, 1);
    let driver = async {
        round_done(&h, 0, 1).await;
        hold(&h, "holder", 300).await;
        h.clock.advance(TICK);
        round_done(&h, 0, 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        skips(&h),
        [SkipReason::TooSoon { again_at: at(HOUR) }],
        "a lease is active too, and the interval is what was said"
    );
}

// ── saying a skip once ─────────────────────────────────────────────────────

#[tokio::test]
async fn a_skip_is_said_once_for_as_long_as_its_kind_stays_the_same() {
    let h = watching(vec![run("free", quiet())]);
    hold(&h, "first", 300).await;

    daemon_rounds_with(&h, 5, |round| {
        if round == 2 {
            // Another lease: the number changes, the kind does not.
            h.processes.set_present(301, EARLIER);
        }
    })
    .await;

    assert!(spawned(&h).is_empty());
    assert_eq!(skips(&h), [not_quiet(BusyWhy::Leases(1))]);
}

#[tokio::test]
async fn a_skip_is_said_again_when_its_kind_changes() {
    let h = watching(vec![run("free", quiet())]);
    hold(&h, "holder", 300).await;

    daemon_rounds_with(&h, 4, |round| {
        if round == 2 {
            h.processes.set_absent(300);
            h.processes
                .set_listing(vec![mine(10, None, "cargo", &["build"])]);
        }
    })
    .await;

    assert_eq!(
        skips(&h),
        [
            not_quiet(BusyWhy::Leases(1)),
            not_quiet(BusyWhy::BuildsRunning(1))
        ]
    );
}

#[tokio::test]
async fn a_skip_is_said_again_after_the_reaction_ran() {
    let h = watching(vec![run("free", quiet())]);
    plant_cleaning(&h, "/work/a", 777);
    script_runs(&h, 1);

    daemon_rounds_with(&h, 4, |round| match round {
        // The hold ends (its holder is gone), so round 3 is quiet and the
        // reaction runs.
        2 => h.processes.set_absent(777),
        // Busy again in round 4, in the same shortage and by the same kind of
        // reason as the first time.
        3 => plant_cleaning(&h, "/work/b", 778),
        _ => {}
    })
    .await;

    assert_eq!(spawned(&h), ["free"], "it ran in the quiet round");
    assert_eq!(
        skips(&h),
        [
            not_quiet(BusyWhy::Cleaning(1)),
            not_quiet(BusyWhy::Cleaning(1))
        ],
        "what ran ended the waiting, so the same reason is said again"
    );
}

#[tokio::test]
async fn a_skip_is_said_again_for_a_new_shortage() {
    let h = watching(vec![run("free", quiet())]);
    hold(&h, "holder", 300).await;

    daemon_rounds_with(&h, 5, |round| match round {
        // Round 2 is told the disk has recovered, round 3 that it is short again.
        1 => h.probe.set_disk_free(20 * GIB),
        2 => h.probe.set_disk_free(GIB),
        _ => {}
    })
    .await;

    assert_eq!(
        skips(&h),
        [not_quiet(BusyWhy::Leases(1)), not_quiet(BusyWhy::Leases(1))],
        "the same reason, said once for each shortage"
    );
}

#[tokio::test]
async fn a_skip_is_said_again_when_the_daemon_starts() {
    let h = watching(vec![run("free", quiet())]);
    hold(&h, "holder", 300).await;
    daemon_rounds(&h, 3).await;
    assert_eq!(skips(&h), [not_quiet(BusyWhy::Leases(1))]);

    // The same shortage, a new run of the daemon.
    h.clock.advance(TICK);
    let second = h.another_process(101);
    second.probe.set_disk_free(GIB);
    second.processes.set_present(300, EARLIER);
    second.clock.set_auto(false);
    daemon_rounds(&second, 2).await;

    assert_eq!(
        skips(&h),
        [not_quiet(BusyWhy::Leases(1)), not_quiet(BusyWhy::Leases(1))]
    );
}

// ── what a reaction without terms reads and what writes a record ──────────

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
async fn a_reaction_without_terms_reads_no_fact_and_one_with_terms_does() {
    let plain = footprint(run("free", ReactionTerms::ALWAYS)).await;
    assert_eq!(plain.lists, 0, "the process table was not listed");
    assert_eq!(plain.records, 0, "and nothing was recorded");

    let interval_only = footprint(run("free", terms(When::Always, Some(HOUR)))).await;
    assert_eq!(
        interval_only.lists, 0,
        "an interval asks nothing of the builds"
    );
    assert_eq!(interval_only.records, 1);

    let bound = footprint(run("free", terms(When::Quiet, Some(HOUR)))).await;
    assert_eq!(bound.lists, 1, "the table was listed once for the builds");
    assert_eq!(bound.records, 1);
    assert_eq!(
        bound.store_reads,
        plain.store_reads + 2,
        "the queue as `status` reads it, and the record: two reads and no more"
    );
}

#[tokio::test]
async fn the_round_of_the_check_never_reads_or_writes_a_record() {
    let h = watching(vec![run("free", quiet())]);
    let planted = ReactionRecord {
        last_attempt_at: Some(at(1)),
        waiting: Some(Waiting {
            kind: SkipKind::Leases,
            since: at(2),
        }),
    };
    h.store.plant_reaction_run(key("free"), planted);

    // An alert, its repeat and the recovery: three rounds that make orders and
    // end one, and none of them touches the record.
    let first = h.app.health_tick().await.unwrap();
    h.clock.advance(TICK);
    let repeated = h.app.health_tick().await.unwrap();
    h.probe.set_disk_free(20 * GIB);
    h.clock.advance(TICK);
    let recovered = h.app.health_tick().await.unwrap();

    assert_eq!((first.len(), repeated.len(), recovered.len()), (1, 1, 0));
    assert_eq!(h.store.reaction_runs(), [(key("free"), planted)]);
}

// ── terms that could not be checked ────────────────────────────────────────

/// How many reads and writes of the store one round of a daemon makes with this
/// reaction when nothing fails. The reads and the writes of the reaction's
/// terms are the last two reads and the writes before the record of the run and
/// the stop.
async fn counts_of_a_quiet_round() -> (usize, usize) {
    let h = watching(vec![run("free", quiet())]);
    script_runs(&h, 1);
    daemon_rounds(&h, 1).await;
    assert_eq!(spawned(&h), ["free"]);
    (h.store.reads(), h.store.writes())
}

#[tokio::test]
async fn a_reaction_whose_facts_cannot_be_read_is_not_run_and_the_event_says_so() {
    let (reads, _) = counts_of_a_quiet_round().await;
    let h = watching(vec![run("free", quiet())]);
    // The first of the two reads of the reaction's terms.
    h.store.fail_read(reads - 1, Failure::Query);

    daemon_rounds(&h, 1).await;

    assert!(spawned(&h).is_empty(), "not knowing is not quiet");
    assert_eq!(skips(&h), [SkipReason::Unchecked]);
    assert_eq!(record(&h, "free"), None, "nothing could be recorded either");
}

#[tokio::test]
async fn a_reaction_whose_record_cannot_be_written_is_not_run_and_the_event_says_so() {
    let (_, writes) = counts_of_a_quiet_round().await;
    let h = watching(vec![run("free", quiet())]);
    // The write of the record comes before the one of the run and the stop.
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
async fn the_variables_of_health_env_reach_a_command_with_terms_and_one_without() {
    let h = watching_with(|health| {
        health.env = tools_env();
        health.disk = Some(disk(vec![
            run("with-terms", terms(When::Always, Some(HOUR))),
            run("without", ReactionTerms::ALWAYS),
        ]));
    });
    script_runs(&h, 2);

    daemon_rounds(&h, 1).await;

    assert_eq!(spawned(&h), ["with-terms", "without"]);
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
    let h = watching(vec![run("free", ReactionTerms::ALWAYS)]);
    script_runs(&h, 1);

    daemon_rounds(&h, 1).await;

    assert!(h.runner.spawned()[0].env.is_empty());
}

// ── status ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn status_lists_the_reactions_that_wait_and_only_the_ones_the_settings_still_write() {
    let h = watching(vec![
        run("free", quiet()),
        Conditioned::new(DiskReaction::Clean, terms(When::Always, Some(HOUR))),
    ]);
    let waiting = |kind, since| ReactionRecord {
        last_attempt_at: None,
        waiting: Some(Waiting { kind, since }),
    };
    h.store
        .plant_reaction_run(key("free"), waiting(SkipKind::Leases, at(5)));
    h.store.plant_reaction_run(
        ReactionKey::of(&alarm(GaugeKind::DiskFree), &DiskReaction::Clean),
        waiting(SkipKind::TooSoon, at(6)),
    );
    // Rewritten or removed from the settings: its row stays and is not shown.
    h.store
        .plant_reaction_run(key("old"), waiting(SkipKind::Waiting, at(7)));
    // A reaction of a resource that is not watched is not shown either.
    h.store.plant_reaction_run(
        ReactionKey::of(&alarm(GaugeKind::MemoryAvailable), &command("free")),
        waiting(SkipKind::Cleaning, at(8)),
    );
    plant_disk_short_since(&h, at(5));

    let status = h.status().await.unwrap();

    let shown: Vec<(GaugeKind, Option<String>, SkipKind, Timestamp)> = status
        .health
        .waiting
        .iter()
        .map(|w| {
            (
                w.alarm.gauge.kind(),
                w.what.command().map(|line| line.program().to_owned()),
                w.why,
                w.since,
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (
                GaugeKind::DiskFree,
                Some("free".to_owned()),
                SkipKind::Leases,
                at(5)
            ),
            (GaugeKind::DiskFree, None, SkipKind::TooSoon, at(6)),
        ]
    );
    assert_eq!(h.store.reaction_runs().len(), 4, "status writes nothing");
}

/// The disk of [`disk`] has been short (and reported) since `since`.
fn plant_disk_short_since(h: &Harness, since: Timestamp) {
    h.store.plant_gauge_state(GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/data".into(),
        },
        ladder: LadderState::normal().with(
            Level::Warning,
            GaugeState::Alerting {
                since,
                notified_at: since,
            },
        ),
        probe: ProbeState::Readable,
        read_at: Some(since),
    });
}

#[tokio::test]
async fn status_lists_no_waiting_of_a_shortage_that_is_over_or_of_a_reaction_without_terms() {
    let h = watching(vec![
        run("free", quiet()),
        run("notify", ReactionTerms::ALWAYS),
    ]);
    let waiting = |kind, since| ReactionRecord {
        last_attempt_at: None,
        waiting: Some(Waiting { kind, since }),
    };
    h.store
        .plant_reaction_run(key("free"), waiting(SkipKind::Leases, at(5)));
    // Left from when it had terms: it runs at every alert now.
    h.store
        .plant_reaction_run(key("notify"), waiting(SkipKind::Leases, at(30)));

    // Nothing was read: no shortage, so nothing waits.
    assert!(h.status().await.unwrap().health.waiting.is_empty());

    // A new shortage began after the waiting was said: it is of the one before.
    plant_disk_short_since(&h, at(20));
    assert!(h.status().await.unwrap().health.waiting.is_empty());
}

#[tokio::test]
async fn status_of_a_reaction_that_never_waited_lists_nothing() {
    let h = watching(vec![run("free", quiet())]);
    h.store.plant_reaction_run(
        key("free"),
        ReactionRecord {
            last_attempt_at: Some(at(1)),
            waiting: None,
        },
    );

    let status = h.status().await.unwrap();

    assert!(status.health.waiting.is_empty());
}

#[tokio::test]
async fn a_finished_command_is_recorded_as_before() {
    let h = watching(vec![run("free", quiet())]);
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
