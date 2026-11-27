//! Where jobs run, and how many of each kind at once.
//!
//! A [`Lane`] has a capacity per resource class and may send work off the
//! machine. It owns the two rules about itself that the queue relies on: how
//! much room it has ([`Lane::room`]) and whether it may be used at all
//! ([`Lane::usable`]).
//!
//! # Invariants
//!
//! - A lane never has room for more leases of a class than its capacity for
//!   that class: [`Lane::room`] is the capacity minus the active leases the
//!   lane already holds, and the queue asks it before every grant. The number
//!   of active leases of a class on a lane therefore never exceeds the
//!   capacity.
//! - A lane that sends work off the machine is not used until it is turned on.
//!   A lane that stays on the machine is always usable.
//! - A [`Capacity`] is at least 1; a class a lane should not run is left out
//!   of its capacities, not given 0.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use thiserror::Error;

use super::ids::{LaneName, ResourceClass};
use super::lease::ActiveLease;

/// A capacity of zero was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a capacity must be at least 1; leave the class out of the lane to give it no room")]
pub struct InvalidCapacity;

/// How many leases of one class a lane may hold at once. At least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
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

/// What kind of place a lane is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneKind {
    /// This machine.
    Local,
    /// Another machine reached over ssh.
    Ssh,
    /// A CI runner.
    CiRunner,
    /// An execution environment that is provisioned on demand.
    ManagedEnv,
}

impl LaneKind {
    /// Whether work on this kind of lane leaves the machine.
    pub const fn leaves_machine(&self) -> bool {
        match self {
            Self::Local => false,
            Self::Ssh | Self::CiRunner | Self::ManagedEnv => true,
        }
    }

    /// Every kind, for looking one up by its name.
    const ALL: [Self; 4] = [Self::Local, Self::Ssh, Self::CiRunner, Self::ManagedEnv];

    /// The name a kind is written by, in settings and in output.
    ///
    /// This is the only table of the names: reading a name goes through
    /// [`LaneKind::from_name`], which is derived from it, so the name a user
    /// writes and the name lanectl shows cannot drift apart.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ssh => "ssh",
            Self::CiRunner => "ci_runner",
            Self::ManagedEnv => "managed_env",
        }
    }

    /// The kind written by `name`, or `None` when no kind has that name.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// A place jobs run, built from settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    name: LaneName,
    kind: LaneKind,
    capacities: BTreeMap<ResourceClass, Capacity>,
    enabled: bool,
}

impl Lane {
    /// A lane with a capacity per class. `enabled` is the user's choice to use
    /// it; it only matters for a lane that leaves the machine. A class given
    /// twice keeps the last capacity.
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
            enabled,
        }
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

    /// Whether the lane may be used now: a lane that leaves the machine only
    /// after the user turned it on, any other lane always.
    pub fn usable(&self) -> bool {
        !self.kind.leaves_machine() || self.enabled
    }

    /// How many more leases of `class` this lane can take, given the active
    /// leases of the queue (those on other lanes or of other classes are
    /// ignored). Zero when the lane does not run the class.
    pub fn room<'a>(
        &self,
        class: &ResourceClass,
        active: impl IntoIterator<Item = &'a ActiveLease>,
    ) -> u32 {
        let Some(capacity) = self.capacity(class) else {
            return 0;
        };
        let held = active
            .into_iter()
            .filter(|lease| lease.lane() == &self.name && lease.class() == class)
            .count();
        capacity
            .get()
            .saturating_sub(u32::try_from(held).unwrap_or(u32::MAX))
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
}
