//! What one reclaim chooses to remove.
//!
//! ```text
//!   Candidate { Deletable, Band, Option<ClaimId> }          made by the assessment only
//!
//!   select(id, need, candidates) ──> Selection { picked, total, Fill }
//!        need is nothing                        ──> Fill::Nothing, nothing picked
//!        order: band (Stale first), then the oldest first, then the largest first
//!        from the head, in the bands the pressure reaches, until the total reaches the need:
//!             inside one already picked        ──> passed over (its space is counted there)
//!             holding ones already picked      ──> they leave the selection, it takes their place
//!        total >= need ──> Fill::Met     else ──> Fill::Unmet { short }
//! ```
//!
//! # Invariants
//!
//! - Only a [`Deletable`] is ever in a selection: a [`Candidate`] holds one,
//!   and there is no other way in. An irreplaceable occupant cannot be
//!   selected at any pressure.
//! - The order is the bands' (Stale < Idle < Recent < Kept < Claimed), then
//!   the oldest first, then the largest first; [`select`] is the one place it
//!   is applied.
//! - No space is counted twice: an occupant inside another that is picked is
//!   never picked with it.
//! - Picking stops as soon as the total reaches the need; a need of zero picks
//!   nothing.

use core::cmp::Reverse;

use super::band::Band;
use super::ids::{ClaimId, SelectionId};
use super::location::Location;
use super::need::Need;
use super::occupant::Deletable;
use crate::domain::health::Bytes;

/// An occupant that may be removed, with its band and the claim on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    occupant: Deletable,
    band: Band,
    claim: Option<ClaimId>,
}

impl Candidate {
    /// A candidate of the assessment.
    pub(super) const fn new(occupant: Deletable, band: Band, claim: Option<ClaimId>) -> Self {
        Self {
            occupant,
            band,
            claim,
        }
    }

    /// The occupant.
    pub const fn occupant(&self) -> &Deletable {
        &self.occupant
    }

    /// The occupant, given up.
    pub(super) fn into_occupant(self) -> Deletable {
        self.occupant
    }

    /// Its band.
    pub const fn band(&self) -> Band {
        self.band
    }

    /// The claim on it, when one is (its band is then [`Band::Claimed`]).
    pub const fn claim(&self) -> Option<ClaimId> {
        self.claim
    }

    /// Where it is.
    pub const fn location(&self) -> &Location {
        self.occupant.location()
    }

    /// The space it takes.
    pub const fn size(&self) -> Bytes {
        self.occupant.size()
    }
}

/// Whether the selection meets the need.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fill {
    /// Nothing was needed, so nothing was picked.
    Nothing,
    /// The picked space reaches the need.
    Met,
    /// The bands the pressure reaches ran out before the need was met.
    Unmet {
        /// How much is still short.
        short: Bytes,
    },
}

/// What one reclaim chose to remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    id: SelectionId,
    need: Need,
    picked: Vec<Candidate>,
    total: Bytes,
    fill: Fill,
}

impl Selection {
    /// Its id.
    pub const fn id(&self) -> SelectionId {
        self.id
    }

    /// The need it was made for.
    pub const fn need(&self) -> &Need {
        &self.need
    }

    /// What it picked, in the order of removal.
    pub fn picked(&self) -> &[Candidate] {
        &self.picked
    }

    /// The space of what it picked.
    pub const fn total(&self) -> Bytes {
        self.total
    }

    /// Whether it meets the need.
    pub const fn fill(&self) -> Fill {
        self.fill
    }

    /// What it picked, given up.
    pub fn into_picked(self) -> Vec<Candidate> {
        self.picked
    }
}

/// The sum of the sizes of `picked`.
fn sum(picked: &[Candidate]) -> Bytes {
    Bytes::new(picked.iter().fold(0_u64, |total, candidate| {
        total.saturating_add(candidate.size().get())
    }))
}

/// The selection for `need` out of `candidates`: the one place the order of
/// deletion is applied.
pub fn select(id: SelectionId, need: Need, mut candidates: Vec<Candidate>) -> Selection {
    let amount = need.amount();
    if need.is_nothing() {
        return Selection {
            id,
            need,
            picked: Vec::new(),
            total: Bytes::new(0),
            fill: Fill::Nothing,
        };
    }
    candidates.sort_by_key(|candidate| {
        (
            candidate.band(),
            candidate.occupant().touched(),
            Reverse(candidate.size()),
            candidate.location().clone(),
        )
    });
    let mut picked: Vec<Candidate> = Vec::new();
    let mut total = Bytes::new(0);
    for candidate in candidates {
        if total >= amount {
            break;
        }
        if !need.pressure().reaches(candidate.band()) {
            continue;
        }
        if picked
            .iter()
            .any(|taken| taken.location().contains(candidate.location()))
        {
            continue;
        }
        picked.retain(|taken| !candidate.location().contains(taken.location()));
        picked.push(candidate);
        total = sum(&picked);
    }
    let fill = if total >= amount {
        Fill::Met
    } else {
        Fill::Unmet {
            short: Bytes::new(amount.get().saturating_sub(total.get())),
        }
    };
    Selection {
        id,
        need,
        picked,
        total,
        fill,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::space::kind::Kind;
    use crate::domain::space::need::Pressure;
    use crate::domain::space::occupant::{Classified, Irreplaceable, Occupant, Recoverable};
    use crate::domain::time::Timestamp;
    use uuid::Uuid;

    fn deletable(path: &str, size: u64, touched: i64) -> Deletable {
        let occupant = Occupant::new(
            Location::new(path).unwrap(),
            Kind::CargoTarget,
            Bytes::new(size),
            Timestamp::from_micros(touched),
            Recoverable::Regenerable,
        );
        match occupant.classify() {
            Classified::Deletable(deletable) => deletable,
            Classified::Guarded(_) => panic!("regenerable output was guarded"),
        }
    }

    fn candidate(path: &str, size: u64, touched: i64, band: Band) -> Candidate {
        Candidate::new(deletable(path, size, touched), band, None)
    }

    fn id() -> SelectionId {
        SelectionId::new(Uuid::from_u128(7))
    }

    fn need(amount: u64, pressure: Pressure) -> Need {
        Need::of(Bytes::new(amount), Bytes::new(0), pressure)
    }

    fn paths(selection: &Selection) -> Vec<String> {
        selection
            .picked()
            .iter()
            .map(|candidate| candidate.location().to_string())
            .collect()
    }

    #[test]
    fn a_need_of_nothing_selects_nothing() {
        let met = Need::of(Bytes::new(10), Bytes::new(20), Pressure::Critical);
        let selection = select(id(), met, vec![candidate("/a", 5, 0, Band::Stale)]);
        assert!(selection.picked().is_empty());
        assert_eq!(selection.fill(), Fill::Nothing);
    }

    #[test]
    fn the_order_is_band_then_oldest_then_largest_and_it_stops_at_the_need() {
        let selection = select(
            id(),
            need(15, Pressure::Critical),
            vec![
                candidate("/recent", 100, 0, Band::Recent),
                candidate("/idle", 10, 0, Band::Idle),
                candidate("/stale-new", 10, 9, Band::Stale),
                candidate("/stale-old-small", 1, 1, Band::Stale),
                candidate("/stale-old-big", 5, 1, Band::Stale),
            ],
        );
        assert_eq!(
            paths(&selection),
            ["/stale-old-big", "/stale-old-small", "/stale-new"]
        );
        assert_eq!(selection.total(), Bytes::new(16));
        assert_eq!(selection.fill(), Fill::Met);
    }

    #[test]
    fn a_warning_does_not_reach_recent_kept_or_claimed_and_says_what_is_short() {
        let selection = select(
            id(),
            need(100, Pressure::Warning),
            vec![
                candidate("/stale", 10, 0, Band::Stale),
                candidate("/recent", 50, 0, Band::Recent),
                candidate("/kept", 50, 0, Band::Kept),
                candidate("/claimed", 50, 0, Band::Claimed),
            ],
        );
        assert_eq!(paths(&selection), ["/stale"]);
        assert_eq!(
            selection.fill(),
            Fill::Unmet {
                short: Bytes::new(90)
            }
        );
    }

    #[test]
    fn a_critical_reaches_kept_and_claimed_last() {
        let selection = select(
            id(),
            need(70, Pressure::Critical),
            vec![
                candidate("/claimed", 50, 0, Band::Claimed),
                candidate("/kept", 50, 0, Band::Kept),
            ],
        );
        assert_eq!(paths(&selection), ["/kept", "/claimed"]);
    }

    #[test]
    fn space_inside_a_picked_occupant_is_not_counted_twice() {
        let selection = select(
            id(),
            need(1000, Pressure::Critical),
            vec![
                candidate("/w/p/target", 40, 0, Band::Stale),
                candidate("/w/p", 100, 1, Band::Stale),
                candidate("/w/p/node_modules", 30, 2, Band::Stale),
            ],
        );
        assert_eq!(paths(&selection), ["/w/p"]);
        assert_eq!(selection.total(), Bytes::new(100));
    }

    #[test]
    fn an_irreplaceable_occupant_cannot_be_made_a_candidate() {
        // The only way to a Candidate is a Deletable, and the only way to a
        // Deletable is `classify`, which guards an irreplaceable occupant.
        let occupant = Occupant::new(
            Location::new("/w/dirty").unwrap(),
            Kind::Worktree,
            Bytes::new(1),
            Timestamp::from_micros(0),
            Recoverable::Irreplaceable(Irreplaceable::Uncommitted),
        );
        assert!(matches!(occupant.classify(), Classified::Guarded(_)));
    }
}
