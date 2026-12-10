//! `census`: a large directory is recorded once and again only when it has
//! grown, what cannot be told is neither small nor gone, and the census only
//! reads.
//!
//! The disk is a table the test scripts; no file system is touched.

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

use common::holding::{GIB, Survey, dir, outside};
use common::{Harness, START, settings};
use lanectl_core::app::CensusReport;
use lanectl_core::app::settings::PartialCensus;
use lanectl_core::domain::census::{DirState, Mismatch, TopDir};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::watch::WatchEvent;

const HOME: &str = "/home/me";

fn census_table() -> PartialCensus {
    PartialCensus {
        scan: vec![PathBuf::from(HOME)],
        top: 30,
        min_size: Bytes::new(2 * GIB),
        min_growth: Bytes::new(GIB),
    }
}

/// A process whose settings write the census.
fn harness() -> Harness {
    Harness::with_settings(settings(|args| {
        args.census = Some(census_table());
    }))
}

async fn census(h: &Harness) -> CensusReport {
    h.app.census().await.unwrap()
}

/// What the walk finds: these listed directories, and nothing else.
fn finds(h: &Harness, top: Vec<TopDir>) {
    h.ledger.script_survey(Survey {
        top,
        ..Survey::default()
    });
}

/// What the record says of the census.
fn recorded(h: &Harness) -> Vec<WatchEvent> {
    h.store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::DiskUnaccounted { .. }))
        .collect()
}

fn unaccounted_event(path: &str, residual: u64, reported_before: Option<u64>) -> WatchEvent {
    WatchEvent::DiskUnaccounted {
        at: START,
        dir: dir(path),
        residual: Bytes::new(residual),
        reported_before: reported_before.map(Bytes::new),
    }
}

// ── what is large ──────────────────────────────────────────────────────────

#[tokio::test]
async fn a_large_directory_is_recorded_at_its_residual() {
    let h = harness();
    finds(&h, vec![outside("/home/me/Library", 5 * GIB, None)]);

    let report = census(&h).await;

    assert_eq!(report.at, START);
    assert_eq!(report.findings.unaccounted.len(), 1);
    assert_eq!(report.findings.unaccounted[0].dir, dir("/home/me/Library"));
    assert_eq!(report.findings.unaccounted[0].residual, Bytes::new(5 * GIB));
    assert_eq!(report.recorded, 1);
    assert_eq!(
        recorded(&h),
        [unaccounted_event("/home/me/Library", 5 * GIB, None)]
    );
    // It only reads: the disk was walked once, and asked nothing else.
    assert_eq!(h.ledger.calls(), 1);
}

#[tokio::test]
async fn the_listed_directories_inside_a_directory_are_taken_from_it() {
    let h = harness();
    finds(
        &h,
        vec![
            outside("/home/me", 10 * GIB, None),
            outside("/home/me/Library", 9 * GIB, Some("/home/me")),
        ],
    );

    let report = census(&h).await;

    assert_eq!(report.findings.small, [dir("/home/me")]);
    assert_eq!(
        recorded(&h),
        [unaccounted_event("/home/me/Library", 9 * GIB, None)]
    );
}

#[tokio::test]
async fn the_walk_is_asked_for_the_roots_the_top_and_what_was_reported() {
    let h = harness();
    finds(&h, vec![outside("/home/me/Library", 5 * GIB, None)]);
    census(&h).await;
    census(&h).await;

    let asked = h.ledger.surveys();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].scan, [HOME]);
    assert_eq!(asked[0].top, 30);
    assert!(asked[0].reported.is_empty());
    assert_eq!(asked[1].reported, ["/home/me/Library"]);
}

#[tokio::test]
async fn the_same_directory_is_not_recorded_twice() {
    let h = harness();
    finds(&h, vec![outside("/home/me/Library", 5 * GIB, None)]);

    census(&h).await;
    let second = census(&h).await;

    assert_eq!(second.recorded, 0);
    assert_eq!(recorded(&h).len(), 1);
}

#[tokio::test]
async fn a_directory_that_grows_slowly_is_recorded_again_when_what_it_added_reaches_the_growth() {
    let h = harness();
    for (bytes, expected_events) in [(3 * GIB, 1), (3 * GIB + GIB / 2, 1), (4 * GIB + GIB / 5, 2)] {
        finds(&h, vec![outside("/home/me/Library", bytes, None)]);
        census(&h).await;
        assert_eq!(recorded(&h).len(), expected_events, "{bytes}");
    }
    assert_eq!(
        recorded(&h)[1],
        unaccounted_event("/home/me/Library", 4 * GIB + GIB / 5, Some(3 * GIB))
    );
    assert_eq!(
        h.store
            .census()
            .reported
            .residual_of(&dir("/home/me/Library")),
        Some(Bytes::new(4 * GIB + GIB / 5))
    );
}

#[tokio::test]
async fn a_directory_that_leaves_the_largest_and_comes_back_is_not_recorded_again() {
    let h = harness();
    finds(&h, vec![outside("/home/me/Library", 3 * GIB, None)]);
    census(&h).await;

    finds(&h, Vec::new());
    let away = census(&h).await;
    assert_eq!(away.recorded, 0);
    assert_eq!(
        h.store
            .census()
            .reported
            .residual_of(&dir("/home/me/Library")),
        Some(Bytes::new(3 * GIB)),
        "it is still there, so it stays reported"
    );

    finds(
        &h,
        vec![outside("/home/me/Library", 3 * GIB + GIB / 5, None)],
    );
    let back = census(&h).await;
    assert_eq!(back.recorded, 0);
    assert_eq!(recorded(&h).len(), 1);
}

#[tokio::test]
async fn a_directory_that_is_gone_leaves_the_reported_and_is_recorded_as_new_when_it_comes_back() {
    let h = harness();
    finds(&h, vec![outside("/home/me/Library", 3 * GIB, None)]);
    census(&h).await;

    h.ledger.script_survey(Survey {
        states: vec![(dir("/home/me/Library"), DirState::Gone)],
        ..Survey::default()
    });
    let gone = census(&h).await;
    assert_eq!(gone.findings.gone, [dir("/home/me/Library")]);
    assert!(
        h.store
            .census()
            .reported
            .residual_of(&dir("/home/me/Library"))
            .is_none()
    );

    finds(&h, vec![outside("/home/me/Library", 3 * GIB, None)]);
    census(&h).await;
    assert_eq!(
        recorded(&h),
        [
            unaccounted_event("/home/me/Library", 3 * GIB, None),
            unaccounted_event("/home/me/Library", 3 * GIB, None),
        ]
    );
}

#[tokio::test]
async fn a_directory_that_could_not_be_looked_at_is_not_taken_for_gone() {
    let h = harness();
    finds(&h, vec![outside("/home/me/Library", 3 * GIB, None)]);
    census(&h).await;

    h.ledger.script_survey(Survey {
        states: vec![(dir("/home/me/Library"), DirState::Unreadable)],
        ..Survey::default()
    });
    let report = census(&h).await;

    assert_eq!(report.findings.incomplete, [dir("/home/me/Library")]);
    assert!(report.findings.gone.is_empty());
    assert_eq!(
        h.store
            .census()
            .reported
            .residual_of(&dir("/home/me/Library")),
        Some(Bytes::new(3 * GIB))
    );
}

#[tokio::test]
async fn a_directory_that_could_not_be_read_and_sizes_that_do_not_add_up_are_not_recorded() {
    let h = harness();
    h.ledger.script_survey(Survey {
        top: vec![
            outside("/home/me/odd", GIB, None),
            outside("/home/me/sums", 5 * GIB, None),
            outside("/home/me/sums/a", 4 * GIB, Some("/home/me/sums")),
            outside("/home/me/sums/b", 4 * GIB, Some("/home/me/sums")),
        ],
        unreadable: vec![dir("/home/me/odd")],
        ..Survey::default()
    });

    let report = census(&h).await;

    // The two inside `sums` are large on their own, and recorded.
    assert_eq!(report.recorded, 2);
    assert!(
        recorded(&h).iter().all(|event| !matches!(
            event,
            WatchEvent::DiskUnaccounted { dir: listed, .. }
                if *listed == dir("/home/me/odd") || *listed == dir("/home/me/sums")
        )),
        "{:?}",
        recorded(&h)
    );
    assert_eq!(report.findings.incomplete, [dir("/home/me/odd")]);
    assert!(
        report
            .findings
            .small
            .iter()
            .all(|small| *small != dir("/home/me/odd"))
    );
    assert_eq!(
        report.findings.mismatch,
        [Mismatch {
            dir: dir("/home/me/sums"),
            size: Bytes::new(5 * GIB),
            explained: Bytes::new(8 * GIB),
        }]
    );

    // `status` shows what the census could not tell, and what did not add up.
    let status = h.status().await.unwrap();
    let view = status.health.census.expect("a census has run");
    assert_eq!(view.at, START);
    assert_eq!(view.incomplete, [dir("/home/me/odd")]);
    assert_eq!(view.mismatch.len(), 1);
}

#[tokio::test]
async fn the_status_shows_the_directories_the_last_census_found() {
    let h = harness();
    finds(&h, vec![outside("/home/me/Library", 5 * GIB, None)]);
    census(&h).await;

    let view = h.status().await.unwrap().health.census.unwrap();

    assert_eq!(view.at, START);
    assert_eq!(view.unaccounted.len(), 1);
    assert_eq!(view.unaccounted[0].dir, dir("/home/me/Library"));
}

// ── nothing without a table ────────────────────────────────────────────────

#[tokio::test]
async fn without_a_census_table_nothing_is_asked_and_nothing_is_recorded() {
    let h = Harness::new();
    h.ledger.script_survey(Survey {
        top: vec![outside("/home/me/Library", 5 * GIB, None)],
        ..Survey::default()
    });

    let report = census(&h).await;

    assert_eq!(report.recorded, 0);
    assert_eq!(report.findings, Default::default());
    assert_eq!(h.ledger.calls(), 0);
    assert!(recorded(&h).is_empty());
    assert!(h.store.census().last.is_none());
    assert!(h.status().await.unwrap().health.census.is_none());
}
