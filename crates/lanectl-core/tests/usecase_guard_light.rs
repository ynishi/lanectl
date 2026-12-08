//! A light command (a `cargo check`): the guard does not judge it and it makes
//! no sighting, but a cleaning counts it as a writer, a sweep counts it as a
//! build, and it is not one of the entries below a lease.
//!
//! The clock is moved by the test; the process table, the cleaner and the
//! programs are scripted, and nothing touches a file system.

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

use common::listing::{identity, mine};
use common::{ChildScript, EARLIER, Harness, START, acquire_request, run_request, secs, settings};
use lanectl_core::app::settings::{PartialSettings, PartialSweep};
use lanectl_core::app::{
    AcquireHolder, AcquireReport, CleanCancel, CleanReport, CleanRequest, WaitMode,
};
use lanectl_core::domain::cleanup::{
    CleanMode, CleanScope, KeepReason, Kept, SweepResult, SweepSkip, ToolEnd,
};
use lanectl_core::domain::guard::{
    ActiveMode, CommandSummary, GuardMode, Location, Origin, Place, Sighting, SightingEnd,
    SightingState, Subject,
};
use lanectl_core::domain::ids::{LeaseId, RecipeName, SweepName, WorkspaceKey};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const TICK: Span = Span::from_secs(5);
const A: &str = "/work/a";
const PROGRAM: &str = "/opt/tools/bin/free-caches";
const FREES: &str = "/work";
const GRACE: Span = Span::from_secs(5);

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

fn cargo() -> RecipeName {
    RecipeName::new("cargo").unwrap()
}

/// `n` seconds after the start of the clock.
fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

// ── the guard ──────────────────────────────────────────────────────────────

fn guarded(mode: GuardMode) -> Harness {
    Harness::with_settings(settings(|args| {
        args.timing.guard_tick = Some(TICK);
        args.guard.mode = Some(mode);
    }))
}

async fn tick(h: &Harness) {
    h.clock.advance(TICK);
    h.app.guard_tick().await.unwrap();
}

/// Runs rounds, a tick apart, for longer than the confirming time.
async fn rounds(h: &Harness) {
    h.app.guard_tick().await.unwrap();
    for _ in 0..4 {
        tick(h).await;
    }
}

async fn hold(h: &Harness, name: &str, pid: u32) -> LeaseId {
    h.processes.set_present(pid, EARLIER);
    let request = acquire_request(name, AcquireHolder::Process { pid }, WaitMode::No);
    match h.app.acquire(request).await.unwrap() {
        AcquireReport::Granted { lease } => lease,
        other => panic!("not granted: {other:?}"),
    }
}

#[tokio::test]
async fn a_light_command_is_never_judged_so_it_makes_no_sighting_and_no_event() {
    for mode in [GuardMode::Shadow, GuardMode::Enforce] {
        let h = guarded(mode);
        h.processes.set_listing(vec![
            mine(10, Some(1), "zsh", &[]),
            mine(500, Some(10), "cargo", &["check"]),
            mine(501, Some(10), "cargo", &["clippy", "--bin", "run"]),
            mine(502, Some(10), "cargo", &["check", "-p", "test"]),
        ]);

        rounds(&h).await;

        assert!(h.store.sightings().is_empty(), "{mode:?}");
        assert!(h.store.watch_events().is_empty(), "{mode:?}");
        assert!(
            h.stopper.calls().is_empty(),
            "{mode:?}: nothing is asked to stop"
        );
    }
}

#[tokio::test]
async fn a_heavy_command_beside_the_light_ones_is_still_a_stray() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(500, Some(10), "cargo", &["check"]),
        mine(501, Some(10), "cargo", &["build"]),
    ]);

    rounds(&h).await;

    let followed: Vec<u32> = h
        .store
        .sightings()
        .iter()
        .map(|sighting| sighting.process().pid())
        .collect();
    assert_eq!(followed, [501]);
}

#[tokio::test]
async fn a_cargo_build_whose_first_word_is_mistaken_is_light_and_not_a_stray() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        // `--foo` takes a value and is not one of cargo's `value_flags`, so the
        // first word is `x` and the command is not read as a `build`.
        mine(500, Some(10), "cargo", &["--foo", "x", "build"]),
        mine(501, Some(10), "cargo", &["--color", "always", "build"]),
    ]);

    rounds(&h).await;

    let followed: Vec<u32> = h
        .store
        .sightings()
        .iter()
        .map(|sighting| sighting.process().pid())
        .collect();
    assert_eq!(
        followed,
        [501],
        "the mistaken one is light, the one with a listed option is heavy"
    );
}

#[tokio::test]
async fn a_cargo_check_that_is_flagged_now_is_cleared_as_no_longer_judged() {
    let h = guarded(GuardMode::Shadow);
    let flagged = Sighting::from_parts(
        Subject {
            process: identity(505),
            recipe: cargo(),
            command: CommandSummary {
                program: "cargo".into(),
                args: vec!["check".into()],
            },
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        at(0),
        SightingState::Flagged {
            at: at(15),
            under: ActiveMode::Shadow,
        },
    );
    h.store.plant_sighting(flagged);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(505, Some(10), "cargo", &["check"]),
    ]);

    h.clock.advance(secs(20));
    h.app.guard_tick().await.unwrap();

    let sightings = h.store.sightings();
    assert_eq!(sightings.len(), 1);
    assert_eq!(
        sightings[0].state(),
        SightingState::Ended {
            at: at(20),
            end: SightingEnd::NoLongerJudged
        }
    );
    assert_eq!(
        h.store.watch_events(),
        vec![WatchEvent::StrayCleared {
            at: at(20),
            process: identity(505),
            reason: SightingEnd::NoLongerJudged,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        }]
    );
}

#[tokio::test]
async fn a_light_command_below_a_lease_is_not_an_entry_of_its_load() {
    let h = guarded(GuardMode::Shadow);
    let lease = hold(&h, "alpha", 10).await;
    let shell = mine(10, Some(1), "zsh", &[]);
    let rounds = [
        vec![
            shell.clone(),
            mine(11, Some(10), "cargo", &["test"]),
            mine(12, Some(10), "cargo", &["check"]),
        ],
        vec![
            shell.clone(),
            mine(11, Some(10), "cargo", &["test"]),
            mine(13, Some(10), "cargo", &["clippy"]),
        ],
        vec![shell, mine(14, Some(10), "cargo", &["check"])],
    ];
    for round in rounds {
        h.processes.set_listing(round);
        tick(&h).await;
    }

    let load = h.store.lease_load(lease).unwrap();
    assert_eq!(
        load.ticks_with_entries, 2,
        "the round of light ones only is not counted"
    );
    assert_eq!(
        load.ticks_shared, 0,
        "a light command is not a second entry"
    );
    assert_eq!(load.max_entries, 1);
    assert!(h.store.sightings().is_empty());
}

// ── the cleaning ───────────────────────────────────────────────────────────

fn cleaning_harness() -> Harness {
    Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
    }))
}

/// A `run` of `cargo build` in `workspace` that ends at once, so the workspace
/// is one lanectl has run a job in.
async fn ran_in(h: &Harness, workspace: &str, child: u32) {
    h.processes.set_present(child, EARLIER);
    h.runner.script_child(ChildScript::exits(child, secs(1), 0));
    let mut request = run_request("cargo", &["build"]);
    request.workspace = Some(PathBuf::from(workspace));
    h.app.run(request).await.unwrap();
}

fn everywhere() -> CleanRequest {
    CleanRequest {
        scope: CleanScope::All,
        dry_run: false,
        cancel: CleanCancel::never(),
        urgency: lanectl_core::domain::cleanup::Urgency::Routine,
    }
}

fn report_of<'a>(
    report: &'a CleanReport,
    workspace: &str,
) -> &'a lanectl_core::app::WorkspaceReport {
    report
        .workspaces
        .iter()
        .find(|entry| entry.workspace == key(workspace))
        .unwrap_or_else(|| panic!("{workspace} is not in {report:?}"))
}

#[tokio::test]
async fn a_light_command_in_the_workspace_keeps_it_busy_like_any_writer() {
    for (check, expected) in [
        (&["check"][..], Some(KeepReason::Busy)),
        (&["clippy", "--bin", "run"][..], Some(KeepReason::Busy)),
        (&["--foo", "x", "build"][..], Some(KeepReason::Busy)),
    ] {
        let h = cleaning_harness();
        ran_in(&h, A, 4001).await;
        h.clock.advance(secs(1));
        h.processes
            .set_listing(vec![mine(5001, None, "cargo", check)]);
        h.processes
            .set_location(identity(5001), Location::Within(key(A)));
        h.cleaner.plant_output(A, "cargo", "target", 10);

        let report = h.app.clean(everywhere()).await.unwrap();

        assert_eq!(
            report_of(&report, A).kept,
            expected
                .map(Kept::Workspace)
                .into_iter()
                .collect::<Vec<_>>(),
            "{check:?}"
        );
        assert!(h.cleaner.removal_calls().is_empty(), "{check:?}");
    }
}

#[tokio::test]
async fn a_light_command_elsewhere_does_not_keep_the_workspace_and_one_whose_place_is_unknown_leaves_it_unknown()
 {
    let h = cleaning_harness();
    ran_in(&h, A, 4001).await;
    h.clock.advance(secs(1));
    h.processes
        .set_listing(vec![mine(5001, None, "cargo", &["check"])]);
    h.processes.set_location(identity(5001), Location::Outside);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let report = h.app.clean(everywhere()).await.unwrap();
    assert_eq!(report_of(&report, A).removed.len(), 1);

    let h = cleaning_harness();
    ran_in(&h, A, 4001).await;
    h.clock.advance(secs(1));
    h.processes
        .set_listing(vec![mine(5001, None, "cargo", &["check"])]);
    h.processes
        .set_location(identity(5001), Location::Unreadable);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let report = h.app.clean(everywhere()).await.unwrap();
    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::BusyUnknown)]
    );
}

#[tokio::test]
async fn a_cargo_check_below_the_language_server_still_keeps_the_workspace_busy() {
    let h = cleaning_harness();
    ran_in(&h, A, 4001).await;
    h.clock.advance(secs(1));
    h.processes.set_listing(vec![
        mine(10, None, "rust-analyzer", &[]),
        mine(11, Some(10), "cargo", &["check"]),
    ]);
    h.processes
        .set_location(identity(11), Location::Within(key(A)));
    h.cleaner.plant_output(A, "cargo", "target", 10);

    let report = h.app.clean(everywhere()).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::Busy)]
    );
}

// ── the sweep ──────────────────────────────────────────────────────────────

fn sweep_named(blocked_by: Option<&[&str]>) -> PartialSweep {
    PartialSweep {
        name: SweepName::new("caches").unwrap(),
        program: Some(PathBuf::from(PROGRAM)),
        args: vec!["--all".to_owned()],
        frees: PathBuf::from(FREES),
        remove: None,
        empty: None,
        blocked_by: blocked_by.map(|names| {
            names
                .iter()
                .map(|name| RecipeName::new(*name).unwrap())
                .collect()
        }),
    }
}

fn sweeping_harness(blocked_by: Option<&[&str]>) -> Harness {
    Harness::with_settings(settings(|args: &mut PartialSettings| {
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.timing.signal_grace = Some(GRACE);
        args.cleanup.sweeps = Some(vec![sweep_named(blocked_by)]);
    }))
}

#[tokio::test]
async fn a_sweep_waits_for_a_light_command_of_a_recipe_it_names_or_of_any_recipe_when_it_names_none()
 {
    for (blocked_by, runs) in [
        (None, false),
        (Some(&["cargo"][..]), false),
        (Some(&["gradle", "cargo"][..]), false),
        (Some(&["gradle"][..]), true),
    ] {
        let h = sweeping_harness(blocked_by);
        ran_in(&h, A, 4001).await;
        h.clock.advance(secs(10));
        h.clock.set_auto(false);
        h.processes
            .set_listing(vec![mine(10, None, "cargo", &["check"])]);
        h.cleaner.script_tool(ChildScript::exits(901, secs(0), 0));

        let report = h.app.clean(everywhere()).await.unwrap();

        let result = report.sweeps[0].result.clone();
        let expected = if runs {
            SweepResult::Ran(ToolEnd::Exited(0))
        } else {
            SweepResult::Skipped(SweepSkip::BuildsRunning(1))
        };
        assert_eq!(result, expected, "{blocked_by:?}");
    }
}

#[tokio::test]
async fn a_cargo_check_below_the_language_server_is_light_and_a_sweep_counts_it_by_its_recipe() {
    // It was `Exempt`, which a sweep counted whatever recipes it names; it is
    // `Light` now, which is counted when its recipe is named or none is.
    for (blocked_by, runs) in [
        (None, false),
        (Some(&["cargo"][..]), false),
        (Some(&["gradle"][..]), true),
    ] {
        let h = sweeping_harness(blocked_by);
        ran_in(&h, A, 4001).await;
        h.clock.advance(secs(10));
        h.clock.set_auto(false);
        h.processes.set_listing(vec![
            mine(10, None, "rust-analyzer", &[]),
            mine(11, Some(10), "cargo", &["check"]),
        ]);
        h.cleaner.script_tool(ChildScript::exits(901, secs(0), 0));

        let report = h.app.clean(everywhere()).await.unwrap();

        let expected = if runs {
            SweepResult::Ran(ToolEnd::Exited(0))
        } else {
            SweepResult::Skipped(SweepSkip::BuildsRunning(1))
        };
        assert_eq!(report.sweeps[0].result, expected, "{blocked_by:?}");
    }
}

#[tokio::test]
async fn a_cargo_build_below_the_language_server_is_still_counted_whatever_recipes_a_sweep_names() {
    let h = sweeping_harness(Some(&["gradle"]));
    ran_in(&h, A, 4001).await;
    h.clock.advance(secs(10));
    h.clock.set_auto(false);
    h.processes.set_listing(vec![
        mine(10, None, "rust-analyzer", &[]),
        mine(11, Some(10), "cargo", &["build"]),
    ]);
    h.cleaner.script_tool(ChildScript::exits(901, secs(0), 0));

    let report = h.app.clean(everywhere()).await.unwrap();

    assert_eq!(
        report.sweeps[0].result,
        SweepResult::Skipped(SweepSkip::BuildsRunning(1)),
        "an exempt build has no recipe to leave out"
    );
}
