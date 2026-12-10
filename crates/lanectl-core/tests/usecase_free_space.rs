//! The series of the free space: what a round of the health check keeps of a
//! disk's reading, and `free_space` reading it back with its largest falls.
//!
//! A round is `health_tick`, called directly, with the readings of the
//! scripted probe set by the test and the clock moved by the test.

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

use common::{Failure, Harness, START, secs, settings};
use lanectl_core::app::FreeSpaceRequest;
use lanectl_core::app::settings::{PartialDisk, PartialHealth, PartialMemory};
use lanectl_core::domain::guard::GuardMode;
use lanectl_core::domain::health::{
    Bytes, DiskSlot, FREE_EVERY, FREE_STEP, FREE_WINDOW, FreeFall, FreePoint, VolumeName,
};
use lanectl_core::domain::time::{Span, Timestamp};

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

/// `n` seconds after the start of the clock.
fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

/// A disk rule for `/data` that alerts below 1 GiB, so no test here alerts.
fn disk() -> PartialDisk {
    PartialDisk {
        path: Some(PathBuf::from("/data")),
        below: Some(Bytes::new(GIB)),
        recover_above: Some(Bytes::new(2 * GIB)),
        hold: Some(secs(60)),
        on_alert: Some(Vec::new()),
        critical: None,
    }
}

/// A process whose settings have these rules and the guard off, on a clock
/// moved by the test.
fn watching(edit: impl FnOnce(&mut PartialHealth)) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(secs(10));
        args.guard.mode = Some(GuardMode::Off);
        edit(&mut args.health);
    }));
    h.clock.set_auto(false);
    h
}

fn point(secs_in: u64, free: u64) -> FreePoint {
    FreePoint {
        at: at(secs_in),
        disk: DiskSlot::Main,
        volume: VolumeName::new("/").unwrap(),
        free: Bytes::new(free),
    }
}

/// A round of the health check with the disk reading `free`, `by` seconds
/// after the last.
async fn round(h: &Harness, by: u64, free: u64) {
    h.clock.advance(secs(by));
    h.probe.set_disk_free(free);
    h.app.health_tick().await.unwrap();
}

#[tokio::test]
async fn a_round_keeps_a_point_of_the_disk_it_read() {
    let h = watching(|health| health.disk = Some(disk()));

    round(&h, 0, 50 * GIB).await;

    assert_eq!(h.store.free_points(), vec![point(0, 50 * GIB)]);
}

#[tokio::test]
async fn a_round_without_a_disk_rule_keeps_no_point() {
    let h = watching(|health| {
        health.memory = Some(PartialMemory {
            below: Some(Bytes::new(GIB).into()),
            recover_above: Some(Bytes::new(2 * GIB).into()),
            hold: Some(secs(60)),
            on_alert: Some(Vec::new()),
            critical: None,
        });
    });
    h.probe.set_memory_available(8 * GIB);

    h.app.health_tick().await.unwrap();

    assert!(h.store.free_points().is_empty());
}

#[tokio::test]
async fn a_point_is_kept_only_when_the_space_moved_a_step_or_the_interval_passed() {
    let h = watching(|health| health.disk = Some(disk()));
    let step = FREE_STEP.get();
    let every = FREE_EVERY.as_micros() / 1_000_000;

    round(&h, 0, 50 * GIB).await;
    // Ten seconds on, a little less: not kept.
    round(&h, 10, 50 * GIB - MIB).await;
    // A step less than the last point kept: kept.
    round(&h, 10, 50 * GIB - step).await;
    // Nothing moved, but the interval passed since the last point: kept.
    round(&h, every, 50 * GIB - step).await;
    // A step more: kept.
    round(&h, 10, 50 * GIB).await;

    assert_eq!(
        h.store.free_points(),
        vec![
            point(0, 50 * GIB),
            point(20, 50 * GIB - step),
            point(20 + every, 50 * GIB - step),
            point(30 + every, 50 * GIB),
        ]
    );
}

#[tokio::test]
async fn a_round_whose_write_fails_keeps_no_point() {
    let h = watching(|health| health.disk = Some(disk()));
    h.probe.set_disk_free(50 * GIB);
    h.store.fail_write(1, Failure::Query);

    assert!(h.app.health_tick().await.is_err());

    assert!(h.store.free_points().is_empty());
}

#[tokio::test]
async fn the_report_has_the_points_since_the_length_asked_and_the_largest_fall() {
    let h = watching(|health| health.disk = Some(disk()));
    for planted in [
        point(0, 50 * GIB),
        point(600, 49 * GIB),
        point(1200, 30 * GIB),
        point(7200, 29 * GIB),
    ] {
        h.store.plant_free_point(planted);
    }
    h.clock.advance(secs(7200));

    let all = h
        .app
        .free_space(FreeSpaceRequest { back: FREE_WINDOW })
        .await
        .unwrap();

    assert_eq!(all.points.len(), 4);
    assert_eq!(
        all.falls.first(),
        Some(&FreeFall {
            disk: DiskSlot::Main,
            volume: VolumeName::new("/").unwrap(),
            from: at(0),
            to: at(1200),
            before: Bytes::new(50 * GIB),
            after: Bytes::new(30 * GIB),
            fell: Bytes::new(20 * GIB),
        })
    );

    let recent = h
        .app
        .free_space(FreeSpaceRequest {
            back: Span::from_secs(3600),
        })
        .await
        .unwrap();

    assert_eq!(recent.since, at(3600));
    assert_eq!(recent.points, vec![point(7200, 29 * GIB)]);
    assert!(recent.falls.is_empty());
}
