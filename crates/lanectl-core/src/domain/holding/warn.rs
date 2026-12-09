//! Which holdings are warned about now, and when a warning enters and leaves.

use std::collections::BTreeMap;

use super::cap::SizeCap;
use super::ledger::{Ledger, Warnable};
use super::plan::WarnVerdict;
use crate::domain::health::Bytes;
use crate::domain::ids::HoldingName;
use crate::domain::time::Timestamp;

/// A warning that began or ended, with the size that made it and the cap it was
/// against. Only a size that was read makes one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum WarnChange {
    /// The size went above the high mark.
    Entered {
        /// The size read.
        size: Bytes,
        /// The cap.
        cap: SizeCap,
    },
    /// The size came back to the low mark or under.
    Left {
        /// The size read.
        size: Bytes,
        /// The cap.
        cap: SizeCap,
    },
}

/// The holdings warned about now, with when the warning entered. Saved by the
/// store and passed in by the application, as
/// [`Reported`](crate::domain::census::Reported) is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Warnings(BTreeMap<HoldingName, Timestamp>);

impl Warnings {
    /// The warnings the store kept, one for each holding, with when each
    /// entered.
    pub fn from_entries(entries: impl IntoIterator<Item = (HoldingName, Timestamp)>) -> Self {
        Self(entries.into_iter().collect())
    }

    /// The holdings warned about now and when each entered, in the order of
    /// their names.
    pub fn entries(&self) -> impl Iterator<Item = (&HoldingName, Timestamp)> {
        self.0.iter().map(|(name, since)| (name, *since))
    }

    /// When the warning about this holding entered, if it is warned about.
    pub fn since(&self, name: &HoldingName) -> Option<Timestamp> {
        self.0.get(name).copied()
    }

    /// Where the warnings stand after one holding was looked at: the one place
    /// that decides when a warning enters and leaves.
    ///
    /// Over the high mark and not warned yet enters (since `now`); at or under
    /// the low mark and warned leaves. Between the marks, a size that is not
    /// known and every other case change nothing: a doubt never ends a warning
    /// and never starts one, so a size that cannot be read does not make the
    /// warning leave and enter again.
    pub fn step(
        &self,
        holding: &Warnable<'_>,
        verdict: &WarnVerdict,
        now: Timestamp,
    ) -> (Self, Option<WarnChange>) {
        let warned = self.0.contains_key(holding.name());
        match (verdict, warned) {
            (WarnVerdict::Over(size), false) => {
                let mut next = self.0.clone();
                next.insert(holding.name().clone(), now);
                (
                    Self(next),
                    Some(WarnChange::Entered {
                        size: *size,
                        cap: *holding.cap(),
                    }),
                )
            }
            (WarnVerdict::Under(size), true) => {
                let mut next = self.0.clone();
                next.remove(holding.name());
                (
                    Self(next),
                    Some(WarnChange::Left {
                        size: *size,
                        cap: *holding.cap(),
                    }),
                )
            }
            (
                WarnVerdict::Over(_)
                | WarnVerdict::Under(_)
                | WarnVerdict::Between(_)
                | WarnVerdict::Unknown(_),
                _,
            ) => (self.clone(), None),
        }
    }

    /// Drops the entries of holdings the ledger no longer warns about (gone, or
    /// `warn_above` removed), and says which. It records no
    /// [`WarnChange::Left`]: there is no size to record.
    pub fn retain(&self, ledger: &Ledger) -> (Self, Vec<HoldingName>) {
        let warnable = ledger.warnable();
        let (kept, dropped): (BTreeMap<_, _>, BTreeMap<_, _>) = self
            .0
            .iter()
            .map(|(name, since)| (name.clone(), *since))
            .partition(|(name, _)| warnable.iter().any(|holding| holding.name() == name));
        (Self(kept), dropped.into_keys().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::super::holding::HoldingParts;
    use super::super::holding::tests::{bare, caps, gib, holding_name, root};
    use super::super::kind::HoldingKind;
    use super::super::ledger::ledger_of;
    use super::super::plan::WarnDoubt;
    use super::*;
    use crate::domain::testkit::at;

    fn transcripts(names: &[&str]) -> Ledger {
        ledger_of(
            names
                .iter()
                .map(|name| HoldingParts {
                    name: holding_name(name),
                    root: root(&format!("/{name}")),
                    warn_above: Some(caps(30, 20)),
                    ..bare(HoldingKind::Transcript)
                })
                .collect(),
            Vec::new(),
        )
    }

    fn cap() -> SizeCap {
        SizeCap::new(gib(30), gib(20)).unwrap()
    }

    fn warned_since(secs: i64) -> Warnings {
        Warnings::from_entries([(holding_name("t"), at(secs))])
    }

    fn step(warnings: &Warnings, verdict: WarnVerdict, now: i64) -> (Warnings, Option<WarnChange>) {
        warnings.step(&transcripts(&["t"]).warnable()[0], &verdict, at(now))
    }

    #[test]
    fn a_holding_over_its_high_mark_enters_once() {
        let (next, change) = step(&Warnings::default(), WarnVerdict::Over(gib(31)), 5);
        assert_eq!(
            change,
            Some(WarnChange::Entered {
                size: gib(31),
                cap: cap()
            })
        );
        assert_eq!(next.since(&holding_name("t")), Some(at(5)));
        let (again, change) = step(&next, WarnVerdict::Over(gib(32)), 6);
        assert_eq!(change, None);
        assert_eq!(again, next, "the time it entered is not moved");
    }

    #[test]
    fn a_clear_holding_is_not_changed_by_anything_but_over() {
        for verdict in [
            WarnVerdict::Between(gib(25)),
            WarnVerdict::Under(gib(10)),
            WarnVerdict::Unknown(WarnDoubt::Unreadable),
            WarnVerdict::Unknown(WarnDoubt::NotRead),
        ] {
            let (next, change) = step(&Warnings::default(), verdict, 5);
            assert_eq!(change, None, "{verdict:?}");
            assert_eq!(next, Warnings::default(), "{verdict:?}");
        }
    }

    #[test]
    fn a_warned_holding_stays_warned_between_the_marks_and_when_its_size_is_not_known() {
        for verdict in [
            WarnVerdict::Over(gib(40)),
            WarnVerdict::Between(gib(25)),
            WarnVerdict::Unknown(WarnDoubt::Unreadable),
            WarnVerdict::Unknown(WarnDoubt::NotRead),
        ] {
            let before = warned_since(1);
            let (next, change) = step(&before, verdict, 5);
            assert_eq!(change, None, "{verdict:?}");
            assert_eq!(next, before, "{verdict:?}");
        }
    }

    #[test]
    fn a_warned_holding_leaves_at_its_low_mark_with_the_size_that_was_read() {
        let (next, change) = step(&warned_since(1), WarnVerdict::Under(gib(19)), 5);
        assert_eq!(
            change,
            Some(WarnChange::Left {
                size: gib(19),
                cap: cap()
            })
        );
        assert_eq!(next, Warnings::default());
    }

    #[test]
    fn a_size_that_cannot_be_read_does_not_make_a_warning_leave_and_enter_again() {
        let mut warnings = Warnings::default();
        let mut changes = Vec::new();
        for (verdict, now) in [
            (WarnVerdict::Over(gib(31)), 1),
            (WarnVerdict::Unknown(WarnDoubt::Unreadable), 2),
            (WarnVerdict::Over(gib(32)), 3),
        ] {
            let (next, change) = step(&warnings, verdict, now);
            warnings = next;
            changes.extend(change);
        }
        assert_eq!(changes.len(), 1);
        assert!(matches!(changes[0], WarnChange::Entered { .. }));
        assert_eq!(warnings.since(&holding_name("t")), Some(at(1)));
    }

    #[test]
    fn the_warnings_of_holdings_the_ledger_no_longer_warns_about_are_dropped_by_name() {
        let warnings = Warnings::from_entries([
            (holding_name("t"), at(1)),
            (holding_name("gone"), at(2)),
            (holding_name("quiet"), at(3)),
        ]);
        let quiet = HoldingParts {
            name: holding_name("quiet"),
            root: root("/quiet"),
            warn_above: None,
            ..bare(HoldingKind::Transcript)
        };
        let ledger = ledger_of(
            vec![
                HoldingParts {
                    name: holding_name("t"),
                    root: root("/t"),
                    warn_above: Some(caps(30, 20)),
                    ..bare(HoldingKind::Transcript)
                },
                quiet,
            ],
            Vec::new(),
        );
        let (kept, dropped) = warnings.retain(&ledger);
        assert_eq!(dropped, [holding_name("gone"), holding_name("quiet")]);
        assert_eq!(kept, warned_since(1));
        assert_eq!(kept.entries().count(), 1);
    }
}
