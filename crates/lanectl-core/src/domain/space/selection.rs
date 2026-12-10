//! The order in which one reclaim takes what it may.
//!
//! ```text
//!   Candidate { Deletable, Band, Option<ClaimId> }          made by the assessment only
//!
//!   select(id, need, candidates) ──> Selection { order }
//!        need is nothing                        ──> nothing in the order
//!        order: band (Stale first), then the oldest first, then by place
//!        each, in the bands the pressure reaches:
//!             inside one already in the order  ──> passed over (it goes with that one)
//!             holding ones already in it       ──> they leave the order, it takes their place
//!
//!   the reclaim takes the order from its head, one at a time, and stops as
//!   soon as the disk says the need is met (Need::met_at)
//! ```
//!
//! # Invariants
//!
//! - Only a [`Deletable`] is ever in a selection: a [`Candidate`] holds one,
//!   and there is no other way in. An irreplaceable occupant cannot be
//!   selected at any pressure.
//! - The order is the bands' (Stale < Idle < Recent < Kept < Claimed), then
//!   the oldest first, then the place; [`select`] is the one place it is
//!   applied.
//! - Nothing is in the order twice: an occupant inside another in the order
//!   is never in it with it.
//! - A selection holds no amount: no size is measured to choose. Where the
//!   reclaim stops is the free space the disk reports after each removal.
//! - A need of zero selects nothing.

use super::band::Band;
use super::ids::{ClaimId, SelectionId};
use super::location::Location;
use super::need::Need;
use super::occupant::Deletable;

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
}

/// The order in which one reclaim takes what it may.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    id: SelectionId,
    need: Need,
    order: Vec<Candidate>,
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

    /// What may be taken, in the order of removal.
    pub fn order(&self) -> &[Candidate] {
        &self.order
    }

    /// The order, given up.
    pub fn into_order(self) -> Vec<Candidate> {
        self.order
    }
}

/// The order of deletion of `candidates` for `need`: the one place it is
/// applied. The candidates the pressure of `need` does not reach are left
/// out.
pub fn select(id: SelectionId, need: Need, mut candidates: Vec<Candidate>) -> Selection {
    if need.is_nothing() {
        return Selection {
            id,
            need,
            order: Vec::new(),
        };
    }
    candidates.sort_by_key(|candidate| {
        (
            candidate.band(),
            candidate.occupant().touched(),
            candidate.location().clone(),
        )
    });
    let mut order: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if !need.pressure().reaches(candidate.band()) {
            continue;
        }
        if order
            .iter()
            .any(|taken| taken.location().contains(candidate.location()))
        {
            continue;
        }
        order.retain(|taken| !candidate.location().contains(taken.location()));
        order.push(candidate);
    }
    Selection { id, need, order }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::Bytes;
    use crate::domain::space::kind::Kind;
    use crate::domain::space::need::Pressure;
    use crate::domain::space::occupant::{Classified, Irreplaceable, Occupant, Recoverable};
    use crate::domain::time::Timestamp;
    use uuid::Uuid;

    fn deletable(path: &str, touched: i64) -> Deletable {
        let occupant = Occupant::new(
            Location::new(path).unwrap(),
            Kind::CargoTarget,
            Timestamp::from_micros(touched),
            Recoverable::Regenerable,
        );
        match occupant.classify() {
            Classified::Deletable(deletable) => deletable,
            Classified::Guarded(_) => panic!("regenerable output was guarded"),
        }
    }

    fn candidate(path: &str, touched: i64, band: Band) -> Candidate {
        Candidate::new(deletable(path, touched), band, None)
    }

    fn id() -> SelectionId {
        SelectionId::new(Uuid::from_u128(7))
    }

    fn need(amount: u64, pressure: Pressure) -> Need {
        Need::of(Bytes::new(amount), Bytes::new(0), pressure)
    }

    fn paths(selection: &Selection) -> Vec<String> {
        selection
            .order()
            .iter()
            .map(|candidate| candidate.location().to_string())
            .collect()
    }

    #[test]
    fn a_need_of_nothing_selects_nothing() {
        let met = Need::of(Bytes::new(10), Bytes::new(20), Pressure::Critical);
        let selection = select(id(), met, vec![candidate("/a", 0, Band::Stale)]);
        assert!(selection.order().is_empty());
    }

    #[test]
    fn the_order_is_band_then_oldest_then_place() {
        let selection = select(
            id(),
            need(15, Pressure::Critical),
            vec![
                candidate("/recent", 0, Band::Recent),
                candidate("/idle", 0, Band::Idle),
                candidate("/stale-new", 9, Band::Stale),
                candidate("/stale-old-b", 1, Band::Stale),
                candidate("/stale-old-a", 1, Band::Stale),
            ],
        );
        assert_eq!(
            paths(&selection),
            [
                "/stale-old-a",
                "/stale-old-b",
                "/stale-new",
                "/idle",
                "/recent"
            ]
        );
    }

    #[test]
    fn a_warning_does_not_reach_recent_kept_or_claimed() {
        let selection = select(
            id(),
            need(100, Pressure::Warning),
            vec![
                candidate("/stale", 0, Band::Stale),
                candidate("/recent", 0, Band::Recent),
                candidate("/kept", 0, Band::Kept),
                candidate("/claimed", 0, Band::Claimed),
            ],
        );
        assert_eq!(paths(&selection), ["/stale"]);
    }

    #[test]
    fn a_critical_reaches_kept_and_claimed_last() {
        let selection = select(
            id(),
            need(70, Pressure::Critical),
            vec![
                candidate("/claimed", 0, Band::Claimed),
                candidate("/kept", 0, Band::Kept),
            ],
        );
        assert_eq!(paths(&selection), ["/kept", "/claimed"]);
    }

    #[test]
    fn an_occupant_inside_another_in_the_order_is_not_in_it_twice() {
        let selection = select(
            id(),
            need(1000, Pressure::Critical),
            vec![
                candidate("/w/p/target", 0, Band::Stale),
                candidate("/w/p", 1, Band::Stale),
                candidate("/w/p/node_modules", 2, Band::Stale),
            ],
        );
        assert_eq!(paths(&selection), ["/w/p"]);
    }

    #[test]
    fn an_irreplaceable_occupant_cannot_be_made_a_candidate() {
        // The only way to a Candidate is a Deletable, and the only way to a
        // Deletable is `classify`, which guards an irreplaceable occupant.
        let occupant = Occupant::new(
            Location::new("/w/p/dist").unwrap(),
            Kind::CargoTarget,
            Timestamp::from_micros(0),
            Recoverable::Irreplaceable(Irreplaceable::Tracked { files: 1 }),
        );
        assert!(matches!(occupant.classify(), Classified::Guarded(_)));
    }
}
