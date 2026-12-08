//! `clean` with a tool: a recipe whose output a program removes, a target rule
//! that gives a directory's work trees to a program, what a tool is and is not
//! given, and how the budget and a cancel end the work.
//!
//! Every directory is planted in a scripted cleaner and every tool is a child
//! the test scripts; nothing touches a file system or starts a process.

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

use common::{ChildScript, EARLIER, Harness, StartFailure, killed, run_request, secs, settings};
use lanectl_core::app::settings::{PartialRecipe, PartialSettings, PartialTarget, PartialTool};
use lanectl_core::app::{CancelSwitch, CleanCancel, CleanEnd, CleanReport, CleanRequest};
use lanectl_core::domain::cleanup::{
    CleanMode, CleanScope, KeepRelation, Kept, OutputSeen, PlaceDir, StopCause, ToolBy, ToolEnd,
    ToolProgram, ToolResult, ToolRun, ToolScope,
};
use lanectl_core::domain::ids::{RecipeName, WorkspaceKey};
use lanectl_core::domain::job::SpawnFailure;
use lanectl_core::domain::time::Span;
use lanectl_core::domain::watch::WatchEvent;

const A: &str = "/work/a";
const B: &str = "/work/b";
const PROGRAM: &str = "/opt/tools/bin/cleaner";
const GRACE: Span = Span::from_secs(5);

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

fn recipe(raw: &str) -> RecipeName {
    RecipeName::new(raw).unwrap()
}

fn at(raw: &str) -> PlaceDir {
    PlaceDir::new(raw).unwrap()
}

fn program() -> ToolProgram {
    ToolProgram::new(PROGRAM).unwrap()
}

fn tool(scope: ToolScope, args: &[&str]) -> PartialTool {
    PartialTool {
        program: PathBuf::from(PROGRAM),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        scope,
    }
}

/// The recipe `node`, which has no output directory of its own, cleaned by
/// `tool`.
fn node_by(tool: PartialTool) -> PartialRecipe {
    PartialRecipe {
        tool: Some(tool),
        ..PartialRecipe::default()
    }
}

/// A process that cleans for real, with every workspace idle at once, and
/// these edits.
fn harness_with(edit: impl FnOnce(&mut PartialSettings)) -> Harness {
    Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.timing.signal_grace = Some(GRACE);
        edit(args);
    }))
}

fn node_tool(scope: ToolScope, args: &[&str]) -> Harness {
    let by = node_by(tool(scope, args));
    harness_with(|settings| {
        settings.recipes.insert(recipe("node"), by);
    })
}

fn request(cancel: CleanCancel) -> CleanRequest {
    CleanRequest {
        scope: CleanScope::All,
        dry_run: false,
        cancel,
        urgency: lanectl_core::domain::cleanup::Urgency::Routine,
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

/// The workspaces have a job and have rested, and the clock moves only when the
/// test moves it.
async fn rested(h: &Harness, workspaces: &[&str]) {
    for (pid, workspace) in (4001..).zip(workspaces) {
        ran_in(h, workspace, pid).await;
    }
    h.clock.advance(secs(10));
    h.clock.set_auto(false);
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

fn ran_events(h: &Harness) -> Vec<(WorkspaceKey, PlaceDir, ToolEnd)> {
    h.store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::CleanToolRan {
                workspace,
                place,
                end,
                ..
            } => Some((workspace, place, end)),
            _ => None,
        })
        .collect()
}

fn run_of(by: ToolBy, place: PlaceDir, args: &[&str], result: ToolResult) -> ToolRun {
    ToolRun {
        by,
        place,
        program: program(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        result,
    }
}

fn exits(pid: u32, code: i32) -> ChildScript {
    ChildScript::exits(pid, secs(0), code)
}

// ── a recipe whose output a tool removes ───────────────────────────────────

#[tokio::test]
async fn a_recipe_cleaned_by_a_tool_runs_it_once_for_the_workspace_with_the_marker_replaced() {
    let h = node_tool(ToolScope::Workspace, &["--clean", "{workspace}"]);
    rested(&h, &[A]).await;
    h.cleaner.plant_places(A, &[("", "node")]);
    h.cleaner.script_tool(exits(900, 0));

    let report = clean_all(&h).await;

    assert_eq!(report.end, CleanEnd::Finished);
    assert_eq!(
        report_of(&report, A).tools,
        [run_of(
            ToolBy::Recipe(recipe("node")),
            PlaceDir::root(),
            &["--clean", A],
            ToolResult::Ran(ToolEnd::Exited(0)),
        )]
    );
    let started = h.cleaner.tools_started();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].command.program(), PROGRAM);
    assert_eq!(started[0].command.args(), ["--clean", A]);
    assert_eq!(started[0].location.as_path(), PathBuf::from(A));
    assert_eq!(
        ran_events(&h),
        [(key(A), PlaceDir::root(), ToolEnd::Exited(0))]
    );
    assert!(h.store.cleanings().is_empty(), "the hold was released");
}

#[tokio::test]
async fn a_tool_of_places_runs_for_each_place_its_recipe_was_found_at_one_after_the_other() {
    let h = node_tool(ToolScope::Place, &["{place}"]);
    rested(&h, &[A]).await;
    h.cleaner.plant_places(A, &[("", "node"), ("web", "node")]);
    h.cleaner.script_tool(ChildScript::exits(901, secs(5), 0));
    h.cleaner.script_tool(exits(902, 0));

    let (report, ()) = tokio::join!(clean_all(&h), async {
        until("the first tool", || h.cleaner.tools_started().len() == 1).await;
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            h.cleaner.tools_started().len(),
            1,
            "the second tool waits for the first"
        );
        assert_eq!(h.store.cleanings().len(), 1, "the tool runs under the hold");
        h.clock.advance(secs(5));
    });

    let runs: Vec<(String, Vec<String>)> = report_of(&report, A)
        .tools
        .iter()
        .map(|run| (run.place.to_string(), run.args.clone()))
        .collect();
    assert_eq!(
        runs,
        [
            (".".to_owned(), vec![A.to_owned()]),
            ("web".to_owned(), vec!["/work/a/web".to_owned()]),
        ]
    );
    let started = h.cleaner.tools_started();
    assert_eq!(started[0].location.as_path(), PathBuf::from(A));
    assert_eq!(started[1].location.as_path(), PathBuf::from("/work/a/web"));
}

#[tokio::test]
async fn a_tool_that_fails_is_reported_and_recorded_and_the_cleaning_of_the_next_workspace_goes_on()
{
    let h = node_tool(ToolScope::Workspace, &["{workspace}"]);
    rested(&h, &[A, B]).await;
    h.cleaner.plant_places(A, &[("", "node")]);
    h.cleaner.plant_places(B, &[("", "node")]);
    h.cleaner.script_tool(exits(901, 3));
    h.cleaner.script_tool_failure(StartFailure::NotFound);

    let report = clean_all(&h).await;

    assert_eq!(report.end, CleanEnd::Finished);
    let results = |workspace| {
        report_of(&report, workspace)
            .tools
            .iter()
            .map(|run| run.result)
            .collect::<Vec<_>>()
    };
    assert_eq!(results(A), [ToolResult::Ran(ToolEnd::Exited(3))]);
    assert_eq!(
        results(B),
        [ToolResult::Ran(ToolEnd::NotStarted(SpawnFailure::NotFound))]
    );
    assert_eq!(
        ran_events(&h),
        [
            (key(A), PlaceDir::root(), ToolEnd::Exited(3)),
            (
                key(B),
                PlaceDir::root(),
                ToolEnd::NotStarted(SpawnFailure::NotFound)
            ),
        ]
    );
    assert!(h.store.cleanings().is_empty());
}

// ── a target rule gives the work trees under a directory to a tool ─────────

fn with_targets(targets: Vec<PartialTarget>) -> Harness {
    harness_with(|settings| settings.cleanup.targets = Some(targets))
}

fn target(under: &str, args: &[&str]) -> PartialTarget {
    PartialTarget {
        under: PathBuf::from(under),
        tool: tool(ToolScope::Workspace, args),
    }
}

#[tokio::test]
async fn a_target_rule_has_its_tool_remove_instead_of_the_recipes_and_the_deepest_rule_wins() {
    let h = with_targets(vec![
        target("/work", &["--shallow", "{workspace}"]),
        target(A, &["--deep", "{workspace}"]),
    ]);
    rested(&h, &[A, B, "/elsewhere/c"]).await;
    h.cleaner.plant_output(A, "cargo", "target", 100);
    h.cleaner.plant_output(B, "cargo", "target", 100);
    h.cleaner
        .plant_output("/elsewhere/c", "cargo", "target", 100);
    h.cleaner.script_tool(exits(901, 0));
    h.cleaner.script_tool(exits(902, 0));

    let report = clean_all(&h).await;

    let args = |workspace| {
        report_of(&report, workspace)
            .tools
            .iter()
            .map(|run| (run.by.clone(), run.args.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        args(A),
        [(ToolBy::Target, vec!["--deep".to_owned(), A.to_owned()])]
    );
    assert_eq!(
        args(B),
        [(ToolBy::Target, vec!["--shallow".to_owned(), B.to_owned()])]
    );
    assert!(
        args("/elsewhere/c").is_empty(),
        "no rule holds it: its recipes remove"
    );
    assert_eq!(
        h.cleaner.removed(),
        [("/elsewhere/c".to_owned(), "target".to_owned())],
        "only the workspace no rule holds was cleaned by the recipe's rules"
    );
}

#[tokio::test]
async fn a_target_rule_still_takes_the_time_of_the_output_from_the_recipes_found() {
    let h = harness_with(|settings| {
        settings.cleanup.targets = Some(vec![target("/work", &["{workspace}"])]);
        settings.cleanup.roots = Some(vec![PathBuf::from("/work")]);
    });
    h.workspaces.plant_discovery(&[A], &[]);
    h.cleaner.plant_places(A, &[("", "cargo")]);
    h.cleaner
        .script_output_times(A, &[OutputSeen::Written(common::START)]);
    h.clock.advance(secs(10_000));
    h.clock.set_auto(false);
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert!(
        !h.cleaner.clock_reads().is_empty(),
        "the directory rules of the recipes found say the time is read"
    );
    assert_eq!(
        report_of(&report, A).tools.len(),
        1,
        "a work tree with no job and an old output is cleaned"
    );
}

#[tokio::test]
async fn a_recipe_cleaned_by_a_tool_makes_a_work_tree_without_a_job_not_tracked_and_nothing_is_run()
{
    let by = node_by(tool(ToolScope::Workspace, &["{workspace}"]));
    let h = harness_with(|settings| {
        settings.recipes.insert(recipe("node"), by);
        settings.cleanup.roots = Some(vec![PathBuf::from("/work")]);
    });
    h.workspaces.plant_discovery(&[A], &[]);
    h.cleaner.plant_places(A, &[("", "node")]);
    h.clock.advance(secs(10_000));
    h.clock.set_auto(false);

    let report = clean_all(&h).await;

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(
            lanectl_core::domain::cleanup::KeepReason::NotTracked
        )]
    );
    assert!(h.cleaner.tools_started().is_empty());
    assert!(
        h.cleaner.clock_reads().is_empty(),
        "a tool has no clock, so the time is not read"
    );
}

// ── a tool is never given a place that holds a boundary ────────────────────

fn with_a_keep_inside(by: PartialRecipe) -> Harness {
    let h = harness_with(|settings| {
        settings.recipes.insert(recipe("node"), by);
        settings.cleanup.keep = Some(vec![PathBuf::from("/work/a/docs")]);
    });
    h.workspaces
        .plant_keep_relation(A, "/work/a/docs", KeepRelation::Inside);
    h
}

#[tokio::test]
async fn a_tool_of_the_workspace_is_not_run_when_a_keep_is_inside_it_and_that_is_not_recorded() {
    let h = with_a_keep_inside(node_by(tool(ToolScope::Workspace, &["{workspace}"])));
    rested(&h, &[A]).await;
    h.cleaner.plant_places(A, &[("", "node")]);

    let report = clean_all(&h).await;

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::ToolWouldReach {
            place: PlaceDir::root()
        }]
    );
    assert!(report_of(&report, A).tools.is_empty());
    assert!(h.cleaner.tools_started().is_empty());
    assert!(
        h.store
            .watch_events()
            .iter()
            .all(|event| !matches!(event, WatchEvent::ArtifactKept { .. })),
        "it repeats every run, so it is reported and not recorded"
    );
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_tool_of_places_skips_the_place_that_holds_a_boundary_and_runs_for_the_others() {
    let h = with_a_keep_inside(node_by(tool(ToolScope::Place, &["{place}"])));
    rested(&h, &[A]).await;
    h.cleaner.plant_places(A, &[("", "node"), ("web", "node")]);
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    let run: Vec<String> = report_of(&report, A)
        .tools
        .iter()
        .map(|run| run.place.to_string())
        .collect();
    assert_eq!(run, ["web"]);
    assert_eq!(
        report_of(&report, A).kept,
        [Kept::ToolWouldReach {
            place: PlaceDir::root()
        }],
        "the root holds the keep, so the tool is not given the root"
    );
    assert_eq!(
        h.cleaner.boundary_questions(),
        [(key(A), PlaceDir::root()), (key(A), at("web"))]
    );
}

#[tokio::test]
async fn the_look_for_a_boundary_is_given_the_output_directories_of_the_recipes_found_and_no_others()
 {
    // `cargo` is found at the root and names `target`; `gradle` names `build` and
    // `.gradle` but is not found there; `node` is the tool and names none.
    let by = node_by(tool(ToolScope::Workspace, &["{workspace}"]));
    let h = harness_with(|settings| {
        settings.recipes.insert(recipe("node"), by);
    });
    rested(&h, &[A]).await;
    h.cleaner.plant_places(A, &[("", "node"), ("", "cargo")]);
    h.cleaner.script_tool(exits(901, 0));

    let report = clean_all(&h).await;

    assert_eq!(report_of(&report, A).tools.len(), 1);
    assert_eq!(
        h.cleaner.boundary_outputs(),
        [vec!["target".to_owned()]],
        "the search for a work tree below the workspace does not go into the output of the recipes found"
    );
}

// ── a dry run starts nothing ───────────────────────────────────────────────

#[tokio::test]
async fn a_dry_run_says_which_program_with_which_arguments_would_run_where_and_starts_nothing() {
    let by = node_by(tool(ToolScope::Place, &["--dir", "{place}"]));
    let h = harness_with(|settings| {
        settings.recipes.insert(recipe("node"), by);
        settings.cleanup.mode = Some(CleanMode::DryRun);
    });
    rested(&h, &[A]).await;
    h.cleaner.plant_places(A, &[("web", "node")]);

    let report = clean_all(&h).await;

    assert_eq!(
        report_of(&report, A).tools,
        [run_of(
            ToolBy::Recipe(recipe("node")),
            at("web"),
            &["--dir", "/work/a/web"],
            ToolResult::WouldRun,
        )]
    );
    assert!(h.cleaner.tools_started().is_empty());
    assert!(
        ran_events(&h).is_empty(),
        "nothing ran, so nothing is recorded"
    );
    assert!(h.store.cleanings().is_empty(), "a dry run stores no hold");
}

// ── the budget and the cancel ──────────────────────────────────────────────

fn with_a_budget(budget: u64) -> Harness {
    let by = node_by(tool(ToolScope::Workspace, &["{workspace}"]));
    harness_with(|settings| {
        settings.recipes.insert(recipe("node"), by);
        settings.cleanup.work_budget = Some(secs(budget));
    })
}

#[tokio::test]
async fn a_tool_that_outlasts_the_budget_is_asked_to_end_and_the_hold_is_released() {
    let h = with_a_budget(10);
    rested(&h, &[A]).await;
    h.cleaner.plant_places(A, &[("", "node")]);
    h.cleaner
        .script_tool(ChildScript::exits(901, secs(1000), 0).dies_on_signal(killed()));

    let (report, ()) = tokio::join!(clean_all(&h), async {
        until("the tool", || !h.cleaner.tool_children().is_empty()).await;
        assert_eq!(h.store.cleanings().len(), 1, "the tool runs under the hold");
        h.clock.advance(secs(10));
    });

    assert_eq!(
        report_of(&report, A).tools[0].result,
        ToolResult::Ran(ToolEnd::Stopped(StopCause::Budget))
    );
    assert!(
        report_of(&report, A)
            .kept
            .contains(&Kept::Stopped(StopCause::Budget))
    );
    let child = &h.cleaner.tool_children()[0];
    assert_eq!(child.signals().len(), 1, "it was asked to end once");
    assert_eq!(
        child.killed_at(),
        None,
        "and it ended, so it was not killed"
    );
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    assert_eq!(
        ran_events(&h),
        [(
            key(A),
            PlaceDir::root(),
            ToolEnd::Stopped(StopCause::Budget)
        )]
    );
    assert!(
        h.store.watch_events().iter().any(|event| matches!(
            event,
            WatchEvent::ArtifactKept {
                reason: Kept::Stopped(StopCause::Budget),
                ..
            }
        )),
        "a workspace that was cut short is in the record"
    );
}

#[tokio::test]
async fn a_tool_that_ignores_the_request_is_killed_after_the_grace_period() {
    let h = with_a_budget(10);
    rested(&h, &[A]).await;
    h.cleaner.plant_places(A, &[("", "node")]);
    h.cleaner
        .script_tool(ChildScript::exits(901, secs(1000), 0));

    let (report, ()) = tokio::join!(clean_all(&h), async {
        until("the tool", || !h.cleaner.tool_children().is_empty()).await;
        h.clock.advance(secs(10));
        let child = h.cleaner.tool_children()[0].clone();
        until("the request to end", || !child.signals().is_empty()).await;
        assert_eq!(child.killed_at(), None, "the grace period has not passed");
        h.clock.advance(GRACE);
    });

    assert_eq!(
        report_of(&report, A).tools[0].result,
        ToolResult::Ran(ToolEnd::Stopped(StopCause::Budget))
    );
    assert!(h.cleaner.tool_children()[0].killed_at().is_some());
    assert!(h.store.cleanings().is_empty());
}

fn raising() -> (CancelSwitch, CleanCancel) {
    CleanCancel::new()
}

#[tokio::test]
async fn a_cancel_stops_a_tool_that_runs_and_closes_the_run_with_the_hold_released() {
    let h = node_tool(ToolScope::Workspace, &["{workspace}"]);
    rested(&h, &[A, B]).await;
    h.cleaner.plant_places(A, &[("", "node")]);
    h.cleaner.plant_places(B, &[("", "node")]);
    h.cleaner
        .script_tool(ChildScript::exits(901, secs(1000), 0).dies_on_signal(killed()));
    let (switch, cancel) = raising();

    let (report, ()) = tokio::join!(
        async { h.app.clean(request(cancel)).await.unwrap() },
        async {
            until("the tool", || !h.cleaner.tool_children().is_empty()).await;
            switch.raise();
        }
    );

    assert_eq!(report.end, CleanEnd::Cancelled);
    assert_eq!(
        report_of(&report, A).tools[0].result,
        ToolResult::Ran(ToolEnd::Stopped(StopCause::Cancelled))
    );
    assert!(
        report_of(&report, A)
            .kept
            .contains(&Kept::Stopped(StopCause::Cancelled))
    );
    assert!(
        !report
            .workspaces
            .iter()
            .any(|entry| entry.workspace == key(B)),
        "no workspace after a cancel is started"
    );
    assert_eq!(h.cleaner.tools_started().len(), 1);
    assert!(h.store.cleanings().is_empty(), "every hold was released");
}

/// A and B, each with two outputs, and removals that wait at the gate.
async fn two_directories_each() -> Harness {
    let h = harness_with(|_| {});
    rested(&h, &[A, B]).await;
    for workspace in [A, B] {
        h.cleaner.plant_output(workspace, "cargo", "target", 10);
        h.cleaner.plant_output(workspace, "gradle", "build", 20);
    }
    h
}

#[tokio::test]
async fn a_cancel_stops_between_directories_and_a_removal_that_started_is_finished_under_the_hold()
{
    let h = two_directories_each().await;
    let gate = h.cleaner.hold_removals();
    let (switch, cancel) = raising();

    let (report, ()) = tokio::join!(
        async { h.app.clean(request(cancel)).await.unwrap() },
        async {
            gate.arrived().await;
            switch.raise();
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
            assert_eq!(
                h.store.cleanings().len(),
                1,
                "the hold is not released while the removal has not returned"
            );
            gate.open();
        }
    );

    assert_eq!(report.end, CleanEnd::Cancelled);
    assert_eq!(
        h.cleaner.removed(),
        [(A.to_owned(), "target".to_owned())],
        "the removal that had started was finished, and no other started"
    );
    assert!(
        report_of(&report, A)
            .kept
            .contains(&Kept::Stopped(StopCause::Cancelled))
    );
    assert_eq!(report_of(&report, A).removed.len(), 1);
    assert!(
        !report
            .workspaces
            .iter()
            .any(|entry| entry.workspace == key(B)),
        "the next workspace was not started"
    );
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn the_budget_stops_between_directories_too() {
    let h = harness_with(|settings| settings.cleanup.work_budget = Some(secs(10)));
    rested(&h, &[A]).await;
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.cleaner.plant_output(A, "gradle", "build", 20);
    let gate = h.cleaner.hold_removals();

    let (report, ()) = tokio::join!(clean_all(&h), async {
        gate.arrived().await;
        h.clock.advance(secs(10));
        gate.open();
    });

    assert_eq!(
        report.end,
        CleanEnd::Finished,
        "the run itself was not cancelled"
    );
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
    assert!(
        report_of(&report, A)
            .kept
            .contains(&Kept::Stopped(StopCause::Budget))
    );
    assert!(h.store.cleanings().is_empty());
}

/// A daemon whose disk alert cleans, with a tool that removes the output of the
/// recipe `node` of a workspace lanectl has run a job in, on a clock the test
/// moves.
async fn alerting_with_a_tool() -> Harness {
    use lanectl_core::app::settings::PartialDisk;
    use lanectl_core::domain::cleanup::VolumeAnswer;
    use lanectl_core::domain::guard::GuardMode;
    use lanectl_core::domain::health::{Bytes, Conditioned, DiskReaction};
    const GIB: u64 = 1024 * 1024 * 1024;
    let by = node_by(tool(ToolScope::Workspace, &["{workspace}"]));
    let h = harness_with(|settings| {
        settings.recipes.insert(recipe("node"), by);
        settings.timing.daemon_tick = Some(secs(10));
        settings.guard.mode = Some(GuardMode::Off);
        settings.cleanup.max_hold = Some(secs(900));
        settings.health.disk = Some(PartialDisk {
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
    h.cleaner.plant_places(A, &[("", "node")]);
    h
}

#[tokio::test]
async fn a_stop_of_the_daemon_cancels_the_cleaning_and_the_tool_ends_and_nothing_is_given_up() {
    use lanectl_core::app::DaemonEnd;
    use lanectl_core::domain::job::Signal;
    let h = alerting_with_a_tool().await;
    h.cleaner
        .script_tool(ChildScript::exits(901, secs(1000), 0).dies_on_signal(killed()));
    let driver = async {
        until("the tool", || !h.cleaner.tool_children().is_empty()).await;
        assert_eq!(h.store.cleanings().len(), 1, "the tool runs under the hold");
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        ran_events(&h),
        [(
            key(A),
            PlaceDir::root(),
            ToolEnd::Stopped(StopCause::Cancelled)
        )]
    );
    assert_eq!(h.cleaner.tool_children()[0].signals().len(), 1);
    assert!(h.store.cleanings().is_empty(), "the cleaning closed itself");
    assert!(
        !h.store
            .watch_events()
            .iter()
            .any(|event| matches!(event, WatchEvent::ReactionAbandoned { .. })),
        "it closed within the grace period, so it was not given up"
    );
}

#[tokio::test]
async fn a_cancel_raised_before_the_run_starts_no_workspace() {
    let h = two_directories_each().await;
    let (switch, cancel) = raising();
    switch.raise();

    let report = h.app.clean(request(cancel)).await.unwrap();

    assert_eq!(report.end, CleanEnd::Cancelled);
    assert!(report.workspaces.is_empty());
    assert!(h.cleaner.removal_calls().is_empty());
}

// ── the look for a boundary takes time, and the budget or the cancel is asked again ──

#[tokio::test]
async fn a_budget_that_runs_out_during_the_look_for_a_boundary_means_the_tool_is_not_started() {
    let h = with_a_budget(10);
    rested(&h, &[A]).await;
    h.cleaner.plant_places(A, &[("", "node")]);
    h.cleaner.script_tool(exits(901, 0));
    let clock = h.clock.clone();
    h.cleaner
        .during_boundary_question(1, move || clock.advance(secs(10)));

    let report = clean_all(&h).await;

    assert_eq!(
        h.cleaner.boundary_questions(),
        [(key(A), PlaceDir::root())],
        "the boundary was asked of, and passed"
    );
    assert!(
        h.cleaner.tools_started().is_empty(),
        "the budget was over when the look ended: no tool is started"
    );
    let reported = report_of(&report, A);
    assert!(reported.tools.is_empty(), "{reported:?}");
    assert_eq!(reported.kept, [Kept::Stopped(StopCause::Budget)]);
    assert!(ran_events(&h).is_empty());
    assert!(
        h.store.watch_events().iter().any(|event| matches!(
            event,
            WatchEvent::ArtifactKept {
                reason: Kept::Stopped(StopCause::Budget),
                ..
            }
        )),
        "a workspace that was cut short is in the record"
    );
    assert_eq!(report.end, CleanEnd::Finished, "the run was not cancelled");
    assert!(h.store.cleanings().is_empty(), "the hold was released");
}

#[tokio::test]
async fn a_cancel_raised_during_the_look_for_a_boundary_means_the_tool_is_not_started() {
    let h = node_tool(ToolScope::Workspace, &["{workspace}"]);
    rested(&h, &[A, B]).await;
    h.cleaner.plant_places(A, &[("", "node")]);
    h.cleaner.plant_places(B, &[("", "node")]);
    h.cleaner.script_tool(exits(901, 0));
    let (switch, cancel) = raising();
    h.cleaner
        .during_boundary_question(1, move || switch.raise());

    let report = h.app.clean(request(cancel)).await.unwrap();

    assert!(
        h.cleaner.tools_started().is_empty(),
        "the cancel was raised before the tool was started: it is not"
    );
    let reported = report_of(&report, A);
    assert!(reported.tools.is_empty(), "{reported:?}");
    assert_eq!(reported.kept, [Kept::Stopped(StopCause::Cancelled)]);
    assert_eq!(report.end, CleanEnd::Cancelled);
    assert!(
        !report
            .workspaces
            .iter()
            .any(|entry| entry.workspace == key(B)),
        "no workspace after a cancel is started"
    );
    assert!(h.store.cleanings().is_empty(), "the hold was released");
}

// ── a work tree under a tool whose directory could not be read is cleaned by nothing ──

#[tokio::test]
async fn when_it_cannot_be_told_whether_a_rule_holds_the_workspace_no_means_is_used_and_it_is_reported_and_recorded()
 {
    let h = with_targets(vec![target("/work/locked/trees", &["{workspace}"])]);
    rested(&h, &[A]).await;
    h.cleaner.plant_output(A, "cargo", "target", 100);
    h.workspaces.plant_unreadable("/work/locked");

    let report = clean_all(&h).await;

    let reported = report_of(&report, A);
    assert_eq!(reported.kept, [Kept::MeansUnknown]);
    assert!(reported.removed.is_empty() && reported.tools.is_empty());
    assert!(
        h.cleaner.removal_calls().is_empty(),
        "the recipes' directory rules did not clean what a rule may have given to a tool"
    );
    assert!(h.cleaner.tools_started().is_empty());
    assert!(
        h.store.watch_events().iter().any(|event| matches!(
            event,
            WatchEvent::ArtifactKept {
                reason: Kept::MeansUnknown,
                ..
            }
        )),
        "it is in the record: it is a fault to look into and not a state of the workspace"
    );
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    assert_eq!(report.end, CleanEnd::Finished);
}

#[tokio::test]
async fn a_rule_whose_directory_does_not_exist_matches_nothing_and_the_recipes_clean() {
    let h = with_targets(vec![target("/work/not-there", &["{workspace}"])]);
    rested(&h, &[A]).await;
    h.cleaner.plant_output(A, "cargo", "target", 100);

    let report = clean_all(&h).await;

    let reported = report_of(&report, A);
    assert!(reported.kept.is_empty(), "{reported:?}");
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
    assert!(h.cleaner.tools_started().is_empty());
}

// ── a directory that disappeared is not a program that was not found ───────

#[tokio::test]
async fn a_directory_that_is_gone_when_the_tool_starts_is_told_apart_from_a_program_not_found() {
    let h = node_tool(ToolScope::Workspace, &["{workspace}"]);
    rested(&h, &[A, B]).await;
    h.cleaner.plant_places(A, &[("", "node")]);
    h.cleaner.plant_places(B, &[("", "node")]);
    h.cleaner.script_tool_failure(StartFailure::DirectoryGone);
    h.cleaner.script_tool_failure(StartFailure::NotFound);

    let report = clean_all(&h).await;

    assert_eq!(report.end, CleanEnd::Finished);
    let results = |workspace| {
        report_of(&report, workspace)
            .tools
            .iter()
            .map(|run| run.result)
            .collect::<Vec<_>>()
    };
    assert_eq!(results(A), [ToolResult::Ran(ToolEnd::DirectoryGone)]);
    assert_eq!(
        results(B),
        [ToolResult::Ran(ToolEnd::NotStarted(SpawnFailure::NotFound))],
        "the program that is not found is still that"
    );
    assert_eq!(
        ran_events(&h),
        [
            (key(A), PlaceDir::root(), ToolEnd::DirectoryGone),
            (
                key(B),
                PlaceDir::root(),
                ToolEnd::NotStarted(SpawnFailure::NotFound)
            ),
        ]
    );
    assert!(h.store.cleanings().is_empty());
}
