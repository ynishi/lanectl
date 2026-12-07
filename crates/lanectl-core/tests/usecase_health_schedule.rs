//! The schedules of the health check and the time limit of a reaction, run by
//! the daemon: when a schedule is due and what a restart does to that, the
//! order a round hands orders on in (an alert before a schedule), what a
//! schedule that cannot be handed on says, how a schedule is asked and
//! recorded, the time limit of a command and of a cleaning, and `status`.
//!
//! The clock is moved by the test and the daemon runs beside a driver, as in
//! the other tests of the health check. Nothing here waits for real time: a
//! limit is a number of seconds of the fake clock.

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

use common::holding::{Survey, outside};
use common::process::Gate;
use common::{
    ChildScript, EARLIER, Failure, Harness, START, acquire_request, run_request, secs, settings,
    signaled,
};
use lanectl_core::app::settings::{PartialCensus, PartialDisk, PartialHealth, PartialSchedule};
use lanectl_core::app::{AcquireHolder, AcquireReport, DaemonEnd, ScheduleView, WaitMode};
use lanectl_core::domain::cleanup::CleanMode;
use lanectl_core::domain::guard::GuardMode;
use lanectl_core::domain::health::{
    Alarm, BusyWhy, Bytes, Cadence, Conditioned, DiskReaction, DiskSlot, GaugeId, Level, Limit,
    ReactionKey, ReactionOwner, ReactionRecord, ReactionTerms, ReactionWhat, ScheduleName,
    ScheduledReaction, SkipKind, SkipReason, Waiting, When,
};
use lanectl_core::domain::job::{CommandLine, RunOutcome, Signal};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const GIB: u64 = 1024 * 1024 * 1024;
const TICK: Span = Span::from_secs(10);
const GRACE: Span = Span::from_secs(5);
const WORKSPACE: &str = "/work/a";

/// `n` seconds after the start of the clock.
fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

fn name(text: &str) -> ScheduleName {
    ScheduleName::new(text).unwrap()
}

fn owner(text: &str) -> ReactionOwner {
    ReactionOwner::Schedule(name(text))
}

fn disk_owner() -> ReactionOwner {
    ReactionOwner::Gauge(Alarm {
        gauge: GaugeId::Disk(DiskSlot::Main),
        level: Level::Warning,
    })
}

fn command(program: &str) -> CommandLine {
    CommandLine::new(program, vec!["--now".to_owned()])
}

fn runs(programs: &[&str]) -> Vec<ScheduledReaction> {
    programs
        .iter()
        .map(|program| ScheduledReaction::Command(command(program)))
        .collect()
}

fn schedule(
    text: &str,
    every: u64,
    when: When,
    timeout: u64,
    run: Vec<ScheduledReaction>,
) -> PartialSchedule {
    PartialSchedule {
        name: name(text),
        cadence: Cadence::Every(secs(every)),
        when,
        timeout: secs(timeout),
        run,
    }
}

/// A schedule that runs `programs`, whenever (`always`), with a long limit.
fn plain(text: &str, every: u64, programs: &[&str]) -> PartialSchedule {
    schedule(text, every, When::Always, 3600, runs(programs))
}

fn watching_every(tick: Span, edit: impl FnOnce(&mut PartialHealth)) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(tick);
        args.timing.signal_grace = Some(GRACE);
        args.timing.probe_timeout = Some(secs(3));
        args.timing.waiter_stale_after = Some(secs(100_000));
        args.guard.mode = Some(GuardMode::Off);
        args.health.repeat_after = Some(tick);
        edit(&mut args.health);
    }));
    h.clock.set_auto(false);
    h
}

fn watching(schedules: Vec<PartialSchedule>) -> Harness {
    watching_every(TICK, |health| health.schedules = Some(schedules))
}

/// A disk rule for `/data` that alerts at the first short reading and again at
/// every round, with these reactions.
fn disk(reactions: Vec<Conditioned<DiskReaction>>) -> PartialDisk {
    PartialDisk {
        path: Some(PathBuf::from("/data")),
        below: Some(Bytes::new(10 * GIB)),
        recover_above: Some(Bytes::new(12 * GIB)),
        hold: Some(secs(0)),
        on_alert: Some(reactions),
        critical: None,
    }
}

fn notify() -> Conditioned<DiskReaction> {
    Conditioned::always(DiskReaction::Command(command("notify")))
}

fn spawned(h: &Harness) -> Vec<String> {
    h.runner
        .spawned()
        .iter()
        .map(|s| s.command.program().to_owned())
        .collect()
}

fn script_runs(h: &Harness, n: u32) {
    for pid in 0..n {
        h.runner
            .script_child(ChildScript::exits(900 + pid, secs(0), 0));
    }
}

/// The events of reactions, with whose order each answers.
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

fn ran(h: &Harness) -> Vec<(ReactionOwner, String)> {
    h.store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ReactionRan { owner, command, .. } => {
                Some((owner, command.program().to_owned()))
            }
            _ => None,
        })
        .collect()
}

fn timed_out(h: &Harness) -> Vec<(ReactionOwner, ReactionWhat)> {
    h.store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ReactionTimedOut { owner, what, .. } => Some((owner, what)),
            _ => None,
        })
        .collect()
}

fn record_of(h: &Harness, text: &str) -> Option<ReactionRecord> {
    let key = ReactionKey::of_schedule(&name(text));
    h.store
        .reaction_runs()
        .into_iter()
        .find(|(known, _)| *known == key)
        .map(|(_, record)| record)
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

/// Runs one daemon through `rounds` rounds, a `tick` apart, calling `between`
/// with the number of the round that is over before the clock moves on.
async fn drive(
    h: &Harness,
    base: usize,
    tick: Span,
    rounds: usize,
    mut between: impl FnMut(usize),
) {
    for n in 1..=rounds {
        round_done(h, base, n).await;
        between(n);
        if n < rounds {
            h.clock.advance(tick);
        }
    }
    h.signals.push(Signal::Terminate);
}

async fn rounds_every(h: &Harness, tick: Span, rounds: usize, between: impl FnMut(usize)) {
    // The sleeps asked for before this daemon starts are not its rounds.
    let base = h.clock.sleeps().len();
    let (end, ()) = tokio::join!(h.daemon(), drive(h, base, tick, rounds, between));
    assert_eq!(end.unwrap(), DaemonEnd::Finished);
}

async fn daemon_rounds(h: &Harness, rounds: usize) {
    rounds_every(h, TICK, rounds, |_| {}).await;
}

// ── when a schedule is due ─────────────────────────────────────────────────

#[tokio::test]
async fn a_schedule_that_was_just_seen_waits_its_interval_and_then_runs_every_interval() {
    let h = watching(vec![plain("free", 30, &["free"])]);
    script_runs(&h, 4);
    let mut after_round: Vec<usize> = Vec::new();

    rounds_every(&h, TICK, 7, |_| after_round.push(h.runner.spawned().len())).await;

    // Rounds at 0, 10, ... 60 seconds: due at 30 and again at 60.
    assert_eq!(after_round, [0, 0, 0, 1, 1, 1, 2]);
    assert_eq!(
        h.store.schedules(),
        [(name("free"), START)],
        "first seen by the first round, and only then"
    );
    assert_eq!(
        record_of(&h, "free"),
        Some(ReactionRecord {
            last_attempt_at: Some(at(60)),
            waiting: None
        }),
        "the last start is the origin of the next due"
    );
    assert_eq!(
        ran(&h),
        [
            (owner("free"), "free".to_owned()),
            (owner("free"), "free".to_owned())
        ]
    );
}

#[tokio::test]
async fn a_schedule_runs_with_no_rule_written_and_reads_no_resource() {
    let h = watching(vec![plain("free", 1, &["free"])]);
    script_runs(&h, 1);
    h.store.plant_schedule(name("free"), EARLIER);

    daemon_rounds(&h, 1).await;

    assert_eq!(spawned(&h), ["free"]);
    assert!(h.probe.calls().is_empty(), "no resource is read for it");
}

#[tokio::test]
async fn nothing_about_schedules_is_read_or_written_when_none_is_written() {
    let h = watching_every(TICK, |_| {});
    daemon_rounds(&h, 2).await;

    assert!(h.store.schedules().is_empty());
    assert!(h.store.reaction_runs().is_empty());
    assert!(skips(&h).is_empty());
}

#[tokio::test]
async fn a_restart_does_not_move_the_origin_of_a_schedule() {
    let h = watching(vec![plain("free", 3600, &["free"])]);
    daemon_rounds(&h, 2).await;
    assert_eq!(h.store.schedules(), [(name("free"), START)]);

    h.clock.advance(secs(1800));
    let second = h.another_process(101);
    second.clock.set_auto(false);
    daemon_rounds(&second, 2).await;

    assert_eq!(
        h.store.schedules(),
        [(name("free"), START)],
        "the first sighting stays"
    );
    assert!(spawned(&h).is_empty(), "half an interval is not due");
}

#[tokio::test]
async fn a_schedule_that_fell_due_while_the_daemon_was_down_runs_once_not_once_for_each_missed_time()
 {
    let h = watching(vec![plain("free", 3600, &["free"])]);
    script_runs(&h, 3);
    // First seen five days before the start: a hundred and twenty intervals ago.
    h.store.plant_schedule(name("free"), EARLIER);

    daemon_rounds(&h, 3).await;

    assert_eq!(spawned(&h), ["free"]);
    assert_eq!(
        record_of(&h, "free").unwrap().last_attempt_at,
        Some(START),
        "the next one counts from now"
    );
}

#[tokio::test]
async fn a_start_that_a_restart_finds_less_than_an_interval_old_is_not_run_again() {
    let h = watching(vec![plain("free", 3600, &["free"])]);
    h.store.plant_schedule(name("free"), EARLIER);
    h.store.plant_reaction_run(
        ReactionKey::of_schedule(&name("free")),
        ReactionRecord {
            last_attempt_at: Some(at(0)),
            waiting: None,
        },
    );

    daemon_rounds(&h, 2).await;

    assert!(spawned(&h).is_empty());
}

#[tokio::test]
async fn a_clock_that_stepped_back_does_not_make_a_schedule_run_sooner() {
    let h = watching(vec![plain("free", 100, &["free"])]);
    script_runs(&h, 1);
    h.store.plant_schedule(name("free"), EARLIER);
    // Started a thousand seconds from now: the clock has been set back.
    h.store.plant_reaction_run(
        ReactionKey::of_schedule(&name("free")),
        ReactionRecord {
            last_attempt_at: Some(at(1000)),
            waiting: None,
        },
    );
    let mut after_round: Vec<usize> = Vec::new();

    rounds_every(&h, secs(1200), 2, |_| {
        after_round.push(h.runner.spawned().len());
    })
    .await;

    // The first round is at 0 (not due before 1100), the second at 1200.
    assert_eq!(after_round, [0, 1]);
}

// ── what runs, in which order ──────────────────────────────────────────────

#[tokio::test]
async fn every_reaction_of_a_schedule_runs_in_turn_and_a_failure_does_not_stop_the_next() {
    let h = watching(vec![plain("free", 1, &["one", "two", "three"])]);
    h.store.plant_schedule(name("free"), EARLIER);
    h.runner.script_failure(common::StartFailure::NotFound);
    h.runner.script_child(ChildScript::exits(900, secs(0), 1));
    h.runner.script_child(ChildScript::exits(901, secs(0), 0));

    daemon_rounds(&h, 1).await;

    assert_eq!(spawned(&h), ["one", "two", "three"]);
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
    assert_eq!(outcomes.len(), 3, "each is recorded: {outcomes:?}");
    assert!(ran(&h).iter().all(|(who, _)| *who == owner("free")));
}

#[tokio::test]
async fn a_schedule_with_a_cleaning_among_its_reactions_cleans_every_volume() {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(GRACE);
        args.guard.mode = Some(GuardMode::Off);
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.health.schedules = Some(vec![schedule(
            "everything",
            1,
            When::Always,
            600,
            vec![ScheduledReaction::CleanAll],
        )]);
    }));
    ran_in_workspace(&h).await;
    h.clock.set_auto(false);
    h.cleaner.plant_output(WORKSPACE, "cargo", "target", 4242);
    h.store.plant_schedule(name("everything"), EARLIER);

    let driver = async {
        until("the cleaning", || {
            h.store
                .watch_events()
                .iter()
                .any(|event| matches!(event, WatchEvent::ArtifactsPurged { .. }))
        })
        .await;
        h.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        h.cleaner.removed(),
        [(WORKSPACE.to_owned(), "target".to_owned())],
        "a schedule's cleaning is not limited to a volume"
    );
    assert!(h.probe.volume_questions().is_empty());
}

/// A `run` of `cargo build` in the workspace that ends at once, so the
/// workspace is one lanectl has run a job in, then lets it rest.
async fn ran_in_workspace(h: &Harness) {
    h.processes.set_present(4001, EARLIER);
    h.runner.script_child(ChildScript::exits(4001, secs(1), 0));
    let mut request = run_request("cargo", &["build"]);
    request.workspace = Some(PathBuf::from(WORKSPACE));
    h.app.run(request).await.unwrap();
    h.clock.advance(secs(1));
}

#[tokio::test]
async fn an_alert_is_handed_on_before_a_schedule_and_the_schedule_waits_for_a_round_without_one() {
    let h = watching_every(TICK, |health| {
        health.disk = Some(disk(vec![notify()]));
        health.schedules = Some(vec![plain("free", 1, &["free"])]);
    });
    h.probe.set_disk_free(GIB);
    h.store.plant_schedule(name("free"), EARLIER);
    script_runs(&h, 2);
    let mut after_round: Vec<Vec<String>> = Vec::new();

    rounds_every(&h, TICK, 2, |n| {
        after_round.push(spawned(&h));
        if n == 1 {
            // The shortage is over from the second round on.
            h.probe.set_disk_free(20 * GIB);
        }
    })
    .await;

    assert_eq!(
        after_round,
        [
            vec!["notify".to_owned()],
            vec!["notify".to_owned(), "free".to_owned()]
        ],
        "the schedule was left for the round without an alert"
    );
    assert!(
        skips(&h).is_empty(),
        "a schedule that an alert displaced is not said to be busy: {:?}",
        skips(&h)
    );
}

// ── a schedule that cannot be handed on ────────────────────────────────────

#[tokio::test]
async fn a_schedule_that_cannot_be_handed_on_is_said_busy_once_and_runs_when_the_loop_is_free() {
    let h = watching(vec![
        plain("first", 1000, &["first"]),
        plain("second", 1000, &["second"]),
    ]);
    h.store.plant_schedule(name("first"), EARLIER);
    h.store.plant_schedule(name("second"), EARLIER);
    // The first runs for 25 seconds of the fake clock.
    h.runner.script_child(ChildScript::exits(900, secs(25), 0));
    h.runner.script_child(ChildScript::exits(901, secs(0), 0));
    let mut after_round: Vec<Vec<String>> = Vec::new();

    rounds_every(&h, TICK, 5, |_| after_round.push(spawned(&h))).await;

    let busy = |who: &str| {
        skips(&h)
            .into_iter()
            .filter(|(owner_of, reason)| *owner_of == owner(who) && *reason == SkipReason::Busy)
            .count()
    };
    assert_eq!(busy("second"), 1, "said once for the same due moment");
    assert_eq!(busy("first"), 0);
    assert_eq!(after_round[0], ["first"]);
    assert_eq!(after_round[1], ["first"]);
    assert_eq!(after_round[2], ["first"]);
    assert_eq!(
        after_round[4],
        ["first", "second"],
        "it stayed due and ran once the loop was free"
    );
}

#[tokio::test]
async fn schedules_due_in_one_round_run_one_a_round_in_the_order_they_fell_due_and_none_is_said_busy()
 {
    // Both are due at the first round; "zeta" fell due ten seconds before
    // "alpha", whatever their names say.
    let h = watching(vec![
        plain("alpha", 1000, &["alpha"]),
        plain("zeta", 1000, &["zeta"]),
    ]);
    h.store.plant_schedule(name("zeta"), EARLIER);
    h.store
        .plant_schedule(name("alpha"), EARLIER.saturating_add(secs(10)));
    script_runs(&h, 2);
    let mut after_round: Vec<Vec<String>> = Vec::new();

    rounds_every(&h, TICK, 3, |_| after_round.push(spawned(&h))).await;

    assert_eq!(after_round[0], ["zeta"]);
    assert_eq!(after_round[1], ["zeta", "alpha"]);
    assert_eq!(after_round[2], ["zeta", "alpha"], "each runs once");
    assert!(
        skips(&h).is_empty(),
        "the one that waited a round is not said to be busy: {:?}",
        skips(&h)
    );
}

#[tokio::test]
async fn a_schedule_is_not_offered_again_within_the_retry_time_when_it_could_not_run() {
    // A lease is held, so a schedule that asks for a quiet machine is left out
    // each time the loop is asked; the loop is asked once for every retry time.
    let tick = secs(100);
    let h = watching_every(tick, |health| {
        health.schedules = Some(vec![schedule(
            "free",
            86_400,
            When::Quiet,
            600,
            runs(&["free"]),
        )]);
    });
    h.store.plant_schedule(name("free"), EARLIER);
    hold_lease(&h, "holder", 300).await;
    let mut lists: Vec<usize> = Vec::new();

    rounds_every(&h, tick, 5, |_| lists.push(h.processes.list_calls())).await;

    // Rounds at 0, 100, 200, 300 and 400 seconds: asked at 0 and again at 300
    // (five minutes later), never in between.
    let first = lists[0];
    assert_eq!(lists[1], first);
    assert_eq!(lists[2], first);
    assert_eq!(lists[3], first + 1, "offered again after five minutes");
    assert_eq!(lists[4], first + 1);
    assert_eq!(
        skips(&h),
        [(owner("free"), SkipReason::NotQuiet(BusyWhy::Leases(1)))],
        "said once, in all that time"
    );
}

// ── how a schedule is asked and recorded ───────────────────────────────────

/// A lease held by the process `pid`, which exists.
async fn hold_lease(h: &Harness, who: &str, pid: u32) {
    h.processes.set_present(pid, EARLIER);
    let request = acquire_request(who, AcquireHolder::Process { pid }, WaitMode::No);
    match h.app.acquire(request).await.unwrap() {
        AcquireReport::Granted { .. } => {}
        other => panic!("not granted: {other:?}"),
    }
}

#[tokio::test]
async fn a_schedule_that_asks_for_a_quiet_machine_is_left_out_whole_and_stays_due() {
    let h = watching(vec![schedule(
        "free",
        100,
        When::Quiet,
        600,
        runs(&["one", "two"]),
    )]);
    h.store.plant_schedule(name("free"), EARLIER);
    hold_lease(&h, "holder", 300).await;

    daemon_rounds(&h, 3).await;

    assert!(spawned(&h).is_empty(), "none of its reactions ran");
    assert_eq!(
        skips(&h),
        [(owner("free"), SkipReason::NotQuiet(BusyWhy::Leases(1)))]
    );
    assert_eq!(
        record_of(&h, "free"),
        Some(ReactionRecord {
            last_attempt_at: None,
            waiting: Some(Waiting {
                kind: SkipKind::Leases,
                since: START
            })
        }),
        "no start is recorded: it is due until it runs"
    );
}

#[tokio::test]
async fn a_schedule_that_waited_runs_when_the_machine_is_quiet_and_clears_its_waiting() {
    let tick = secs(100);
    let h = watching_every(tick, |health| {
        health.schedules = Some(vec![schedule(
            "free",
            86_400,
            When::Quiet,
            600,
            runs(&["free"]),
        )]);
    });
    h.store.plant_schedule(name("free"), EARLIER);
    hold_lease(&h, "holder", 300).await;
    script_runs(&h, 1);

    rounds_every(&h, tick, 5, |n| {
        if n == 1 {
            // The holder is gone; the retry time ends at the fourth round.
            h.processes.set_absent(300);
        }
    })
    .await;

    assert_eq!(spawned(&h), ["free"]);
    assert_eq!(
        record_of(&h, "free"),
        Some(ReactionRecord {
            last_attempt_at: Some(at(300)),
            waiting: None
        })
    );
}

#[tokio::test]
async fn a_schedule_that_does_not_ask_for_quiet_runs_while_a_lease_is_held_and_is_still_asked() {
    let h = watching(vec![plain("free", 100, &["free"])]);
    h.store.plant_schedule(name("free"), EARLIER);
    hold_lease(&h, "holder", 300).await;
    script_runs(&h, 1);

    daemon_rounds(&h, 1).await;

    assert_eq!(spawned(&h), ["free"]);
    assert_eq!(h.processes.list_calls(), 0, "the builds were not looked at");
    assert_eq!(
        record_of(&h, "free").unwrap().last_attempt_at,
        Some(START),
        "an `always` schedule is asked too, to move its record"
    );
}

#[tokio::test]
async fn a_schedule_whose_record_cannot_be_read_is_not_run_and_the_event_says_so() {
    let counts = {
        let h = watching(vec![plain("free", 100, &["free"])]);
        h.store.plant_schedule(name("free"), EARLIER);
        script_runs(&h, 1);
        daemon_rounds(&h, 1).await;
        assert_eq!(spawned(&h), ["free"]);
        (h.store.reads(), h.store.writes())
    };
    let h = watching(vec![plain("free", 100, &["free"])]);
    h.store.plant_schedule(name("free"), EARLIER);
    // The first of the two reads of the question, the last two of the round.
    h.store.fail_read(counts.0 - 1, Failure::Query);

    daemon_rounds(&h, 1).await;

    assert!(spawned(&h).is_empty(), "not knowing is not a reason to run");
    assert_eq!(skips(&h), [(owner("free"), SkipReason::Unchecked)]);
    assert_eq!(record_of(&h, "free"), None);
}

#[tokio::test]
async fn a_schedule_whose_record_cannot_be_written_is_not_run_and_the_event_says_so() {
    let writes = {
        let h = watching(vec![plain("free", 100, &["free"])]);
        h.store.plant_schedule(name("free"), EARLIER);
        script_runs(&h, 1);
        daemon_rounds(&h, 1).await;
        h.store.writes()
    };
    let h = watching(vec![plain("free", 100, &["free"])]);
    h.store.plant_schedule(name("free"), EARLIER);
    // The write of the record comes before the one of the run and the stop.
    h.store.fail_write(writes - 2, Failure::Query);

    daemon_rounds(&h, 1).await;

    assert!(spawned(&h).is_empty());
    assert_eq!(skips(&h), [(owner("free"), SkipReason::Unchecked)]);
    assert_eq!(record_of(&h, "free"), None);
}

// ── the time limit of a command ────────────────────────────────────────────

/// A child that runs for a long time and ends when it is sent a signal.
fn long_running(pid: u32) -> ChildScript {
    ChildScript::exits(pid, secs(100_000), 0).dies_on_signal(signaled(15))
}

#[tokio::test]
async fn a_command_of_an_alert_that_outlasts_its_limit_is_stopped_and_the_next_one_runs() {
    let h = watching_every(TICK, |health| {
        health.repeat_after = Some(secs(100_000));
        health.disk = Some(disk(vec![
            Conditioned::limited(
                DiskReaction::Command(command("slow")),
                ReactionTerms::ALWAYS,
                Limit::Within(secs(30)),
            ),
            notify(),
        ]));
    });
    h.probe.set_disk_free(GIB);
    h.runner.script_child(long_running(900));
    h.runner.script_child(ChildScript::exits(901, secs(0), 0));
    let driver = async {
        until("the limit to be waited for", || {
            h.clock.sleeps().contains(&secs(30))
        })
        .await;
        h.clock.advance(secs(30));
        until("the next command", || h.runner.spawned().len() == 2).await;
        until("its end to be recorded", || {
            ran(&h).iter().any(|(_, program)| program == "notify")
        })
        .await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let child = &h.runner.children()[0];
    assert_eq!(
        child.signals(),
        [(Signal::Terminate, at(30))],
        "stopped the way a stop of the daemon stops it"
    );
    assert_eq!(child.killed_at(), None, "it ended inside the grace period");
    assert_eq!(
        timed_out(&h),
        [(disk_owner(), ReactionWhat::Command(command("slow")))]
    );
    let events = h.store.watch_events();
    let timed = events
        .iter()
        .position(|e| matches!(e, WatchEvent::ReactionTimedOut { .. }))
        .unwrap();
    let ended = events
        .iter()
        .position(
            |e| matches!(e, WatchEvent::ReactionRan { command, .. } if command.program() == "slow"),
        )
        .unwrap();
    assert!(timed < ended, "the limit is recorded, then how it ended");
    assert_eq!(h.runner.spawned()[1].command, command("notify"));
}

#[tokio::test]
async fn a_command_that_ignores_the_signal_of_its_limit_is_killed_when_the_grace_period_is_over() {
    let h = watching_every(TICK, |health| {
        health.schedules = Some(vec![schedule(
            "free",
            1000,
            When::Always,
            30,
            runs(&["stubborn"]),
        )]);
    });
    h.store.plant_schedule(name("free"), EARLIER);
    h.runner
        .script_child(ChildScript::exits(900, secs(100_000), 0));
    let driver = async {
        until("the limit to be waited for", || {
            h.clock.sleeps().contains(&secs(30))
        })
        .await;
        h.clock.advance(secs(30));
        until("the grace period to be waited for", || {
            h.clock.sleeps().contains(&GRACE)
        })
        .await;
        assert_eq!(
            h.runner.children()[0].killed_at(),
            None,
            "not before it is over"
        );
        h.clock.advance(GRACE);
        until("the end", || !ran(&h).is_empty()).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let child = &h.runner.children()[0];
    assert_eq!(child.signals(), [(Signal::Terminate, at(30))]);
    assert_eq!(child.killed_at(), Some(at(35)), "30 and the grace period");
    assert_eq!(
        timed_out(&h),
        [(owner("free"), ReactionWhat::Command(command("stubborn")))]
    );
    assert!(h.store.watch_events().contains(&WatchEvent::ReactionRan {
        at: at(35),
        owner: owner("free"),
        command: command("stubborn"),
        outcome: RunOutcome::Completed(common::killed()),
    }));
}

#[tokio::test]
async fn the_limit_of_a_schedule_is_given_to_each_of_its_commands_from_its_own_start() {
    let h = watching_every(TICK, |health| {
        health.schedules = Some(vec![schedule(
            "free",
            1000,
            When::Always,
            30,
            runs(&["one", "two"]),
        )]);
    });
    h.store.plant_schedule(name("free"), EARLIER);
    h.runner.script_child(long_running(900));
    h.runner.script_child(long_running(901));
    let driver = async {
        until("the first limit", || h.clock.sleeps().contains(&secs(30))).await;
        h.clock.advance(secs(30));
        until("the second command", || h.runner.spawned().len() == 2).await;
        until("the second limit", || {
            h.clock.sleeps().iter().filter(|s| **s == secs(30)).count() >= 2
        })
        .await;
        h.clock.advance(secs(30));
        until("both ended", || ran(&h).len() == 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let children = h.runner.children();
    assert_eq!(children[0].signals(), [(Signal::Terminate, at(30))]);
    assert_eq!(
        children[1].signals(),
        [(Signal::Terminate, at(60))],
        "thirty seconds after the second one started, not after the first"
    );
    assert_eq!(timed_out(&h).len(), 2);
}

#[tokio::test]
async fn a_command_that_ends_before_its_limit_records_no_time_out() {
    let h = watching_every(TICK, |health| {
        health.disk = Some(disk(vec![Conditioned::limited(
            DiskReaction::Command(command("quick")),
            ReactionTerms::ALWAYS,
            Limit::Within(secs(30)),
        )]));
    });
    h.probe.set_disk_free(GIB);
    script_runs(&h, 1);

    daemon_rounds(&h, 1).await;

    assert_eq!(spawned(&h), ["quick"]);
    assert!(timed_out(&h).is_empty());
}

#[tokio::test]
async fn a_reaction_of_an_alert_without_a_limit_has_none_and_reads_no_fact() {
    let h = watching_every(TICK, |health| {
        health.repeat_after = Some(secs(10_000_000));
        health.disk = Some(disk(vec![notify()]));
    });
    h.probe.set_disk_free(GIB);
    h.runner.script_child(long_running(900));
    let driver = async {
        until("the command to start", || h.runner.spawned().len() == 1).await;
        let_the_loops_run().await;
        // Far more than any limit: nothing stops it but a signal.
        h.clock.advance(secs(1_000_000));
        let_the_loops_run().await;
        assert!(h.runner.children()[0].signals().is_empty());
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(timed_out(&h).is_empty());
    assert_eq!(h.processes.list_calls(), 0);
}

// ── the time limit of a cleaning ───────────────────────────────────────────

#[tokio::test]
async fn a_cleaning_whose_limit_comes_is_cancelled_and_waited_for_never_dropped() {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(GRACE);
        args.guard.mode = Some(GuardMode::Off);
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.cleanup.max_hold = Some(secs(900));
        args.health.schedules = Some(vec![schedule(
            "everything",
            100_000,
            When::Always,
            30,
            vec![ScheduledReaction::CleanAll],
        )]);
    }));
    ran_in_workspace(&h).await;
    h.clock.set_auto(false);
    h.cleaner.plant_output(WORKSPACE, "cargo", "target", 4242);
    h.store.plant_schedule(name("everything"), EARLIER);
    let gate: Gate = h.cleaner.hold_removals();
    let driver = async {
        gate.arrived().await;
        assert_eq!(
            h.store.cleanings().len(),
            1,
            "the removal runs under a hold"
        );
        until("the limit to be waited for", || {
            h.clock.sleeps().contains(&secs(30))
        })
        .await;
        h.clock.advance(secs(30));
        let_the_loops_run().await;
        // The limit came, and the cleaning is still there: its hold is kept
        // until it returns, and nothing is said before it has.
        assert_eq!(h.store.cleanings().len(), 1, "the cleaning was not dropped");
        assert!(timed_out(&h).is_empty());
        assert!(
            !h.store
                .watch_events()
                .iter()
                .any(|e| matches!(e, WatchEvent::ReactionAbandoned { .. }))
        );
        gate.open();
        until("the limit to be recorded", || !timed_out(&h).is_empty()).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished, "nothing was given up");
    assert_eq!(timed_out(&h), [(owner("everything"), ReactionWhat::Clean)]);
    assert!(
        h.store.cleanings().is_empty(),
        "the cleaning ended its hold"
    );
}

// ── status ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn status_says_for_each_schedule_when_it_is_due_next_or_that_no_daemon_has_seen_it() {
    let h = watching(vec![
        plain("unseen", 100, &["a"]),
        plain("fresh", 100, &["b"]),
        plain("started", 100, &["c"]),
    ]);
    h.store.plant_schedule(name("fresh"), at(0));
    h.store.plant_schedule(name("started"), EARLIER);
    h.store.plant_reaction_run(
        ReactionKey::of_schedule(&name("started")),
        ReactionRecord {
            last_attempt_at: Some(at(0)),
            waiting: None,
        },
    );
    // A schedule the settings no longer write is not shown.
    h.store.plant_schedule(name("removed"), at(0));

    let status = h.status().await.unwrap();

    let shown: Vec<(&str, ScheduleView)> = status
        .health
        .schedules
        .iter()
        .map(|s| (s.name.as_str(), s.view))
        .collect();
    assert_eq!(
        shown,
        [
            ("unseen", ScheduleView::NotSeen),
            ("fresh", ScheduleView::Next(at(100))),
            ("started", ScheduleView::Next(at(100))),
        ]
    );
    assert!(
        status.health.watched.is_empty() && status.health.waiting.is_empty(),
        "a schedule is no watched resource"
    );
}

#[tokio::test]
async fn status_says_since_when_a_schedule_is_due_and_what_it_waits_for_and_writes_nothing() {
    let h = watching(vec![
        plain("late", 100, &["a"]),
        plain("waits", 100, &["b"]),
    ]);
    h.store.plant_schedule(name("late"), EARLIER);
    h.store.plant_schedule(name("waits"), EARLIER);
    let waiting = Waiting {
        kind: SkipKind::Leases,
        since: at(5),
    };
    h.store.plant_reaction_run(
        ReactionKey::of_schedule(&name("waits")),
        ReactionRecord {
            last_attempt_at: None,
            waiting: Some(waiting),
        },
    );
    let writes = h.store.writes();

    let status = h.status().await.unwrap();

    let due_since = EARLIER.saturating_add(secs(100));
    let shown: Vec<ScheduleView> = status.health.schedules.iter().map(|s| s.view).collect();
    assert_eq!(
        shown,
        [
            ScheduleView::Overdue {
                since: due_since,
                waiting: None
            },
            ScheduleView::Overdue {
                since: due_since,
                waiting: Some(waiting)
            },
        ]
    );
    assert_eq!(h.store.writes(), writes, "status writes nothing");
    assert_eq!(
        h.store.schedules().len(),
        2,
        "and does not mark a schedule as seen"
    );
}

#[tokio::test]
async fn status_of_only_schedules_with_no_daemon_running_is_stale_once_a_daemon_has_seen_one() {
    let h = watching(vec![
        plain("seen", 100, &["a"]),
        plain("unseen", 100, &["b"]),
    ]);

    let nothing_seen = h.status().await.unwrap().health;
    assert!(!nothing_seen.current);
    assert!(
        !nothing_seen.is_stale(),
        "no round to be as of: no schedule was seen"
    );

    h.store.plant_schedule(name("seen"), at(0));
    let seen = h.status().await.unwrap().health;
    assert!(!seen.current, "no daemon runs");
    assert!(seen.is_stale(), "nothing will start the schedule");
}

#[tokio::test]
async fn a_waiting_said_for_an_earlier_due_moment_is_not_shown_for_this_one() {
    let h = watching(vec![plain("late", 100, &["a"])]);
    h.store.plant_schedule(name("late"), EARLIER);
    // Said at EARLIER, before the schedule fell due again at EARLIER + 100.
    h.store.plant_reaction_run(
        ReactionKey::of_schedule(&name("late")),
        ReactionRecord {
            last_attempt_at: None,
            waiting: Some(Waiting {
                kind: SkipKind::Leases,
                since: EARLIER,
            }),
        },
    );

    let status = h.status().await.unwrap();

    assert_eq!(
        status.health.schedules[0].view,
        ScheduleView::Overdue {
            since: EARLIER.saturating_add(secs(100)),
            waiting: None
        }
    );
}

// ── a census ───────────────────────────────────────────────────────────────

/// A daemon whose settings write `[census]` and these schedules.
fn watching_with_census(schedules: Vec<PartialSchedule>) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(GRACE);
        args.timing.probe_timeout = Some(secs(3));
        args.timing.waiter_stale_after = Some(secs(100_000));
        args.guard.mode = Some(GuardMode::Off);
        args.health.repeat_after = Some(TICK);
        args.health.schedules = Some(schedules);
        args.census = Some(PartialCensus {
            scan: vec![PathBuf::from("/home/me")],
            top: 30,
            min_size: Bytes::new(2 * GIB),
            min_growth: Bytes::new(GIB),
        });
    }));
    h.clock.set_auto(false);
    h
}

#[tokio::test]
async fn a_schedule_with_a_census_runs_the_census_when_it_is_due_and_removes_nothing() {
    let h = watching_with_census(vec![schedule(
        "survey",
        1,
        When::Always,
        3600,
        vec![ScheduledReaction::Census],
    )]);
    h.ledger.script_survey(Survey {
        top: vec![outside("/home/me/Library", 5 * GIB, None)],
        ..Survey::default()
    });
    h.store.plant_schedule(name("survey"), EARLIER);

    daemon_rounds(&h, 1).await;

    assert_eq!(h.ledger.surveys().len(), 1, "the census walked the disk");
    assert!(spawned(&h).is_empty(), "no command was run for it");
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.cleaner.tools_started().is_empty());
    assert_eq!(h.engine.calls(), 0);
    let found: Vec<WatchEvent> = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::DiskUnaccounted { .. }))
        .collect();
    assert_eq!(found.len(), 1);
    assert!(
        record_of(&h, "survey").is_some_and(|record| record.last_attempt_at.is_some()),
        "the schedule keeps its record as for any reaction"
    );
}

#[tokio::test]
async fn a_schedule_with_a_census_that_is_not_due_does_not_walk_the_disk() {
    let h = watching_with_census(vec![schedule(
        "survey",
        3600,
        When::Always,
        3600,
        vec![ScheduledReaction::Census],
    )]);

    daemon_rounds(&h, 2).await;

    assert!(h.ledger.surveys().is_empty());
}
