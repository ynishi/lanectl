//! `keep` and `unkeep`, and what `clean` and `status` do with the keeps.
//!
//! Every directory is planted in a scripted cleaner and every relation of a
//! keep to a workspace in a scripted inspector; nothing touches a file system.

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

use common::listing::{identity, unreadable};
use common::{ChildScript, EARLIER, Failure, Harness, START, owner, run_request, secs, settings};
use lanectl_core::app::ports::Clock;
use lanectl_core::app::{
    CleanReport, CleanRequest, KeepError, KeepPathError, KeepRequest, UnkeepError, UnkeepRequest,
    WorkspaceReport,
};
use lanectl_core::domain::cleanup::{
    CleanMode, CleanScope, DeclaredKeep, Keep, KeepEnd, KeepLookup, KeepPath, KeepReason, KeepRef,
    KeepRelation, Kept,
};
use lanectl_core::domain::guard::Location;
use lanectl_core::domain::ids::{OwnerName, OwnerQuery, WorkspaceKey};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::watch::WatchEvent;

const A: &str = "/work/a";
const B: &str = "/work/b";
const INNER: &str = "/work/a/inner";

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

fn path(raw: &str) -> KeepPath {
    KeepPath::new(raw).unwrap()
}

fn harness(mode: CleanMode) -> Harness {
    Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(mode);
        args.cleanup.idle_after = Some(secs(0));
    }))
}

/// A harness whose settings name `lines` in `cleanup.keep`.
fn harness_with_lines(mode: CleanMode, lines: &[&str]) -> Harness {
    Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(mode);
        args.cleanup.idle_after = Some(secs(0));
        args.cleanup.keep = Some(lines.iter().map(PathBuf::from).collect());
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

/// A `run` of `cargo build` in `workspace` that ends at once.
async fn ran_in(h: &Harness, workspace: &str, child: u32) {
    h.processes.set_present(child, EARLIER);
    h.runner.script_child(ChildScript::exits(child, secs(1), 0));
    let mut request = run_request("cargo", &["build"]);
    request.workspace = Some(PathBuf::from(workspace));
    h.app.run(request).await.unwrap();
}

fn keep_of(raw: &str, by: &str, until: Option<Timestamp>) -> KeepRequest {
    KeepRequest {
        path: PathBuf::from(raw),
        owner: owner(by),
        end: until.map_or(KeepEnd::Never, KeepEnd::At),
    }
}

fn unkeep_of(raw: &str, by: &str) -> UnkeepRequest {
    UnkeepRequest {
        path: PathBuf::from(raw),
        owner: OwnerQuery::new(by).unwrap(),
    }
}

async fn declare(h: &Harness, raw: &str, by: &str) -> DeclaredKeep {
    h.app.keep(keep_of(raw, by, None)).await.unwrap().keep
}

fn report_of<'a>(report: &'a CleanReport, workspace: &str) -> &'a WorkspaceReport {
    report
        .workspaces
        .iter()
        .find(|entry| entry.workspace == key(workspace))
        .unwrap_or_else(|| panic!("{workspace} is not in {report:?}"))
}

fn declared_reason(keep: &DeclaredKeep) -> Kept {
    Kept::Workspace(KeepReason::Declared(KeepRef::Declared(keep.id)))
}

fn kept_events(h: &Harness) -> Vec<WatchEvent> {
    h.store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::ArtifactKept { .. }))
        .collect()
}

fn keep_events(h: &Harness) -> Vec<WatchEvent> {
    h.store
        .watch_events()
        .into_iter()
        .filter(|event| {
            matches!(
                event,
                WatchEvent::WorkspaceKept { .. } | WatchEvent::WorkspaceUnkept { .. }
            )
        })
        .collect()
}

fn rest(h: &Harness, seconds: u64) {
    h.clock.advance(secs(seconds));
}

// ── keep ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn keep_stores_the_declaration_and_records_that_it_was_made() {
    let h = Harness::new();
    let until = START.saturating_add(secs(3600));

    let declaration = h.app.keep(keep_of(A, "alpha", Some(until))).await.unwrap();

    let keep = &declaration.keep;
    assert_eq!(
        (&keep.path, &keep.owner, keep.at, keep.end),
        (&path(A), &owner("alpha"), START, KeepEnd::At(until))
    );
    assert_eq!(declaration.replaced, None);
    assert_eq!(h.store.keeps(), std::slice::from_ref(keep));
    assert_eq!(
        keep_events(&h),
        [WatchEvent::WorkspaceKept {
            at: START,
            path: path(A),
            by: owner("alpha"),
            end: KeepEnd::At(until),
        }]
    );
}

#[tokio::test]
async fn the_same_owner_keeping_a_path_again_replaces_its_own_keep_and_keeps_its_id() {
    let h = Harness::new();
    let first = h
        .app
        .keep(keep_of(A, "alpha", Some(START.saturating_add(secs(100)))))
        .await
        .unwrap();
    rest(&h, 10);

    let again = h.app.keep(keep_of(A, "alpha", None)).await.unwrap();

    assert_eq!(again.keep.id, first.keep.id);
    assert_eq!(again.keep.end, KeepEnd::Never);
    assert_eq!(again.keep.at, START.saturating_add(secs(10)));
    assert_eq!(again.replaced, Some(first.keep));
    assert_eq!(h.store.keeps(), [again.keep]);
    assert_eq!(keep_events(&h).len(), 2, "each declaration is an event");
}

#[tokio::test]
async fn another_owner_keeping_the_same_path_stands_beside_the_first() {
    let h = Harness::new();
    let alpha = declare(&h, A, "alpha").await;

    let beta = h.app.keep(keep_of(A, "beta", None)).await.unwrap();

    assert_eq!(beta.replaced, None);
    assert_ne!(beta.keep.id, alpha.id);
    assert_eq!(h.store.keeps(), [alpha, beta.keep]);
}

#[tokio::test]
async fn a_path_is_stored_in_one_spelling() {
    let h = Harness::new();
    let first = declare(&h, "/work/a/", "alpha").await;
    let second = declare(&h, "/work/./a", "alpha").await;

    assert_eq!(first.path, path(A));
    assert_eq!(second.path, path(A));
    assert_eq!(
        second.id, first.id,
        "one declaration for the path and owner"
    );
    assert_eq!(h.store.keeps().len(), 1);
}

#[tokio::test]
async fn a_keep_whose_end_is_not_later_than_now_is_refused_and_nothing_is_written() {
    let h = Harness::new();
    for until in [START, START.saturating_add(secs(0))] {
        let refused = h.app.keep(keep_of(A, "alpha", Some(until))).await;
        assert!(matches!(refused, Err(KeepError::Over)), "{refused:?}");
    }
    assert!(h.store.keeps().is_empty());
    assert!(keep_events(&h).is_empty());
}

#[tokio::test]
async fn a_path_that_is_not_absolute_is_refused_naming_why_and_nothing_is_written() {
    let h = Harness::new();

    let refused = h.app.keep(keep_of("work/a", "alpha", None)).await;
    assert!(
        matches!(refused, Err(KeepError::Path(KeepPathError::NotAbsolute))),
        "{refused:?}"
    );
    let refused = h.app.unkeep(unkeep_of("work/a", "alpha")).await;
    assert!(refused.is_err(), "{refused:?}");

    assert!(h.store.keeps().is_empty());
    assert!(h.store.watch_events().is_empty());
}

// ── unkeep ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_keep_declared_under_the_default_form_of_a_name_is_taken_back_by_that_name_only() {
    let h = harness_with_lines(CleanMode::DryRun, &[]);
    let old = DeclaredKeep {
        id: lanectl_core::domain::ids::KeepId::new(uuid::Uuid::from_u128(910)),
        path: path(A),
        owner: OwnerName::unnamed_run(123),
        at: START,
        end: KeepEnd::Never,
    };
    h.store.plant_keep(&old);

    let other = h.app.unkeep(unkeep_of(A, "run-124")).await.unwrap();
    assert_eq!(other.removed, None);
    assert_eq!(h.store.keeps().len(), 1);

    let done = h.app.unkeep(unkeep_of(A, "run-123")).await.unwrap();
    assert_eq!(done.removed, Some(old.clone()));
    assert!(h.store.keeps().is_empty());
    // The event names the owner of the declaration that was removed.
    assert!(h.store.watch_events().iter().any(|event| matches!(
        event,
        WatchEvent::WorkspaceUnkept { by, .. } if by == &old.owner
    )));
}

#[tokio::test]
async fn unkeep_removes_only_the_owners_keep_and_says_which_others_still_stand() {
    let h = harness_with_lines(CleanMode::DryRun, &[A]);
    let alpha = declare(&h, A, "alpha").await;
    let beta = declare(&h, A, "beta").await;
    declare(&h, B, "alpha").await;

    let report = h.app.unkeep(unkeep_of(A, "alpha")).await.unwrap();

    assert_eq!(report.path, path(A));
    assert_eq!(report.owner, OwnerQuery::new("alpha").unwrap());
    assert_eq!(report.removed, Some(alpha));
    assert_eq!(
        report.standing,
        [
            Keep::Declared(beta.clone()),
            Keep::Settings { path: path(A) }
        ]
    );
    let left: Vec<_> = h.store.keeps().iter().map(|keep| keep.id).collect();
    assert_eq!(left.len(), 2);
    assert!(left.contains(&beta.id));
    let unkept: Vec<_> = keep_events(&h)
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::WorkspaceUnkept { .. }))
        .collect();
    assert_eq!(
        unkept,
        [WatchEvent::WorkspaceUnkept {
            at: START,
            path: path(A),
            by: owner("alpha"),
            lapsed: None,
        }]
    );
}

#[tokio::test]
async fn unkeep_of_nothing_is_a_success_that_says_so_and_writes_nothing() {
    let h = Harness::new();
    let beta = declare(&h, A, "beta").await;
    let events_before = h.store.watch_events();

    let report = h.app.unkeep(unkeep_of(A, "alpha")).await.unwrap();

    assert_eq!(report.removed, None);
    assert_eq!(report.standing, [Keep::Declared(beta.clone())]);
    assert_eq!(h.store.keeps(), [beta]);
    assert_eq!(h.store.watch_events(), events_before);
    let nowhere = h
        .app
        .unkeep(unkeep_of("/work/never", "alpha"))
        .await
        .unwrap();
    assert_eq!(nowhere.removed, None);
    assert!(nowhere.standing.is_empty());
}

#[tokio::test]
async fn a_keep_that_has_ended_does_not_still_stand() {
    let h = Harness::new();
    declare(&h, A, "alpha").await;
    let until = START.saturating_add(secs(10));
    h.app.keep(keep_of(A, "beta", Some(until))).await.unwrap();
    rest(&h, 20);

    let report = h.app.unkeep(unkeep_of(A, "alpha")).await.unwrap();

    assert!(report.removed.is_some());
    assert!(report.standing.is_empty(), "{:?}", report.standing);
}

// ── clean ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_workspace_a_keep_covers_is_left_alone_and_the_report_names_who_asked() {
    for dry in [false, true] {
        let h = harness(CleanMode::On);
        ran_in(&h, A, 4001).await;
        rest(&h, 1);
        h.cleaner.plant_output(A, "cargo", "target", 10);
        let until = START.saturating_add(secs(100_000));
        let keep = h
            .app
            .keep(keep_of(A, "alpha", Some(until)))
            .await
            .unwrap()
            .keep;
        h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);

        let report = h.app.clean(everywhere(dry)).await.unwrap();

        let found = report_of(&report, A);
        assert_eq!(found.kept, [declared_reason(&keep)], "dry run {dry}");
        assert!(found.removed.is_empty());
        let reference = KeepRef::Declared(keep.id);
        let KeepLookup::Found(named) = found.keeps.find(&reference) else {
            panic!("the keep is among those judged");
        };
        assert_eq!(named.owner(), Some(&owner("alpha")));
        assert_eq!(named.end(), KeepEnd::At(until));
        assert!(h.cleaner.inspected().is_empty(), "nothing was looked at");
        assert!(h.cleaner.removal_calls().is_empty());
        assert!(h.store.cleanings().is_empty(), "no hold was taken");
    }
}

#[tokio::test]
async fn a_keep_that_covers_is_reported_and_not_written_to_the_record() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    ran_in(&h, B, 4002).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.cleaner.plant_output(B, "cargo", "target", 10);
    declare(&h, A, "alpha").await;
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, A).kept.len(), 1);
    assert!(kept_events(&h).is_empty(), "{:?}", kept_events(&h));
    assert_eq!(h.cleaner.removed(), [(B.to_owned(), "target".to_owned())]);
    let purged: Vec<_> = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::ArtifactsPurged { .. }))
        .collect();
    assert_eq!(purged.len(), 1, "only the workspace that was cleaned");
}

#[tokio::test]
async fn a_keep_inside_the_workspace_is_gone_around_and_the_rest_is_cleaned() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    declare(&h, INNER, "alpha").await;
    h.workspaces
        .plant_keep_relation(A, INNER, KeepRelation::Inside);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    // The keep no longer protects the whole workspace: it is a boundary, and
    // the output that does not hold it is removed.
    assert!(report_of(&report, A).kept.is_empty());
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
}

#[tokio::test]
async fn a_keep_that_is_apart_from_the_workspace_leaves_it_to_be_cleaned() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    declare(&h, B, "alpha").await;

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert!(report_of(&report, A).kept.is_empty());
    assert_eq!(report_of(&report, A).removed.len(), 1);
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
}

#[tokio::test]
async fn a_keep_that_has_expired_is_as_if_it_were_not_there() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let until = h.clock.now().saturating_add(secs(100));
    h.app.keep(keep_of(A, "alpha", Some(until))).await.unwrap();
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
    rest(&h, 200);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert!(report_of(&report, A).kept.is_empty());
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
    // The adapter was not even asked about the keep that ended.
    assert!(
        h.workspaces
            .keep_questions()
            .iter()
            .all(|(_, paths)| paths.is_empty()),
        "{:?}",
        h.workspaces.keep_questions()
    );
}

#[tokio::test]
async fn a_keep_that_could_not_be_read_keeps_the_workspace_and_says_so_without_recording_it() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let unreadable = declare(&h, B, "alpha").await;
    h.workspaces
        .plant_keep_relation(A, B, KeepRelation::Unknown);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let reason = KeepReason::KeepUnknown(KeepRef::Declared(unreadable.id));
    assert_eq!(report_of(&report, A).kept, [Kept::Workspace(reason)]);
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(kept_events(&h).is_empty());
}

#[tokio::test]
async fn the_keep_that_could_not_be_read_is_named_in_the_report_among_the_ones_judged() {
    let h = harness_with_lines(CleanMode::On, &["/work/line"]);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let fine = declare(&h, B, "alpha").await;
    let broken = declare(&h, "/work/zz", "beta").await;
    h.workspaces
        .plant_keep_relation(A, "/work/zz", KeepRelation::Unknown);
    h.workspaces
        .plant_keep_relation(A, "/work/line", KeepRelation::Unknown);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    // Declared keeps come before the lines of the settings, and the first one
    // that could not be read is the one named.
    let found = report_of(&report, A);
    assert_eq!(
        found.kept,
        [Kept::Workspace(KeepReason::KeepUnknown(KeepRef::Declared(
            broken.id
        )))]
    );
    let reference = KeepRef::Declared(broken.id);
    let KeepLookup::Found(named) = found.keeps.find(&reference) else {
        panic!("the keep is among those judged");
    };
    assert_eq!(named.path(), &path("/work/zz"));
    assert_eq!(named.owner(), Some(&owner("beta")));
    let fine = KeepRef::Declared(fine.id);
    assert!(matches!(found.keeps.find(&fine), KeepLookup::Found(_)));
    assert!(h.cleaner.removal_calls().is_empty());
}

#[tokio::test]
async fn a_keep_that_covers_is_the_answer_even_beside_one_that_could_not_be_read() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    declare(&h, "/work/a-first", "alpha").await;
    let covering = declare(&h, A, "beta").await;
    h.workspaces
        .plant_keep_relation(A, "/work/a-first", KeepRelation::Unknown);
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, A).kept, [declared_reason(&covering)]);
}

#[tokio::test]
async fn the_keeps_of_the_settings_keep_a_workspace_too_and_are_named_by_their_path() {
    let h = harness_with_lines(CleanMode::On, &[A]);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    let reference = KeepRef::Settings(path(A));
    let found = report_of(&report, A);
    assert_eq!(
        found.kept,
        [Kept::Workspace(KeepReason::Declared(reference.clone()))]
    );
    assert_eq!(
        found.keeps.find(&reference),
        KeepLookup::Found(&Keep::Settings { path: path(A) })
    );
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(
        h.store.keeps().is_empty(),
        "a line of the settings is never stored"
    );
}

#[tokio::test]
async fn with_the_mode_off_no_keep_is_asked_about() {
    let h = harness_with_lines(CleanMode::Off, &[A]);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    declare(&h, A, "alpha").await;
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(
        report_of(&report, A).kept,
        [Kept::Workspace(KeepReason::ModeOff)]
    );
    assert!(report_of(&report, A).keeps.all().is_empty());
    assert!(h.workspaces.keep_questions().is_empty());
}

#[tokio::test]
async fn a_dry_run_reports_the_same_keep_as_the_mode_on() {
    let on = harness(CleanMode::On);
    let dry = harness(CleanMode::On);
    let mut kept = Vec::new();
    for (h, dry_run) in [(&on, false), (&dry, true)] {
        ran_in(h, A, 4001).await;
        rest(h, 1);
        h.cleaner.plant_output(A, "cargo", "target", 10);
        declare(h, A, "alpha").await;
        h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
        let report = h.app.clean(everywhere(dry_run)).await.unwrap();
        kept.push(report_of(&report, A).kept.clone());
    }
    assert_eq!(kept[0], kept[1]);
    assert_eq!(kept[0].len(), 1);
}

#[tokio::test]
async fn two_owners_on_one_path_both_keep_it_and_the_first_in_order_is_named() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    let alpha = declare(&h, A, "alpha").await;
    let beta = declare(&h, A, "beta").await;
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);

    let report = h.app.clean(everywhere(false)).await.unwrap();
    assert_eq!(report_of(&report, A).kept, [declared_reason(&alpha)]);

    // alpha takes its word back: beta's keep still protects the workspace.
    h.app.unkeep(unkeep_of(A, "alpha")).await.unwrap();
    let report = h.app.clean(everywhere(false)).await.unwrap();
    assert_eq!(report_of(&report, A).kept, [declared_reason(&beta)]);
    assert!(h.cleaner.removal_calls().is_empty());

    h.app.unkeep(unkeep_of(A, "beta")).await.unwrap();
    let report = h.app.clean(everywhere(false)).await.unwrap();
    assert_eq!(report_of(&report, A).removed.len(), 1);
}

#[tokio::test]
async fn a_keep_declared_after_the_first_look_is_seen_by_the_second() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
    // The first question is answered before the hold; right after it a keep
    // is declared, which only the read of the hold's transaction can see.
    let store = h.store.clone();
    let planted = DeclaredKeep {
        id: lanectl_core::domain::ids::KeepId::new(uuid::Uuid::from_u128(900)),
        path: path(A),
        owner: owner("late"),
        at: START,
        end: KeepEnd::Never,
    };
    let to_plant = planted.clone();
    h.workspaces
        .after_keep_question(1, move || store.plant_keep(&to_plant));

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, A).kept, [declared_reason(&planted)]);
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    assert_eq!(h.workspaces.keep_questions().len(), 2, "asked twice");
}

/// The processes of a run in which the first look finds nothing and the
/// second cannot tell whether a build runs in `A` (a process of mine, whose
/// command cannot be read, works there), so the use case waits and looks
/// again.
fn second_look_cannot_tell(h: &Harness) {
    h.processes
        .script_listings(vec![Vec::new(), vec![unreadable(5001, None)]]);
    h.processes
        .set_location(identity(5001), Location::Within(key(A)));
}

fn late_keep() -> DeclaredKeep {
    DeclaredKeep {
        id: lanectl_core::domain::ids::KeepId::new(uuid::Uuid::from_u128(901)),
        path: path(A),
        owner: owner("late"),
        at: START,
        end: KeepEnd::Never,
    }
}

#[tokio::test]
async fn a_keep_declared_while_the_second_look_waits_is_seen_by_the_second_plan() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
    second_look_cannot_tell(&h);
    // The hold has been taken, and the keeps it read have none. The wait is
    // the first of this clean; a keep is declared while the use case waits.
    let slept = h.clock.sleeps().len();
    let (store, planted) = (h.store.clone(), late_keep());
    h.clock
        .after_sleep_asked(slept + 1, move || store.plant_keep(&planted));

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(h.clock.sleeps().len(), slept + 1, "the look waited once");
    assert_eq!(report_of(&report, A).kept, [declared_reason(&late_keep())]);
    assert!(h.cleaner.inspected().is_empty(), "nothing was looked at");
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    assert_eq!(
        h.workspaces.keep_questions().len(),
        2,
        "asked for each plan"
    );
}

#[tokio::test]
async fn when_the_keeps_cannot_be_read_again_the_ones_read_with_the_hold_are_used() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
    second_look_cannot_tell(&h);
    // A keep is declared right after the first question, so the hold's read
    // has it and the first plan has not. While the second look waits it is
    // taken back and the next read of the store fails: a read that worked would
    // find no keep, so only the keeps read with the hold can keep the workspace.
    let (store, planted) = (h.store.clone(), late_keep());
    h.workspaces
        .after_keep_question(1, move || store.plant_keep(&planted));
    let slept = h.clock.sleeps().len();
    let store = h.store.clone();
    h.clock.after_sleep_asked(slept + 1, move || {
        store.forget_keep(late_keep().id);
        store.fail_read(store.reads() + 1, Failure::Query);
    });

    let report = h.app.clean(everywhere(false)).await.unwrap();

    assert_eq!(report_of(&report, A).kept, [declared_reason(&late_keep())]);
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    assert_eq!(
        h.workspaces.keep_questions().len(),
        2,
        "asked for each plan"
    );
}

#[tokio::test]
async fn a_keep_taken_back_while_the_second_look_waits_no_longer_keeps_the_workspace() {
    let h = harness(CleanMode::On);
    ran_in(&h, A, 4001).await;
    rest(&h, 1);
    h.cleaner.plant_output(A, "cargo", "target", 10);
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
    second_look_cannot_tell(&h);
    let (store, planted) = (h.store.clone(), late_keep());
    h.workspaces
        .after_keep_question(1, move || store.plant_keep(&planted));
    let slept = h.clock.sleeps().len();
    let store = h.store.clone();
    h.clock
        .after_sleep_asked(slept + 1, move || store.forget_keep(late_keep().id));

    let report = h.app.clean(everywhere(false)).await.unwrap();

    // The same run as the one above, with the read that works: the keep that
    // was taken back is not there, so the workspace is cleaned.
    assert!(report_of(&report, A).kept.is_empty());
    assert_eq!(h.cleaner.removed(), [(A.to_owned(), "target".to_owned())]);
}

// ── the spelling of a place ────────────────────────────────────────────────

#[tokio::test]
async fn two_spellings_of_one_place_are_one_keep_and_unkeep_by_the_other_one_takes_it_back() {
    let h = Harness::new();
    h.workspaces.plant_link("/link/a", A);

    let first = h.app.keep(keep_of("/link/a", "alpha", None)).await.unwrap();
    assert_eq!(first.keep.path, path(A), "stored as the place it leads to");
    let again = h.app.keep(keep_of(A, "alpha", None)).await.unwrap();
    assert_eq!(
        again.keep.id, first.keep.id,
        "the same keep, declared again"
    );
    assert_eq!(again.replaced, Some(first.keep.clone()));
    assert_eq!(h.store.keeps().len(), 1);

    let report = h.app.unkeep(unkeep_of("/link/a/", "alpha")).await.unwrap();

    assert_eq!(report.path, path(A));
    assert_eq!(report.removed, Some(again.keep));
    assert!(h.store.keeps().is_empty());
    let after = h.app.unkeep(unkeep_of(A, "alpha")).await.unwrap();
    assert_eq!(after.removed, None, "there is nothing left to take back");
}

#[tokio::test]
async fn a_keep_given_by_the_place_is_taken_back_through_a_link_and_a_place_inside_a_link_follows()
{
    let h = Harness::new();
    h.workspaces.plant_link("/link/a", A);
    let kept = declare(&h, A, "alpha").await;
    let inner = declare(&h, "/link/a/inner", "alpha").await;
    assert_eq!(inner.path, path(INNER));

    let report = h.app.unkeep(unkeep_of("/link/a", "alpha")).await.unwrap();
    assert_eq!(report.removed, Some(kept));
    let report = h
        .app
        .unkeep(unkeep_of("/link/a/inner", "alpha"))
        .await
        .unwrap();
    assert_eq!(report.removed, Some(inner));
    assert!(h.store.keeps().is_empty());
}

#[tokio::test]
async fn a_relative_path_is_refused_before_the_file_system_is_asked() {
    let h = Harness::new();

    let refused = h.app.keep(keep_of("work/a", "alpha", None)).await;
    assert!(matches!(refused, Err(KeepError::Path(_))), "{refused:?}");
    let refused = h.app.unkeep(unkeep_of("work/a", "alpha")).await;
    assert!(matches!(refused, Err(UnkeepError::Path(_))), "{refused:?}");

    assert!(h.workspaces.resolve_questions().is_empty());
}

#[tokio::test]
async fn a_place_that_cannot_be_read_is_an_error_of_the_use_case_and_nothing_is_written() {
    let h = Harness::new();
    h.workspaces.plant_unreadable("/loop");

    let refused = h.app.keep(keep_of("/loop/x", "alpha", None)).await;
    assert!(matches!(refused, Err(KeepError::Resolve(_))), "{refused:?}");
    let refused = h.app.unkeep(unkeep_of("/loop", "alpha")).await;
    assert!(
        matches!(refused, Err(UnkeepError::Resolve(_))),
        "{refused:?}"
    );

    assert!(h.store.keeps().is_empty());
    assert!(h.store.watch_events().is_empty());
}

#[tokio::test]
async fn the_lines_of_the_settings_stay_as_they_are_written() {
    let h = harness_with_lines(CleanMode::DryRun, &["/link/a"]);
    h.workspaces.plant_link("/link/a", A);

    h.app.keep(keep_of("/link/a", "alpha", None)).await.unwrap();
    h.app.unkeep(unkeep_of("/link/a", "alpha")).await.unwrap();

    assert_eq!(
        h.workspaces.resolve_questions(),
        [PathBuf::from("/link/a"), PathBuf::from("/link/a")],
        "only the places given to the commands are spelled"
    );
    let status = h.status().await.unwrap();
    assert_eq!(
        status.keeps,
        [Keep::Settings {
            path: path("/link/a")
        }]
    );
}

// ── status ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn status_lists_the_keeps_in_force_with_who_asked_and_the_lines_of_the_settings() {
    let h = harness_with_lines(CleanMode::DryRun, &["/work/line"]);
    let forever = declare(&h, A, "alpha").await;
    let until = START.saturating_add(secs(50));
    let ending = h
        .app
        .keep(keep_of(B, "beta", Some(until)))
        .await
        .unwrap()
        .keep;

    let status = h.status().await.unwrap();

    assert_eq!(
        status.keeps,
        [
            Keep::Declared(forever.clone()),
            Keep::Declared(ending.clone()),
            Keep::Settings {
                path: path("/work/line")
            }
        ]
    );

    rest(&h, 60);
    let later = h.status().await.unwrap();
    assert_eq!(
        later.keeps,
        [
            Keep::Declared(forever),
            Keep::Settings {
                path: path("/work/line")
            }
        ],
        "the keep that ended is not listed"
    );
}

#[tokio::test]
async fn status_of_a_store_with_no_keeps_lists_none() {
    let h = Harness::new();
    assert!(h.status().await.unwrap().keeps.is_empty());
}
