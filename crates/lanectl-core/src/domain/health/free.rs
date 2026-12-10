//! The free space of a watched disk over time: which readings are kept, how
//! far back they reach, and where the free space fell most.
//!
//! ```text
//!   a round of the health check reads a watched disk
//!     GaugeId::Disk(slot) + Reading::DiskFree ──FreePoint::of(.., at)──> FreePoint { at, disk, volume, free }
//!     FreePoint::follows(the last point kept of its disk) ──> kept, or passed over
//!         kept: the first point of the disk, a point of another volume, a move of
//!               FREE_STEP or more, or FREE_EVERY or more since the last point kept
//!   FreePoint::window_start(the newest point's time) ──> the points before it are dropped (FREE_WINDOW)
//!
//!   free_falls(points) ──> [FreeFall { disk, volume, from, to, before, after, fell }]
//!        for each point, the highest point of its disk and volume in the FALL_WITHIN before it;
//!        the largest falls first, at most FALLS_LISTED, none overlapping another of its disk
//! ```
//!
//! # Invariants
//!
//! - Whether a reading is kept is [`FreePoint::follows`] and nothing else. A
//!   reading is compared with the last point kept of its disk, not with the
//!   last reading, so a fall slower than a step a round is kept once it adds
//!   up to [`FREE_STEP`]; and a disk that does not move still has a point
//!   every [`FREE_EVERY`], so a gap in the series is a time nothing was read.
//! - Only a reading of a watched disk makes a point ([`FreePoint::of`]). A
//!   read that failed makes none: it is not a free space of zero.
//! - The window is counted back from the newest point kept, not from a clock:
//!   this module reads no time ([`FreePoint::window_start`]).
//! - A fall is measured between two points of one disk on one volume, the
//!   higher one first, no more than [`FALL_WITHIN`] apart; the falls listed
//!   are the largest, and no two of one disk overlap in time
//!   ([`free_falls`], the one place that decides it).

use std::collections::BTreeMap;

use super::bytes::Bytes;
use super::gauge_id::{DiskSlot, GaugeId};
use super::reading::{Reading, VolumeName};
use crate::domain::time::{Span, Timestamp};

/// How far the free space must move from the last point kept of a disk for a
/// reading to be kept: 256 MiB.
pub const FREE_STEP: Bytes = Bytes::new(256 * 1024 * 1024);

/// How long after the last point kept of a disk a reading is kept even when
/// the free space did not move by [`FREE_STEP`]: 15 minutes.
pub const FREE_EVERY: Span = Span::from_secs(15 * 60);

/// How far back the series reaches from its newest point: 14 days.
pub const FREE_WINDOW: Span = Span::from_secs(14 * 24 * 60 * 60);

/// The longest time a fall is measured over: one hour.
pub const FALL_WITHIN: Span = Span::from_secs(60 * 60);

/// How many falls [`free_falls`] lists at most.
pub const FALLS_LISTED: usize = 5;

/// One reading of the free space of a watched disk, as the series keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct FreePoint {
    /// When it was read.
    pub at: Timestamp,
    /// Which disk of the settings it is of.
    pub disk: DiskSlot,
    /// The volume the disk's path was found on.
    pub volume: VolumeName,
    /// How much was free.
    pub free: Bytes,
}

impl FreePoint {
    /// The point a reading of `gauge` taken at `at` makes: `None` unless the
    /// gauge is a disk and the reading is of its free space.
    pub fn of(gauge: &GaugeId, reading: &Reading, at: Timestamp) -> Option<Self> {
        match (gauge, reading) {
            (GaugeId::Disk(disk), Reading::DiskFree { volume, free }) => Some(Self {
                at,
                disk: disk.clone(),
                volume: volume.clone(),
                free: *free,
            }),
            _ => None,
        }
    }

    /// Whether this point is kept after `last`, the last point kept of its
    /// disk (`None`: there is none). The one place this is decided.
    pub fn follows(&self, last: Option<&Self>) -> bool {
        let Some(last) = last else {
            return true;
        };
        last.disk != self.disk
            || last.volume != self.volume
            || self.free.get().abs_diff(last.free.get()) >= FREE_STEP.get()
            || self.at.since(last.at) >= FREE_EVERY
    }

    /// The time before which a point is dropped, when the newest point kept
    /// was taken at `newest`.
    pub fn window_start(newest: Timestamp) -> Timestamp {
        newest.saturating_sub(FREE_WINDOW)
    }
}

/// A fall of the free space of one disk: from a point to a lower one no more
/// than [`FALL_WITHIN`] later.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct FreeFall {
    /// Which disk.
    pub disk: DiskSlot,
    /// The volume both points were read on.
    pub volume: VolumeName,
    /// When the higher point was read.
    pub from: Timestamp,
    /// When the lower point was read.
    pub to: Timestamp,
    /// What was free at `from`.
    pub before: Bytes,
    /// What was free at `to`.
    pub after: Bytes,
    /// How much less was free at `to`: `before` less `after`.
    pub fell: Bytes,
}

impl FreeFall {
    /// Whether this fall and `other` are of one disk and share a stretch of
    /// time; touching at one end is not sharing.
    fn overlaps(&self, other: &Self) -> bool {
        self.disk == other.disk && self.from < other.to && other.from < self.to
    }
}

/// The largest falls of the free space in `points`, largest first, at most
/// [`FALLS_LISTED`]. Each point is the end of at most one fall: from the
/// highest point of its disk and volume in the [`FALL_WITHIN`] before it (the
/// latest of equal ones, so a fall is said as short as it was). A fall that
/// overlaps a larger one of its disk is left out, so one stretch of falling is
/// listed once. The points may come in any order.
pub fn free_falls(points: &[FreePoint]) -> Vec<FreeFall> {
    let mut by_disk: BTreeMap<&DiskSlot, Vec<&FreePoint>> = BTreeMap::new();
    for point in points {
        by_disk.entry(&point.disk).or_default().push(point);
    }
    let mut candidates: Vec<FreeFall> = Vec::new();
    for disk_points in by_disk.values_mut() {
        disk_points.sort_by_key(|point| point.at);
        for (index, low) in disk_points.iter().enumerate() {
            let earlier = disk_points.get(..index).unwrap_or_default();
            let high = earlier
                .iter()
                .rev()
                .take_while(|point| low.at.since(point.at) <= FALL_WITHIN)
                .filter(|point| point.volume == low.volume)
                .max_by(|a, b| a.free.cmp(&b.free).then(a.at.cmp(&b.at)));
            if let Some(high) = high
                && high.free > low.free
            {
                candidates.push(FreeFall {
                    disk: low.disk.clone(),
                    volume: low.volume.clone(),
                    from: high.at,
                    to: low.at,
                    before: high.free,
                    after: low.free,
                    fell: Bytes::new(high.free.get().saturating_sub(low.free.get())),
                });
            }
        }
    }
    candidates.sort_by(|a, b| b.fell.cmp(&a.fell).then(a.to.cmp(&b.to)));
    let mut listed: Vec<FreeFall> = Vec::new();
    for fall in candidates {
        if listed.len() >= FALLS_LISTED {
            break;
        }
        if !listed.iter().any(|kept| kept.overlaps(&fall)) {
            listed.push(fall);
        }
    }
    listed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::DiskName;

    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;

    fn at_secs(secs: i64) -> Timestamp {
        Timestamp::from_micros(secs * 1_000_000)
    }

    fn volume(name: &str) -> VolumeName {
        VolumeName::new(name).unwrap()
    }

    fn point(secs: i64, free: u64) -> FreePoint {
        FreePoint {
            at: at_secs(secs),
            disk: DiskSlot::Main,
            volume: volume("/"),
            free: Bytes::new(free),
        }
    }

    #[test]
    fn only_a_reading_of_the_free_space_of_a_disk_makes_a_point() {
        let reading = Reading::DiskFree {
            volume: volume("/"),
            free: Bytes::new(5 * GIB),
        };
        assert_eq!(
            FreePoint::of(&GaugeId::Disk(DiskSlot::Main), &reading, at_secs(1)),
            Some(point(1, 5 * GIB))
        );
        assert_eq!(FreePoint::of(&GaugeId::Memory, &reading, at_secs(1)), None);
        let swap = Reading::SwapUsed(Bytes::new(1));
        assert_eq!(
            FreePoint::of(&GaugeId::Disk(DiskSlot::Main), &swap, at_secs(1)),
            None
        );
    }

    #[test]
    fn a_reading_is_kept_when_it_is_the_first_moved_a_step_or_came_after_the_interval() {
        let last = point(0, 10 * GIB);
        assert!(point(60, 10 * GIB).follows(None), "the first of its disk");
        assert!(
            !point(60, 10 * GIB - 255 * MIB).follows(Some(&last)),
            "less than a step"
        );
        assert!(
            point(60, 10 * GIB - 256 * MIB).follows(Some(&last)),
            "a step down"
        );
        assert!(
            point(60, 10 * GIB + 256 * MIB).follows(Some(&last)),
            "a step up"
        );
        assert!(
            !point(899, 10 * GIB).follows(Some(&last)),
            "not yet the interval"
        );
        assert!(point(900, 10 * GIB).follows(Some(&last)), "the interval");
        let mut moved = point(60, 10 * GIB);
        moved.volume = volume("/Volumes/Other");
        assert!(moved.follows(Some(&last)), "another volume");
    }

    #[test]
    fn a_slow_fall_is_kept_once_it_adds_up_to_a_step() {
        let mut kept: Vec<FreePoint> = Vec::new();
        for minute in 0..10_i64 {
            let free = 10 * GIB - u64::try_from(minute).unwrap() * 100 * MIB;
            let next = point(minute * 60, free);
            if next.follows(kept.last()) {
                kept.push(next);
            }
        }
        let times: Vec<i64> = kept
            .iter()
            .map(|point| point.at.as_micros() / 1_000_000)
            .collect();
        assert_eq!(times, [0, 180, 360, 540]);
    }

    #[test]
    fn the_window_reaches_fourteen_days_back_from_the_newest_point() {
        let newest = at_secs(20 * 24 * 3600);
        assert_eq!(FreePoint::window_start(newest), at_secs(6 * 24 * 3600));
    }

    #[test]
    fn the_largest_falls_within_an_hour_are_listed_once_each_largest_first() {
        let points = [
            point(0, 50 * GIB),
            point(600, 48 * GIB),
            point(1200, 40 * GIB),
            point(1800, 41 * GIB),
            // More than an hour after the high of 50: measured from 48 at most.
            point(4000, 30 * GIB),
            point(10_000, 30 * GIB),
            point(10_600, 27 * GIB),
        ];
        let falls = free_falls(&points);
        let seen: Vec<(i64, i64, u64)> = falls
            .iter()
            .map(|fall| {
                (
                    fall.from.as_micros() / 1_000_000,
                    fall.to.as_micros() / 1_000_000,
                    fall.fell.get() / GIB,
                )
            })
            .collect();
        // The fall to 30 is measured from 48, the highest point in the hour
        // before it (50 is more than an hour before). The falls to 40 and 41
        // overlap it and are left out; the fall from 50 to 48 only touches it.
        assert_eq!(seen, [(600, 4000, 18), (10_000, 10_600, 3), (0, 600, 2)]);
        assert_eq!(falls[0].before, Bytes::new(48 * GIB));
        assert_eq!(falls[0].after, Bytes::new(30 * GIB));
    }

    #[test]
    fn falls_are_measured_within_one_disk_and_one_volume() {
        let mut other = point(600, GIB);
        other.disk = DiskSlot::Named(DiskName::new("data").unwrap());
        let mut moved = point(1200, 2 * GIB);
        moved.volume = volume("/Volumes/Other");
        let falls = free_falls(&[point(0, 50 * GIB), other, moved]);
        assert_eq!(falls, []);
    }

    #[test]
    fn no_more_than_the_listed_number_of_falls_are_listed() {
        let points: Vec<FreePoint> = (0..20_i64)
            .map(|n| {
                let free = if n % 2 == 0 { 50 * GIB } else { 40 * GIB };
                point(n * 600, free)
            })
            .collect();
        assert_eq!(free_falls(&points).len(), FALLS_LISTED);
    }
}
