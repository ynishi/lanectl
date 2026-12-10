//! A resource: one logical build cache with one or more physical copies.
//!
//! ```text
//!   Resource { name, kind, locations (patterns), copies }
//!        holds(occupant)  its kind, and a location pattern matches the occupant's place
//!
//!   surplus(resources, occupants, claimed) ──> the places that are copies beyond their resource's count
//!        for each resource: its occupants, the claimed ones first, then the newest first;
//!        the first `copies` stay, the rest that no claim is on are surplus
//! ```
//!
//! # Invariants
//!
//! - A copy beyond the count that no claim is on is surplus, and surplus goes
//!   in the stale band ([`Band::of`](super::band::Band::of)). A claimed copy is
//!   never surplus, and it counts toward the copies that stay.
//! - [`surplus`] is the one place that says which copies are beyond the count.

use core::fmt;
use core::num::NonZeroU16;
use std::collections::BTreeSet;

use super::kind::Kind;
use super::location::Location;
use super::occupant::Occupant;
use super::scope::Pattern;
use crate::domain::ids::InvalidName;

/// The name of a resource, unique in the settings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceName(String);

impl ResourceName {
    /// A name of ASCII letters, digits, `-`, `_` and `.`.
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when empty, [`InvalidName::BadChar`] for any
    /// other character.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty {
                kind: "resource name",
            });
        }
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        if let Some(found) = raw.chars().find(|c| !allowed(*c)) {
            return Err(InvalidName::BadChar {
                kind: "resource name",
                found,
            });
        }
        Ok(Self(raw))
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ResourceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One logical build cache: what kind it is, where its copies may be, and how
/// many copies are worth keeping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    name: ResourceName,
    kind: Kind,
    locations: Vec<Pattern>,
    copies: NonZeroU16,
}

impl Resource {
    /// A resource of `kind` whose copies are the occupants a pattern of
    /// `locations` matches; `copies` of them are worth keeping.
    pub const fn new(
        name: ResourceName,
        kind: Kind,
        locations: Vec<Pattern>,
        copies: NonZeroU16,
    ) -> Self {
        Self {
            name,
            kind,
            locations,
            copies,
        }
    }

    /// Its name.
    pub const fn name(&self) -> &ResourceName {
        &self.name
    }

    /// Its kind.
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Where its copies may be.
    pub fn locations(&self) -> &[Pattern] {
        &self.locations
    }

    /// How many copies are worth keeping.
    pub const fn copies(&self) -> NonZeroU16 {
        self.copies
    }

    /// The places of its copies that are written out as places (a prefix
    /// pattern), not found by a name or a glob: what a run that names the
    /// resource claims of it.
    pub fn fixed_places(&self) -> impl Iterator<Item = &Location> {
        self.locations.iter().filter_map(|pattern| match pattern {
            Pattern::Prefix(place) => Some(place),
            Pattern::Name(_) | Pattern::Glob(_) => None,
        })
    }

    /// Whether `occupant` is a copy of this resource.
    pub fn holds(&self, occupant: &Occupant) -> bool {
        occupant.kind() == self.kind
            && self
                .locations
                .iter()
                .any(|pattern| pattern.matches(occupant.location()))
    }
}

/// The places of the copies beyond their resource's count that no claim is on:
/// the one place that says which they are. `claimed` says whether a claim is on
/// a place.
pub fn surplus(
    resources: &[Resource],
    occupants: &[Occupant],
    claimed: impl Fn(&Location) -> bool,
) -> BTreeSet<Location> {
    let mut beyond = BTreeSet::new();
    for resource in resources {
        let mut copies: Vec<(&Occupant, bool)> = occupants
            .iter()
            .filter(|occupant| resource.holds(occupant))
            .map(|occupant| (occupant, claimed(occupant.location())))
            .collect();
        // The claimed copies first, then the newest first.
        copies.sort_by(|(a, a_claimed), (b, b_claimed)| {
            b_claimed
                .cmp(a_claimed)
                .then_with(|| b.touched().cmp(&a.touched()))
                .then_with(|| a.location().cmp(b.location()))
        });
        let keep = usize::from(resource.copies.get());
        for (occupant, is_claimed) in copies.into_iter().skip(keep) {
            if !is_claimed {
                beyond.insert(occupant.location().clone());
            }
        }
    }
    beyond
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::Bytes;
    use crate::domain::space::occupant::Recoverable;
    use crate::domain::time::Timestamp;

    fn copy(path: &str, touched: i64) -> Occupant {
        Occupant::new(
            Location::new(path).unwrap(),
            Kind::CargoTarget,
            Bytes::new(10),
            Timestamp::from_micros(touched),
            Recoverable::Regenerable,
        )
    }

    fn targets(copies: u16) -> Resource {
        Resource::new(
            ResourceName::new("targets").unwrap(),
            Kind::CargoTarget,
            vec![Pattern::parse("glob:/w/*/target").unwrap()],
            NonZeroU16::new(copies).unwrap(),
        )
    }

    #[test]
    fn copies_beyond_the_count_are_surplus_oldest_first() {
        let occupants = vec![
            copy("/w/a/target", 1),
            copy("/w/b/target", 3),
            copy("/w/c/target", 2),
            copy("/x/d/target", 0),
        ];
        let beyond = surplus(&[targets(1)], &occupants, |_| false);
        let expected: BTreeSet<Location> = ["/w/a/target", "/w/c/target"]
            .into_iter()
            .map(|path| Location::new(path).unwrap())
            .collect();
        assert_eq!(beyond, expected);
    }

    #[test]
    fn a_claimed_copy_is_never_surplus_and_counts_toward_the_copies() {
        let occupants = vec![copy("/w/a/target", 1), copy("/w/b/target", 3)];
        let claimed_a = |place: &Location| place.as_path().starts_with("/w/a");
        let beyond = surplus(&[targets(1)], &occupants, claimed_a);
        let expected: BTreeSet<Location> = [Location::new("/w/b/target").unwrap()].into();
        assert_eq!(beyond, expected);
    }

    #[test]
    fn a_resource_name_is_checked() {
        assert!(ResourceName::new("").is_err());
        assert!(ResourceName::new("a b").is_err());
        assert_eq!(ResourceName::new("rust-1").unwrap().as_str(), "rust-1");
    }
}
