//! The amount a limit is written as: a size, or a share of a whole (rule R-M1).
//!
//! ```text
//!   Amount::Size(Bytes)       "12GiB"     a limit in bytes
//!   Amount::Share(Percent)    "15%"       a limit as a share of the total, a whole number 0..=100
//!
//!   Amount::unit()            ──> Unit::{Size, Share}
//!   Amount::cmp_same(&other)  ──> Some(Ordering)   when both are of one unit
//!                              ──> None            when they are not
//!
//!   Measured::Size(Bytes)             what a reading says in bytes
//!   Measured::Ratio { part, whole }   what a reading says as a part of a whole
//! ```
//!
//! # Invariants
//!
//! - An [`Amount`] has no order. Two amounts of different units cannot be
//!   compared, and a `PartialOrd` would have to say something about them, so
//!   there is none: [`Amount::cmp_same`] is the only comparison and it answers
//!   `None` for a size and a share.
//! - A [`Percent`] is a whole number from 0 to 100. A share is never cut into
//!   a count of bytes here: how a measured ratio stands against a share is
//!   decided where the limits are (`Limits::standing`), by an exact product.
//! - [`Amount`] shows a size as [`Bytes`] does (`12 GiB`) and a share as the
//!   number and `%` (`15%`).
//!
//! # Errors
//!
//! [`InvalidPercent`] for a number above 100.

use core::cmp::Ordering;
use core::fmt;

use thiserror::Error;

use super::bytes::Bytes;

/// Why a number is not a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a share is a whole number from 0 to 100, not {0}")]
pub struct InvalidPercent(pub u64);

/// A whole number of percent, 0 to 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Percent(u8);

impl Percent {
    /// The share 0%.
    pub const ZERO: Self = Self(0);
    /// The share 100%.
    pub const FULL: Self = Self(100);

    /// `value` percent.
    ///
    /// # Errors
    ///
    /// [`InvalidPercent`] when `value` is above 100.
    pub fn new(value: u8) -> Result<Self, InvalidPercent> {
        if value > 100 {
            return Err(InvalidPercent(u64::from(value)));
        }
        Ok(Self(value))
    }

    /// The number of percent.
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%", self.0)
    }
}

/// What an amount is counted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unit {
    /// Bytes.
    Size,
    /// A share of a whole.
    Share,
}

/// A limit's amount: a size or a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Amount {
    /// A number of bytes.
    Size(Bytes),
    /// A share of the whole.
    Share(Percent),
}

impl Amount {
    /// What the amount is counted in.
    pub const fn unit(&self) -> Unit {
        match self {
            Self::Size(_) => Unit::Size,
            Self::Share(_) => Unit::Share,
        }
    }

    /// How this compares with `other`, or `None` when they are of different
    /// units.
    pub fn cmp_same(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Size(a), Self::Size(b)) => Some(a.cmp(b)),
            (Self::Share(a), Self::Share(b)) => Some(a.cmp(b)),
            (Self::Size(_), Self::Share(_)) | (Self::Share(_), Self::Size(_)) => None,
        }
    }

    /// The amount as the settings file writes it: a size as
    /// [`Bytes::unit_text`] does (`12GiB`), a share as the number and `%`
    /// (`15%`).
    pub fn unit_text(&self) -> String {
        match self {
            Self::Size(bytes) => bytes.unit_text(),
            Self::Share(percent) => percent.to_string(),
        }
    }

    /// Whether the amount is nothing: zero bytes or 0%.
    pub fn is_zero(&self) -> bool {
        match self {
            Self::Size(bytes) => bytes.get() == 0,
            Self::Share(percent) => *percent == Percent::ZERO,
        }
    }

    /// Whether nothing can be above the amount: 100%, or the largest size.
    pub fn is_whole(&self) -> bool {
        match self {
            Self::Share(percent) => *percent == Percent::FULL,
            Self::Size(bytes) => bytes.get() == u64::MAX,
        }
    }
}

impl From<Bytes> for Amount {
    fn from(bytes: Bytes) -> Self {
        Self::Size(bytes)
    }
}

impl From<Percent> for Amount {
    fn from(percent: Percent) -> Self {
        Self::Share(percent)
    }
}

impl fmt::Display for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Size(bytes) => bytes.fmt(f),
            Self::Share(percent) => percent.fmt(f),
        }
    }
}

/// What a reading says, in the unit a limit is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measured {
    /// A number of bytes.
    Size(Bytes),
    /// `part` of `whole`.
    Ratio {
        /// The part: what is available.
        part: Bytes,
        /// The whole it is a part of.
        whole: Bytes,
    },
}

impl Measured {
    /// What the measure is counted in.
    pub const fn unit(&self) -> Unit {
        match self {
            Self::Size(_) => Unit::Size,
            Self::Ratio { .. } => Unit::Share,
        }
    }

    /// How this compares with `limit`, or `None` when they are of different
    /// units. A ratio is compared exactly: `part` times 100 against the
    /// percent times `whole`, both in 128 bits, so nothing is rounded.
    pub fn cmp_limit(&self, limit: &Amount) -> Option<Ordering> {
        match (self, limit) {
            (Self::Size(a), Amount::Size(b)) => Some(a.cmp(b)),
            (Self::Ratio { part, whole }, Amount::Share(percent)) => {
                let left = u128::from(part.get()) * 100;
                let right = u128::from(percent.get()) * u128::from(whole.get());
                Some(left.cmp(&right))
            }
            (Self::Size(_), Amount::Share(_)) | (Self::Ratio { .. }, Amount::Size(_)) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn size(n: u64) -> Amount {
        Amount::Size(Bytes::new(n))
    }

    fn share(n: u8) -> Amount {
        Amount::Share(Percent::new(n).unwrap())
    }

    #[test]
    fn a_percent_is_a_whole_number_up_to_one_hundred() {
        for good in [0u8, 1, 50, 100] {
            assert_eq!(Percent::new(good).unwrap().get(), good);
        }
        assert_eq!(Percent::new(101), Err(InvalidPercent(101)));
        assert_eq!(Percent::new(255), Err(InvalidPercent(255)));
        assert_eq!(
            InvalidPercent(101).to_string(),
            "a share is a whole number from 0 to 100, not 101"
        );
    }

    #[test]
    fn an_amount_knows_its_unit() {
        assert_eq!(size(1).unit(), Unit::Size);
        assert_eq!(share(1).unit(), Unit::Share);
        assert_eq!(Amount::from(Bytes::new(3)), size(3));
        assert_eq!(Amount::from(Percent::FULL), share(100));
    }

    #[test]
    fn amounts_of_one_unit_compare_and_of_two_units_do_not() {
        let cases = [
            (size(1), size(2), Some(Ordering::Less)),
            (size(2), size(2), Some(Ordering::Equal)),
            (size(3), size(2), Some(Ordering::Greater)),
            (share(1), share(2), Some(Ordering::Less)),
            (share(2), share(2), Some(Ordering::Equal)),
            (share(3), share(2), Some(Ordering::Greater)),
            (size(1), share(1), None),
            (share(1), size(1), None),
            (size(0), share(0), None),
        ];
        for (a, b, expected) in cases {
            assert_eq!(a.cmp_same(&b), expected, "{a} against {b}");
        }
    }

    #[test]
    fn an_amount_is_shown_as_a_size_or_a_share() {
        assert_eq!(size(12 * GIB).to_string(), "12 GiB");
        assert_eq!(size(0).to_string(), "0 B");
        assert_eq!(share(15).to_string(), "15%");
        assert_eq!(share(0).to_string(), "0%");
        assert_eq!(share(100).to_string(), "100%");
    }

    #[test]
    fn an_amount_is_written_as_the_settings_file_takes_it_back() {
        assert_eq!(size(12 * GIB).unit_text(), "12GiB");
        assert_eq!(size(1000).unit_text(), "1000");
        assert_eq!(share(15).unit_text(), "15%");
        assert_eq!(share(100).unit_text(), "100%");
    }

    #[test]
    fn zero_and_the_whole_are_told_by_the_amount() {
        assert!(size(0).is_zero());
        assert!(share(0).is_zero());
        assert!(!size(1).is_zero());
        assert!(!share(1).is_zero());
        assert!(share(100).is_whole());
        assert!(!share(99).is_whole());
        assert!(!size(100).is_whole());
        assert!(Amount::Size(Bytes::new(u64::MAX)).is_whole());
    }

    #[test]
    fn a_ratio_is_compared_exactly_with_a_share() {
        let total = Bytes::new(1000);
        let ratio = |part| Measured::Ratio {
            part: Bytes::new(part),
            whole: total,
        };
        // 15% of 1000 is 150.
        assert_eq!(ratio(149).cmp_limit(&share(15)), Some(Ordering::Less));
        assert_eq!(ratio(150).cmp_limit(&share(15)), Some(Ordering::Equal));
        assert_eq!(ratio(151).cmp_limit(&share(15)), Some(Ordering::Greater));
        // A share that is not a whole number of bytes of the total.
        let odd = |part| Measured::Ratio {
            part: Bytes::new(part),
            whole: Bytes::new(7),
        };
        assert_eq!(odd(1).cmp_limit(&share(14)), Some(Ordering::Greater));
        assert_eq!(odd(1).cmp_limit(&share(15)), Some(Ordering::Less));
    }

    #[test]
    fn a_ratio_of_the_largest_numbers_does_not_overflow() {
        let max = Bytes::new(u64::MAX);
        let ratio = Measured::Ratio {
            part: max,
            whole: max,
        };
        assert_eq!(ratio.cmp_limit(&share(100)), Some(Ordering::Equal));
        assert_eq!(ratio.cmp_limit(&share(99)), Some(Ordering::Greater));
    }

    #[test]
    fn a_measure_and_a_limit_of_different_units_do_not_compare() {
        assert_eq!(Measured::Size(Bytes::new(1)).cmp_limit(&share(1)), None);
        let ratio = Measured::Ratio {
            part: Bytes::new(1),
            whole: Bytes::new(2),
        };
        assert_eq!(ratio.cmp_limit(&size(1)), None);
        assert_eq!(
            Measured::Size(Bytes::new(1)).cmp_limit(&size(2)),
            Some(Ordering::Less)
        );
        assert_eq!(ratio.unit(), Unit::Share);
        assert_eq!(Measured::Size(Bytes::new(1)).unit(), Unit::Size);
    }
}
