//! `keep` and `unkeep`, and what `clean` and `status` do with the keeps.
//!
//! Every place a reclaim of space finds is planted in a scripted space and
//! every spelling of a path in a scripted inspector; nothing touches a file
//! system.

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

use common::{EARLIER, Harness, START, owner, secs, settings};
use lanectl_core::app::ports::Clock;
use lanectl_core::app::settings::PartialSpace;
use lanectl_core::app::{
    CleanCancel, CleanOutcome, CleanRequest, CleanRun, KeepError, KeepPathError, KeepRequest,
    UnkeepError, UnkeepRequest,
};
use lanectl_core::domain::cleanup::{DeclaredKeep, Keep, KeepEnd, KeepPath};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::ids::{OwnerName, OwnerQuery};
use lanectl_core::domain::space::{Band, Kind, Pressure};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::watch::WatchEvent;

const A: &str = "/work/a";
const B: &str = "/work/b";
const INNER: &str = "/work/a/inner";

fn path(raw: &str) -> KeepPath {
    KeepPath::new(raw).unwrap()
}

const A_TARGET: &str = "/work/a/target";
const B_TARGET: &str = "/work/b/target";

/// A harness whose settings name `lines` in `cleanup.keep`.
fn harness_with_lines(lines: &[&str]) -> Harness {
    Harness::with_settings(settings(|args| {
        args.cleanup.keep = Some(lines.iter().map(PathBuf::from).collect());
    }))
}

/// A harness whose `[space]` looks at `/work`, whose disk is far below the
/// free space asked for, and whose settings name `lines` in `cleanup.keep`.
fn space_harness(lines: &[&str]) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.cleanup.keep = Some(lines.iter().map(PathBuf::from).collect());
        args.space = Some(PartialSpace {
            root: Some(PathBuf::from("/work")),
            allow: vec!["/work".to_owned()],
            recover_above: Some(Bytes::new(1 << 40)),
            ..PartialSpace::default()
        });
    }));
    h.probe.set_disk_free(1 << 30);
    h
}

fn asked(run: CleanRun, pressure: Pressure) -> CleanRequest {
    CleanRequest {
        run,
        pressure,
        cancel: CleanCancel::never(),
    }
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
    let h = harness_with_lines(&[]);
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
    let h = harness_with_lines(&[A]);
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

/// The band of each place a survey shows, by its location.
async fn bands(h: &Harness) -> Vec<(String, Band)> {
    let report = h
        .app
        .clean(asked(CleanRun::Survey { sizes: false }, Pressure::Warning))
        .await
        .unwrap();
    let outcome = report.outcome;
    let CleanOutcome::Surveyed(survey) = outcome else {
        panic!("not a survey: {outcome:?}");
    };
    survey
        .items
        .into_iter()
        .map(|item| (item.location, item.band))
        .collect()
}

/// Plants the build output of `A` and of `B`, both idle.
fn plant_both(h: &Harness) {
    h.space.plant(A_TARGET, Kind::CargoTarget, 10, EARLIER);
    h.space.plant(B_TARGET, Kind::CargoTarget, 10, EARLIER);
}

#[tokio::test]
async fn a_keep_puts_the_places_it_touches_in_the_kept_band() {
    let h = space_harness(&[]);
    plant_both(&h);
    declare(&h, A, "alpha").await;

    let mut found = bands(&h).await;
    found.sort();

    assert_eq!(
        found,
        [
            (A_TARGET.to_owned(), Band::Kept),
            (B_TARGET.to_owned(), Band::Idle)
        ]
    );
}

#[tokio::test]
async fn a_keep_inside_a_place_keeps_the_place() {
    let h = space_harness(&[]);
    plant_both(&h);
    declare(&h, "/work/a/target/debug", "alpha").await;

    let found = bands(&h).await;

    assert!(
        found.contains(&(A_TARGET.to_owned(), Band::Kept)),
        "{found:?}"
    );
    assert!(
        found.contains(&(B_TARGET.to_owned(), Band::Idle)),
        "{found:?}"
    );
}

#[tokio::test]
async fn a_reclaim_at_the_warning_pressure_leaves_a_kept_place_and_takes_the_rest() {
    let h = space_harness(&[]);
    plant_both(&h);
    declare(&h, A, "alpha").await;

    let report = h
        .app
        .clean(asked(CleanRun::Reclaim, Pressure::Warning))
        .await
        .unwrap();

    assert!(
        matches!(report.outcome, CleanOutcome::Reclaimed(_)),
        "{report:?}"
    );
    assert_eq!(h.space.removed(), [B_TARGET.to_owned()]);
}

#[tokio::test]
async fn a_keep_that_has_ended_no_longer_keeps_a_place() {
    let h = space_harness(&[]);
    plant_both(&h);
    let until = h.clock.now().saturating_add(secs(100));
    h.app.keep(keep_of(A, "alpha", Some(until))).await.unwrap();
    rest(&h, 200);

    let found = bands(&h).await;

    assert!(
        found.contains(&(A_TARGET.to_owned(), Band::Idle)),
        "{found:?}"
    );
}

#[tokio::test]
async fn the_keeps_of_the_settings_keep_a_place_too_and_are_never_stored() {
    let h = space_harness(&[A]);
    plant_both(&h);

    let found = bands(&h).await;

    assert!(
        found.contains(&(A_TARGET.to_owned(), Band::Kept)),
        "{found:?}"
    );
    assert!(
        h.store.keeps().is_empty(),
        "a line of the settings is never stored"
    );
}

#[tokio::test]
async fn a_keep_taken_back_no_longer_keeps_a_place() {
    let h = space_harness(&[]);
    plant_both(&h);
    declare(&h, A, "alpha").await;
    declare(&h, A, "beta").await;

    h.app.unkeep(unkeep_of(A, "alpha")).await.unwrap();
    let found = bands(&h).await;
    assert!(
        found.contains(&(A_TARGET.to_owned(), Band::Kept)),
        "beta's keep still stands: {found:?}"
    );

    h.app.unkeep(unkeep_of(A, "beta")).await.unwrap();
    let found = bands(&h).await;
    assert!(
        found.contains(&(A_TARGET.to_owned(), Band::Idle)),
        "{found:?}"
    );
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
    let h = harness_with_lines(&["/link/a"]);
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
    let h = harness_with_lines(&["/work/line"]);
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
