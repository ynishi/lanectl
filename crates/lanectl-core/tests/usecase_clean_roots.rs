//! `clean` over the work trees under `cleanup.roots`: how they join the
//! workspaces a job was run in, how the time their output was written counts as
//! a use, and how a keep inside a workspace, and another work tree inside it,
//! are gone around.
//!
//! Every directory here is planted in a scripted cleaner and a scripted finder;
//! nothing touches a file system.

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

use common::{ChildScript, EARLIER, Harness, run_request, secs, settings};
use lanectl_core::app::ports::Clock;
use lanectl_core::app::{CleanReport, CleanRequest, KeepRequest, WorkspaceReport};
use lanectl_core::domain::cleanup::{
    ArtifactDir, CleanMode, CleanScope, KeepReason, KeepRelation, Kept, OutputSeen, PlaceDir,
    Removed, SkipReason, VolumeAnswer,
};
use lanectl_core::domain::guard::{Command, Location, ProcessOwner, ProcessSeen};
use lanectl_core::domain::health::{
    Alarm, Bytes, Conditioned, DiskReaction, DiskSlot, GaugeId, Level, Reaction, ReactionOrder,
    VolumeName,
};
use lanectl_core::domain::ids::{OwnerName, RecipeName, WorkspaceKey};
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::watch::WatchEvent;

const ROOT: &str = "/work";
const A: &str = "/work/a";
const D: &str = "/work/d";
const E: &str = "/work/e";
const OUTER: &str = "/work/outer";
const NESTED: &str = "/work/outer/trees/x";
/// A workspace a job was run in that no root holds, as a home is.
const HOME: &str = "/home/me";
const IDLE: u64 = 1800;

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

fn cargo() -> RecipeName {
    RecipeName::new("cargo").unwrap()
}

fn at(raw: &str) -> PlaceDir {
    PlaceDir::new(raw).unwrap()
}

/// A harness whose settings look for work trees under [`ROOT`], and clean in
/// `mode` what has been idle for `IDLE` seconds.
fn harness(mode: CleanMode) -> Harness {
    Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(mode);
        args.cleanup.idle_after = Some(secs(IDLE));
        args.cleanup.roots = Some(vec![PathBuf::from(ROOT)]);
    }))
}

fn everywhere(dry_run: bool) -> CleanRequest {
    CleanRequest {
        scope: CleanScope::All,
        dry_run,
        cancel: lanectl_core::app::CleanCancel::never(),
        urgency: lanectl_core::domain::cleanup::Urgency::Routine,
    }
}

/// The scope of a disk alert on `/`.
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

/// A `run` of `cargo build` in `workspace` that ends at once.
async fn ran_in(h: &Harness, workspace: &str, child: u32) {
    h.processes.set_present(child, EARLIER);
    h.runner.script_child(ChildScript::exits(child, secs(1), 0));
    let mut request = run_request("cargo", &["build"]);
    request.workspace = Some(PathBuf::from(workspace));
    h.app.run(request).await.unwrap();
}

/// The time `seconds` before the clock's now.
fn ago(h: &Harness, seconds: i64) -> Timestamp {
    Timestamp::from_micros(h.clock.now().as_micros() - seconds * 1_000_000)
}

/// Lets the workspaces rest for `seconds`.
fn rest(h: &Harness, seconds: u64) {
    h.clock.advance(secs(seconds));
}

fn report_of<'a>(report: &'a CleanReport, workspace: &str) -> &'a WorkspaceReport {
    report
        .workspaces
        .iter()
        .find(|entry| entry.workspace == key(workspace))
        .unwrap_or_else(|| panic!("{workspace} is not in {report:?}"))
}

fn is_in(report: &CleanReport, workspace: &str) -> bool {
    report
        .workspaces
        .iter()
        .any(|entry| entry.workspace == key(workspace))
}

fn removed_at(place: &str, bytes: u64) -> Removed {
    Removed {
        recipe: cargo(),
        place: at(place),
        dir: ArtifactDir::new("target").unwrap(),
        bytes: Bytes::new(bytes),
    }
}

fn kept_events(h: &Harness) -> Vec<(WorkspaceKey, Kept)> {
    h.store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ArtifactKept {
                workspace, reason, ..
            } => Some((workspace, reason)),
            _ => None,
        })
        .collect()
}

/// A build of mine, as the process table lists it, working in `place`.
fn build_in(h: &Harness, pid: u32, place: Location) {
    let identity = ProcessIdentity::new(pid, EARLIER);
    let seen = ProcessSeen {
        identity,
        parent: None,
        command: Command::Read {
            program: "cargo".to_owned(),
            args: vec!["build".to_owned()],
        },
        owner: ProcessOwner::Mine,
    };
    h.processes.set_listing(vec![seen]);
    h.processes.set_location(identity, place);
}

/// A work tree the walk of the roots finds, which only the cargo recipe is
/// found in, with a `target` that was last written `written_ago` seconds ago.
fn a_trusted_work_tree(h: &Harness, workspace: &str, written_ago: i64) {
    h.workspaces.plant_discovery(&[workspace], &[]);
    h.cleaner.plant_places(workspace, &[("", "cargo")]);
    h.cleaner.plant_output(workspace, "cargo", "target", 4096);
    h.cleaner
        .script_output_times(workspace, &[OutputSeen::Written(ago(h, written_ago))]);
}

async fn declare(h: &Harness, path: &str) {
    h.app
        .keep(KeepRequest {
            path: PathBuf::from(path),
            owner: OwnerName::new("alpha").unwrap(),
            end: lanectl_core::domain::cleanup::KeepEnd::Never,
        })
        .await
        .unwrap();
}

// ── the known set ──────────────────────────────────────────────────────────

#[tokio::test]
async fn a_work_tree_under_a_root_with_no_job_joins_the_known_set_and_is_cleaned_when_its_output_is_old()
 {
    let h = harness(CleanMode::On);
    rest(&h, 10_000);
    a_trusted_work_tree(&h, D, 5000);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, D).removed, [removed_at("", 4096)]);
    assert_eq!(h.cleaner.removed(), [(D.to_owned(), "target".to_owned())]);
    // The walk asked for the root and skipped what recipes name as output.
    let finds = h.workspaces.find_questions();
    assert_eq!(finds.len(), 1, "the roots are walked once for a run");
    assert_eq!(finds[0].0[0].as_str(), ROOT);
    let skipped: Vec<_> = finds[0].1.iter().map(ToString::to_string).collect();
    for name in ["target", "build", ".gradle", "bin", "obj"] {
        assert!(skipped.contains(&name.to_owned()), "{name} in {skipped:?}");
    }
    // The discovered work tree is known to everything that is asked about
    // workspaces: where processes work, which overlap, which are held.
    assert!(
        h.processes
            .located()
            .iter()
            .all(|(_, known)| known.contains(&key(D)))
    );
    assert!(
        h.workspaces
            .overlap_questions()
            .iter()
            .all(|(_, known)| known.contains(&key(D)))
    );
    assert!(h.store.cleanings().is_empty(), "the hold is over");
}

#[tokio::test]
async fn a_work_tree_that_a_job_ran_in_and_that_was_found_is_one_workspace_with_the_time_of_its_job()
 {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.workspaces.plant_discovery(&[A], &[]);
    h.cleaner.plant_places(A, &[("", "cargo")]);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.cleaner.script_output_times(A, &[OutputSeen::NoOutput]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report.workspaces.len(), 1, "{report:?}");
    assert_eq!(report_of(&report, A).removed, [removed_at("", 10)]);
}

#[tokio::test]
async fn the_roots_are_not_walked_and_nothing_else_is_asked_when_the_mode_is_off() {
    let h = harness(CleanMode::Off);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    a_trusted_work_tree(&h, D, 5000);
    let listed = h.processes.list_calls();

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report.workspaces.len(), 1, "{report:?}");
    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::ModeOff)]
    );
    assert!(h.workspaces.find_questions().is_empty());
    assert!(h.cleaner.searched().is_empty());
    assert!(h.cleaner.clock_reads().is_empty());
    assert!(h.workspaces.keep_questions().is_empty());
    assert_eq!(h.processes.list_calls(), listed, "no listing");
}

#[tokio::test]
async fn no_root_set_means_the_walk_is_not_asked_and_only_the_workspaces_of_jobs_are_cleaned() {
    let h = Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(IDLE));
    }));
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    a_trusted_work_tree(&h, D, 5000);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert!(h.workspaces.find_questions().is_empty());
    assert_eq!(report.workspaces.len(), 1, "{report:?}");
    assert!(!is_in(&report, D));
}

#[tokio::test]
async fn a_workspace_a_job_ran_in_outside_every_root_is_not_looked_into_and_one_under_a_root_is() {
    let h = harness(CleanMode::On);
    ran_in(&h, HOME, 4001).await;
    ran_in(&h, A, 4002).await;
    rest(&h, 10_000);
    for workspace in [HOME, A] {
        h.cleaner.plant_places(workspace, &[("", "cargo")]);
        h.cleaner.plant_output(workspace, "cargo", "target", 10);
        h.cleaner
            .script_output_times(workspace, &[OutputSeen::NoOutput]);
    }

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let home = report_of(&report, HOME);
    assert_eq!(home.kept, [Kept::Workspace(KeepReason::OutsideRoots)]);
    assert!(home.removed.is_empty());
    assert_eq!(report_of(&report, A).removed, [removed_at("", 10)]);
    let searched: Vec<WorkspaceKey> = h
        .cleaner
        .searched()
        .into_iter()
        .map(|(workspace, _)| workspace)
        .collect();
    assert!(!searched.contains(&key(HOME)), "{searched:?}");
    assert!(searched.contains(&key(A)), "{searched:?}");
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
    let recorded = kept_events(&h);
    assert!(
        recorded
            .iter()
            .all(|(workspace, _)| *workspace != key(HOME)),
        "a workspace outside the roots is reported, not recorded: {recorded:?}"
    );
}

#[tokio::test]
async fn a_workspace_under_a_root_that_could_not_be_walked_is_kept_for_that_and_not_called_outside()
{
    // Two roots: `/work`, walked, and `/gone`, which the walk could not read.
    const GONE: &str = "/gone";
    const UNDER_GONE: &str = "/gone/app";
    let h = Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(IDLE));
        args.cleanup.roots = Some(vec![PathBuf::from(ROOT), PathBuf::from(GONE)]);
    }));
    h.workspaces.plant_discovery(&[], &[GONE]);
    ran_in(&h, UNDER_GONE, 4001).await;
    ran_in(&h, A, 4002).await;
    ran_in(&h, HOME, 4003).await;
    rest(&h, 10_000);
    for workspace in [UNDER_GONE, A, HOME] {
        h.cleaner.plant_places(workspace, &[("", "cargo")]);
        h.cleaner.plant_output(workspace, "cargo", "target", 10);
        h.cleaner
            .script_output_times(workspace, &[OutputSeen::NoOutput]);
    }

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, UNDER_GONE).kept,
        [Kept::Workspace(KeepReason::RootUnreadable)]
    );
    assert_eq!(
        report_of(&report, HOME).kept,
        [Kept::Workspace(KeepReason::OutsideRoots)]
    );
    assert_eq!(report_of(&report, A).removed, [removed_at("", 10)]);
    let searched: Vec<WorkspaceKey> = h
        .cleaner
        .searched()
        .into_iter()
        .map(|(workspace, _)| workspace)
        .collect();
    assert!(!searched.contains(&key(UNDER_GONE)), "{searched:?}");
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
    assert_eq!(
        report
            .unreadable
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        [GONE]
    );
    let recorded = kept_events(&h);
    assert!(
        recorded
            .iter()
            .all(|(workspace, _)| *workspace != key(UNDER_GONE)),
        "a workspace under a root that could not be walked is reported, not recorded: {recorded:?}"
    );
}

#[tokio::test]
async fn a_directory_under_a_root_that_could_not_be_read_is_in_the_report_and_nothing_is_removed_there()
 {
    let h = harness(CleanMode::On);
    rest(&h, 10_000);
    h.workspaces.plant_discovery(&[], &["/work/secret"]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert!(report.workspaces.is_empty());
    assert_eq!(
        report
            .unreadable
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["/work/secret"]
    );
    assert!(h.cleaner.removal_calls().is_empty());
}

// ── the activity of a workspace ────────────────────────────────────────────

#[tokio::test]
async fn an_output_written_lately_keeps_a_work_tree_as_recently_used_and_an_older_one_does_not() {
    let h = harness(CleanMode::On);
    rest(&h, 10_000);
    // Written 10 s ago: inside idle_after.
    a_trusted_work_tree(&h, D, 10);
    // Written 1800 s ago: exactly idle_after is idle.
    h.workspaces.plant_discovery(&[D, E], &[]);
    h.cleaner.plant_places(E, &[("", "cargo")]);
    h.cleaner.plant_output(E, "cargo", "target", 5);
    h.cleaner
        .script_output_times(E, &[OutputSeen::Written(ago(&h, IDLE as i64))]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, D).kept,
        [Kept::Workspace(KeepReason::RecentlyUsed)]
    );
    assert_eq!(report_of(&report, E).removed, [removed_at("", 5)]);
    assert_eq!(h.cleaner.removed(), [(E.to_owned(), "target".to_owned())]);
    // Recently used is a reason that is true at every run for as long as it
    // lasts: it is in the report and not in the record.
    assert!(kept_events(&h).is_empty());
}

#[tokio::test]
async fn a_work_tree_with_no_job_and_a_recipe_that_is_not_trusted_is_not_tracked_and_not_recorded()
{
    let h = harness(CleanMode::On);
    rest(&h, 10_000);
    h.workspaces.plant_discovery(&[D], &[]);
    // The default places of the fake hold every recipe, among them untrusted
    // ones (gradle, dotnet).
    h.cleaner.plant_output(D, "cargo", "target", 4096);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, D).kept,
        [Kept::Workspace(KeepReason::NotTracked)]
    );
    assert!(
        h.cleaner.clock_reads().is_empty(),
        "the time is not asked for when a recipe is not trusted"
    );
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(kept_events(&h).is_empty(), "{:?}", kept_events(&h));
}

#[tokio::test]
async fn a_work_tree_with_no_job_and_no_output_is_not_reported_and_not_recorded() {
    let h = harness(CleanMode::On);
    rest(&h, 10_000);
    h.workspaces.plant_discovery(&[D], &[]);
    h.cleaner.plant_places(D, &[("", "cargo")]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert!(!is_in(&report, D), "{report:?}");
    assert_eq!(h.cleaner.clock_reads().len(), 1);
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.store.watch_events().is_empty());
    assert!(h.store.cleanings().is_empty(), "nothing was held");
}

#[tokio::test]
async fn an_output_that_could_not_be_read_keeps_the_workspace_with_or_without_a_job() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.cleaner.plant_places(A, &[("", "cargo")]);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.cleaner.script_output_times(A, &[OutputSeen::Unreadable]);
    a_trusted_work_tree(&h, D, 5000);
    h.workspaces.plant_discovery(&[A, D], &[]);
    h.cleaner.script_output_times(D, &[OutputSeen::Unreadable]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    for workspace in [A, D] {
        assert_eq!(
            report_of(&report, workspace).kept,
            [Kept::Workspace(KeepReason::ActivityUnknown)],
            "{workspace}"
        );
    }
    assert!(h.cleaner.removal_calls().is_empty());
    // A clue that could not be read is something to look into: recorded.
    assert_eq!(kept_events(&h).len(), 2);
}

#[tokio::test]
async fn a_place_that_could_not_be_searched_keeps_the_workspace_before_any_time_is_read() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.cleaner.plant_places(A, &[("", "cargo")]);
    h.cleaner.plant_unreadable_place(A, "locked");
    h.cleaner.plant_output(A, "cargo", "target", 10);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::ActivityUnknown)]
    );
    assert!(h.cleaner.clock_reads().is_empty());
    assert!(h.cleaner.removal_calls().is_empty());
}

#[tokio::test]
async fn a_job_that_is_old_does_not_hide_an_output_that_was_written_lately() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.cleaner.plant_places(A, &[("", "cargo")]);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.cleaner
        .script_output_times(A, &[OutputSeen::Written(ago(&h, 5))]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::RecentlyUsed)]
    );
    assert!(h.cleaner.removal_calls().is_empty());
}

#[tokio::test]
async fn the_time_of_the_output_is_read_again_after_the_hold_and_a_build_in_between_is_seen() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.cleaner.plant_places(A, &[("", "cargo")]);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    // The first read: long ago. The second, after the hold: just now.
    h.cleaner.script_output_times(
        A,
        &[
            OutputSeen::Written(ago(&h, 5000)),
            OutputSeen::Written(ago(&h, 1)),
        ],
    );

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(h.cleaner.clock_reads().len(), 2);
    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::RecentlyUsed)]
    );
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    // The places were searched twice as well: once before the hold, once after.
    assert_eq!(h.cleaner.searched().len(), 2);
}

#[tokio::test]
async fn a_place_that_becomes_unreadable_between_the_looks_is_seen_by_the_second_plan() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.cleaner.plant_places(A, &[("", "cargo")]);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let cleaner = h.cleaner.clone();
    // Right after the keeps are asked for the second look, which is just
    // before the second search of the places.
    h.workspaces.after_keep_question(2, move || {
        cleaner.plant_unreadable_place(A, "appeared");
    });

    let report = h.app.clean(everywhere(false)).await.unwrap();

    // The first search found nothing wrong, so the workspace was held, and the
    // second search is the one that sees the place.
    assert_eq!(h.cleaner.searched().len(), 2);
    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::ActivityUnknown)]
    );
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.store.cleanings().is_empty());
}

// ── what is recorded ───────────────────────────────────────────────────────

#[tokio::test]
async fn a_workspace_on_another_volume_is_in_the_report_and_not_in_the_record() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.probe.set_volume_of(A, VolumeAnswer::Other);

    let report = h
        .app
        .clean(CleanRequest {
            scope: volume_scope(),
            dry_run: false,
            cancel: lanectl_core::app::CleanCancel::never(),
            urgency: lanectl_core::domain::cleanup::Urgency::Routine,
        })
        .await
        .unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::OtherVolume)]
    );
    assert!(kept_events(&h).is_empty());
}

// ── busy, holds and the dry run ────────────────────────────────────────────

#[tokio::test]
async fn a_work_tree_with_a_build_running_in_it_is_busy() {
    let h = harness(CleanMode::On);
    rest(&h, 10_000);
    a_trusted_work_tree(&h, D, 5000);
    build_in(&h, 5001, Location::Within(key(D)));

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, D).kept,
        [Kept::Workspace(KeepReason::Busy)]
    );
    assert!(h.cleaner.removal_calls().is_empty());
}

#[tokio::test]
async fn a_dry_run_makes_the_decisions_of_the_mode_on_and_removes_and_holds_nothing() {
    let on = harness(CleanMode::On);
    let dry = harness(CleanMode::On);
    let mut reports = Vec::new();
    for (h, dry_run) in [(&on, false), (&dry, true)] {
        rest(h, 10_000);
        a_trusted_work_tree(h, D, 5000);
        h.workspaces.plant_discovery(&[D, E], &[]);
        h.cleaner.plant_places(E, &[("", "cargo")]);
        h.cleaner.plant_output(E, "cargo", "target", 77);
        h.cleaner
            .script_output_times(E, &[OutputSeen::Written(ago(h, 1))]);
        reports.push(h.app.clean(everywhere(dry_run)).await.unwrap());
    }

    assert_eq!(reports[0].workspaces, reports[1].workspaces);
    assert_eq!(on.cleaner.removed().len(), 1);
    assert!(dry.cleaner.removal_calls().is_empty());
    assert_eq!(dry.cleaner.measured(), on.cleaner.measured());
    assert!(dry.store.cleanings().is_empty());
}

// ── places below the workspace ─────────────────────────────────────────────

#[tokio::test]
async fn the_output_of_each_place_is_removed_by_its_own_path_and_reported_with_its_place() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.cleaner
        .plant_places(A, &[("", "cargo"), ("crates/x", "cargo")]);
    h.cleaner.plant_output(A, "cargo", "target", 100);
    h.cleaner
        .plant_output_at(A, "crates/x", "cargo", "target", 200);
    h.cleaner
        .script_output_times(A, &[OutputSeen::Written(ago(&h, 5000))]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).removed,
        [removed_at("", 100), removed_at("crates/x", 200)]
    );
    assert_eq!(
        h.cleaner.removed(),
        [
            (A.to_owned(), "target".to_owned()),
            (A.to_owned(), "crates/x/target".to_owned()),
        ]
    );
    let reads = h.cleaner.clock_reads();
    assert_eq!(
        reads[0].1,
        [
            (PlaceDir::root(), ArtifactDir::new("target").unwrap()),
            (at("crates/x"), ArtifactDir::new("target").unwrap()),
        ]
    );
    // What was removed is one record, with the place of each directory.
    let purged: Vec<_> = h
        .store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ArtifactsPurged { removed, .. } => Some(removed),
            _ => None,
        })
        .collect();
    assert_eq!(
        purged,
        [vec![removed_at("", 100), removed_at("crates/x", 200)]]
    );
}

#[tokio::test]
async fn a_directory_that_fails_in_one_place_does_not_hide_the_same_name_in_another() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.cleaner
        .plant_places(A, &[("", "cargo"), ("crates/x", "cargo")]);
    h.cleaner.plant_output(A, "cargo", "target", 100);
    h.cleaner
        .plant_output_at(A, "crates/x", "cargo", "target", 200);
    h.cleaner.fail_removing_at(A, "crates/x", "target");
    h.cleaner
        .script_output_times(A, &[OutputSeen::Written(ago(&h, 5000))]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let found = report_of(&report, A);
    assert_eq!(found.removed, [removed_at("", 100)]);
    assert_eq!(
        found.kept,
        [Kept::Failed {
            recipe: cargo(),
            place: at("crates/x"),
            dir: ArtifactDir::new("target").unwrap(),
        }]
    );
}

// ── boundaries ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_work_tree_nested_in_another_is_a_boundary_for_the_outer_one_and_a_target_of_its_own() {
    let h = harness(CleanMode::On);
    ran_in(&h, OUTER, 4001).await;
    rest(&h, 10_000);
    h.workspaces.plant_discovery(&[NESTED], &[]);
    h.workspaces.plant_overlap(OUTER, &[NESTED]);
    h.workspaces.plant_overlap(NESTED, &[OUTER]);
    // The outer one has its own output and a project in the nested tree's
    // directory that must be left to the nested one.
    h.cleaner
        .plant_places(OUTER, &[("", "cargo"), ("trees/x", "cargo")]);
    h.cleaner.plant_output(OUTER, "cargo", "target", 100);
    h.cleaner
        .plant_output_at(OUTER, "trees/x", "cargo", "target", 999);
    h.cleaner
        .script_output_times(OUTER, &[OutputSeen::Written(ago(&h, 5000))]);
    h.cleaner.plant_places(NESTED, &[("", "cargo")]);
    h.cleaner.plant_output(NESTED, "cargo", "target", 300);
    h.cleaner
        .script_output_times(NESTED, &[OutputSeen::Written(ago(&h, 5000))]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    // The outer cleaning removed its own and not what is in the nested tree...
    assert_eq!(report_of(&report, OUTER).removed, [removed_at("", 100)]);
    // ... which the nested tree cleaned as a target of its own.
    assert_eq!(report_of(&report, NESTED).removed, [removed_at("", 300)]);
    assert_eq!(
        h.cleaner.removed(),
        [
            (OUTER.to_owned(), "target".to_owned()),
            (NESTED.to_owned(), "target".to_owned()),
        ]
    );
    // The nested work tree was given to the search of the outer one as a
    // boundary, and to the inspection of its directories; the outer one is
    // what the nested one is given (it is never inside a directory of it).
    let searched = h.cleaner.searched();
    let outer_first = searched
        .iter()
        .find(|(workspace, _)| *workspace == key(OUTER))
        .unwrap();
    assert_eq!(outer_first.1.paths().collect::<Vec<_>>(), [NESTED]);
    let inspected: Vec<Vec<String>> = h
        .cleaner
        .inspect_boundaries()
        .iter()
        .map(|boundaries| boundaries.paths().map(str::to_owned).collect())
        .collect();
    assert_eq!(inspected, [vec![NESTED.to_owned()], vec![OUTER.to_owned()]]);
}

#[tokio::test]
async fn a_build_in_a_work_tree_nested_in_another_keeps_the_outer_one_as_well() {
    let h = harness(CleanMode::On);
    ran_in(&h, OUTER, 4001).await;
    rest(&h, 10_000);
    h.workspaces.plant_discovery(&[NESTED], &[]);
    h.workspaces.plant_overlap(OUTER, &[NESTED]);
    h.workspaces.plant_overlap(NESTED, &[OUTER]);
    h.cleaner.plant_places(OUTER, &[("", "cargo")]);
    h.cleaner.plant_output(OUTER, "cargo", "target", 100);
    h.cleaner
        .script_output_times(OUTER, &[OutputSeen::Written(ago(&h, 5000))]);
    build_in(&h, 5001, Location::Within(key(NESTED)));

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, OUTER).kept,
        [Kept::Workspace(KeepReason::Busy)]
    );
    assert!(h.cleaner.removal_calls().is_empty());
}

#[tokio::test]
async fn a_keep_inside_a_workspace_is_gone_around_the_rest_is_cleaned_and_the_kept_directory_stays()
{
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    let inner = "/work/a/web";
    declare(&h, inner).await;
    h.workspaces
        .plant_keep_relation(A, inner, KeepRelation::Inside);
    h.cleaner.plant_places(
        A,
        &[("", "cargo"), ("web", "cargo"), ("services/api", "cargo")],
    );
    h.cleaner.plant_output(A, "cargo", "target", 100);
    h.cleaner.plant_output_at(A, "web", "cargo", "target", 555);
    h.cleaner
        .plant_output_at(A, "services/api", "cargo", "target", 200);
    h.cleaner
        .script_output_times(A, &[OutputSeen::Written(ago(&h, 5000))]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let found = report_of(&report, A);
    assert_eq!(
        found.removed,
        [removed_at("", 100), removed_at("services/api", 200)]
    );
    assert!(found.kept.is_empty(), "{:?}", found.kept);
    // Nothing of the kept directory was asked about, measured or removed.
    assert!(
        h.cleaner
            .inspected_at()
            .iter()
            .all(|(_, place)| *place != at("web"))
    );
    assert!(
        h.cleaner
            .measured()
            .iter()
            .all(|(_, dir)| !dir.starts_with("web"))
    );
    let searched = h.cleaner.searched();
    assert_eq!(searched[0].1.paths().collect::<Vec<_>>(), [inner]);
}

#[tokio::test]
async fn an_output_directory_that_holds_a_kept_directory_is_skipped_and_the_rest_is_cleaned() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    let release = "/work/a/target/release";
    declare(&h, release).await;
    h.workspaces
        .plant_keep_relation(A, release, KeepRelation::Inside);
    h.cleaner
        .plant_places(A, &[("", "cargo"), ("services/api", "cargo")]);
    h.cleaner.plant_output(A, "cargo", "target", 100);
    h.cleaner
        .plant_output_at(A, "services/api", "cargo", "target", 200);
    h.cleaner
        .script_output_times(A, &[OutputSeen::Written(ago(&h, 5000))]);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let found = report_of(&report, A);
    assert_eq!(found.removed, [removed_at("services/api", 200)]);
    assert_eq!(
        found.kept,
        [Kept::Directory {
            recipe: cargo(),
            place: PlaceDir::root(),
            dir: ArtifactDir::new("target").unwrap(),
            why: SkipReason::HoldsBoundary,
        }]
    );
    assert_eq!(
        h.cleaner.removed(),
        [(A.to_owned(), "services/api/target".to_owned())]
    );
    // A directory left alone for a boundary is true at every run: not recorded.
    assert!(kept_events(&h).is_empty(), "{:?}", kept_events(&h));
}

#[tokio::test]
async fn a_keep_that_covers_the_workspace_still_keeps_all_of_it() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    declare(&h, ROOT).await;
    h.workspaces
        .plant_keep_relation(A, ROOT, KeepRelation::Covers);
    h.cleaner.plant_output(A, "cargo", "target", 100);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let found = report_of(&report, A);
    assert!(matches!(
        found.kept.as_slice(),
        [Kept::Workspace(KeepReason::Declared(_))]
    ));
    assert!(h.cleaner.removal_calls().is_empty());
}

#[tokio::test]
async fn a_workspace_with_nothing_inside_it_to_go_around_inspects_with_no_boundary() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 10_000);
    h.cleaner.plant_output(A, "cargo", "target", 100);

    h.app.clean(everywhere(false)).await.unwrap();

    let boundaries = h.cleaner.inspect_boundaries();
    assert_eq!(boundaries.len(), 1);
    assert!(
        boundaries
            .iter()
            .all(lanectl_core::domain::cleanup::Boundaries::is_empty)
    );
}
