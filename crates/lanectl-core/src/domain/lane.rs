//! Where jobs run, and how many of each kind at once.
//!
//! A [`Lane`] has a capacity per resource class, may have a burst ceiling per
//! class above that capacity, and may send work off the machine. It owns the
//! two rules about itself that the queue relies on: how much room it has
//! ([`Lane::rooms`], and [`Lane::room`] for the room within the capacity) and
//! whether it may be used at all ([`Lane::usable`]).
//!
//! ```text
//!   held leases of the class on the lane
//!   0 ............ capacity ............ burst
//!   |<--- Room::base --->|<-- Room::burst -->|
//!   given whenever free     given only when the queue's burst gate is open
//!                           (see the `place` module of the queue)
//! ```
//!
//! # Invariants
//!
//! - A lane never has room for more leases of a class than its ceiling for
//!   that class: the burst ceiling when it has one, else the capacity.
//!   [`Lane::rooms`] is that ceiling minus the active leases the lane already
//!   holds, split into the room within the capacity and the room above it,
//!   and the queue asks it before every grant. The number of active leases of
//!   a class on a lane therefore never exceeds the ceiling.
//! - A lease does not say which part of the room it took: the leases held are
//!   counted against the capacity first, so a lease that ends frees room above
//!   the capacity before room within it.
//! - A burst ceiling is at least the capacity of its class and exists only for
//!   a class the lane has a capacity for: [`Lane::with_bursts`] refuses any
//!   other, so a lane with a burst below its capacity cannot be made.
//! - A lane that sends work off the machine is not used until it is turned on.
//!   A lane that stays on the machine is always usable.
//! - A [`Capacity`] is at least 1; a class a lane should not run is left out
//!   of its capacities, not given 0.
//!
//! # Errors
//!
//! [`InvalidCapacity`] for a capacity of zero. [`InvalidBurst`] for a burst
//! ceiling of a class the lane does not run, or below its capacity: write the
//! capacity of the class first, and a burst at least as large.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use thiserror::Error;

use super::ids::{LaneName, ResourceClass};
use super::lease::ActiveLease;
use super::names::named;

/// A capacity of zero was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a capacity must be at least 1; leave the class out of the lane to give it no room")]
pub struct InvalidCapacity;

/// Why a burst ceiling does not fit the lane it is given to.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidBurst {
    /// The lane has no capacity for the class, so there is nothing to go
    /// beyond.
    #[error(
        "the lane has no capacity for the class {class}; a burst needs a capacity of its class"
    )]
    NoCapacity {
        /// The class of the burst.
        class: ResourceClass,
    },
    /// The burst is below the capacity of its class.
    #[error(
        "a burst of {burst} is below the capacity of {capacity} for the class {class}; a burst is at least the capacity"
    )]
    BelowCapacity {
        /// The class of the burst.
        class: ResourceClass,
        /// The capacity of the class.
        capacity: u32,
        /// The burst that was given.
        burst: u32,
    },
}

/// The free slots of one class on one lane, given the leases it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    /// The free slots within the capacity.
    pub base: u32,
    /// The free slots above the capacity, up to the burst ceiling. Zero when
    /// the lane has no burst for the class.
    pub burst: u32,
}

named! {
    lists()
    /// Which part of a lane's room a grant took: a slot within the capacity,
    /// or one above it, up to the burst ceiling. The name is what the record
    /// of a grant keeps.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Slot {
        /// A slot within the capacity.
        Capacity => "capacity",
        /// A slot above the capacity, given while the burst gate was open.
        Burst => "burst",
    }
}

/// How many leases of one class a lane may hold at once. At least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Capacity(NonZeroU32);

impl Capacity {
    /// A capacity of `slots`.
    ///
    /// # Errors
    ///
    /// [`InvalidCapacity`] when `slots` is 0.
    pub fn new(slots: u32) -> Result<Self, InvalidCapacity> {
        NonZeroU32::new(slots).map(Self).ok_or(InvalidCapacity)
    }

    /// The number of slots.
    pub const fn get(&self) -> u32 {
        self.0.get()
    }
}

named! {
    lists()
    /// What kind of place a lane is.
    ///
    /// The name of a kind is how it is written in settings and shown in
    /// output.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum LaneKind {
        /// This machine.
        Local => "local",
        /// Another machine reached over ssh.
        Ssh => "ssh",
        /// A CI runner.
        CiRunner => "ci_runner",
        /// An execution environment that is provisioned on demand.
        ManagedEnv => "managed_env",
    }
}

impl LaneKind {
    /// Whether work on this kind of lane leaves the machine.
    pub const fn leaves_machine(&self) -> bool {
        match self {
            Self::Local => false,
            Self::Ssh | Self::CiRunner | Self::ManagedEnv => true,
        }
    }
}

/// A place jobs run, built from settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    name: LaneName,
    kind: LaneKind,
    capacities: BTreeMap<ResourceClass, Capacity>,
    /// The burst ceiling per class; each is at least the capacity of its
    /// class, which the lane has.
    bursts: BTreeMap<ResourceClass, Capacity>,
    enabled: bool,
}

impl Lane {
    /// A lane with a capacity per class and no burst. `enabled` is the user's
    /// choice to use it; it only matters for a lane that leaves the machine. A
    /// class given twice keeps the last capacity.
    pub fn new(
        name: LaneName,
        kind: LaneKind,
        capacities: impl IntoIterator<Item = (ResourceClass, Capacity)>,
        enabled: bool,
    ) -> Self {
        Self {
            name,
            kind,
            capacities: capacities.into_iter().collect(),
            bursts: BTreeMap::new(),
            enabled,
        }
    }

    /// This lane with a burst ceiling per class, replacing the ones it had. A
    /// class given twice keeps the last ceiling.
    ///
    /// # Errors
    ///
    /// [`InvalidBurst`] when a ceiling is for a class the lane has no capacity
    /// for, or is below that capacity.
    pub fn with_bursts(
        self,
        bursts: impl IntoIterator<Item = (ResourceClass, Capacity)>,
    ) -> Result<Self, InvalidBurst> {
        let bursts: BTreeMap<ResourceClass, Capacity> = bursts.into_iter().collect();
        for (class, burst) in &bursts {
            let Some(capacity) = self.capacity(class) else {
                return Err(InvalidBurst::NoCapacity {
                    class: class.clone(),
                });
            };
            if *burst < capacity {
                return Err(InvalidBurst::BelowCapacity {
                    class: class.clone(),
                    capacity: capacity.get(),
                    burst: burst.get(),
                });
            }
        }
        Ok(Self { bursts, ..self })
    }

    /// The lane's name.
    pub fn name(&self) -> &LaneName {
        &self.name
    }

    /// What kind of place the lane is.
    pub fn kind(&self) -> LaneKind {
        self.kind
    }

    /// Whether the user turned the lane on.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The capacity per class.
    pub fn capacities(&self) -> &BTreeMap<ResourceClass, Capacity> {
        &self.capacities
    }

    /// The capacity for one class; `None` when the lane does not run it.
    pub fn capacity(&self, class: &ResourceClass) -> Option<Capacity> {
        self.capacities.get(class).copied()
    }

    /// The burst ceiling per class. Empty when the lane has none.
    pub fn bursts(&self) -> &BTreeMap<ResourceClass, Capacity> {
        &self.bursts
    }

    /// The burst ceiling for one class; `None` when the lane has none for it.
    pub fn burst(&self, class: &ResourceClass) -> Option<Capacity> {
        self.bursts.get(class).copied()
    }

    /// Whether the lane may be used now: a lane that leaves the machine only
    /// after the user turned it on, any other lane always.
    pub fn usable(&self) -> bool {
        !self.kind.leaves_machine() || self.enabled
    }

    /// How many more leases of `class` this lane can take within its
    /// capacity, given the active leases of the queue. The `base` part of
    /// [`Lane::rooms`].
    pub fn room<'a>(
        &self,
        class: &ResourceClass,
        active: impl IntoIterator<Item = &'a ActiveLease>,
    ) -> u32 {
        self.rooms(class, active).base
    }

    /// How many more leases of `class` this lane can take, within the
    /// capacity and above it up to the burst ceiling, given the active leases
    /// of the queue (those on other lanes or of other classes are ignored).
    /// Both are zero when the lane does not run the class.
    pub fn rooms<'a>(
        &self,
        class: &ResourceClass,
        active: impl IntoIterator<Item = &'a ActiveLease>,
    ) -> Room {
        let Some(capacity) = self.capacity(class) else {
            return Room { base: 0, burst: 0 };
        };
        let held = active
            .into_iter()
            .filter(|lease| lease.lane() == &self.name && lease.class() == class)
            .count();
        let held = u32::try_from(held).unwrap_or(u32::MAX);
        let ceiling = self.burst(class).unwrap_or(capacity).get();
        Room {
            base: capacity.get().saturating_sub(held),
            burst: ceiling.saturating_sub(held.max(capacity.get())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, class, lane, lane_name, lease_on};

    #[test]
    fn a_capacity_of_zero_is_refused_and_any_positive_number_is_kept() {
        assert_eq!(Capacity::new(0), Err(InvalidCapacity));
        assert_eq!(Capacity::new(3).unwrap().get(), 3);
    }

    #[test]
    fn a_lane_on_this_machine_is_usable_a_remote_lane_only_once_enabled() {
        let build = || [(class("build"), Capacity::new(1).unwrap())];
        let local_off = Lane::new(lane_name("l"), LaneKind::Local, build(), false);
        assert!(local_off.usable());
        for kind in [LaneKind::Ssh, LaneKind::CiRunner, LaneKind::ManagedEnv] {
            let off = Lane::new(lane_name("r"), kind, build(), false);
            let on = Lane::new(lane_name("r"), kind, build(), true);
            assert!(!off.usable(), "{kind:?} lane must wait for the user");
            assert!(on.usable(), "{kind:?} lane is usable once on");
        }
    }

    #[test]
    fn room_is_the_capacity_less_the_active_leases_of_that_class_on_that_lane() {
        let local = lane("local", &[("build", 3)], true);
        let held = [
            lease_on("local", "build", 1, at(0)),
            lease_on("local", "build", 2, at(0)),
        ];
        assert_eq!(local.room(&class("build"), &held), 1);
        assert_eq!(local.room(&class("build"), &held[..1]), 2);
        assert_eq!(local.room(&class("build"), &[]), 3);
    }

    #[test]
    fn room_ignores_leases_of_other_lanes_and_other_classes() {
        let local = lane("local", &[("build", 2), ("server", 1)], true);
        let held = [
            lease_on("elsewhere", "build", 1, at(0)),
            lease_on("local", "server", 2, at(0)),
        ];
        assert_eq!(local.room(&class("build"), &held), 2);
        assert_eq!(local.room(&class("server"), &held), 0);
    }

    #[test]
    fn room_never_goes_below_zero_and_is_zero_for_a_class_the_lane_does_not_run() {
        let local = lane("local", &[("build", 1)], true);
        let held = [
            lease_on("local", "build", 1, at(0)),
            lease_on("local", "build", 2, at(0)),
        ];
        assert_eq!(local.room(&class("build"), &held), 0);
        assert_eq!(local.room(&class("gpu"), &[]), 0);
    }

    fn cap(n: u32) -> Capacity {
        Capacity::new(n).unwrap()
    }

    #[test]
    fn a_lane_without_a_burst_has_no_room_above_its_capacity() {
        let local = lane("local", &[("build", 2)], true);
        assert!(local.bursts().is_empty());
        let held = [lease_on("local", "build", 1, at(0))];
        assert_eq!(
            local.rooms(&class("build"), &held),
            Room { base: 1, burst: 0 }
        );
    }

    #[test]
    fn the_room_above_the_capacity_is_counted_after_the_capacity_is_full() {
        let local = lane("local", &[("build", 1)], true)
            .with_bursts([(class("build"), cap(3))])
            .unwrap();
        let held = [
            lease_on("local", "build", 1, at(0)),
            lease_on("local", "build", 2, at(0)),
            lease_on("local", "build", 3, at(0)),
        ];
        let rooms = |n: usize| local.rooms(&class("build"), held.get(..n).unwrap());
        assert_eq!(rooms(0), Room { base: 1, burst: 2 });
        assert_eq!(rooms(1), Room { base: 0, burst: 2 });
        assert_eq!(rooms(2), Room { base: 0, burst: 1 });
        assert_eq!(rooms(3), Room { base: 0, burst: 0 });
        assert_eq!(local.room(&class("build"), &held[..1]), 0);
    }

    #[test]
    fn a_burst_equal_to_the_capacity_gives_no_room_above_it() {
        let local = lane("local", &[("build", 2)], true)
            .with_bursts([(class("build"), cap(2))])
            .unwrap();
        assert_eq!(
            local.rooms(&class("build"), &[]),
            Room { base: 2, burst: 0 }
        );
    }

    #[test]
    fn a_burst_below_the_capacity_or_for_a_class_the_lane_does_not_run_is_refused() {
        let below = lane("local", &[("build", 2)], true).with_bursts([(class("build"), cap(1))]);
        assert_eq!(
            below,
            Err(InvalidBurst::BelowCapacity {
                class: class("build"),
                capacity: 2,
                burst: 1
            })
        );
        let stray = lane("local", &[("build", 1)], true).with_bursts([(class("gpu"), cap(2))]);
        assert_eq!(
            stray,
            Err(InvalidBurst::NoCapacity {
                class: class("gpu")
            })
        );
    }

    #[test]
    fn every_slot_kind_has_one_name() {
        assert_eq!(Slot::from_name("burst"), Some(Slot::Burst));
        assert_eq!(Slot::Capacity.name(), "capacity");
        assert_eq!(Slot::from_name("beyond"), None);
    }
}
