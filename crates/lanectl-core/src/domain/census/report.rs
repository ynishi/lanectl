//! What of a census is recorded, so that a directory is not reported over and
//! over.

use std::collections::BTreeMap;

use super::classify::CensusFindings;
use super::snapshot::{CensusTerms, DirPath};
use crate::domain::health::Bytes;
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;

/// The directories already reported, with the residual each had when it was
/// last reported. Saved by the store and passed in by the application, as
/// [`Warnings`](crate::domain::holding::Warnings) is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Reported(BTreeMap<DirPath, Bytes>);

impl Reported {
    /// The directories the store kept, each with the residual it was last
    /// reported at.
    pub fn from_entries(entries: impl IntoIterator<Item = (DirPath, Bytes)>) -> Self {
        Self(entries.into_iter().collect())
    }

    /// The reported directories and the residual each was last reported at, in
    /// the order of their paths.
    pub fn entries(&self) -> impl Iterator<Item = (&DirPath, Bytes)> {
        self.0.iter().map(|(dir, residual)| (dir, *residual))
    }

    /// The residual `dir` was last reported at, if it was reported.
    pub fn residual_of(&self, dir: &DirPath) -> Option<Bytes> {
        self.0.get(dir).copied()
    }
}

/// What a census records, and the directories reported after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CensusReportStep {
    /// The events to record, in the order of the unaccounted directories.
    pub events: Vec<WatchEvent>,
    /// The directories reported now.
    pub reported: Reported,
}

impl CensusFindings {
    /// What is recorded of these findings, given what was reported before: the
    /// one place that decides whether a directory is recorded.
    ///
    /// - An unaccounted directory that was not reported is recorded, and
    ///   reported at its residual.
    /// - One that was reported is recorded again when its residual is
    ///   `min_growth` more than it was when last reported, and is then reported
    ///   at the new residual. A directory that grows slowly is caught by what
    ///   it has added since it was last reported. Otherwise nothing is
    ///   recorded and its reported residual stays.
    /// - A directory that is small, held by a root of the ledger, or gone
    ///   leaves the reported ones, so that when it is unaccounted again it is
    ///   recorded as new.
    /// - A reported directory that is not in these findings stays reported, even
    ///   when it could not be looked at: a directory that left the largest ones
    ///   and came back is not reported again, and one that could not be read is
    ///   not taken for gone.
    pub fn to_report(
        &self,
        reported: &Reported,
        terms: &CensusTerms,
        at: Timestamp,
    ) -> CensusReportStep {
        let mut next = reported.0.clone();
        for dir in self.small.iter().chain(&self.held).chain(&self.gone) {
            next.remove(dir);
        }
        let mut events = Vec::new();
        for unaccounted in &self.unaccounted {
            let before = reported.0.get(&unaccounted.dir).copied();
            let grown = match before {
                None => true,
                Some(before) => unaccounted
                    .residual
                    .get()
                    .checked_sub(before.get())
                    .is_some_and(|grew| grew >= terms.min_growth().get()),
            };
            if grown {
                events.push(WatchEvent::DiskUnaccounted {
                    at,
                    dir: unaccounted.dir.clone(),
                    residual: unaccounted.residual,
                    reported_before: before,
                });
                next.insert(unaccounted.dir.clone(), unaccounted.residual);
            }
        }
        CensusReportStep {
            events,
            reported: Reported(next),
        }
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU16;

    use super::super::classify::Unaccounted;
    use super::*;
    use crate::domain::testkit::at;

    const GIB: u64 = 1024 * 1024 * 1024;

    /// Tenths of a gibibyte: `tenth_gib(35)` is 3.5 GiB.
    fn tenth_gib(tenths: u64) -> Bytes {
        Bytes::new(tenths * GIB / 10)
    }

    fn dir(raw: &str) -> DirPath {
        DirPath::new(raw).unwrap()
    }

    fn terms() -> CensusTerms {
        CensusTerms::new(
            NonZeroU16::new(30).unwrap(),
            Bytes::new(2 * GIB),
            Bytes::new(GIB),
        )
        .unwrap()
    }

    fn reported(entries: &[(&str, u64)]) -> Reported {
        Reported::from_entries(
            entries
                .iter()
                .map(|(path, tenths)| (dir(path), tenth_gib(*tenths))),
        )
    }

    fn unaccounted(path: &str, tenths: u64) -> Unaccounted {
        Unaccounted {
            dir: dir(path),
            residual: tenth_gib(tenths),
        }
    }

    fn findings_of(unaccounted: Vec<Unaccounted>) -> CensusFindings {
        CensusFindings {
            unaccounted,
            ..CensusFindings::default()
        }
    }

    fn step(before: &Reported, findings: &CensusFindings) -> CensusReportStep {
        findings.to_report(before, &terms(), at(9))
    }

    fn recorded_dirs(step: &CensusReportStep) -> Vec<&DirPath> {
        step.events
            .iter()
            .filter_map(|event| match event {
                WatchEvent::DiskUnaccounted { dir, .. } => Some(dir),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_directory_not_reported_before_is_recorded_and_reported_at_its_residual() {
        let after = step(
            &Reported::default(),
            &findings_of(vec![unaccounted("/a", 30)]),
        );
        assert_eq!(
            after.events,
            [WatchEvent::DiskUnaccounted {
                at: at(9),
                dir: dir("/a"),
                residual: tenth_gib(30),
                reported_before: None
            }]
        );
        assert_eq!(after.reported, reported(&[("/a", 30)]));
    }

    #[test]
    fn a_directory_that_grew_less_than_the_growth_is_not_recorded_and_its_residual_stays() {
        let after = step(
            &reported(&[("/a", 30)]),
            &findings_of(vec![unaccounted("/a", 35)]),
        );
        assert!(after.events.is_empty());
        assert_eq!(after.reported, reported(&[("/a", 30)]));
    }

    #[test]
    fn what_it_added_since_the_last_report_is_what_counts() {
        let after = step(
            &reported(&[("/a", 30)]),
            &findings_of(vec![unaccounted("/a", 42)]),
        );
        assert_eq!(
            after.events,
            [WatchEvent::DiskUnaccounted {
                at: at(9),
                dir: dir("/a"),
                residual: tenth_gib(42),
                reported_before: Some(tenth_gib(30))
            }]
        );
        assert_eq!(after.reported, reported(&[("/a", 42)]));
    }

    #[test]
    fn a_directory_that_shrank_is_not_recorded() {
        let after = step(
            &reported(&[("/a", 30)]),
            &findings_of(vec![unaccounted("/a", 25)]),
        );
        assert!(after.events.is_empty());
        assert_eq!(after.reported, reported(&[("/a", 30)]));
    }

    #[test]
    fn a_reported_directory_that_is_not_listed_stays_reported() {
        let after = step(&reported(&[("/a", 30)]), &CensusFindings::default());
        assert!(after.events.is_empty());
        assert_eq!(after.reported, reported(&[("/a", 30)]));
    }

    #[test]
    fn a_directory_that_left_the_largest_and_came_back_is_not_reported_again() {
        let before = reported(&[("/a", 30)]);
        let away = step(&before, &CensusFindings::default());
        let back = step(&away.reported, &findings_of(vec![unaccounted("/a", 32)]));
        assert!(back.events.is_empty());
        assert_eq!(back.reported, before);
    }

    #[test]
    fn a_directory_that_is_small_held_or_gone_leaves_the_reported_ones() {
        for (small, held, gone) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let mut findings = CensusFindings::default();
            if small {
                findings.small.push(dir("/a"));
            }
            if held {
                findings.held.push(dir("/a"));
            }
            if gone {
                findings.gone.push(dir("/a"));
            }
            let after = step(&reported(&[("/a", 30), ("/b", 40)]), &findings);
            assert_eq!(
                after.reported,
                reported(&[("/b", 40)]),
                "{small} {held} {gone}"
            );
        }
    }

    #[test]
    fn a_directory_that_could_not_be_looked_at_stays_reported() {
        let mut findings = CensusFindings::default();
        findings.incomplete.push(dir("/a"));
        let after = step(&reported(&[("/a", 30)]), &findings);
        assert_eq!(after.reported, reported(&[("/a", 30)]));
    }

    #[test]
    fn after_it_left_the_reported_ones_it_is_recorded_as_new() {
        let mut gone = CensusFindings::default();
        gone.gone.push(dir("/a"));
        let away = step(&reported(&[("/a", 30)]), &gone);
        let again = step(&away.reported, &findings_of(vec![unaccounted("/a", 30)]));
        assert_eq!(recorded_dirs(&again), [&dir("/a")]);
        assert!(matches!(
            again.events[0],
            WatchEvent::DiskUnaccounted {
                reported_before: None,
                ..
            }
        ));
    }
}
