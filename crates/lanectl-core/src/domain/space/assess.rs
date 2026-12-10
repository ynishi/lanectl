//! The occupants a survey found, sorted into what may be taken (each in its
//! band) and what never is.
//!
//! ```text
//!   Assessment::of(occupants, standing, resources, staleness, now)
//!        surplus(resources, occupants, claimed)           the copies beyond their counts
//!        each occupant ──classify──> Guarded                       ──> guarded
//!                                └─> Deletable ──Band::of(touched, now, ages of its kind,
//!                                                 Marks { claimed, kept, surplus })──> Candidate
//!        a candidate that contains a guarded occupant ──> Guarded(HoldsIrreplaceable)
//! ```
//!
//! # Invariants
//!
//! - [`Assessment::of`] is the one place the band of an occupant, the claim on
//!   it, the keeps and the resources meet. It decides nothing of its own: each
//!   rule is its owner's ([`Occupant::classify`], [`surplus`], [`Band::of`],
//!   [`Standing`]).

use super::band::{Band, Marks, Staleness};
use super::location::Location;
use super::marks::Standing;
use super::occupant::{Classified, Guarded, Irreplaceable, Occupant};
use super::resource::{Resource, surplus};
use super::selection::Candidate;
use crate::domain::time::Timestamp;

/// What may be taken, and what never is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Assessment {
    candidates: Vec<Candidate>,
    guarded: Vec<Guarded>,
}

impl Assessment {
    /// The assessment of `occupants` at `now`, with the claims and keeps of
    /// `standing`, the copies of `resources` and the ages of `staleness`.
    pub fn of(
        occupants: Vec<Occupant>,
        standing: &Standing,
        resources: &[Resource],
        staleness: &Staleness,
        now: Timestamp,
    ) -> Self {
        let beyond = surplus(resources, &occupants, |place| {
            standing.claim_on(place).is_some()
        });
        let mut assessment = Self::default();
        for occupant in occupants {
            let place = occupant.location().clone();
            let claim = standing.claim_on(&place).map(super::marks::Claim::id);
            let marks = Marks {
                claimed: claim.is_some(),
                kept: standing.kept(&place),
                surplus: beyond.contains(&place),
            };
            let ages = staleness.ages_of(occupant.kind());
            let band = Band::of(occupant.touched(), now, &ages, marks);
            match occupant.classify() {
                Classified::Deletable(deletable) => assessment
                    .candidates
                    .push(Candidate::new(deletable, band, claim)),
                Classified::Guarded(guarded) => assessment.guarded.push(guarded),
            }
        }
        // A candidate that holds a guarded occupant would take it along:
        // it is guarded too. Containment is transitive, so the guarded found
        // by `classify` are all that need be looked at.
        let irreplaceable: Vec<Location> = assessment
            .guarded
            .iter()
            .map(|guarded| guarded.occupant().location().clone())
            .collect();
        let (holding, free): (Vec<Candidate>, Vec<Candidate>) =
            assessment.candidates.into_iter().partition(|candidate| {
                irreplaceable.iter().any(|place| {
                    place != candidate.location() && candidate.location().contains(place)
                })
            });
        assessment.candidates = free;
        assessment
            .guarded
            .extend(holding.into_iter().map(|candidate| {
                candidate
                    .into_occupant()
                    .guard(Irreplaceable::HoldsIrreplaceable)
            }));
        assessment
    }

    /// What may be taken, each in its band.
    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    /// What is never taken, with why.
    pub fn guarded(&self) -> &[Guarded] {
        &self.guarded
    }

    /// What may be taken, given up, and what never is.
    pub fn into_parts(self) -> (Vec<Candidate>, Vec<Guarded>) {
        (self.candidates, self.guarded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::Bytes;
    use crate::domain::ids::{OwnerName, WorkspaceKey};
    use crate::domain::space::ids::ClaimId;
    use crate::domain::space::kind::Kind;
    use crate::domain::space::location::Location;
    use crate::domain::space::marks::{Claim, KeepMark};
    use crate::domain::space::occupant::{Irreplaceable, Recoverable};
    use crate::domain::space::resource::ResourceName;
    use crate::domain::space::scope::Pattern;
    use crate::domain::time::Span;
    use core::num::NonZeroU16;
    use uuid::Uuid;

    const NOW: Timestamp = Timestamp::from_micros(10_000_000_000_000);

    fn occupant(path: &str, kind: Kind, recoverable: Recoverable) -> Occupant {
        Occupant::new(
            Location::new(path).unwrap(),
            kind,
            Bytes::new(10),
            NOW.saturating_sub(Span::from_secs(60)),
            recoverable,
        )
    }

    fn band_of(assessment: &Assessment, path: &str) -> Band {
        assessment
            .candidates()
            .iter()
            .find(|candidate| candidate.location() == &Location::new(path).unwrap())
            .map(Candidate::band)
            .unwrap()
    }

    #[test]
    fn marks_and_copies_give_each_candidate_its_band_and_the_irreplaceable_are_guarded() {
        let (claim, _) = Claim::begin(
            ClaimId::new(Uuid::from_u128(1)),
            OwnerName::new("agent").unwrap(),
            WorkspaceKey::new("/w/c").unwrap(),
            None,
            vec![Location::new("/w/c/target").unwrap()],
            NOW,
        );
        let standing = Standing::new(
            vec![claim],
            vec![KeepMark {
                location: Location::new("/w/k").unwrap(),
            }],
        );
        let resources = [Resource::new(
            ResourceName::new("targets").unwrap(),
            Kind::CargoTarget,
            vec![Pattern::parse("glob:/w/*/target").unwrap()],
            NonZeroU16::MIN,
        )];
        let assessment = Assessment::of(
            vec![
                occupant("/w/c/target", Kind::CargoTarget, Recoverable::Regenerable),
                occupant("/w/k/target", Kind::CargoTarget, Recoverable::Regenerable),
                occupant("/w/s/target", Kind::CargoTarget, Recoverable::Regenerable),
                occupant(
                    "/w/dirty",
                    Kind::Worktree,
                    Recoverable::Irreplaceable(Irreplaceable::Uncommitted),
                ),
            ],
            &standing,
            &resources,
            &Staleness::default(),
            NOW,
        );
        assert_eq!(band_of(&assessment, "/w/c/target"), Band::Claimed);
        assert_eq!(band_of(&assessment, "/w/k/target"), Band::Kept);
        // One copy stays (the claimed one); the rest without a claim are stale.
        assert_eq!(band_of(&assessment, "/w/s/target"), Band::Stale);
        assert_eq!(assessment.guarded().len(), 1);
        assert_eq!(assessment.candidates().len(), 3);
    }

    #[test]
    fn a_candidate_that_holds_an_irreplaceable_occupant_is_guarded() {
        let assessment = Assessment::of(
            vec![
                occupant("/w/p", Kind::Clone, Recoverable::Restorable),
                occupant(
                    "/w/p/inner",
                    Kind::Worktree,
                    Recoverable::Irreplaceable(Irreplaceable::Uncommitted),
                ),
                occupant("/w/p/target", Kind::CargoTarget, Recoverable::Regenerable),
            ],
            &Standing::default(),
            &[],
            &Staleness::default(),
            NOW,
        );
        let guarded: Vec<(String, Irreplaceable)> = assessment
            .guarded()
            .iter()
            .map(|guarded| (guarded.occupant().location().to_string(), guarded.why()))
            .collect();
        assert!(guarded.contains(&("/w/p".to_owned(), Irreplaceable::HoldsIrreplaceable)));
        assert_eq!(assessment.candidates().len(), 1);
        assert_eq!(band_of(&assessment, "/w/p/target"), Band::Recent);
    }
}
