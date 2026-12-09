//! The size marks of a holding and when a holding is reclaimed.

use thiserror::Error;

use crate::domain::health::Bytes;
use crate::domain::time::Span;

/// Why two marks were refused as a cap. It says what is wrong, not where: the
/// holding that carries it names the key
/// ([`InvalidHolding::Cap`](super::InvalidHolding::Cap)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidSizeCap {
    /// The high mark is not above the low mark.
    #[error("the high mark ({high}) must be above the low mark ({low})")]
    NotAbove {
        /// The high mark that was written.
        high: Bytes,
        /// The low mark that was written.
        low: Bytes,
    },
}

/// Two marks of a size: `high` is above `low`. A warning enters above `high`
/// and leaves at or under `low`; a cache reclaim starts above `high`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct SizeCap {
    high: Bytes,
    low: Bytes,
}

impl SizeCap {
    /// A cap with these marks.
    ///
    /// # Errors
    ///
    /// [`InvalidSizeCap::NotAbove`] when `high` is not above `low`.
    pub fn new(high: Bytes, low: Bytes) -> Result<Self, InvalidSizeCap> {
        if high > low {
            Ok(Self { high, low })
        } else {
            Err(InvalidSizeCap::NotAbove { high, low })
        }
    }

    /// The mark a size must pass to be over the cap.
    pub const fn high(&self) -> Bytes {
        self.high
    }

    /// The mark a size must reach to be under the cap again.
    pub const fn low(&self) -> Bytes {
        self.low
    }
}

/// When a reclaimable holding (a cache, a container store) is reclaimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ReclaimWhen {
    /// When nothing below its root was written for this long.
    IdleFor(Span),
    /// When its size is above the cap's high mark.
    Above(SizeCap),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cap_needs_its_high_mark_above_its_low_mark() {
        let cap = SizeCap::new(Bytes::new(30), Bytes::new(20)).unwrap();
        assert_eq!((cap.high(), cap.low()), (Bytes::new(30), Bytes::new(20)));
        for (high, low) in [(20, 20), (10, 20)] {
            assert_eq!(
                SizeCap::new(Bytes::new(high), Bytes::new(low)),
                Err(InvalidSizeCap::NotAbove {
                    high: Bytes::new(high),
                    low: Bytes::new(low)
                })
            );
        }
    }
}
