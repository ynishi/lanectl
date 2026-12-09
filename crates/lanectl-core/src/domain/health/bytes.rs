//! An amount of data, in bytes.
//!
//! ```text
//!   Bytes(u64) ──Display──> "9.5 GiB"      for a message a person reads
//!              ──unit_text─> "12GiB"        the spelling the settings file takes back
//!              <─of_unit──── (12, "GiB")    the same table, read the other way
//!   unit_names() ──> KiB, MiB, GiB, TiB     for a message that lists them
//! ```
//!
//! # Invariants
//!
//! - The count is exact. Units are binary (1 KiB is 1024 bytes), as the
//!   settings file spells them.
//! - There is one table of units, here. Showing, writing, reading and listing
//!   the units all take it, so a unit that is added is added once.
//! - [`Bytes::unit_text`] is lossless: it picks a unit only when the count is
//!   a whole number of it, so the text reads back as the same count through
//!   [`Bytes::of_unit`].
//! - [`Bytes::of_unit`] is checked: an amount past what a `u64` holds is
//!   `None`, never a wrapped count.
//! - [`Display`](core::fmt::Display) rounds down to two decimals; it is for
//!   reading, not for storing.

use core::fmt;

const KIB: u64 = 1024;
const MIB: u64 = KIB * 1024;
const GIB: u64 = MIB * 1024;
const TIB: u64 = GIB * 1024;

/// The units, largest first, with the text each is written as.
const UNITS: [(u64, &str); 4] = [(TIB, "TiB"), (GIB, "GiB"), (MIB, "MiB"), (KIB, "KiB")];

/// A number of bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Bytes(u64);

impl Bytes {
    /// An amount of `count` bytes.
    pub const fn new(count: u64) -> Self {
        Self(count)
    }

    /// The number of bytes.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// `count` of the unit named `unit`, as the settings file writes it
    /// (`12`, `GiB`). The empty name is the byte itself. `None` for a name
    /// that is not in the table, and for an amount past what a `u64` holds.
    pub fn of_unit(count: u64, unit: &str) -> Option<Self> {
        let size = if unit.is_empty() {
            1
        } else {
            UNITS.iter().find(|(_, name)| *name == unit)?.0
        };
        count.checked_mul(size).map(Self)
    }

    /// The names of the units, smallest first, for a message that lists them.
    pub fn unit_names() -> impl Iterator<Item = &'static str> {
        UNITS.iter().rev().map(|(_, name)| *name)
    }

    /// The amount as the settings file writes it: the largest unit it is a
    /// whole number of (`12GiB`), or the plain count of bytes.
    pub fn unit_text(self) -> String {
        UNITS
            .iter()
            .find(|(unit, _)| self.0 >= *unit && self.0.is_multiple_of(*unit))
            .map_or_else(
                || self.0.to_string(),
                |(unit, name)| format!("{}{name}", self.0 / unit),
            )
    }
}

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some((unit, name)) = UNITS.iter().find(|(unit, _)| self.0 >= *unit) else {
            return write!(f, "{} B", self.0);
        };
        let hundredths = u128::from(self.0) * 100 / u128::from(*unit);
        let (whole, part) = (hundredths / 100, hundredths % 100);
        match part {
            0 => write!(f, "{whole} {name}"),
            part if part % 10 == 0 => write!(f, "{whole}.{} {name}", part / 10),
            part => write!(f, "{whole}.{part:02} {name}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_amount_is_shown_in_the_largest_unit_it_reaches() {
        assert_eq!(Bytes::new(0).to_string(), "0 B");
        assert_eq!(Bytes::new(1023).to_string(), "1023 B");
        assert_eq!(Bytes::new(KIB).to_string(), "1 KiB");
        assert_eq!(Bytes::new(512 * MIB).to_string(), "512 MiB");
        assert_eq!(Bytes::new(10 * GIB).to_string(), "10 GiB");
        assert_eq!(Bytes::new(3 * TIB).to_string(), "3 TiB");
    }

    #[test]
    fn a_fraction_shows_one_or_two_decimals_and_rounds_down() {
        assert_eq!(Bytes::new(GIB + GIB / 2).to_string(), "1.5 GiB");
        assert_eq!(Bytes::new(GIB + GIB / 4).to_string(), "1.25 GiB");
        assert_eq!(Bytes::new(GIB - 1).to_string(), "1023.99 MiB");
        assert_eq!(Bytes::new(u64::MAX).to_string(), "16777215.99 TiB");
    }

    #[test]
    fn the_unit_text_is_exact_and_reads_back_as_the_same_count() {
        assert_eq!(Bytes::new(12 * GIB).unit_text(), "12GiB");
        assert_eq!(Bytes::new(1536 * MIB).unit_text(), "1536MiB");
        assert_eq!(Bytes::new(2 * TIB).unit_text(), "2TiB");
        assert_eq!(Bytes::new(KIB).unit_text(), "1KiB");
        assert_eq!(Bytes::new(0).unit_text(), "0");
        assert_eq!(Bytes::new(1000).unit_text(), "1000");
        assert_eq!(Bytes::new(GIB + 1).unit_text(), (GIB + 1).to_string());
    }

    #[test]
    fn a_unit_reads_back_through_the_same_table_that_writes_it() {
        assert_eq!(Bytes::of_unit(12, "GiB"), Some(Bytes::new(12 * GIB)));
        assert_eq!(Bytes::of_unit(1, "KiB"), Some(Bytes::new(KIB)));
        assert_eq!(Bytes::of_unit(5, ""), Some(Bytes::new(5)));
        for amount in [12 * GIB, 1536 * MIB, 2 * TIB, KIB] {
            let text = Bytes::new(amount).unit_text();
            let at = text.find(|c: char| !c.is_ascii_digit()).unwrap();
            let (digits, unit) = text.split_at(at);
            assert_eq!(
                Bytes::of_unit(digits.parse().unwrap(), unit),
                Some(Bytes::new(amount)),
                "{text}"
            );
        }
    }

    #[test]
    fn a_unit_that_is_not_in_the_table_or_overflows_is_not_an_amount() {
        assert_eq!(Bytes::of_unit(1, "GB"), None);
        assert_eq!(Bytes::of_unit(1, "gib"), None);
        assert_eq!(Bytes::of_unit(u64::MAX, "KiB"), None);
        assert_eq!(Bytes::of_unit(u64::MAX, ""), Some(Bytes::new(u64::MAX)));
        assert_eq!(Bytes::of_unit(16_777_216, "TiB"), None);
        assert_eq!(
            Bytes::of_unit(16_777_215, "TiB"),
            Some(Bytes::new(16_777_215 * TIB))
        );
    }

    #[test]
    fn the_names_of_the_units_come_smallest_first() {
        let names: Vec<&str> = Bytes::unit_names().collect();
        assert_eq!(names, ["KiB", "MiB", "GiB", "TiB"]);
    }

    #[test]
    fn amounts_compare_by_their_count() {
        assert!(Bytes::new(1) < Bytes::new(2));
        assert_eq!(Bytes::new(7).get(), 7);
    }
}
