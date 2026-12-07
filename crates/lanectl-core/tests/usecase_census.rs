//! `census`: what the disk holds that no holding of the ledger accounts for is
//! recorded once and again only when it has grown, a transcript that goes over
//! its cap is warned about once and the warning leaves at its low mark, a size
//! or a placement that cannot be told is neither a finding nor a warning, and
//! nothing is ever removed or asked of a keep.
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

use common::holding::{GIB, Survey, dir, held_dir, outside};
use common::{Harness, START, settings};
use lanectl_core::app::CensusReport;
use lanectl_core::app::settings::{PartialCensus, PartialHolding, PartialSettings};
use lanectl_core::domain::census::{DirState, HeldSize, Mismatch, Placement, TopDir};
use lanectl_core::domain::cleanup::KeepRelation;
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::holding::{CapParts, HoldingKind, SizeCap, WarnChange};
use lanectl_core::domain::ids::HoldingName;
use lanectl_core::domain::watch::WatchEvent;
use lanectl_core::domain::worktree::Read;

const HOME: &str = "/home/me";
const TRANSCRIPTS: &str = "/home/me/.claude/projects";

fn transcripts_name() -> HoldingName {
    HoldingName::new("claude-transcripts").unwrap()
}

/// The transcripts of the agent, warned about above 30 GiB until 20 GiB.
fn transcripts() -> PartialHolding {
    PartialHolding {
        name: transcripts_name(),
        kind: HoldingKind::Transcript,
        root: PathBuf::from(TRANSCRIPTS),
        owner: None,
        grace: None,
        warn_above: Some(CapParts {
            high: Bytes::new(30 * GIB),
            low: Bytes::new(20 * GIB),
        }),
        when: None,
        sweep: None,
        engine: None,
        volumes: None,
    }
}

fn census_table() -> PartialCensus {
    PartialCensus {
        scan: vec![PathBuf::from(HOME)],
        top: 30,
        min_size: Bytes::new(2 * GIB),
        min_growth: Bytes::new(GIB),
    }
}

/// A process whose settings write the census and these holdings, and these
/// other edits.
fn harness_with(holdings: Vec<PartialHolding>, edit: impl FnOnce(&mut PartialSettings)) -> Harness {
    Harness::with_settings(settings(|args| {
        args.census = Some(census_table());
        args.holdings = Some(holdings);
        edit(args);
    }))
}

fn harness() -> Harness {
    harness_with(vec![transcripts()], |_| {})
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

/// The size of the root of the transcripts, as the walk read it.
fn transcripts_size(read: Read<u64>) -> HeldSize {
    HeldSize {
        holding: transcripts_name(),
        size: match read {
            Read::Got(bytes) => Read::Got(Bytes::new(bytes)),
            Read::Failed => Read::Failed,
        },
        within: None,
    }
}

/// The walk finds the transcripts at this size, and no listed directory.
fn transcripts_at(h: &Harness, read: Read<u64>) {
    h.ledger.script_survey(Survey {
        held: vec![transcripts_size(read)],
        ..Survey::default()
    });
}

/// What the record says of the census.
fn recorded(h: &Harness) -> Vec<WatchEvent> {
    h.store
        .watch_events()
        .into_iter()
        .filter(|event| {
            matches!(
                event,
                WatchEvent::DiskUnaccounted { .. } | WatchEvent::HoldingWarned { .. }
            )
        })
        .collect()
}

fn the_cap() -> SizeCap {
    SizeCap::new(Bytes::new(30 * GIB), Bytes::new(20 * GIB)).unwrap()
}

fn entered(gib: u64) -> WarnChange {
    WarnChange::Entered {
        size: Bytes::new(gib * GIB),
        cap: the_cap(),
    }
}

fn left(gib: u64) -> WarnChange {
    WarnChange::Left {
        size: Bytes::new(gib * GIB),
        cap: the_cap(),
    }
}

fn unaccounted_event(path: &str, residual: u64, reported_before: Option<u64>) -> WatchEvent {
    WatchEvent::DiskUnaccounted {
        at: START,
        dir: dir(path),
        residual: Bytes::new(residual),
        reported_before: reported_before.map(Bytes::new),
    }
}

// ── what is under no root ──────────────────────────────────────────────────

#[tokio::test]
async fn a_directory_under_no_root_is_recorded_and_nothing_is_removed() {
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
    // It only reads: nothing that removes was reached.
    assert!(h.cleaner.measured().is_empty());
    assert!(h.cleaner.removal_calls().is_empty());
    assert!(h.cleaner.tools_started().is_empty());
    assert_eq!(h.engine.calls(), 0);
    assert!(h.ledger.keep_questions().is_empty());
    assert!(h.ledger.measured().is_empty());
}

#[tokio::test]
async fn the_walk_is_asked_for_the_roots_the_holdings_the_top_and_what_was_reported() {
    let h = harness();
    finds(&h, vec![outside("/home/me/Library", 5 * GIB, None)]);
    census(&h).await;
    census(&h).await;

    let asked = h.ledger.surveys();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].scan, [HOME]);
    assert_eq!(
        asked[0].holdings,
        [("claude-transcripts".to_owned(), TRANSCRIPTS.to_owned())]
    );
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
async fn a_placement_that_could_not_be_made_and_sizes_that_do_not_add_up_are_not_recorded() {
    let h = harness();
    finds(
        &h,
        vec![
            top_unknown("/home/me/odd", 5 * GIB),
            outside("/home/me/sums", 5 * GIB, None),
            held_dir(
                "/home/me/sums/a",
                4 * GIB,
                "claude-transcripts",
                Some("/home/me/sums"),
            ),
            held_dir(
                "/home/me/sums/b",
                4 * GIB,
                "claude-transcripts",
                Some("/home/me/sums"),
            ),
        ],
    );

    let report = census(&h).await;

    assert_eq!(report.recorded, 0);
    assert!(recorded(&h).is_empty());
    assert_eq!(report.findings.incomplete, [dir("/home/me/odd")]);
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
    assert!(view.unaccounted.is_empty());
}

fn top_unknown(path: &str, bytes: u64) -> TopDir {
    TopDir {
        dir: dir(path),
        size: Bytes::new(bytes),
        placement: Placement::Unknown,
        parent: None,
    }
}

#[tokio::test]
async fn a_directory_placed_in_a_holding_the_ledger_does_not_have_is_stale() {
    let h = harness();
    finds(
        &h,
        vec![held_dir("/home/me/old", 3 * GIB, "removed-holding", None)],
    );

    let report = census(&h).await;

    assert_eq!(
        report.findings.stale,
        [HoldingName::new("removed-holding").unwrap()]
    );
    assert_eq!(report.recorded, 0);
    let view = h.status().await.unwrap().health.census.unwrap();
    assert_eq!(view.stale, [HoldingName::new("removed-holding").unwrap()]);
}

#[tokio::test]
async fn the_status_shows_the_directories_the_last_census_found_and_the_warnings() {
    let h = harness();
    h.ledger.script_survey(Survey {
        top: vec![outside("/home/me/Library", 5 * GIB, None)],
        held: vec![transcripts_size(Read::Got(31 * GIB))],
        ..Survey::default()
    });
    census(&h).await;

    let view = h.status().await.unwrap().health.census.unwrap();

    assert_eq!(view.unaccounted.len(), 1);
    assert_eq!(view.unaccounted[0].dir, dir("/home/me/Library"));
    assert_eq!(view.warned, [(transcripts_name(), START)]);
}

// ── transcripts and logs over their caps ───────────────────────────────────

#[tokio::test]
async fn a_transcript_over_its_high_mark_enters_a_warning_once() {
    let h = harness();
    transcripts_at(&h, Read::Got(31 * GIB));

    let first = census(&h).await;
    assert_eq!(first.warnings, [(transcripts_name(), entered(31))]);

    transcripts_at(&h, Read::Got(32 * GIB));
    let second = census(&h).await;
    assert!(second.warnings.is_empty());
    assert_eq!(
        recorded(&h),
        [WatchEvent::HoldingWarned {
            at: START,
            holding: transcripts_name(),
            change: entered(31),
        }]
    );
    assert_eq!(
        h.store.census().warnings.since(&transcripts_name()),
        Some(START)
    );
}

#[tokio::test]
async fn a_size_that_cannot_be_read_neither_ends_nor_restarts_a_warning() {
    let h = harness();
    transcripts_at(&h, Read::Got(31 * GIB));
    census(&h).await;

    transcripts_at(&h, Read::Failed);
    let unread = census(&h).await;
    assert!(unread.warnings.is_empty());
    assert_eq!(recorded(&h).len(), 1, "nothing is recorded for a doubt");

    transcripts_at(&h, Read::Got(33 * GIB));
    let again = census(&h).await;
    assert!(
        again.warnings.is_empty(),
        "it was never over, so no Entered again"
    );
    assert_eq!(recorded(&h).len(), 1);
}

#[tokio::test]
async fn a_root_the_walk_has_no_size_for_is_not_warned_about() {
    let h = harness();
    finds(&h, Vec::new());

    let report = census(&h).await;

    assert!(report.warnings.is_empty());
    assert!(recorded(&h).is_empty());
}

#[tokio::test]
async fn a_warning_leaves_at_the_low_mark_with_the_size_that_was_read() {
    let h = harness();
    for (read, expected) in [(31, 1), (25, 1), (19, 2)] {
        transcripts_at(&h, Read::Got(read * GIB));
        census(&h).await;
        assert_eq!(recorded(&h).len(), expected, "{read} GiB");
    }
    assert_eq!(
        recorded(&h)[1],
        WatchEvent::HoldingWarned {
            at: START,
            holding: transcripts_name(),
            change: left(19),
        }
    );
    assert!(
        h.store
            .census()
            .warnings
            .since(&transcripts_name())
            .is_none()
    );
}

#[tokio::test]
async fn a_keep_over_the_transcripts_does_not_stop_the_warning_and_is_never_asked() {
    let h = harness_with(vec![transcripts()], |args| {
        args.cleanup.keep = Some(vec![PathBuf::from("/home/me/.claude")]);
    });
    h.ledger
        .plant_keep_relation(TRANSCRIPTS, "/home/me/.claude", KeepRelation::Covers);
    transcripts_at(&h, Read::Got(31 * GIB));

    let report = census(&h).await;

    assert_eq!(report.warnings, [(transcripts_name(), entered(31))]);
    assert!(h.ledger.keep_questions().is_empty());
}

#[tokio::test]
async fn a_holding_taken_out_of_the_ledger_drops_its_warning_and_records_no_end() {
    let h = harness();
    transcripts_at(&h, Read::Got(31 * GIB));
    census(&h).await;
    assert_eq!(recorded(&h).len(), 1);

    // The same store, with a ledger that no longer has the holding.
    let later = h.another_process_with(
        101,
        settings(|args| {
            args.census = Some(census_table());
            args.holdings = Some(Vec::new());
        }),
    );
    later.ledger.script_survey(Survey::default());
    let report = census(&later).await;

    assert_eq!(report.dropped_warnings, [transcripts_name()]);
    assert!(report.warnings.is_empty());
    assert_eq!(recorded(&h).len(), 1, "no Left: there is no size to record");
    assert!(
        h.store
            .census()
            .warnings
            .since(&transcripts_name())
            .is_none()
    );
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
    assert!(report.warnings.is_empty() && report.dropped_warnings.is_empty());
    assert_eq!(report.findings, Default::default());
    assert_eq!(h.ledger.calls(), 0);
    assert!(recorded(&h).is_empty());
    assert!(h.store.census().last.is_none());
    assert!(h.status().await.unwrap().health.census.is_none());
}
