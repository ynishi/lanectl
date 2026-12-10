//! What lowers the priority of an occupant: a lane's claim and a keep.
//!
//! ```text
//!   Claim::begin(id, owner, run, resource, locations, at) ──> (Claim, SpaceEvent::Claimed)
//!   Claim::release(at)                                   ──> SpaceEvent::Released
//!   Claim::of_run(id, owner, run, resources, since)       ──> Claim   a live lease's: its workspace and
//!                                                                     the fixed places of its resources
//!   KeepMark { location }                                   a keep in force, as a place
//!
//!   Standing { claims, keeps }
//!        claim_on(location) ──> the first claim whose places overlap it
//!        kept(location)     ──> whether a keep's place overlaps it
//! ```
//!
//! # Invariants
//!
//! - A claim and a keep put an occupant later in the order; they never make it
//!   impossible to take (see the bands).
//! - A claim names the workspace of the run that made it ([`Claim::run`]):
//!   before what it claims is removed, that run is held, so no job starts in it
//!   while the removal goes on; when it cannot be held, nothing it claims is
//!   removed.
//! - A place is claimed or kept when it and the claim's or the keep's place
//!   overlap: one contains the other.

use super::event::SpaceEvent;
use super::ids::ClaimId;
use super::location::Location;
use super::resource::{Resource, ResourceName};
use crate::domain::ids::{OwnerName, WorkspaceKey};
use crate::domain::time::Timestamp;

/// A lane's run's word that it uses some places, from its start to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    id: ClaimId,
    owner: OwnerName,
    run: WorkspaceKey,
    resource: Option<ResourceName>,
    locations: Vec<Location>,
    since: Timestamp,
}

impl Claim {
    /// A claim that `owner`'s run in the workspace `run` makes at `at` on
    /// `locations` (the places of `resource`, when it names one), and the
    /// event that says so.
    pub fn begin(
        id: ClaimId,
        owner: OwnerName,
        run: WorkspaceKey,
        resource: Option<ResourceName>,
        locations: Vec<Location>,
        at: Timestamp,
    ) -> (Self, SpaceEvent) {
        let event = SpaceEvent::Claimed {
            claim: id,
            owner: owner.clone(),
            run: run.clone(),
            at,
        };
        (
            Self {
                id,
                owner,
                run,
                resource,
                locations,
                since: at,
            },
            event,
        )
    }

    /// The claim of a live lease's run, as it stands: the run's own workspace,
    /// and the fixed places of the resources the run's class names (the
    /// settings' `[space.claims]`). It is made again from the live leases each
    /// time it is asked for, so it begins and ends with the lease and is not
    /// stored: no [`SpaceEvent`] is made for it. `resource` is the first
    /// resource named, when any is.
    pub fn of_run(
        id: ClaimId,
        owner: OwnerName,
        run: WorkspaceKey,
        resources: &[&Resource],
        since: Timestamp,
    ) -> Self {
        let mut locations: Vec<Location> = Location::new(run.as_str()).into_iter().collect();
        for resource in resources {
            for place in resource.fixed_places() {
                if !locations.contains(place) {
                    locations.push(place.clone());
                }
            }
        }
        Self {
            id,
            owner,
            run,
            resource: resources.first().map(|resource| resource.name().clone()),
            locations,
            since,
        }
    }

    /// The end of the claim at `at`, and the event that says so.
    pub fn release(self, at: Timestamp) -> SpaceEvent {
        SpaceEvent::Released { claim: self.id, at }
    }

    /// Its id.
    pub const fn id(&self) -> ClaimId {
        self.id
    }

    /// Who made it.
    pub const fn owner(&self) -> &OwnerName {
        &self.owner
    }

    /// The workspace of the run that made it: what is held before what it
    /// claims is removed.
    pub const fn run(&self) -> &WorkspaceKey {
        &self.run
    }

    /// The resource it claims, when it names one.
    pub const fn resource(&self) -> Option<&ResourceName> {
        self.resource.as_ref()
    }

    /// The places it claims.
    pub fn locations(&self) -> &[Location] {
        &self.locations
    }

    /// When it was made.
    pub const fn since(&self) -> Timestamp {
        self.since
    }

    /// Whether it claims `location`: one of its places overlaps it.
    pub fn covers(&self, location: &Location) -> bool {
        self.locations.iter().any(|place| place.overlaps(location))
    }
}

/// A keep in force, as the place it names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeepMark {
    /// The place.
    pub location: Location,
}

/// The claims and keeps that count now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Standing {
    claims: Vec<Claim>,
    keeps: Vec<KeepMark>,
}

impl Standing {
    /// The claims and the keeps in force.
    pub const fn new(claims: Vec<Claim>, keeps: Vec<KeepMark>) -> Self {
        Self { claims, keeps }
    }

    /// The claims.
    pub fn claims(&self) -> &[Claim] {
        &self.claims
    }

    /// The first claim on `location`, if any.
    pub fn claim_on(&self, location: &Location) -> Option<&Claim> {
        self.claims.iter().find(|claim| claim.covers(location))
    }

    /// The claim of this id.
    pub fn claim(&self, id: ClaimId) -> Option<&Claim> {
        self.claims.iter().find(|claim| claim.id == id)
    }

    /// Whether a keep in force touches `location`.
    pub fn kept(&self, location: &Location) -> bool {
        self.keeps
            .iter()
            .any(|keep| keep.location.overlaps(location))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn at(text: &str) -> Location {
        Location::new(text).unwrap()
    }

    #[test]
    fn a_claim_covers_what_overlaps_its_places_and_says_when_it_begins_and_ends() {
        let (claim, begun) = Claim::begin(
            ClaimId::new(Uuid::from_u128(1)),
            OwnerName::new("agent").unwrap(),
            WorkspaceKey::new("/w/p").unwrap(),
            None,
            vec![at("/w/p/target")],
            Timestamp::from_micros(5),
        );
        assert!(matches!(begun, SpaceEvent::Claimed { .. }));
        assert!(claim.covers(&at("/w/p/target")));
        assert!(claim.covers(&at("/w/p")));
        assert!(!claim.covers(&at("/w/q/target")));
        let standing = Standing::new(vec![claim.clone()], Vec::new());
        assert_eq!(standing.claim_on(&at("/w/p/target/debug")), Some(&claim));
        assert!(matches!(
            claim.release(Timestamp::from_micros(9)),
            SpaceEvent::Released { .. }
        ));
    }

    #[test]
    fn a_run_claims_its_workspace_and_the_fixed_places_of_its_resources() {
        use crate::domain::space::{Kind, Pattern};
        use core::num::NonZeroU16;
        let shared = Resource::new(
            ResourceName::new("shared-target").unwrap(),
            Kind::CargoTarget,
            vec![
                Pattern::parse("/cache/target").unwrap(),
                Pattern::parse("glob:/w/*/target").unwrap(),
            ],
            NonZeroU16::new(1).unwrap(),
        );
        let claim = Claim::of_run(
            ClaimId::new(Uuid::from_u128(2)),
            OwnerName::new("agent").unwrap(),
            WorkspaceKey::new("/w/p").unwrap(),
            &[&shared],
            Timestamp::from_micros(5),
        );
        assert_eq!(claim.locations(), &[at("/w/p"), at("/cache/target")]);
        assert_eq!(claim.resource(), Some(shared.name()));
        assert!(claim.covers(&at("/w/p/target")));
        assert!(!claim.covers(&at("/w/q/target")));
    }

    #[test]
    fn a_keep_touches_what_overlaps_its_place() {
        let standing = Standing::new(
            Vec::new(),
            vec![KeepMark {
                location: at("/w/p"),
            }],
        );
        assert!(standing.kept(&at("/w/p/target")));
        assert!(!standing.kept(&at("/w/q")));
    }
}
