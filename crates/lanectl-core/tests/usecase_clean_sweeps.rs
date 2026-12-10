//! `clean` with a sweep: a program for what belongs to no workspace. It runs
//! only when no build runs anywhere and every known workspace could be held for
//! it, the workspaces are held while it runs and released after, and it says why
//! when it does not run.
//!
//! Every directory is planted in a scripted cleaner, every process is a line of a
//! scripted table and every program is a child the test scripts; nothing touches
//! a file system or starts a process.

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
use std::sync::{Arc, Mutex};

use common::listing::{mine, unreadable, unreadable_named};
use common::{
    ChildScript, EARLIER, Harness, StartFailure, acquire_request, killed, leave_waiting,
    run_request, secs, settings,
};
use lanectl_core::app::ports::Clock;
use lanectl_core::app::settings::{PartialDisk, PartialSettings, PartialSweep};
use lanectl_core::app::{
    AcquireHolder, AcquireReport, CleanCancel, CleanEnd, CleanReport, CleanRequest, WaitMode,
};
use lanectl_core::domain::cleanup::{
    CleanMode, CleanScope, KeepPath, KeepRef, KeepRefs, KeepRelation, KeptWhole, StopCause,
    SweepAction, SweepResult, SweepRun, SweepSkip, ToolEnd, ToolProgram, VolumeAnswer,
    WorkspaceGroup,
};
use lanectl_core::domain::guard::{TableName, Unsure, Unsures};
use lanectl_core::domain::health::{
    Alarm, Bytes, Conditioned, DiskReaction, DiskSlot, GaugeId, Level, Reaction, ReactionOrder,
    VolumeName,
};
use lanectl_core::domain::ids::{OwnerName, RecipeName, SweepName, WorkspaceKey};
use lanectl_core::domain::job::SpawnFailure;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::queue::{Cleaning, HoldDecision, InUse, Queue, WaitReason};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::{SkipRecord, SweepPath, WatchEvent};

const A: &str = "/work/a";
const B: &str = "/work/b";
const PROGRAM: &str = "/opt/tools/bin/free-caches";
const FREES: &str = "/work";
const GRACE: Span = Span::from_secs(5);
const GIB: u64 = 1024 * 1024 * 1024;

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

fn recipe(raw: &str) -> RecipeName {
    RecipeName::new(raw).unwrap()
}

/// A sweep of the settings: `PROGRAM` with these arguments, freeing space on
/// `FREES`.
fn sweep_named(name: &str, args: &[&str], blocked_by: Option<&[&str]>) -> PartialSweep {
    PartialSweep {
        name: SweepName::new(name).unwrap(),
        program: Some(PathBuf::from(PROGRAM)),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        frees: PathBuf::from(FREES),
        remove: None,
        empty: None,
        blocked_by: blocked_by.map(|names| names.iter().map(|name| recipe(name)).collect()),
    }
}

/// A process with the sweep `caches` in the settings, every workspace idle at
/// once, and these edits.
fn harness_in(mode: CleanMode, edit: impl FnOnce(&mut PartialSettings)) -> Harness {
    Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(mode);
        args.cleanup.idle_after = Some(secs(0));
        args.timing.signal_grace = Some(GRACE);
        args.cleanup.sweeps = Some(vec![sweep_named("caches", &["--all"], None)]);
        edit(args);
    }))
}

/// A process that cleans for real.
fn harness() -> Harness {
    harness_in(CleanMode::On, |_| {})
}

fn request(cancel: CleanCancel) -> CleanRequest {
    CleanRequest {
        scope: CleanScope::All,
        dry_run: false,
        cancel,
        urgency: lanectl_core::domain::cleanup::Urgency::Routine,
    }
}

/// The scope of a disk alert on `/`: the only way to make one.
fn volume_scope() -> CleanScope {
    let order = ReactionOrder::Disk {
        alarm: Alarm {
            gauge: GaugeId::Disk(DiskSlot::Main),
            level: Level::Warning,
        },
        volume: VolumeName::new("/").unwrap(),
        since: lanectl_core::domain::time::Timestamp::from_micros(0),
        reactions: vec![Conditioned::always(DiskReaction::Clean)],
    };
    match order.reactions().into_iter().next().map(|step| step.what) {
        Some(Reaction::Clean(scope)) => scope,
        other => panic!("no cleaning in the order: {other:?}"),
    }
}

/// A `run` of `cargo build` in `workspace` that ends at once, so the workspace
/// is one lanectl has run a job in.
async fn ran_in(h: &Harness, workspace: &str, child: u32) {
    h.processes.set_present(child, EARLIER);
    h.runner.script_child(ChildScript::exits(child, secs(1), 0));
    let mut run = run_request("cargo", &["build"]);
    run.workspace = Some(PathBuf::from(workspace));
    h.app.run(run).await.unwrap();
}

/// The workspaces have a job and have rested. The clock moves only when the
/// test moves it, which a program that runs for a time needs.
async fn rested(h: &Harness, workspaces: &[&str]) {
    rested_on_a_clock_that_sleeps(h, workspaces).await;
    h.clock.set_auto(false);
}

/// The same, with a clock that moves by itself when something sleeps: a look
/// that is made again waits for a fraction of a second.
async fn rested_on_a_clock_that_sleeps(h: &Harness, workspaces: &[&str]) {
    for (pid, workspace) in (4001..).zip(workspaces) {
        ran_in(h, workspace, pid).await;
    }
    h.clock.advance(secs(10));
}

async fn clean_all(h: &Harness) -> CleanReport {
    h.app.clean(request(CleanCancel::never())).await.unwrap()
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

/// The one sweep of the report.
fn the_sweep(report: &CleanReport) -> &SweepRun {
    assert_eq!(report.sweeps.len(), 1, "{report:?}");
    &report.sweeps[0]
}

/// The arguments of the program of a sweep that runs one.
fn args_of(sweep: &SweepRun) -> Vec<String> {
    match &sweep.action {
        SweepAction::Program { args, .. } => args.clone(),
        other => panic!("not a program sweep: {other:?}"),
    }
}

fn result_of(report: &CleanReport) -> SweepResult {
    the_sweep(report).result.clone()
}

fn skipped(why: SweepSkip) -> SweepResult {
    SweepResult::Skipped(why)
}

fn ran(end: ToolEnd) -> SweepResult {
    SweepResult::Ran(end)
}

/// What the record says of sweeps.
fn recorded(h: &Harness) -> Vec<WatchEvent> {
    h.store
        .watch_events()
        .into_iter()
        .filter(|event| {
            matches!(
                event,
                WatchEvent::SweepRan { .. } | WatchEvent::SweepSkipped { .. }
            )
        })
        .collect()
}

fn caches() -> SweepName {
    SweepName::new("caches").unwrap()
}

fn recorded_skip(h: &Harness, why: SweepSkip) -> bool {
    let why = SkipRecord::Known(why);
    recorded(h).iter().any(|event| {
        matches!(event, WatchEvent::SweepSkipped { name, why: found, .. }
            if *name == caches() && *found == why)
    })
}

/// The skip for a build that could not be told, because the command of each
/// process named could not be read.
fn unknown_by(processes: &[(u32, &str)]) -> SweepSkip {
    let doubts = processes
        .iter()
        .map(|(pid, name)| Unsure::Command {
            process: common::listing::identity(*pid),
            name: TableName::of(name),
        })
        .collect();
    SweepSkip::BuildsUnknown(Unsures::of(doubts).unwrap())
}

fn unknown_by_listing() -> SweepSkip {
    SweepSkip::BuildsUnknown(Unsures::of(vec![Unsure::Listing]).unwrap())
}

/// What `acquire` says to a request for `workspace` that does not wait.
async fn try_acquire(h: &Harness, name: &str, workspace: &str) -> AcquireReport {
    let mut request = acquire_request(
        name,
        AcquireHolder::Heartbeat { ttl: secs(600) },
        WaitMode::No,
    );
    request.workspace = Some(PathBuf::from(workspace));
    h.app.acquire(request).await.unwrap()
}

/// A manual lease of `name` in `workspace`, held on heartbeats for a long time.
async fn lease_in(h: &Harness, name: &str, workspace: &str) {
    let mut request = acquire_request(
        name,
        AcquireHolder::Heartbeat {
            ttl: secs(1_000_000),
        },
        WaitMode::No,
    );
    request.workspace = Some(PathBuf::from(workspace));
    let report = h.app.acquire(request).await.unwrap();
    assert!(
        matches!(report, AcquireReport::Granted { .. }),
        "{report:?}"
    );
}

/// A hold of `target` that a process of another lanectl keeps.
fn a_hold(target: &str, holder: ProcessIdentity, began: Timestamp, until: Timestamp) -> Cleaning {
    let mut queue = Queue::new(Vec::new(), Vec::new(), Vec::new()).unwrap();
    let decision = queue.hold_for_cleaning(
        WorkspaceGroup::alone(key(target)),
        OwnerName::new("lanectl-clean").unwrap(),
        holder,
        began,
        until,
    );
    match decision {
        HoldDecision::Held(cleaning) => cleaning,
        HoldDecision::InUse(why) => panic!("not held: {why:?}"),
    }
}

fn exits(pid: u32, code: i32) -> ChildScript {
    ChildScript::exits(pid, secs(0), code)
}

fn members(cleaning: &Cleaning) -> Vec<String> {
    cleaning
        .group()
        .members()
        .map(|member| member.as_str().to_owned())
        .collect()
}

// ── it runs when nothing builds and every known workspace is held ──────────

#[tokio::test]
async fn it_runs_when_nothing_builds_with_every_known_workspace_held_and_releases_them_after() {
    // Slots to spare, so that what keeps a job waiting is the hold and no slot.
    let h = harness_in(CleanMode::On, |args| {
        args.lanes.insert(
            lanectl_core::domain::ids::LaneName::new("local").unwrap(),
            lanectl_core::app::settings::PartialLane {
                kind: None,
                capacities: [(
                    lanectl_core::domain::ids::ResourceClass::builtin().unwrap(),
                    4,
                )]
                .into(),
                bursts: [].into(),
            },
        );
    });
    rested(&h, &[A, B]).await;
    h.cleaner
        .script_tool(ChildScript::exits(901, secs(5), 0).dies_on_signal(killed()));
    let held = Arc::new(Mutex::new(Vec::new()));

    let (report, ()) = tokio::join!(clean_all(&h), async {
        until("the program", || h.cleaner.tools_started().len() == 1).await;
        let holds = h.store.cleanings();
        assert_eq!(holds.len(), 1, "one hold, of every known workspace");
        assert_eq!(members(&holds[0]), [A, B]);
        assert_eq!(holds[0].holder().name().as_str(), "lanectl-clean");
        held.lock().unwrap().extend(holds);
        for workspace in [A, B] {
            let waits = try_acquire(&h, "latecomer", workspace).await;
            assert!(
                matches!(
                    waits,
                    AcquireReport::Busy {
                        ahead: 0,
                        reason: WaitReason::WorkspaceBeingCleaned
                    }
                ),
                "a job for {workspace} waits: {waits:?}"
            );
        }
        let elsewhere = try_acquire(&h, "elsewhere", "/work/other").await;
        assert!(
            matches!(elsewhere, AcquireReport::Granted { .. }),
            "a workspace nobody knew is not held back: {elsewhere:?}"
        );
        h.clock.advance(secs(5));
    });

    assert_eq!(report.end, CleanEnd::Finished);
    let sweep = the_sweep(&report);
    assert_eq!(sweep.name, caches());
    assert_eq!(
        sweep.action,
        SweepAction::Program {
            program: ToolProgram::new(PROGRAM).unwrap(),
            args: vec!["--all".to_owned()],
        }
    );
    assert_eq!(sweep.result, ran(ToolEnd::Exited(0)));
    let started = h.cleaner.tools_started();
    assert_eq!(started[0].command.program(), PROGRAM);
    assert_eq!(started[0].command.args(), ["--all"]);
    assert_eq!(
        started[0].location.as_path(),
        PathBuf::from(FREES),
        "it starts in the directory it frees space on"
    );
    assert_eq!(
        recorded(&h),
        [WatchEvent::SweepRan {
            at: h.clock.now(),
            name: caches(),
            path: SweepPath::Free,
            end: ToolEnd::Exited(0),
        }]
    );
    assert!(h.store.cleanings().is_empty(), "every hold was released");
    let after = try_acquire(&h, "after", A).await;
    assert!(
        matches!(after, AcquireReport::Granted { .. }),
        "the job gets its slot: {after:?}"
    );
}

#[tokio::test]
async fn the_holds_are_released_whatever_came_of_the_program() {
    let cases: [(Option<ChildScript>, Option<StartFailure>, ToolEnd); 3] = [
        (Some(exits(901, 3)), None, ToolEnd::Exited(3)),
        (
            None,
            Some(StartFailure::NotFound),
            ToolEnd::NotStarted(SpawnFailure::NotFound),
        ),
        (
            None,
            Some(StartFailure::DirectoryGone),
            ToolEnd::DirectoryGone,
        ),
    ];
    for (script, failure, end) in cases {
        let h = harness();
        rested(&h, &[A, B]).await;
        if let Some(script) = script {
            h.cleaner.script_tool(script);
        }
        if let Some(failure) = failure {
            h.cleaner.script_tool_failure(failure);
        }

        let report = clean_all(&h).await;

        assert_eq!(result_of(&report), ran(end), "{end:?}");
        assert!(h.store.cleanings().is_empty(), "{end:?}");
        assert_eq!(
            recorded(&h),
            [WatchEvent::SweepRan {
                at: h.clock.now(),
                name: caches(),
                path: SweepPath::Free,
                end
            }],
            "{end:?}"
        );
        assert_eq!(report.end, CleanEnd::Finished);
    }
}

#[tokio::test]
async fn with_no_known_workspace_there_is_nothing_to_hold_and_it_runs() {
    let h = harness();
    h.clock.advance(secs(10));
    h.clock.set_auto(false);
    h.cleaner.script_tool(exits(901, 0));
    let seen = Arc::new(Mutex::new(None));
    let (store, spy) = (h.store.clone(), seen.clone());
    h.processes.during_listing(2, move || {
        *spy.lock().unwrap() = Some(store.cleanings().len())
    });

    let report = clean_all(&h).await;

    assert!(report.workspaces.is_empty());
    assert_eq!(result_of(&report), ran(ToolEnd::Exited(0)));
    assert_eq!(*seen.lock().unwrap(), Some(0), "no hold was stored");
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn the_builds_are_looked_at_after_the_hold_is_taken_and_a_dry_run_stores_no_hold() {
    for (mode, held) in [(CleanMode::On, 1), (CleanMode::DryRun, 0)] {
        let h = harness_in(mode, |_| {});
        rested(&h, &[A]).await;
        h.cleaner.script_tool(exits(901, 0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (store, spy) = (h.store.clone(), seen.clone());
        // The first look of the run, the second look of the workspace, then the
        // look of the sweep.
        h.processes
            .during_listing(3, move || *spy.lock().unwrap() = store.cleanings());

        clean_all(&h).await;

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), held, "{mode:?}");
        if held == 1 {
            assert_eq!(members(&seen[0]), [A], "{mode:?}");
        }
        assert!(h.store.cleanings().is_empty(), "{mode:?}");
    }
}

// ── in order, and one that fails does not stop the next ────────────────────

#[tokio::test]
async fn sweeps_run_one_at_a_time_in_order_and_a_failure_does_not_stop_the_next() {
    let h = harness_in(CleanMode::On, |args| {
        args.cleanup.sweeps = Some(vec![
            sweep_named("first", &["--first"], None),
            sweep_named("second", &["--second"], None),
            sweep_named("third", &["--third"], None),
        ]);
    });
    rested(&h, &[A]).await;
    h.cleaner.script_tool_failure(StartFailure::NotFound);
    h.cleaner.script_tool(exits(902, 3));
    h.cleaner.script_tool(exits(903, 0));

    let report = clean_all(&h).await;

    let results: Vec<_> = report
        .sweeps
        .iter()
        .map(|sweep| (sweep.name.to_string(), args_of(sweep), sweep.result.clone()))
        .collect();
    assert_eq!(
        results,
        [
            (
                "first".to_owned(),
                vec!["--first".to_owned()],
                ran(ToolEnd::NotStarted(SpawnFailure::NotFound))
            ),
            (
                "second".to_owned(),
                vec!["--second".to_owned()],
                ran(ToolEnd::Exited(3))
            ),
            (
                "third".to_owned(),
                vec!["--third".to_owned()],
                ran(ToolEnd::Exited(0))
            ),
        ]
    );
    let args: Vec<_> = h
        .cleaner
        .tools_started()
        .iter()
        .map(|started| started.command.args().to_vec())
        .collect();
    assert_eq!(args.last().unwrap(), &["--third".to_owned()]);
    assert!(h.store.cleanings().is_empty());
}

// ── the mode ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn with_cleaning_off_it_is_reported_and_not_recorded_and_nothing_is_asked_or_held() {
    let h = harness_in(CleanMode::Off, |_| {});
    rested(&h, &[A]).await;
    h.cleaner.script_tool(exits(901, 0));
    let (listed, writes) = (h.processes.list_calls(), h.store.writes());

    let report = clean_all(&h).await;

    assert_eq!(result_of(&report), skipped(SweepSkip::ModeOff));
    assert_eq!(h.processes.list_calls(), listed, "no process was looked at");
    assert!(h.probe.volume_questions().is_empty());
    assert!(h.cleaner.tools_started().is_empty());
    assert!(
        recorded(&h).is_empty(),
        "a mode that is off is not recorded"
    );
    assert!(h.store.cleanings().is_empty());
    assert!(
        h.store.writes() <= writes + 1,
        "no transaction was made for the sweep or its hold"
    );
}

#[tokio::test]
async fn a_dry_run_says_it_would_run_with_the_decisions_of_a_real_run_and_starts_nothing() {
    for (mode, dry_run) in [(CleanMode::DryRun, false), (CleanMode::On, true)] {
        let h = harness_in(mode, |_| {});
        rested(&h, &[A, B]).await;
        h.cleaner.script_tool(exits(901, 0));

        let report = h
            .app
            .clean(CleanRequest {
                scope: CleanScope::All,
                dry_run,
                cancel: CleanCancel::never(),
                urgency: lanectl_core::domain::cleanup::Urgency::Routine,
            })
            .await
            .unwrap();

        assert_eq!(result_of(&report), SweepResult::WouldRun, "{mode:?}");
        assert_eq!(args_of(the_sweep(&report)), ["--all"]);
        assert!(h.cleaner.tools_started().is_empty(), "{mode:?}");
        assert!(h.store.cleanings().is_empty(), "{mode:?}");
        assert!(recorded(&h).is_empty(), "nothing ran: {mode:?}");
    }
}

#[tokio::test]
async fn a_dry_run_decides_as_a_real_run_does_when_a_build_runs_or_a_workspace_is_in_use() {
    for mode in [CleanMode::DryRun, CleanMode::On] {
        let h = harness_in(mode, |_| {});
        rested(&h, &[A]).await;
        lease_in(&h, "holder", B).await;
        let report = clean_all(&h).await;
        assert_eq!(
            result_of(&report),
            skipped(SweepSkip::InUse(InUse::Leased)),
            "{mode:?}"
        );

        let h = harness_in(mode, |_| {});
        rested(&h, &[A]).await;
        h.processes
            .set_listing(vec![mine(10, None, "cargo", &["build"])]);
        let report = clean_all(&h).await;
        assert_eq!(
            result_of(&report),
            skipped(SweepSkip::BuildsRunning(1)),
            "{mode:?}"
        );
        assert!(h.store.cleanings().is_empty(), "{mode:?}");
    }
}

// ── every known workspace must be held ─────────────────────────────────────

#[tokio::test]
async fn a_lease_in_any_known_workspace_stops_it_and_nothing_is_held() {
    for leased in [A, B] {
        let h = harness();
        rested(&h, &[A, B]).await;
        lease_in(&h, "holder", leased).await;
        h.cleaner.script_tool(exits(901, 0));

        let report = clean_all(&h).await;

        assert_eq!(
            result_of(&report),
            skipped(SweepSkip::InUse(InUse::Leased)),
            "{leased}"
        );
        assert!(h.cleaner.tools_started().is_empty(), "{leased}");
        assert!(h.store.cleanings().is_empty(), "nothing was held: {leased}");
        assert!(
            recorded_skip(&h, SweepSkip::InUse(InUse::Leased)),
            "it is recorded: {leased}"
        );
    }
}

#[tokio::test]
async fn a_job_that_waits_for_a_known_workspace_stops_it() {
    let h = harness();
    let holder = ProcessIdentity::new(777, EARLIER);
    h.processes.set_present(777, EARLIER);
    ran_in(&h, B, 4001).await;
    let now = h.clock.now();
    // A job for A waits because another cleaning holds A: no lease is needed.
    h.store
        .plant_cleaning(a_hold(A, holder, now, now.saturating_add(secs(100_000))));
    leave_waiting(&h, {
        let mut waiting = run_request("cargo", &["build"]);
        waiting.workspace = Some(PathBuf::from(A));
        waiting
    })
    .await;
    h.clock.advance(secs(10));
    h.clock.set_auto(false);

    let report = clean_all(&h).await;

    assert_eq!(
        result_of(&report),
        skipped(SweepSkip::InUse(InUse::Waiting))
    );
    assert!(h.cleaner.tools_started().is_empty());
    assert_eq!(h.store.cleanings().len(), 1, "only the hold that was there");
}

#[tokio::test]
async fn another_hold_that_shares_a_known_workspace_stops_it() {
    let h = harness();
    let holder = ProcessIdentity::new(777, EARLIER);
    h.processes.set_present(777, EARLIER);
    rested(&h, &[A, B]).await;
    let now = h.clock.now();
    h.store
        .plant_cleaning(a_hold(B, holder, now, now.saturating_add(secs(100_000))));

    let report = clean_all(&h).await;

    assert_eq!(
        result_of(&report),
        skipped(SweepSkip::InUse(InUse::AlreadyHeld))
    );
    assert!(h.cleaner.tools_started().is_empty());
    assert_eq!(h.store.cleanings().len(), 1, "only the hold that was there");
}

// ── no build may run anywhere ──────────────────────────────────────────────

#[tokio::test]
async fn a_build_stops_it_wherever_it_works_also_outside_every_known_workspace() {
    let h = harness();
    rested(&h, &[A, B]).await;
    h.processes
        .set_listing(vec![mine(10, None, "cargo", &["build"])]);
    h.processes.set_location(
        common::listing::identity(10),
        lanectl_core::domain::guard::Location::Outside,
    );
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert_eq!(result_of(&report), skipped(SweepSkip::BuildsRunning(1)));
    assert!(h.cleaner.tools_started().is_empty());
    assert!(h.store.cleanings().is_empty(), "the holds were released");
    assert!(recorded_skip(&h, SweepSkip::BuildsRunning(1)));
}

/// The cleaning that a critical alert of the disk asks for.
fn critical_request() -> CleanRequest {
    CleanRequest {
        urgency: lanectl_core::domain::cleanup::Urgency::Critical,
        ..request(CleanCancel::never())
    }
}

#[tokio::test]
async fn a_critical_cleaning_runs_the_sweep_while_a_build_runs() {
    let h = harness();
    rested(&h, &[A, B]).await;
    h.processes
        .set_listing(vec![mine(10, None, "cargo", &["build"])]);
    h.processes.set_location(
        common::listing::identity(10),
        lanectl_core::domain::guard::Location::Outside,
    );
    h.cleaner.script_tool(exits(901, 0));

    let report = h.app.clean(critical_request()).await.unwrap();

    assert_eq!(
        result_of(&report),
        ran(ToolEnd::Exited(0)),
        "the build is not asked about"
    );
    assert_eq!(h.cleaner.tools_started().len(), 1);
    assert!(h.store.cleanings().is_empty(), "the holds were released");
}

#[tokio::test]
async fn a_critical_cleaning_holds_the_idle_workspaces_and_goes_on_around_the_one_in_use() {
    let h = harness();
    rested(&h, &[A, B]).await;
    lease_in(&h, "holder", A).await;
    h.cleaner
        .script_tool(ChildScript::exits(901, secs(5), 0).dies_on_signal(killed()));

    let (report, ()) = tokio::join!(h.app.clean(critical_request()), async {
        until("the program", || h.cleaner.tools_started().len() == 1).await;
        let holds = h.store.cleanings();
        assert_eq!(holds.len(), 1, "one hold");
        assert_eq!(members(&holds[0]), [B], "the workspace in use is not held");
        h.clock.advance(secs(5));
    });
    let report = report.unwrap();

    assert_eq!(result_of(&report), ran(ToolEnd::Exited(0)));
    assert!(h.store.cleanings().is_empty(), "every hold was released");
}

#[tokio::test]
async fn a_routine_cleaning_is_still_stopped_by_the_lease_the_critical_one_goes_around() {
    let h = harness();
    rested(&h, &[A, B]).await;
    lease_in(&h, "holder", A).await;
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert_eq!(result_of(&report), skipped(SweepSkip::InUse(InUse::Leased)));
    assert!(h.cleaner.tools_started().is_empty());
}

#[tokio::test]
async fn it_waits_only_for_the_recipes_it_names_and_for_every_recipe_when_it_names_none() {
    let cargo_build = || vec![mine(10, None, "cargo", &["build"])];
    for (blocked_by, runs) in [
        (None, false),
        (Some(&["cargo"][..]), false),
        (Some(&["gradle", "cargo"][..]), false),
        (Some(&["gradle"][..]), true),
    ] {
        let h = harness_in(CleanMode::On, |args| {
            args.cleanup.sweeps = Some(vec![sweep_named("caches", &["--all"], blocked_by)]);
        });
        rested(&h, &[A]).await;
        h.processes.set_listing(cargo_build());
        h.cleaner.script_tool(exits(901, 0));

        let report = clean_all(&h).await;

        let expected = if runs {
            ran(ToolEnd::Exited(0))
        } else {
            skipped(SweepSkip::BuildsRunning(1))
        };
        assert_eq!(result_of(&report), expected, "{blocked_by:?}");
        assert!(h.store.cleanings().is_empty(), "{blocked_by:?}");
    }
}

#[tokio::test]
async fn a_build_daemon_does_not_stop_it() {
    let h = harness();
    rested(&h, &[A]).await;
    h.processes.set_listing(vec![mine(
        10,
        None,
        "java",
        &["org.gradle.launcher.daemon.bootstrap.GradleDaemon"],
    )]);
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert_eq!(result_of(&report), ran(ToolEnd::Exited(0)));
}

#[tokio::test]
async fn a_build_the_guard_leaves_alone_stops_it_whatever_recipes_it_names() {
    let h = harness_in(CleanMode::On, |args| {
        args.cleanup.sweeps = Some(vec![sweep_named("caches", &["--all"], Some(&["gradle"]))]);
    });
    rested(&h, &[A]).await;
    h.processes.set_listing(vec![
        mine(10, None, "rust-analyzer", &[]),
        mine(11, Some(10), "cargo", &["build"]),
    ]);
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert_eq!(
        result_of(&report),
        skipped(SweepSkip::BuildsRunning(1)),
        "a build below the language server has no recipe to leave out"
    );
    assert!(h.cleaner.tools_started().is_empty());
}

#[tokio::test]
async fn what_runs_below_the_process_lanectl_runs_as_is_not_a_build_it_waits_for() {
    let h = harness();
    rested(&h, &[A]).await;
    // Lanectl is process 100 in the scripted table.
    h.processes.set_listing(vec![
        mine(100, None, "lanectl", &["clean"]),
        mine(101, Some(100), "cargo", &["build"]),
    ]);
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert_eq!(result_of(&report), ran(ToolEnd::Exited(0)));
}

#[tokio::test]
async fn a_process_that_cannot_be_read_stops_it_after_the_look_was_made_again_twice() {
    let h = harness();
    rested_on_a_clock_that_sleeps(&h, &[]).await;
    h.processes
        .set_listing(vec![unreadable_named(10, None, "rustc")]);
    h.cleaner.script_tool(exits(901, 0));
    let (listed, slept) = (h.processes.list_calls(), h.clock.sleeps().len());

    let report = clean_all(&h).await;

    let why = unknown_by(&[(10, "rustc")]);
    assert_eq!(result_of(&report), skipped(why.clone()));
    // The first look of the run, then the sweep's look and the two made again.
    assert_eq!(h.processes.list_calls() - listed, 4);
    assert_eq!(h.clock.sleeps().len() - slept, 2);
    assert!(h.cleaner.tools_started().is_empty());
    assert!(recorded_skip(&h, why));
}

#[tokio::test]
async fn the_doubt_that_is_left_is_the_one_of_the_last_look() {
    let h = harness();
    rested_on_a_clock_that_sleeps(&h, &[]).await;
    // The first look of the run, then the sweep's look and the two made again.
    h.processes.script_listings(vec![
        Vec::new(),
        vec![unreadable(10, None)],
        vec![unreadable(10, None)],
        vec![unreadable(11, None)],
    ]);
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert_eq!(
        result_of(&report),
        skipped(unknown_by(&[(11, "")])),
        "the last look, not the first"
    );
}

#[tokio::test]
async fn a_process_that_could_not_be_read_for_a_moment_does_not_stop_it() {
    let h = harness();
    rested_on_a_clock_that_sleeps(&h, &[]).await;
    h.processes
        .script_listings(vec![Vec::new(), vec![unreadable(10, None)], Vec::new()]);
    h.cleaner.script_tool(exits(901, 0));
    let listed = h.processes.list_calls();

    let report = clean_all(&h).await;

    assert_eq!(result_of(&report), ran(ToolEnd::Exited(0)));
    assert_eq!(h.processes.list_calls() - listed, 3);
}

#[tokio::test]
async fn a_table_that_cannot_be_listed_is_not_taken_for_no_build() {
    let h = harness();
    rested_on_a_clock_that_sleeps(&h, &[]).await;
    h.processes.fail_listing();
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert_eq!(result_of(&report), skipped(unknown_by_listing()));
    assert!(h.cleaner.tools_started().is_empty());
    assert!(recorded_skip(&h, unknown_by_listing()));
}

#[tokio::test]
async fn a_keep_of_a_workspace_that_stands_apart_from_what_it_frees_does_not_stop_it() {
    let h = harness_in(CleanMode::On, |args| {
        args.cleanup.keep = Some(vec![PathBuf::from(A)]);
    });
    rested(&h, &[A, B]).await;
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert!(
        report
            .workspaces
            .iter()
            .any(|entry| entry.workspace == key(A) && !entry.kept.is_empty()),
        "the workspace is kept: {report:?}"
    );
    assert_eq!(result_of(&report), ran(ToolEnd::Exited(0)));
}

#[tokio::test]
async fn a_keep_that_covers_or_lies_inside_what_it_frees_stops_it_before_anything_is_held() {
    for (relation, why) in [
        (
            KeepRelation::Covers,
            KeptWhole::Covers(KeepRef::Settings(KeepPath::new(FREES).unwrap())),
        ),
        (
            KeepRelation::Inside,
            KeptWhole::Inside(KeepRefs::one(KeepRef::Settings(
                KeepPath::new(FREES).unwrap(),
            ))),
        ),
        (
            KeepRelation::Unknown,
            KeptWhole::Unknown(KeepRef::Settings(KeepPath::new(FREES).unwrap())),
        ),
    ] {
        let h = harness_in(CleanMode::On, |args| {
            args.cleanup.keep = Some(vec![PathBuf::from(FREES)]);
        });
        rested(&h, &[A]).await;
        h.ledger.plant_keep_relation(FREES, FREES, relation);
        h.cleaner.script_tool(exits(901, 0));

        let report = clean_all(&h).await;

        let skip = SweepSkip::Kept(why);
        assert_eq!(result_of(&report), skipped(skip.clone()), "{relation:?}");
        assert!(h.cleaner.tools_started().is_empty(), "{relation:?}");
        assert!(
            h.store.cleanings().is_empty(),
            "nothing stays held: {relation:?}"
        );
        assert!(
            h.ledger
                .keep_questions()
                .iter()
                .any(|(root, keeps)| root == FREES && keeps == &[FREES.to_owned()]),
            "the keeps were asked of what it frees: {relation:?}"
        );
        assert!(recorded_skip(&h, skip), "{relation:?}");
    }
}

// ── the roots ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_directory_under_a_root_that_could_not_be_read_stops_it_before_anything_is_asked() {
    let h = harness_in(CleanMode::On, |args| {
        args.cleanup.roots = Some(vec![PathBuf::from("/work")]);
    });
    rested(&h, &[A]).await;
    h.workspaces.plant_discovery(&[], &["/work/secret"]);
    h.cleaner.script_tool(exits(901, 0));
    let (listed, writes) = (h.processes.list_calls(), h.store.writes());

    let report = clean_all(&h).await;

    assert!(!report.unreadable.is_empty());
    assert_eq!(result_of(&report), skipped(SweepSkip::DiscoveryIncomplete));
    assert!(h.cleaner.tools_started().is_empty());
    assert!(h.store.cleanings().is_empty());
    assert!(recorded_skip(&h, SweepSkip::DiscoveryIncomplete));
    // The workspace was looked at (twice, as a candidate is) and no more.
    assert!(
        h.processes.list_calls() - listed <= 2,
        "the sweep looked at no process"
    );
    assert!(h.store.writes() > writes);
}

// ── the volume of a disk alert ─────────────────────────────────────────────

#[tokio::test]
async fn under_a_disk_alert_it_runs_only_when_the_directory_it_frees_is_on_that_volume() {
    let cases = [
        (Some(VolumeAnswer::Same), ran(ToolEnd::Exited(0))),
        (Some(VolumeAnswer::Other), skipped(SweepSkip::OtherVolume)),
        (
            Some(VolumeAnswer::Unknown),
            skipped(SweepSkip::VolumeUnknown),
        ),
        (None, skipped(SweepSkip::VolumeUnknown)),
    ];
    for (answer, expected) in cases {
        let h = harness();
        rested(&h, &[A, B]).await;
        for workspace in [A, B] {
            h.probe.set_volume_of(workspace, VolumeAnswer::Same);
        }
        if let Some(answer) = answer {
            h.probe.set_volume_of(FREES, answer);
        }
        h.cleaner.script_tool(exits(901, 0));

        let report = h
            .app
            .clean(CleanRequest {
                scope: volume_scope(),
                dry_run: false,
                cancel: CleanCancel::never(),
                urgency: lanectl_core::domain::cleanup::Urgency::Routine,
            })
            .await
            .unwrap();

        assert_eq!(result_of(&report), expected, "{answer:?}");
        assert!(
            h.probe
                .volume_questions()
                .contains(&(key(FREES), VolumeName::new("/").unwrap())),
            "{answer:?}"
        );
        assert_eq!(
            h.cleaner.tools_started().len(),
            usize::from(answer == Some(VolumeAnswer::Same))
        );
        assert!(h.store.cleanings().is_empty(), "{answer:?}");
    }
}

#[tokio::test]
async fn a_cleaning_that_a_person_asks_for_covers_every_volume_and_asks_none() {
    let h = harness();
    rested(&h, &[A]).await;
    h.probe.set_volume_of(FREES, VolumeAnswer::Other);
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert_eq!(result_of(&report), ran(ToolEnd::Exited(0)));
    assert!(
        h.probe.volume_questions().is_empty(),
        "a scope over every workspace asks which volume nothing is on"
    );
}

#[tokio::test]
async fn what_the_mode_or_a_root_rules_out_is_decided_before_the_volume_is_asked() {
    let h = harness_in(CleanMode::Off, |_| {});
    rested(&h, &[A]).await;
    let report = h
        .app
        .clean(CleanRequest {
            scope: volume_scope(),
            dry_run: false,
            cancel: CleanCancel::never(),
            urgency: lanectl_core::domain::cleanup::Urgency::Routine,
        })
        .await
        .unwrap();
    assert_eq!(result_of(&report), skipped(SweepSkip::ModeOff));
    assert!(h.probe.volume_questions().is_empty());

    let h = harness_in(CleanMode::On, |args| {
        args.cleanup.roots = Some(vec![PathBuf::from("/work")]);
    });
    rested(&h, &[A]).await;
    h.workspaces.plant_discovery(&[], &["/work/secret"]);
    let report = h
        .app
        .clean(CleanRequest {
            scope: volume_scope(),
            dry_run: false,
            cancel: CleanCancel::never(),
            urgency: lanectl_core::domain::cleanup::Urgency::Routine,
        })
        .await
        .unwrap();
    assert_eq!(result_of(&report), skipped(SweepSkip::DiscoveryIncomplete));
    assert!(
        !h.probe
            .volume_questions()
            .iter()
            .any(|(asked, _)| *asked == key(FREES)),
        "the volume of the directory was not asked"
    );
}

// ── the budget and the cancel ──────────────────────────────────────────────

#[tokio::test]
async fn a_program_that_outlasts_its_budget_is_asked_to_end_and_the_holds_are_released() {
    let h = harness_in(CleanMode::On, |args| {
        args.cleanup.sweep_budget = Some(secs(10));
    });
    rested(&h, &[A, B]).await;
    h.cleaner
        .script_tool(ChildScript::exits(901, secs(1000), 0).dies_on_signal(killed()));

    let (report, ()) = tokio::join!(clean_all(&h), async {
        until("the program", || !h.cleaner.tool_children().is_empty()).await;
        assert_eq!(h.store.cleanings().len(), 1, "it runs under the hold");
        h.clock.advance(secs(10));
    });

    assert_eq!(result_of(&report), ran(ToolEnd::Stopped(StopCause::Budget)));
    assert_eq!(report.end, CleanEnd::Finished, "the run was not cancelled");
    let child = &h.cleaner.tool_children()[0];
    assert_eq!(child.signals().len(), 1, "it was asked to end once");
    assert_eq!(child.killed_at(), None);
    assert!(h.store.cleanings().is_empty(), "every hold was released");
    assert_eq!(
        recorded(&h),
        [WatchEvent::SweepRan {
            at: h.clock.now(),
            name: caches(),
            path: SweepPath::Free,
            end: ToolEnd::Stopped(StopCause::Budget),
        }]
    );
}

#[tokio::test]
async fn a_program_that_ignores_the_request_is_killed_after_the_grace_period() {
    let h = harness_in(CleanMode::On, |args| {
        args.cleanup.sweep_budget = Some(secs(10));
    });
    rested(&h, &[A]).await;
    h.cleaner
        .script_tool(ChildScript::exits(901, secs(1000), 0));

    let (report, ()) = tokio::join!(clean_all(&h), async {
        until("the program", || !h.cleaner.tool_children().is_empty()).await;
        h.clock.advance(secs(10));
        let child = h.cleaner.tool_children()[0].clone();
        until("the request to end", || !child.signals().is_empty()).await;
        assert_eq!(child.killed_at(), None, "the grace period has not passed");
        h.clock.advance(GRACE);
    });

    assert_eq!(result_of(&report), ran(ToolEnd::Stopped(StopCause::Budget)));
    assert!(h.cleaner.tool_children()[0].killed_at().is_some());
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_cancel_stops_the_program_closes_the_run_and_releases_the_holds() {
    let h = harness_in(CleanMode::On, |args| {
        args.cleanup.sweeps = Some(vec![
            sweep_named("first", &[], None),
            sweep_named("second", &[], None),
        ]);
    });
    rested(&h, &[A, B]).await;
    h.cleaner
        .script_tool(ChildScript::exits(901, secs(1000), 0).dies_on_signal(killed()));
    let (switch, cancel) = CleanCancel::new();

    let (report, ()) = tokio::join!(
        async { h.app.clean(request(cancel)).await.unwrap() },
        async {
            until("the program", || !h.cleaner.tool_children().is_empty()).await;
            assert_eq!(h.store.cleanings().len(), 1);
            switch.raise();
        }
    );

    assert_eq!(report.end, CleanEnd::Cancelled);
    assert_eq!(report.sweeps.len(), 1, "the sweep after it was not started");
    assert_eq!(
        report.sweeps[0].result,
        ran(ToolEnd::Stopped(StopCause::Cancelled))
    );
    assert_eq!(h.cleaner.tools_started().len(), 1);
    assert!(h.store.cleanings().is_empty(), "every hold was released");
}

#[tokio::test]
async fn a_run_that_was_cancelled_before_the_sweeps_starts_none() {
    let h = harness();
    rested(&h, &[A]).await;
    h.cleaner.script_tool(exits(901, 0));
    let (switch, cancel) = CleanCancel::new();
    switch.raise();

    let report = h.app.clean(request(cancel)).await.unwrap();

    assert_eq!(report.end, CleanEnd::Cancelled);
    assert!(report.sweeps.is_empty());
    assert!(h.cleaner.tools_started().is_empty());
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_cancel_raised_while_the_builds_are_looked_at_means_the_program_is_not_started() {
    let h = harness_in(CleanMode::On, |args| {
        args.cleanup.sweeps = Some(vec![
            sweep_named("first", &[], None),
            sweep_named("second", &[], None),
        ]);
    });
    rested(&h, &[A]).await;
    h.cleaner.script_tool(exits(901, 0));
    let (switch, cancel) = CleanCancel::new();
    // One listing was already read by the run that used the workspace. Then:
    // the first look of the cleaning, the second look of the workspace, then
    // the look of the first sweep.
    h.processes.during_listing(4, move || switch.raise());

    let report = h.app.clean(request(cancel)).await.unwrap();

    assert_eq!(report.end, CleanEnd::Cancelled);
    assert_eq!(report.sweeps.len(), 1, "the second sweep was not started");
    assert_eq!(
        report.sweeps[0].result,
        skipped(SweepSkip::Stopped(StopCause::Cancelled))
    );
    assert!(h.cleaner.tools_started().is_empty());
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    assert!(
        recorded(&h).iter().any(|event| matches!(
            event,
            WatchEvent::SweepSkipped {
                why: SkipRecord::Known(SweepSkip::Stopped(StopCause::Cancelled)),
                ..
            }
        )),
        "it is recorded"
    );
}

#[tokio::test]
async fn a_budget_that_ran_out_while_the_builds_were_looked_at_means_the_program_is_not_started() {
    let h = harness_in(CleanMode::On, |args| {
        args.cleanup.sweep_budget = Some(secs(10));
    });
    rested(&h, &[A]).await;
    h.cleaner.script_tool(exits(901, 0));
    let clock = h.clock.clone();
    // The run that used the workspace read one listing; the look of the sweep
    // is the fourth.
    h.processes
        .during_listing(4, move || clock.advance(secs(10)));

    let report = clean_all(&h).await;

    assert_eq!(
        result_of(&report),
        skipped(SweepSkip::Stopped(StopCause::Budget))
    );
    assert_eq!(report.end, CleanEnd::Finished);
    assert!(h.cleaner.tools_started().is_empty());
    assert!(h.store.cleanings().is_empty());
}

// ── a disk alert goes through the same code ────────────────────────────────

#[tokio::test]
async fn a_disk_alerts_cleaning_runs_the_sweep_over_the_volume_that_ran_short() {
    use lanectl_core::domain::guard::GuardMode;
    use lanectl_core::domain::job::Signal;
    let h = harness_in(CleanMode::On, |args| {
        args.timing.daemon_tick = Some(secs(10));
        args.guard.mode = Some(GuardMode::Off);
        args.cleanup.max_hold = Some(secs(900));
        args.health.disk = Some(PartialDisk {
            path: Some(PathBuf::from("/data")),
            below: Some(Bytes::new(10 * GIB)),
            recover_above: Some(Bytes::new(12 * GIB)),
            hold: Some(secs(0)),
            on_alert: Some(vec![Conditioned::always(DiskReaction::Clean)]),
            critical: None,
        });
    });
    ran_in(&h, A, 4001).await;
    h.clock.advance(secs(10));
    h.clock.set_auto(false);
    h.probe.set_disk_free(GIB);
    h.probe.set_volume_of(A, VolumeAnswer::Same);
    h.probe.set_volume_of(FREES, VolumeAnswer::Same);
    h.cleaner
        .script_tool(ChildScript::exits(901, secs(1000), 0).dies_on_signal(killed()));
    let driver = async {
        until("the program", || !h.cleaner.tool_children().is_empty()).await;
        assert_eq!(h.store.cleanings().len(), 1, "it runs under the hold");
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), lanectl_core::app::DaemonEnd::Finished);
    assert_eq!(
        h.cleaner.tools_started()[0].command.program(),
        PROGRAM,
        "the program the sweep names"
    );
    assert!(
        h.probe
            .volume_questions()
            .contains(&(key(FREES), VolumeName::new("/").unwrap())),
        "the volume of the alert was asked of the directory it frees space on"
    );
    assert_eq!(
        recorded(&h)
            .iter()
            .filter(|event| matches!(
                event,
                WatchEvent::SweepRan {
                    end: ToolEnd::Stopped(StopCause::Cancelled),
                    ..
                }
            ))
            .count(),
        1
    );
    assert!(h.store.cleanings().is_empty(), "the cleaning closed itself");
}
