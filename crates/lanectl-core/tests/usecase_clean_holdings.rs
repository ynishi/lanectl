//! `clean` with a ledger: a cache and a container store are reclaimed only when
//! `plan_reclaim` says so, through the sweep they name and the gates of every
//! sweep (the builds, the volume of a disk alert, the mode), recorded under
//! their holding; a doubt keeps them; the sweeps no holding names run as they
//! always did, and a sweep a holding names does not run twice.
//!
//! The disk, the engine, the programs and the processes are all scripted; no
//! file system is touched and no process is started.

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

use common::holding::GIB;
use common::listing::mine;
use common::{ChildScript, Harness, START, secs, settings};
use lanectl_core::app::settings::{PartialHolding, PartialSettings, PartialSweep};
use lanectl_core::app::{CleanCancel, CleanReport, CleanRequest};
use lanectl_core::domain::cleanup::{
    CleanMode, CleanScope, KeepPath, KeepRef, KeepRelation, SweepAction, SweepResult, SweepSkip,
    ToolEnd, VolumeAnswer,
};
use lanectl_core::domain::health::{
    Alarm, Bytes, Conditioned, DiskReaction, DiskSlot, GaugeId, Level, Reaction, ReactionOrder,
    VolumeName,
};
use lanectl_core::domain::holding::{
    Action, CapParts, ContainerVolume, FactKind, HoldingKind, KeepWhy, ReclaimDecision, WhenParts,
};
use lanectl_core::domain::ids::{HoldingName, SweepName};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::watch::{SweepPath, WatchEvent};

const PROGRAM: &str = "/opt/tools/bin/free-caches";
const FREES: &str = "/work";
const CACHE_ROOT: &str = "/cache/gradle";
const STORE_ROOT: &str = "/docker/data";
const TRANSCRIPT_ROOT: &str = "/home/.claude";
const DOCKER: &str = "/usr/local/bin/docker";
const DAY: i64 = 86_400;

fn sweep_of(name: &str, args: &[&str]) -> PartialSweep {
    PartialSweep {
        name: SweepName::new(name).unwrap(),
        program: Some(PathBuf::from(PROGRAM)),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        frees: PathBuf::from(FREES),
        blocked_by: None,
        remove: None,
        empty: None,
    }
}

/// The sweep of the cache: a program as it is written.
fn cache_sweep() -> PartialSweep {
    sweep_of("gradle-caches", &["--all"])
}

/// The sweep of the container store: it runs once for each volume.
fn volume_sweep() -> PartialSweep {
    sweep_of("docker-volumes", &["volume", "rm", "{volume}"])
}

/// A sweep no holding names.
fn free_sweep() -> PartialSweep {
    sweep_of("free-others", &["--other"])
}

fn holding(name: &str, kind: HoldingKind, root: &str) -> PartialHolding {
    PartialHolding {
        name: HoldingName::new(name).unwrap(),
        kind,
        root: PathBuf::from(root),
        owner: None,
        grace: None,
        warn_above: None,
        when: None,
        sweep: None,
        engine: None,
        volumes: None,
    }
}

/// A cache that is reclaimed above 15 GiB, through `gradle-caches`.
fn cache() -> PartialHolding {
    PartialHolding {
        sweep: Some(SweepName::new("gradle-caches").unwrap()),
        when: Some(WhenParts::Above(CapParts {
            high: Bytes::new(15 * GIB),
            low: Bytes::new(8 * GIB),
        })),
        ..holding("gradle-cache", HoldingKind::Cache, CACHE_ROOT)
    }
}

/// A container store of the volumes `a` and `b`, reclaimed once a day has
/// passed since anything was written, through `docker-volumes`.
fn store() -> PartialHolding {
    PartialHolding {
        sweep: Some(SweepName::new("docker-volumes").unwrap()),
        when: Some(WhenParts::IdleFor(secs(DAY.unsigned_abs()))),
        engine: Some(PathBuf::from(DOCKER)),
        volumes: Some(vec![volume("a"), volume("b")]),
        ..holding("docker", HoldingKind::ContainerStore, STORE_ROOT)
    }
}

/// The transcripts of an agent, which are only warned about.
fn transcripts() -> PartialHolding {
    PartialHolding {
        warn_above: Some(CapParts {
            high: Bytes::new(30 * GIB),
            low: Bytes::new(20 * GIB),
        }),
        ..holding("claude", HoldingKind::Transcript, TRANSCRIPT_ROOT)
    }
}

fn volume(raw: &str) -> ContainerVolume {
    ContainerVolume::new(raw).unwrap()
}

/// A process in this mode with these holdings and sweeps, and these edits. No
/// workspace is known, so the sweeps have nothing to hold; the clock moves only
/// when the test moves it.
fn harness_in(
    mode: CleanMode,
    holdings: Vec<PartialHolding>,
    sweeps: Vec<PartialSweep>,
    edit: impl FnOnce(&mut PartialSettings),
) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(mode);
        args.cleanup.idle_after = Some(secs(0));
        args.cleanup.sweeps = Some(sweeps);
        args.holdings = Some(holdings);
        edit(args);
    }));
    h.clock.advance(secs(10));
    h.clock.set_auto(false);
    h
}

fn harness(holdings: Vec<PartialHolding>, sweeps: Vec<PartialSweep>) -> Harness {
    harness_in(CleanMode::On, holdings, sweeps, |_| {})
}

fn exits(pid: u32) -> ChildScript {
    ChildScript::exits(pid, secs(0), 0)
}

async fn clean_scope(h: &Harness, scope: CleanScope, dry_run: bool) -> CleanReport {
    h.app
        .clean(CleanRequest {
            scope,
            dry_run,
            cancel: CleanCancel::never(),
            urgency: lanectl_core::domain::cleanup::Urgency::Routine,
        })
        .await
        .unwrap()
}

async fn clean_all(h: &Harness) -> CleanReport {
    clean_scope(h, CleanScope::All, false).await
}

/// The scope of a disk alert on `/`: the only way to make one.
fn volume_scope() -> CleanScope {
    let order = ReactionOrder::Disk {
        alarm: Alarm {
            gauge: GaugeId::Disk(DiskSlot::Main),
            level: Level::Warning,
        },
        volume: VolumeName::new("/").unwrap(),
        since: Timestamp::from_micros(0),
        reactions: vec![Conditioned::always(DiskReaction::Clean)],
    };
    match order.reactions().into_iter().next().map(|step| step.what) {
        Some(Reaction::Clean(scope)) => scope,
        other => panic!("no cleaning in the order: {other:?}"),
    }
}

/// A moment this many days before the clock began.
fn days_ago(days: i64) -> Timestamp {
    Timestamp::from_micros(START.as_micros() - days * DAY * 1_000_000)
}

/// What the record says of sweeps.
fn sweep_events(h: &Harness) -> Vec<WatchEvent> {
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

/// The sweeps recorded as run, with the name and the path of each.
fn ran(h: &Harness) -> Vec<(String, SweepPath)> {
    sweep_events(h)
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::SweepRan { name, path, .. } => Some((name.to_string(), path)),
            _ => None,
        })
        .collect()
}

/// The arguments of every program started, in order.
fn started_args(h: &Harness) -> Vec<Vec<String>> {
    h.cleaner
        .tools_started()
        .iter()
        .map(|started| started.command.args().to_vec())
        .collect()
}

fn of_holding(name: &str) -> SweepPath {
    SweepPath::Holding(HoldingName::new(name).unwrap())
}

// ── a cache ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_cache_over_its_cap_is_reclaimed_through_its_sweep_and_recorded_under_its_holding() {
    let h = harness(vec![cache()], vec![cache_sweep(), free_sweep()]);
    h.ledger.set_size(CACHE_ROOT, 16 * GIB);
    h.cleaner.script_tool(exits(901));
    h.cleaner.script_tool(exits(902));

    let report = clean_all(&h).await;

    assert_eq!(report.holdings.len(), 1);
    let run = &report.holdings[0];
    assert_eq!(run.holding.as_str(), "gradle-cache");
    assert_eq!(
        run.decision,
        ReclaimDecision::Reclaim(Action::Sweep(SweepName::new("gradle-caches").unwrap()))
    );
    assert_eq!(run.swept.len(), 1);
    assert_eq!(run.swept[0].result, SweepResult::Ran(ToolEnd::Exited(0)));
    assert!(
        matches!(&run.swept[0].action, SweepAction::Program { args, .. } if args == &["--all"]),
        "{:?}",
        run.swept[0].action
    );
    // The holding's sweep ran once, by its holding; the free one by the cleanup.
    assert_eq!(started_args(&h), [vec!["--all"], vec!["--other"]]);
    assert_eq!(
        ran(&h),
        [
            ("gradle-caches".to_owned(), of_holding("gradle-cache")),
            ("free-others".to_owned(), SweepPath::Free),
        ]
    );
    let free: Vec<&str> = report
        .sweeps
        .iter()
        .map(|sweep| sweep.name.as_str())
        .collect();
    assert_eq!(
        free,
        ["free-others"],
        "a holding's sweep is not a free sweep"
    );
    // Only what the plan needs was read.
    assert_eq!(h.ledger.measured(), [CACHE_ROOT]);
    assert!(h.ledger.last_written_asked().is_empty());
    assert_eq!(h.engine.calls(), 0);
}

#[tokio::test]
async fn a_cache_under_its_cap_is_kept_and_its_sweep_is_not_run_by_the_free_ones_either() {
    let h = harness(vec![cache()], vec![cache_sweep(), free_sweep()]);
    h.ledger.set_size(CACHE_ROOT, 10 * GIB);
    h.cleaner.script_tool(exits(901));

    let report = clean_all(&h).await;

    assert_eq!(
        report.holdings[0].decision,
        ReclaimDecision::Keep(KeepWhy::UnderCap {
            size: Bytes::new(10 * GIB),
            high: Bytes::new(15 * GIB)
        })
    );
    assert!(report.holdings[0].swept.is_empty());
    assert_eq!(
        started_args(&h),
        [vec!["--other"]],
        "only the free sweep ran"
    );
    assert_eq!(ran(&h), [("free-others".to_owned(), SweepPath::Free)]);
}

#[tokio::test]
async fn a_build_that_runs_stops_the_sweep_of_a_holding_as_it_stops_any_sweep() {
    let h = harness(vec![cache()], vec![cache_sweep()]);
    h.ledger.set_size(CACHE_ROOT, 16 * GIB);
    h.processes
        .set_listing(vec![mine(10, None, "cargo", &["build"])]);
    h.cleaner.script_tool(exits(901));

    let report = clean_all(&h).await;

    let run = &report.holdings[0];
    assert!(matches!(run.decision, ReclaimDecision::Reclaim(_)));
    assert_eq!(
        run.swept[0].result,
        SweepResult::Skipped(SweepSkip::BuildsRunning(1))
    );
    assert!(h.cleaner.tools_started().is_empty());
    assert!(matches!(
        sweep_events(&h).as_slice(),
        [WatchEvent::SweepSkipped { name, path, .. }]
            if name.as_str() == "gradle-caches" && *path == of_holding("gradle-cache")
    ));
}

#[tokio::test]
async fn a_keep_over_the_root_keeps_the_cache_and_the_program_is_not_run() {
    let h = harness_in(CleanMode::On, vec![cache()], vec![cache_sweep()], |args| {
        args.cleanup.keep = Some(vec![PathBuf::from("/cache")])
    });
    h.ledger.set_size(CACHE_ROOT, 16 * GIB);
    h.ledger
        .plant_keep_relation(CACHE_ROOT, "/cache", KeepRelation::Covers);
    h.cleaner.script_tool(exits(901));

    let report = clean_all(&h).await;

    assert_eq!(
        report.holdings[0].decision,
        ReclaimDecision::Keep(KeepWhy::Kept(KeepRef::Settings(
            KeepPath::new("/cache").unwrap()
        )))
    );
    assert!(report.holdings[0].swept.is_empty());
    assert!(h.cleaner.tools_started().is_empty());
    assert!(sweep_events(&h).is_empty());
}

#[tokio::test]
async fn a_size_that_cannot_be_read_keeps_the_cache() {
    let h = harness(vec![cache()], vec![cache_sweep()]);
    h.ledger.fail_size(CACHE_ROOT);
    h.cleaner.script_tool(exits(901));

    let report = clean_all(&h).await;

    assert_eq!(
        report.holdings[0].decision,
        ReclaimDecision::Keep(KeepWhy::Unreadable(FactKind::Size))
    );
    assert!(h.cleaner.tools_started().is_empty());
}

// ── a container store ──────────────────────────────────────────────────────

#[tokio::test]
async fn a_container_store_runs_its_sweep_once_for_each_volume_with_the_marker_replaced() {
    let h = harness(vec![store()], vec![volume_sweep()]);
    h.ledger.set_last_written(STORE_ROOT, days_ago(2));
    h.engine.set_idle();
    h.cleaner.script_tool(exits(901));
    h.cleaner.script_tool(exits(902));

    let report = clean_all(&h).await;

    let ReclaimDecision::Reclaim(Action::SweepVolumes {
        volumes, held_back, ..
    }) = &report.holdings[0].decision
    else {
        panic!("not reclaimed: {:?}", report.holdings[0].decision);
    };
    assert_eq!(volumes.as_slice(), [volume("a"), volume("b")]);
    assert!(held_back.is_empty());
    assert_eq!(
        started_args(&h),
        [vec!["volume", "rm", "a"], vec!["volume", "rm", "b"]]
    );
    assert!(
        started_args(&h)
            .iter()
            .flatten()
            .all(|arg| !arg.contains("{volume}")),
        "no marker is left in what ran"
    );
    assert_eq!(
        ran(&h),
        [
            ("docker-volumes".to_owned(), of_holding("docker")),
            ("docker-volumes".to_owned(), of_holding("docker")),
        ]
    );
    assert_eq!(report.holdings[0].swept.len(), 2);
    assert!(
        report.sweeps.is_empty(),
        "a sweep of a holding is never free"
    );
    assert_eq!(
        h.engine.asked(),
        [(DOCKER.to_owned(), vec!["a".to_owned(), "b".to_owned()])]
    );
}

#[tokio::test]
async fn a_volume_in_use_is_not_run_and_is_held_back_in_the_report() {
    let h = harness(vec![store()], vec![volume_sweep()]);
    h.ledger.set_last_written(STORE_ROOT, days_ago(2));
    h.engine.set_in_use(&["a"]);
    h.cleaner.script_tool(exits(901));

    let report = clean_all(&h).await;

    let ReclaimDecision::Reclaim(Action::SweepVolumes {
        volumes, held_back, ..
    }) = &report.holdings[0].decision
    else {
        panic!("not reclaimed: {:?}", report.holdings[0].decision);
    };
    assert_eq!(volumes.as_slice(), [volume("b")]);
    assert_eq!(held_back, &[volume("a")]);
    assert_eq!(started_args(&h), [vec!["volume", "rm", "b"]]);
}

#[tokio::test]
async fn with_every_volume_in_use_none_is_run() {
    let h = harness(vec![store()], vec![volume_sweep()]);
    h.ledger.set_last_written(STORE_ROOT, days_ago(2));
    h.engine.set_in_use(&["a", "b"]);
    h.cleaner.script_tool(exits(901));

    let report = clean_all(&h).await;

    assert_eq!(
        report.holdings[0].decision,
        ReclaimDecision::Keep(KeepWhy::Busy(vec![volume("a"), volume("b")]))
    );
    assert!(report.holdings[0].swept.is_empty());
    assert!(h.cleaner.tools_started().is_empty());
}

#[tokio::test]
async fn an_engine_that_cannot_be_asked_keeps_the_container_store() {
    let h = harness(vec![store()], vec![volume_sweep()]);
    h.ledger.set_last_written(STORE_ROOT, days_ago(2));
    h.engine.fail();
    h.cleaner.script_tool(exits(901));

    let report = clean_all(&h).await;

    assert_eq!(
        report.holdings[0].decision,
        ReclaimDecision::Keep(KeepWhy::Unreadable(FactKind::Busy))
    );
    assert!(h.cleaner.tools_started().is_empty());
}

#[tokio::test]
async fn a_container_store_written_to_lately_is_kept_whatever_the_engine_says() {
    let h = harness(vec![store()], vec![volume_sweep()]);
    h.ledger.set_last_written(STORE_ROOT, days_ago(0));
    h.engine.set_idle();
    h.cleaner.script_tool(exits(901));

    let report = clean_all(&h).await;

    assert!(matches!(
        report.holdings[0].decision,
        ReclaimDecision::Keep(KeepWhy::RecentlyWritten { .. })
    ));
    assert!(h.cleaner.tools_started().is_empty());
}

// ── what a cleaning does not look at, and how it stops ─────────────────────

#[tokio::test]
async fn a_cleaning_never_looks_at_a_transcript_and_records_no_warning() {
    let h = harness(vec![transcripts()], vec![free_sweep()]);
    h.ledger.set_size(TRANSCRIPT_ROOT, 99 * GIB);
    h.cleaner.script_tool(exits(901));

    let report = clean_all(&h).await;

    assert!(report.holdings.is_empty());
    assert!(h.ledger.measured().is_empty());
    // The only questions to the ledger are the keeps of the sweep's own place,
    // asked before it runs; none is about the transcripts.
    let keep_questions = h.ledger.keep_questions();
    assert_eq!(h.ledger.calls(), keep_questions.len());
    assert!(
        keep_questions
            .iter()
            .all(|(root, _)| !root.starts_with(TRANSCRIPT_ROOT)),
        "{keep_questions:?}"
    );
    assert!(
        h.store
            .watch_events()
            .iter()
            .all(|event| !matches!(event, WatchEvent::HoldingWarned { .. }))
    );
    assert_eq!(started_args(&h), [vec!["--other"]]);
}

#[tokio::test]
async fn a_dry_run_reads_the_same_facts_and_starts_nothing() {
    let h = harness_in(
        CleanMode::DryRun,
        vec![cache()],
        vec![cache_sweep()],
        |_| {},
    );
    h.ledger.set_size(CACHE_ROOT, 16 * GIB);
    h.cleaner.script_tool(exits(901));

    let report = clean_all(&h).await;

    assert!(matches!(
        report.holdings[0].decision,
        ReclaimDecision::Reclaim(Action::Sweep(_))
    ));
    assert_eq!(report.holdings[0].swept[0].result, SweepResult::WouldRun);
    assert!(h.cleaner.tools_started().is_empty());
    assert!(sweep_events(&h).is_empty());
    assert_eq!(h.ledger.measured(), [CACHE_ROOT]);
}

#[tokio::test]
async fn a_mode_that_is_off_reads_nothing_of_the_ledger() {
    let h = harness_in(CleanMode::Off, vec![cache()], vec![cache_sweep()], |_| {});
    h.ledger.set_size(CACHE_ROOT, 16 * GIB);

    let report = clean_all(&h).await;

    assert!(report.holdings.is_empty());
    assert_eq!(h.ledger.calls(), 0);
    assert!(h.cleaner.tools_started().is_empty());
}

#[tokio::test]
async fn a_disk_alert_on_another_volume_does_not_run_the_sweep_of_a_holding() {
    let h = harness(vec![cache()], vec![cache_sweep()]);
    h.ledger.set_size(CACHE_ROOT, 16 * GIB);
    h.probe.set_volume_of(FREES, VolumeAnswer::Other);
    h.cleaner.script_tool(exits(901));

    let report = clean_scope(&h, volume_scope(), false).await;

    assert_eq!(
        report.holdings[0].swept[0].result,
        SweepResult::Skipped(SweepSkip::OtherVolume)
    );
    assert!(h.cleaner.tools_started().is_empty());
}

#[tokio::test]
async fn a_disk_alert_on_the_same_volume_runs_it() {
    let h = harness(vec![cache()], vec![cache_sweep()]);
    h.ledger.set_size(CACHE_ROOT, 16 * GIB);
    h.probe.set_volume_of(FREES, VolumeAnswer::Same);
    h.cleaner.script_tool(exits(901));

    let report = clean_scope(&h, volume_scope(), false).await;

    assert_eq!(
        report.holdings[0].swept[0].result,
        SweepResult::Ran(ToolEnd::Exited(0))
    );
    assert_eq!(started_args(&h), [vec!["--all"]]);
}
