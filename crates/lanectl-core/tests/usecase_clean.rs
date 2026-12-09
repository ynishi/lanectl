//! `clean`: what it removes, what it keeps and says why, how it holds a
//! workspace in the queue while it works, and how the daemon runs it for a
//! disk alert and gives it up at a stop.
//!
//! Every directory here is planted in a scripted cleaner; nothing touches a
//! file system.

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

use common::{
    ChildScript, EARLIER, Failure, Harness, START, acquire_request, leave_waiting, run_request,
    secs, settings,
};
use lanectl_core::app::ports::Clock;
use lanectl_core::app::settings::{PartialDisk, PartialRecipe, PartialSettings};
use lanectl_core::app::{
    AcquireHolder, AcquireReport, CleanReport, CleanRequest, DaemonEnd, SourcedSettings, WaitMode,
    WorkspaceReport,
};
use lanectl_core::domain::cleanup::{
    ArtifactDir, ArtifactRule, CleanMode, CleanScope, Form, KeepReason, Kept, MarkerState,
    PlaceDir, Removed, SkipReason, TagState, VolumeAnswer, WorkspaceGroup,
};
use lanectl_core::domain::guard::{
    Command, GuardMode, Location, NoPlace, ProcessOwner, ProcessSeen, TableName, Whereabouts,
};
use lanectl_core::domain::health::{
    Alarm, Bytes, Conditioned, DiskReaction, DiskSlot, GaugeId, Level, Reaction, ReactionOrder,
    ReactionOwner, VolumeName,
};
use lanectl_core::domain::ids::{OwnerName, RecipeName, ResourceClass, WorkspaceKey};
use lanectl_core::domain::job::Signal;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::queue::{Cleaning, HoldDecision, InUse, Queue, WaitReason};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const A: &str = "/work/a";
const B: &str = "/work/b";
const INNER: &str = "/work/a/inner";
const GIB: u64 = 1024 * 1024 * 1024;
const GRACE: Span = Span::from_secs(5);

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

fn cargo() -> RecipeName {
    RecipeName::new("cargo").unwrap()
}

fn target_dir() -> ArtifactDir {
    ArtifactDir::new("target").unwrap()
}

/// What the settings of a test say about the cleanup: the mode, and how long
/// a workspace must have been idle.
fn cleaning_settings(mode: CleanMode, idle_after: u64) -> SourcedSettings {
    settings(|args| {
        args.cleanup.mode = Some(mode);
        args.cleanup.idle_after = Some(secs(idle_after));
    })
}

fn harness(mode: CleanMode, idle_after: u64) -> Harness {
    Harness::with_settings(cleaning_settings(mode, idle_after))
}

fn everywhere(dry_run: bool) -> CleanRequest {
    CleanRequest {
        scope: CleanScope::All,
        dry_run,
        cancel: lanectl_core::app::CleanCancel::never(),
        urgency: lanectl_core::domain::cleanup::Urgency::Routine,
    }
}

/// The alarm of the disk of `[health.disk]`, at its first level.
fn disk_alarm() -> Alarm {
    Alarm {
        gauge: GaugeId::Disk(DiskSlot::Main),
        level: Level::Warning,
    }
}

/// The scope of a disk alert on `/`: the only way to make one.
fn volume_scope() -> CleanScope {
    let order = ReactionOrder::Disk {
        alarm: disk_alarm(),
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
    let mut request = run_request("cargo", &["build"]);
    request.workspace = Some(PathBuf::from(workspace));
    h.app.run(request).await.unwrap();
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

fn removed_of(bytes: u64) -> Removed {
    Removed {
        recipe: cargo(),
        place: PlaceDir::root(),
        dir: target_dir(),
        bytes: Bytes::new(bytes),
    }
}

fn watch(h: &Harness) -> Vec<WatchEvent> {
    h.store.watch_events()
}

fn purged(h: &Harness) -> Vec<(WorkspaceKey, Vec<Removed>, bool)> {
    watch(h)
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ArtifactsPurged {
                workspace,
                removed,
                dry_run,
                ..
            } => Some((workspace, removed, dry_run)),
            _ => None,
        })
        .collect()
}

fn kept_events(h: &Harness) -> Vec<(WorkspaceKey, Kept)> {
    watch(h)
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::ArtifactKept {
                workspace, reason, ..
            } => Some((workspace, reason)),
            _ => None,
        })
        .collect()
}

/// A hold of `target`, as another lanectl process would have taken it.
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

/// A build of mine, as the process table lists it.
fn building(pid: u32) -> (ProcessSeen, ProcessIdentity) {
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
    (seen, identity)
}

/// A build that runs in `place`.
fn build_in(h: &Harness, pid: u32, place: Location) {
    let (seen, identity) = building(pid);
    h.processes.set_listing(vec![seen]);
    h.processes.set_location(identity, place);
}

// ── what is removed ────────────────────────────────────────────────────────

#[tokio::test]
async fn with_the_default_mode_nothing_is_removed_and_the_report_says_what_would_be() {
    let h = Harness::new();
    ran_in(&h, A, 4001).await;
    rest(&h, 2000);
    h.cleaner.plant_output(A, "cargo", "target", 4096);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report.mode, CleanMode::DryRun);
    let found = report_of(&report, A);
    assert_eq!(found.removed, [removed_of(4096)]);
    assert!(found.kept.is_empty(), "{:?}", found.kept);
    assert!(
        h.cleaner.removal_calls().is_empty(),
        "remove is never called"
    );
    assert_eq!(h.cleaner.measured(), [(A.to_owned(), "target".to_owned())]);
    assert_eq!(purged(&h), [(key(A), vec![removed_of(4096)], true)]);
    assert!(h.store.cleanings().is_empty(), "a dry run holds nothing");
}

#[tokio::test]
async fn with_the_mode_on_the_selected_directories_are_removed_and_recorded_with_their_sizes() {
    let h = harness(CleanMode::On, 1800);
    ran_in(&h, A, 4001).await;
    rest(&h, 2000);
    h.cleaner.plant_output(A, "cargo", "target", 7_000_000);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report.mode, CleanMode::On);
    assert_eq!(report_of(&report, A).removed, [removed_of(7_000_000)]);
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
    assert_eq!(purged(&h), [(key(A), vec![removed_of(7_000_000)], false)]);
    assert!(
        h.store.cleanings().is_empty(),
        "the hold is over when it is done"
    );
    assert!(kept_events(&h).is_empty());
}

#[tokio::test]
async fn only_the_directories_a_recipe_names_are_looked_for_and_a_directory_that_is_not_there_is_not_reported()
 {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let found = report_of(&report, A);
    assert!(
        found.removed.is_empty() && found.kept.is_empty(),
        "{found:?}"
    );
    assert_eq!(h.cleaner.inspected(), [key(A)]);
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(purged(&h).is_empty() && kept_events(&h).is_empty());
}

#[tokio::test]
async fn a_directory_the_cleaner_will_not_select_is_kept_with_its_reason() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant(
        A,
        "cargo",
        "target",
        MarkerState::Found,
        Form::Redirected,
        TagState::Valid,
    );

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let because = Kept::Directory {
        recipe: cargo(),
        place: PlaceDir::root(),
        dir: target_dir(),
        why: SkipReason::Redirected,
    };
    assert_eq!(report_of(&report, A).kept, std::slice::from_ref(&because));
    assert!(h.cleaner.removal_calls().is_empty());
    assert_eq!(kept_events(&h), [(key(A), because)]);
}

#[tokio::test]
async fn a_directory_that_fails_to_be_measured_or_removed_is_kept_and_the_others_go_on() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    for (recipe, dir) in [("cargo", "target"), ("gradle", "build"), ("dotnet", "obj")] {
        h.cleaner.plant_output(A, recipe, dir, 10);
    }
    h.cleaner.fail_measuring(A, "target");
    h.cleaner.fail_removing(A, "build");

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let found = report_of(&report, A);
    let obj = Removed {
        recipe: RecipeName::new("dotnet").unwrap(),
        place: PlaceDir::root(),
        dir: ArtifactDir::new("obj").unwrap(),
        bytes: Bytes::new(10),
    };
    assert_eq!(found.removed, [obj]);
    let failed = |recipe: &str, dir: &str| Kept::Failed {
        recipe: RecipeName::new(recipe).unwrap(),
        place: PlaceDir::root(),
        dir: ArtifactDir::new(dir).unwrap(),
    };
    assert!(
        found.kept.contains(&failed("cargo", "target")),
        "{:?}",
        found.kept
    );
    assert!(
        found.kept.contains(&failed("gradle", "build")),
        "{:?}",
        found.kept
    );
    assert_eq!(
        h.cleaner.removal_calls().len(),
        2,
        "target was never removed"
    );
    assert!(
        h.store.cleanings().is_empty(),
        "the hold ended whatever failed"
    );
}

#[tokio::test]
async fn a_directory_two_recipes_name_is_removed_once() {
    let rule = ArtifactRule::new("target", vec!["Cargo.toml".to_owned()], false).unwrap();
    let h = Harness::with_settings(settings(|args: &mut PartialSettings| {
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.recipes.insert(
            RecipeName::new("also-cargo").unwrap(),
            PartialRecipe {
                class: Some(ResourceClass::builtin().unwrap()),
                artifacts: Some(vec![rule]),
                ..PartialRecipe::default()
            },
        );
    }));
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.cleaner.plant_output(A, "also-cargo", "target", 10);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, A).removed.len(), 1);
    assert_eq!(h.cleaner.removal_calls().len(), 1);
}

// ── what is left alone ─────────────────────────────────────────────────────

#[tokio::test]
async fn the_mode_off_keeps_every_workspace_and_removes_nothing() {
    let h = harness(CleanMode::Off, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report.mode, CleanMode::Off);
    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::ModeOff)]
    );
    assert!(h.cleaner.inspected().is_empty());
    assert!(h.cleaner.removal_calls().is_empty() && h.store.cleanings().is_empty());
}

#[tokio::test]
async fn the_dry_run_flag_narrows_the_mode_on_and_removes_nothing() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);

    let report = h.app.clean(everywhere(true)).await.unwrap();

    assert_eq!(report.mode, CleanMode::DryRun);
    assert_eq!(report_of(&report, A).removed, [removed_of(10)]);
    assert!(h.cleaner.removal_calls().is_empty());
    assert_eq!(purged(&h), [(key(A), vec![removed_of(10)], true)]);
}

#[tokio::test]
async fn the_dry_run_flag_cannot_widen_a_mode_that_is_off_or_a_dry_run() {
    for mode in [CleanMode::Off, CleanMode::DryRun] {
        let h = harness(mode, 0);
        ran_in(&h, A, 4001).await;
        rest(&h, 1);
        h.cleaner.plant_output(A, "cargo", "target", 10);
        let report = h.app.clean(everywhere(false)).await.unwrap();
        assert_eq!(report.mode, mode);
        assert!(h.cleaner.removal_calls().is_empty(), "{mode:?}");
    }
}

#[tokio::test]
async fn a_workspace_used_less_than_idle_after_ago_is_kept_and_an_idle_one_is_cleaned() {
    let h = harness(CleanMode::On, 1800);
    ran_in(&h, A, 4001).await;
    rest(&h, 1500);
    ran_in(&h, B, 4002).await;
    rest(&h, 600);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.cleaner.plant_output(B, "cargo", "target", 10);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    // A was last used about 2100 s ago, B about 600 s ago.
    assert_eq!(report_of(&report, A).removed, [removed_of(10)]);
    assert_eq!(
        report_of(&report, B).kept,
        [Kept::Workspace(KeepReason::RecentlyUsed)]
    );
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
}

#[tokio::test]
async fn a_workspace_lanectl_never_ran_a_job_in_is_never_looked_at() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner
        .plant_output("/work/stranger", "cargo", "target", 10);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report.workspaces.len(), 1);
    assert_eq!(h.cleaner.inspected(), [key(A)]);
    assert!(h.cleaner.removal_calls().is_empty());
}

#[tokio::test]
async fn a_workspace_with_a_lease_a_waiting_job_or_an_overlapping_lease_is_in_use_with_the_mode_on_and_in_a_dry_run()
 {
    for mode in [CleanMode::On, CleanMode::DryRun] {
        // A lease in the workspace itself.
        let h = harness(mode, 0);
        ran_in(&h, A, 4001).await;
        lease_in(&h, "holder", A).await;
        h.cleaner.plant_output(A, "cargo", "target", 10);
        let report = h.app.clean(everywhere(false)).await.unwrap();
        assert_eq!(
            report_of(&report, A).kept,
            [Kept::InUse(InUse::Leased)],
            "{mode:?}"
        );
        assert!(h.cleaner.removal_calls().is_empty(), "{mode:?}");
        assert!(h.store.cleanings().is_empty(), "{mode:?}");

        // A job that waits for it, with the slot taken by another workspace.
        let h = harness(mode, 0);
        lease_in(&h, "holder", B).await;
        leave_waiting(&h, {
            let mut request = run_request("cargo", &["build"]);
            request.workspace = Some(PathBuf::from(A));
            request
        })
        .await;
        h.cleaner.plant_output(A, "cargo", "target", 10);
        let report = h.app.clean(everywhere(false)).await.unwrap();
        assert_eq!(
            report_of(&report, A).kept,
            [Kept::InUse(InUse::Waiting)],
            "{mode:?}"
        );
        assert!(h.cleaner.removal_calls().is_empty(), "{mode:?}");
    }
}

#[tokio::test]
async fn a_lease_in_an_overlapping_workspace_keeps_the_workspace_whichever_contains_the_other() {
    for mode in [CleanMode::On, CleanMode::DryRun] {
        // The lease is inside the workspace that is cleaned.
        let h = harness(mode, 0);
        ran_in(&h, A, 4001).await;
        lease_in(&h, "holder", INNER).await;
        h.workspaces.plant_overlap(A, &[INNER]);
        h.workspaces.plant_overlap(INNER, &[A]);
        h.cleaner.plant_output(A, "cargo", "target", 10);
        let report = h.app.clean(everywhere(false)).await.unwrap();
        assert_eq!(report_of(&report, A).kept, [Kept::InUse(InUse::Leased)]);
        assert_eq!(report_of(&report, INNER).kept, [Kept::InUse(InUse::Leased)]);

        // The lease is in the workspace that contains the one that is cleaned.
        let h = harness(mode, 0);
        ran_in(&h, INNER, 4002).await;
        lease_in(&h, "holder", A).await;
        h.workspaces.plant_overlap(A, &[INNER]);
        h.workspaces.plant_overlap(INNER, &[A]);
        h.cleaner.plant_output(INNER, "cargo", "target", 10);
        let report = h.app.clean(everywhere(false)).await.unwrap();
        assert_eq!(
            report_of(&report, INNER).kept,
            [Kept::InUse(InUse::Leased)],
            "{mode:?}"
        );
        assert!(h.cleaner.removal_calls().is_empty(), "{mode:?}");
    }
}

#[tokio::test]
async fn another_hold_on_an_overlapping_workspace_keeps_it_as_already_held() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    let holder = ProcessIdentity::new(777, EARLIER);
    h.processes.set_present(777, EARLIER);
    let now = START.saturating_add(secs(100));
    h.store
        .plant_cleaning(a_hold(A, holder, now, now.saturating_add(secs(100_000))));
    h.cleaner.plant_output(A, "cargo", "target", 10);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::InUse(InUse::AlreadyHeld)]
    );
    assert!(h.cleaner.removal_calls().is_empty());
    assert_eq!(
        h.store.cleanings().len(),
        1,
        "the other's hold is left alone"
    );
}

#[tokio::test]
async fn a_build_in_the_workspace_or_one_that_overlaps_it_keeps_it_busy() {
    for place in [A, INNER] {
        let h = harness(CleanMode::On, 0);
        ran_in(&h, A, 4001).await;
        rest(&h, 1);
        h.workspaces.plant_overlap(A, &[INNER]);
        build_in(&h, 5001, Location::Within(key(place)));
        h.cleaner.plant_output(A, "cargo", "target", 10);

        let report = h.app.clean(everywhere(false)).await.unwrap();

        assert_eq!(
            report_of(&report, A).kept,
            [Kept::Workspace(KeepReason::Busy)],
            "{place}"
        );
        assert!(h.cleaner.removal_calls().is_empty(), "{place}");
        assert!(h.store.cleanings().is_empty(), "{place}");
    }
}

#[tokio::test]
async fn a_build_somewhere_else_does_not_keep_the_workspace() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    build_in(&h, 5001, Location::Outside);
    h.cleaner.plant_output(A, "cargo", "target", 10);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, A).removed, [removed_of(10)]);
}

#[tokio::test]
async fn a_build_that_ended_before_its_place_was_read_does_not_keep_the_workspace() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    build_in(&h, 5001, Location::Gone);
    h.cleaner.plant_output(A, "cargo", "target", 10);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, A).removed, [removed_of(10)]);
}

#[tokio::test]
async fn a_build_whose_directory_cannot_be_read_keeps_the_workspace_unknown() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    let (seen, identity) = building(5001);
    h.processes.set_listing(vec![seen]);
    h.processes
        .set_whereabouts(identity, Whereabouts::Unknown(NoPlace::CwdUnreadable));
    h.cleaner.plant_output(A, "cargo", "target", 10);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::BusyUnknown)]
    );
    assert!(h.cleaner.removal_calls().is_empty());
}

#[tokio::test]
async fn a_build_whose_place_cannot_be_read_or_a_table_that_cannot_be_listed_keeps_the_workspace_unknown()
 {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    build_in(&h, 5001, Location::Unreadable);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let report = h.app.clean(everywhere(false)).await.unwrap();
    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::BusyUnknown)]
    );

    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.processes.fail_listing();
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let report = h.app.clean(everywhere(false)).await.unwrap();
    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::BusyUnknown)]
    );
    assert!(h.cleaner.removal_calls().is_empty());
}

#[tokio::test]
async fn a_writer_that_appears_after_the_hold_is_seen_by_the_second_look_and_the_hold_is_still_released()
 {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    // The first write of the cleaning is its hold; a build starts right after.
    let processes = h.processes.clone();
    h.store.after_write(h.store.writes() + 1, move || {
        let (seen, identity) = building(5001);
        processes.set_listing(vec![seen]);
        processes.set_location(identity, Location::Within(key(A)));
    });

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::Busy)]
    );
    assert!(
        h.cleaner.inspected().is_empty(),
        "nothing was looked at in the workspace"
    );
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    assert_eq!(
        kept_events(&h),
        [(key(A), Kept::Workspace(KeepReason::Busy))]
    );
}

#[tokio::test]
async fn a_table_that_cannot_be_listed_at_the_second_look_keeps_the_workspace_and_releases_the_hold()
 {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let processes = h.processes.clone();
    h.store
        .after_write(h.store.writes() + 1, move || processes.fail_listing());

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::BusyUnknown)]
    );
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_process_lanectl_cannot_name_cannot_hold_a_workspace_so_nothing_is_cleaned_in_either_mode()
 {
    for mode in [CleanMode::On, CleanMode::DryRun] {
        let h = harness(mode, 0);
        ran_in(&h, A, 4001).await;
        rest(&h, 1);
        h.processes.clear_current();
        h.cleaner.plant_output(A, "cargo", "target", 10);

        let report = h.app.clean(everywhere(false)).await.unwrap();

        assert_eq!(
            report_of(&report, A).kept,
            [Kept::OwnProcessUnreadable],
            "{mode:?}"
        );
        assert!(h.cleaner.removal_calls().is_empty(), "{mode:?}");
        assert!(h.store.cleanings().is_empty(), "{mode:?}");
    }
}

// ── the volume of a disk alert ─────────────────────────────────────────────

#[tokio::test]
async fn a_scope_over_a_volume_cleans_only_the_workspaces_on_it() {
    let h = harness(CleanMode::On, 0);
    for (workspace, child) in [(A, 4001), (B, 4002), ("/work/c", 4003)] {
        ran_in(&h, workspace, child).await;
        h.cleaner.plant_output(workspace, "cargo", "target", 10);
    }
    rest(&h, 1);
    h.probe.set_volume_of(A, VolumeAnswer::Same);
    h.probe.set_volume_of(B, VolumeAnswer::Other);
    // "/work/c" is on a volume nobody could name.

    let request = CleanRequest {
        scope: volume_scope(),
        dry_run: false,
        cancel: lanectl_core::app::CleanCancel::never(),
        urgency: lanectl_core::domain::cleanup::Urgency::Routine,
    };
    let report = h.app.clean(request).await.unwrap();

    assert_eq!(report_of(&report, A).removed, [removed_of(10)]);
    assert_eq!(
        report_of(&report, B).kept,
        [Kept::Workspace(KeepReason::OtherVolume)]
    );
    assert_eq!(
        report_of(&report, "/work/c").kept,
        [Kept::Workspace(KeepReason::VolumeUnknown)]
    );
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
    let asked: Vec<_> = h
        .probe
        .volume_questions()
        .into_iter()
        .map(|(workspace, volume)| (workspace.to_string(), volume.to_string()))
        .collect();
    assert_eq!(asked.len(), 3);
    assert!(asked.iter().all(|(_, volume)| volume == "/"));
}

#[tokio::test]
async fn a_scope_over_all_does_not_ask_which_volume_a_workspace_is_on() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.app.clean(everywhere(false)).await.unwrap();
    assert!(h.probe.volume_questions().is_empty());
}

// ── the hold ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn while_a_workspace_is_held_a_job_for_it_waits_with_the_reason_and_another_workspace_is_unaffected()
 {
    let h = Harness::with_settings(settings(|args: &mut PartialSettings| {
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.cleanup.max_hold = Some(secs(900));
    }));
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let gate = h.cleaner.hold_removals();
    let began = h.clock.now();

    // Another lanectl process, which sees the cleaning process (100) alive.
    let other = h.another_process(200);
    other.processes.set_present(100, EARLIER);
    let driver = async {
        gate.arrived().await;
        let held = h.store.cleanings();
        assert_eq!(held.len(), 1);
        let hold = &held[0];
        assert_eq!(hold.target(), &key(A));
        assert_eq!(hold.holder().name().as_str(), "lanectl-clean");
        assert_eq!(
            hold.holder().evidence(),
            &lanectl_core::domain::owner::Evidence::process(ProcessIdentity::new(100, EARLIER))
        );
        assert_eq!(hold.began_at(), began);
        assert_eq!(hold.until(), began.saturating_add(secs(900)));

        let refused = try_acquire(&other, "latecomer", A).await;
        assert!(
            matches!(
                refused,
                AcquireReport::Busy {
                    ahead: 0,
                    reason: WaitReason::WorkspaceBeingCleaned
                }
            ),
            "{refused:?}"
        );
        let elsewhere = try_acquire(&other, "elsewhere", B).await;
        assert!(
            matches!(elsewhere, AcquireReport::Granted { .. }),
            "{elsewhere:?}"
        );

        let status = h.status().await.unwrap();
        assert_eq!(status.cleanings.len(), 1);
        assert_eq!(status.cleanings[0].target(), &key(A));
        gate.open();
    };
    let (report, ()) = tokio::join!(h.app.clean(everywhere(false)), driver);

    assert_eq!(report.unwrap().workspaces.len(), 1);
    assert!(h.store.cleanings().is_empty());
    let after = try_acquire(&other, "after", A).await;
    // The slot is taken by the lease of "elsewhere", but the reason is no longer the hold.
    assert!(
        !matches!(
            after,
            AcquireReport::Busy {
                reason: WaitReason::WorkspaceBeingCleaned,
                ..
            }
        ),
        "{after:?}"
    );
}

#[tokio::test]
async fn a_hold_whose_holder_is_gone_is_taken_away_by_the_next_command() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    let holder = ProcessIdentity::new(777, EARLIER);
    let now = h.clock.now();
    h.store
        .plant_cleaning(a_hold(B, holder, now, now.saturating_add(secs(100_000))));
    // Its holder is there: a job for the workspace waits.
    h.processes.set_present(777, EARLIER);
    let refused = try_acquire(&h, "first", B).await;
    assert!(
        matches!(
            refused,
            AcquireReport::Busy {
                reason: WaitReason::WorkspaceBeingCleaned,
                ..
            }
        ),
        "{refused:?}"
    );
    assert_eq!(h.store.cleanings().len(), 1);

    // Its holder is gone: the next command that writes ends it and the job is placed.
    h.processes.set_absent(777);
    let granted = try_acquire(&h, "second", B).await;

    assert!(
        matches!(granted, AcquireReport::Granted { .. }),
        "{granted:?}"
    );
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_hold_past_its_time_is_taken_away_although_its_holder_lives() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    let holder = ProcessIdentity::new(777, EARLIER);
    h.processes.set_present(777, EARLIER);
    let now = h.clock.now();
    h.store
        .plant_cleaning(a_hold(B, holder, now, now.saturating_add(secs(1800))));
    rest(&h, 1799);
    let refused = try_acquire(&h, "early", B).await;
    assert!(matches!(refused, AcquireReport::Busy { .. }), "{refused:?}");

    rest(&h, 1);
    let granted = try_acquire(&h, "late", B).await;

    assert!(
        matches!(granted, AcquireReport::Granted { .. }),
        "{granted:?}"
    );
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn status_does_not_show_a_hold_that_is_over() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    let now = h.clock.now();
    let holder = ProcessIdentity::new(777, EARLIER);
    h.store
        .plant_cleaning(a_hold(B, holder, now, now.saturating_add(secs(10))));
    h.processes.set_present(777, EARLIER);
    assert_eq!(h.status().await.unwrap().cleanings.len(), 1);

    rest(&h, 10);

    assert!(h.status().await.unwrap().cleanings.is_empty());
    assert_eq!(h.store.cleanings().len(), 1, "status writes nothing");
}

#[tokio::test]
async fn a_cleaning_whose_closing_write_fails_leaves_its_hold_to_end_at_its_time_limit() {
    let h = Harness::with_settings(settings(|args: &mut PartialSettings| {
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.cleanup.max_hold = Some(secs(60));
    }));
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    // The hold is the first write, the closing one the second.
    h.store.fail_write(h.store.writes() + 2, Failure::Query);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, A).removed, [removed_of(10)]);
    assert_eq!(h.store.cleanings().len(), 1, "the hold is still stored");
    let refused = try_acquire(&h, "early", A).await;
    assert!(matches!(refused, AcquireReport::Busy { .. }), "{refused:?}");
    rest(&h, 60);
    let granted = try_acquire(&h, "late", A).await;
    assert!(
        matches!(granted, AcquireReport::Granted { .. }),
        "{granted:?}"
    );
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_store_that_cannot_write_the_hold_stops_the_run_with_an_error_and_holds_nothing() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.store.fail_write(h.store.writes() + 1, Failure::Query);

    let result = h.app.clean(everywhere(false)).await;

    assert!(result.is_err(), "{result:?}");
    assert!(h.store.cleanings().is_empty());
    assert!(h.cleaner.removal_calls().is_empty());
}

// ── the daemon ─────────────────────────────────────────────────────────────

/// Lets the daemon run until `done` holds.
async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..10_000 {
        if done() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("timed out waiting for {what}");
}

/// A process whose settings clean at a disk alert of `/data`, and whose clock
/// is moved by the test, with a workspace that lanectl has run a job in, on the
/// volume that ran short.
async fn alerting(mode: CleanMode) -> Harness {
    let h = Harness::with_settings(settings(|args: &mut PartialSettings| {
        args.timing.daemon_tick = Some(secs(10));
        args.timing.signal_grace = Some(GRACE);
        args.guard.mode = Some(GuardMode::Off);
        args.cleanup.mode = Some(mode);
        args.cleanup.idle_after = Some(secs(0));
        args.cleanup.max_hold = Some(secs(900));
        args.health.disk = Some(PartialDisk {
            path: Some(PathBuf::from("/data")),
            below: Some(Bytes::new(10 * GIB)),
            recover_above: Some(Bytes::new(12 * GIB)),
            hold: Some(secs(0)),
            on_alert: Some(vec![Conditioned::always(DiskReaction::Clean)]),
            critical: None,
        });
    }));
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.clock.set_auto(false);
    h.probe.set_disk_free(GIB);
    h.probe.set_volume_of(A, VolumeAnswer::Same);
    h.cleaner.plant_output(A, "cargo", "target", 4242);
    h
}

#[tokio::test]
async fn the_cleaning_of_a_disk_alert_is_run_over_the_volume_of_the_alert() {
    let h = alerting(CleanMode::On).await;
    let driver = async {
        until("the cleaning", || !purged(&h).is_empty()).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let asked = h.probe.volume_questions();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, key(A));
    assert_eq!(
        asked[0].1.as_str(),
        "/",
        "the volume the reading of the alert named"
    );
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
    assert_eq!(purged(&h), [(key(A), vec![removed_of(4242)], false)]);
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn the_cleaning_of_a_disk_alert_only_says_what_it_would_remove_with_the_default_mode() {
    let h = alerting(CleanMode::DryRun).await;
    let driver = async {
        until("the cleaning", || !purged(&h).is_empty()).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(purged(&h), [(key(A), vec![removed_of(4242)], true)]);
    assert!(h.cleaner.removal_calls().is_empty());
}

#[tokio::test]
async fn a_stop_while_a_cleaning_runs_gives_it_up_after_the_grace_and_leaves_its_hold() {
    let h = alerting(CleanMode::On).await;
    let gate = h.cleaner.hold_removals();
    let driver = async {
        gate.arrived().await;
        assert_eq!(
            h.store.cleanings().len(),
            1,
            "the removal runs under a hold"
        );
        h.signals.push(Signal::Terminate);
        until("the grace period", || h.clock.sleeps().contains(&GRACE)).await;
        h.clock.advance(GRACE);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Abandoned);
    assert_eq!(h.store.cleanings().len(), 1, "the last step did not run");
    assert!(h.cleaner.removed().is_empty(), "the removal never ended");
    assert!(purged(&h).is_empty(), "nothing was recorded as removed");
    let events = watch(&h);
    assert!(
        events.contains(&WatchEvent::ReactionAbandoned {
            at: h.clock.now(),
            owner: ReactionOwner::Gauge(disk_alarm())
        }),
        "{events:?}"
    );
    assert!(matches!(
        events.last(),
        Some(WatchEvent::DaemonStopped { .. })
    ));
}

#[tokio::test]
async fn the_hold_a_given_up_cleaning_left_ends_when_its_holder_is_gone() {
    let h = alerting(CleanMode::On).await;
    let gate = h.cleaner.hold_removals();
    let driver = async {
        gate.arrived().await;
        h.signals.push(Signal::Terminate);
        until("the grace period", || h.clock.sleeps().contains(&GRACE)).await;
        h.clock.advance(GRACE);
    };
    let (end, ()) = tokio::join!(h.daemon(), driver);
    assert_eq!(end.unwrap(), DaemonEnd::Abandoned);

    // The daemon's process ended with it; the next command finds the hold over.
    h.clock.set_auto(true);
    let other = h.another_process(200);
    let granted = try_acquire(&other, "next", A).await;

    assert!(
        matches!(granted, AcquireReport::Granted { .. }),
        "{granted:?}"
    );
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_cleaning_that_ends_before_the_stop_does_not_make_the_daemon_abandoned() {
    let h = alerting(CleanMode::On).await;
    let driver = async {
        until("the cleaning", || !purged(&h).is_empty()).await;
        h.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(h.daemon(), driver);
    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(
        !watch(&h)
            .iter()
            .any(|event| matches!(event, WatchEvent::ReactionAbandoned { .. }))
    );
}

// ── what a run that outlasts its first reads must still see ────────────────

/// A process of mine whose command cannot be read, as a process caught
/// between `fork` and `exec` is.
fn unreadable_command(pid: u32) -> (ProcessSeen, ProcessIdentity) {
    let identity = ProcessIdentity::new(pid, EARLIER);
    let seen = ProcessSeen {
        identity,
        parent: None,
        command: Command::Unreadable(TableName::of("")),
        owner: ProcessOwner::Mine,
    };
    (seen, identity)
}

// Both workspaces are idle when the run begins; a job ends in B while A is
// cleaned, which is after the run read the last use of B.
#[tokio::test]
async fn a_job_that_ends_in_a_workspace_while_another_is_cleaned_keeps_it_as_recently_used() {
    let h = harness(CleanMode::On, 1800);
    ran_in(&h, A, 4001).await;
    ran_in(&h, B, 4002).await;
    rest(&h, 2000);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.cleaner.plant_output(B, "cargo", "target", 20);
    let gate = h.cleaner.hold_removals();
    let driver = async {
        gate.arrived().await;
        // B was idle when the run read its last use; a job ends in it now.
        ran_in(&h, B, 4003).await;
        gate.open();
    };

    let (report, ()) = tokio::join!(h.app.clean(everywhere(false)), driver);

    let report = report.unwrap();
    assert_eq!(report_of(&report, A).removed, [removed_of(10)]);
    assert_eq!(
        report_of(&report, B).kept,
        [Kept::Workspace(KeepReason::RecentlyUsed)]
    );
    assert!(report_of(&report, B).removed.is_empty());
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
    assert_eq!(h.cleaner.inspected(), [key(A)], "B was never looked into");
    assert!(h.store.cleanings().is_empty(), "the hold of B was released");
}

#[tokio::test]
async fn a_workspace_first_used_during_a_run_is_in_the_group_of_the_holds_after_it() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    ran_in(&h, B, 4002).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.cleaner.plant_output(B, "cargo", "target", 20);
    let gate = h.cleaner.hold_removals();
    let driver = async {
        gate.arrived().await;
        ran_in(&h, "/work/c", 4003).await;
        gate.open();
    };

    let (report, ()) = tokio::join!(h.app.clean(everywhere(false)), driver);

    assert_eq!(report.unwrap().workspaces.len(), 2);
    let c = key("/work/c");
    let asked = h.workspaces.overlap_questions();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!((&asked[0].0, &asked[1].0), (&key(A), &key(B)));
    assert!(
        !asked[0].1.contains(&c),
        "A was looked at before C was used: {:?}",
        asked[0].1
    );
    assert!(
        asked[1].1.contains(&c),
        "B was looked at after C was used: {:?}",
        asked[1].1
    );
    // The look after the hold finds processes among the same workspaces.
    let located = h.processes.located();
    let last = located.last().unwrap();
    assert!(last.1.contains(&c), "{:?}", last.1);
}

#[tokio::test]
async fn a_workspace_kept_for_the_mode_or_a_recent_use_is_reported_and_not_recorded() {
    // The mode off.
    let h = harness(CleanMode::Off, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    for _ in 0..3 {
        let report = h.app.clean(everywhere(false)).await.unwrap();
        assert_eq!(
            report_of(&report, A).kept,
            [Kept::Workspace(KeepReason::ModeOff)]
        );
    }
    assert!(watch(&h).is_empty(), "{:?}", watch(&h));

    // A recent use, beside a workspace that is kept for a reason that is recorded.
    let h = harness(CleanMode::On, 1800);
    ran_in(&h, A, 4001).await;
    rest(&h, 2000);
    ran_in(&h, B, 4002).await;
    build_in(&h, 5001, Location::Within(key(A)));
    for _ in 0..3 {
        let report = h.app.clean(everywhere(false)).await.unwrap();
        assert_eq!(
            report_of(&report, B).kept,
            [Kept::Workspace(KeepReason::RecentlyUsed)]
        );
        assert_eq!(
            report_of(&report, A).kept,
            [Kept::Workspace(KeepReason::Busy)]
        );
    }
    assert_eq!(
        kept_events(&h),
        vec![(key(A), Kept::Workspace(KeepReason::Busy)); 3],
        "only what is recorded is, once for each run"
    );
}

#[tokio::test]
async fn a_directory_one_recipe_removes_and_another_skips_is_removed_and_not_also_kept() {
    let rule = ArtifactRule::new("target", vec!["Cargo.toml".to_owned()], false).unwrap();
    let h = Harness::with_settings(settings(|args: &mut PartialSettings| {
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.recipes.insert(
            RecipeName::new("also-cargo").unwrap(),
            PartialRecipe {
                class: Some(ResourceClass::builtin().unwrap()),
                artifacts: Some(vec![rule]),
                ..PartialRecipe::default()
            },
        );
    }));
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.cleaner.plant(
        A,
        "also-cargo",
        "target",
        MarkerState::Missing,
        Form::Plain,
        TagState::NotAsked,
    );

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let found = report_of(&report, A);
    assert_eq!(found.removed, [removed_of(10)]);
    assert!(found.kept.is_empty(), "{:?}", found.kept);
    assert!(kept_events(&h).is_empty(), "{:?}", kept_events(&h));
}

#[tokio::test]
async fn with_the_mode_off_the_process_table_and_the_volumes_are_not_looked_at() {
    let h = harness(CleanMode::Off, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    let (listed, located, slept) = (
        h.processes.list_calls(),
        h.processes.located().len(),
        h.clock.sleeps().len(),
    );

    let request = CleanRequest {
        scope: volume_scope(),
        dry_run: false,
        cancel: lanectl_core::app::CleanCancel::never(),
        urgency: lanectl_core::domain::cleanup::Urgency::Routine,
    };
    let report = h.app.clean(request).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::ModeOff)]
    );
    assert_eq!(h.processes.list_calls(), listed, "no listing");
    assert_eq!(h.processes.located().len(), located, "no locating");
    assert!(h.probe.volume_questions().is_empty(), "no volume asked");
    assert_eq!(h.clock.sleeps().len(), slept, "nothing waited for");
}

// ── a look that could not tell is made again ───────────────────────────────

/// A workspace `A` that is idle, with an output to remove, and a process of
/// mine whose command cannot be read, working in it. Returns the listing that
/// has the process and the listing that has not.
async fn with_a_process_between_fork_and_exec(h: &Harness) -> (Vec<ProcessSeen>, Vec<ProcessSeen>) {
    ran_in(h, A, 4001).await;
    rest(h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let (seen, identity) = unreadable_command(5001);
    h.processes.set_location(identity, Location::Within(key(A)));
    (vec![seen], Vec::new())
}

/// The waits a clean made after the point where `before` was taken.
fn waits_since(h: &Harness, before: usize) -> Vec<Span> {
    h.clock.sleeps().split_off(before)
}

#[tokio::test]
async fn a_first_look_that_could_not_tell_is_made_again_and_a_workspace_that_turns_out_idle_is_cleaned()
 {
    let h = harness(CleanMode::On, 0);
    let (unknown, idle) = with_a_process_between_fork_and_exec(&h).await;
    h.processes.script_listings(vec![unknown]);
    h.processes.set_listing(idle);
    let (listed, slept) = (h.processes.list_calls(), h.clock.sleeps().len());

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, A).removed, [removed_of(10)]);
    // The first look, the look again, and the look after the hold.
    assert_eq!(h.processes.list_calls() - listed, 3);
    let waits = waits_since(&h, slept);
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert!(waits.iter().all(|wait| wait.as_micros() > 0));
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_second_look_that_could_not_tell_is_made_again_and_the_hold_ends_in_a_cleaning() {
    let h = harness(CleanMode::On, 0);
    let (unknown, idle) = with_a_process_between_fork_and_exec(&h).await;
    h.processes.script_listings(vec![idle.clone(), unknown]);
    h.processes.set_listing(idle);
    let (listed, slept) = (h.processes.list_calls(), h.clock.sleeps().len());

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, A).removed, [removed_of(10)]);
    // The first look, the look after the hold, and the look again.
    assert_eq!(h.processes.list_calls() - listed, 3);
    assert_eq!(waits_since(&h, slept).len(), 1);
    assert!(h.store.cleanings().is_empty());
    assert!(kept_events(&h).is_empty());
}

#[tokio::test]
async fn a_first_look_that_stays_unknown_after_two_more_looks_keeps_the_workspace_without_a_hold() {
    let h = harness(CleanMode::On, 0);
    let (unknown, _) = with_a_process_between_fork_and_exec(&h).await;
    h.processes.set_listing(unknown);
    let (listed, slept, written) = (
        h.processes.list_calls(),
        h.clock.sleeps().len(),
        h.store.writes(),
    );

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::BusyUnknown)]
    );
    assert_eq!(
        h.processes.list_calls() - listed,
        3,
        "one look and two more"
    );
    assert_eq!(waits_since(&h, slept).len(), 2);
    assert!(h.cleaner.removal_calls().is_empty());
    assert_eq!(
        h.store.writes() - written,
        1,
        "only what was kept is written, no hold"
    );
}

#[tokio::test]
async fn a_second_look_that_stays_unknown_after_two_more_looks_keeps_the_workspace_and_ends_the_hold()
 {
    let h = harness(CleanMode::On, 0);
    let (unknown, idle) = with_a_process_between_fork_and_exec(&h).await;
    h.processes.script_listings(vec![idle]);
    h.processes.set_listing(unknown);
    let (listed, slept) = (h.processes.list_calls(), h.clock.sleeps().len());

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::BusyUnknown)]
    );
    // The first look, then the second look and two more.
    assert_eq!(h.processes.list_calls() - listed, 4);
    assert_eq!(waits_since(&h, slept).len(), 2);
    assert!(h.cleaner.inspected().is_empty());
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.store.cleanings().is_empty(), "the hold was released");
}

#[tokio::test]
async fn a_look_that_found_a_writer_is_not_made_again() {
    let h = harness(CleanMode::On, 0);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    build_in(&h, 5001, Location::Within(key(A)));
    let (listed, slept) = (h.processes.list_calls(), h.clock.sleeps().len());

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::Busy)]
    );
    assert_eq!(h.processes.list_calls() - listed, 1);
    assert!(waits_since(&h, slept).is_empty());
}
