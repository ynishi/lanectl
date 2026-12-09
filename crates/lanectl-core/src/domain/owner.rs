//! Who asked for a slot, and whether they are still alive.
//!
//! ```text
//!   Owner { name, Evidence }
//!                  │
//!   observations ──┴─> Owner::assess ──> OwnerState { Alive | Gone | Replaced | Unknown }
//!   (one per process,                         │
//!    read outside the                         ├─> ActiveLease::liveness   (lease module)
//!    domain)                                  └─> Job::waiter_liveness    (job module)
//! ```
//!
//! # Invariants
//!
//! - [`Owner::assess`] is the one place that decides whether an owner is alive.
//!   The lease and the waiting job each turn its answer into their own
//!   verdict; neither re-reads the evidence.
//! - A process is the same process only when its id and its start time both
//!   match. A recycled process id has a different start time, so it never keeps
//!   a lease alive.
//! - "Not there" and "could not look" are different answers. A process that
//!   could not be read, or was never looked at, never counts as dead: the
//!   owner is [`OwnerState::Unknown`] and the caller falls back to a deadline.
//! - A process list in [`Evidence`] is never empty.

use std::collections::HashMap;

use super::ids::OwnerName;
use super::time::Timestamp;

/// A process, told apart from any later process that reuses its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct ProcessIdentity {
    pid: u32,
    started_at: Timestamp,
}

impl ProcessIdentity {
    /// A process id together with the time that process started.
    pub const fn new(pid: u32, started_at: Timestamp) -> Self {
        Self { pid, started_at }
    }

    /// The operating system's process id.
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    /// When the process started. A process with the same id and another start
    /// time is a different process.
    pub const fn started_at(&self) -> Timestamp {
        self.started_at
    }
}

/// What the domain has to tell whether an owner is still alive.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum Evidence {
    /// One or more processes whose presence means the owner is alive. The
    /// first is separate from the rest so the list cannot be empty.
    Processes {
        /// The first process.
        first: ProcessIdentity,
        /// The other processes, possibly none.
        rest: Vec<ProcessIdentity>,
    },
    /// Nothing to look at: the owner proves it is alive only by calling in
    /// before a deadline.
    HeartbeatOnly,
}

impl Evidence {
    /// Evidence of a single process.
    pub fn process(identity: ProcessIdentity) -> Self {
        Self::Processes {
            first: identity,
            rest: Vec::new(),
        }
    }

    /// Evidence of several processes; `None` for an empty list, because an
    /// owner with no process to look at is [`Evidence::HeartbeatOnly`], and
    /// saying so is a decision for the caller.
    pub fn processes(identities: Vec<ProcessIdentity>) -> Option<Self> {
        let mut identities = identities.into_iter();
        let first = identities.next()?;
        Some(Self::Processes {
            first,
            rest: identities.collect(),
        })
    }

    /// Every process this evidence lists; none for `HeartbeatOnly`.
    pub fn identities(&self) -> impl Iterator<Item = &ProcessIdentity> {
        let (first, rest): (Option<&ProcessIdentity>, &[ProcessIdentity]) = match self {
            Self::Processes { first, rest } => (Some(first), rest),
            Self::HeartbeatOnly => (None, &[]),
        };
        first.into_iter().chain(rest)
    }

    /// Adds a process to the evidence. `HeartbeatOnly` becomes a list of that
    /// one process; a process already listed is not added twice.
    pub(in crate::domain) fn add(&mut self, child: ProcessIdentity) {
        match self {
            Self::Processes { first, rest } => {
                if *first != child && !rest.contains(&child) {
                    rest.push(child);
                }
            }
            Self::HeartbeatOnly => *self = Self::process(child),
        }
    }
}

/// What looking at one process found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerObservation {
    /// A process with this id exists and started at this time.
    Present {
        /// The start time of the process now holding the id.
        started_at: Timestamp,
    },
    /// No process has this id.
    Absent,
    /// The process table could not be read for this id. This says nothing
    /// about whether the process exists.
    Unreadable,
    /// Nobody looked at this process. It is what a process missing from the
    /// observation map counts as, e.g. one that appeared after the looking.
    NotObserved,
}

/// What the observations say about an owner as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerState {
    /// At least one process of the owner exists with the start time recorded.
    Alive,
    /// Every process of the owner is absent.
    Gone,
    /// No process of the owner is alive, and at least one process id is held by
    /// a process with another start time: the id was reused.
    Replaced,
    /// Nothing proves the owner alive or dead: its processes could not be read
    /// or were not looked at, or it has none to look at.
    Unknown,
}

/// A named owner and the evidence of its being alive.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Owner {
    name: OwnerName,
    evidence: Evidence,
}

impl Owner {
    /// An owner with its evidence.
    pub fn new(name: OwnerName, evidence: Evidence) -> Self {
        Self { name, evidence }
    }

    /// The owner's name.
    pub fn name(&self) -> &OwnerName {
        &self.name
    }

    /// The evidence of the owner being alive.
    pub fn evidence(&self) -> &Evidence {
        &self.evidence
    }

    /// Adds a process to the owner's evidence (see [`Evidence::add`]).
    pub(in crate::domain) fn add_process(&mut self, child: ProcessIdentity) {
        self.evidence.add(child);
    }

    /// Decides whether this owner is alive, from what was observed.
    ///
    /// - A process present with the recorded start time makes the owner
    ///   [`OwnerState::Alive`], whatever the other processes say.
    /// - Otherwise, any process that could not be read or was not observed
    ///   makes it [`OwnerState::Unknown`].
    /// - Otherwise every process is absent or replaced: `Replaced` when any
    ///   process id is held by a process that started at another time, `Gone`
    ///   when all are absent.
    /// - With no process to look at (`HeartbeatOnly`) it is `Unknown`.
    ///
    /// A process missing from `observations` counts as
    /// [`OwnerObservation::NotObserved`].
    pub fn assess(&self, observations: &HashMap<ProcessIdentity, OwnerObservation>) -> OwnerState {
        let mut any_process = false;
        let mut any_unknown = false;
        let mut any_replaced = false;
        for identity in self.evidence.identities() {
            any_process = true;
            let seen = observations
                .get(identity)
                .unwrap_or(&OwnerObservation::NotObserved);
            match seen {
                OwnerObservation::Present { started_at } if *started_at == identity.started_at => {
                    return OwnerState::Alive;
                }
                OwnerObservation::Present { .. } => any_replaced = true,
                OwnerObservation::Absent => {}
                OwnerObservation::Unreadable | OwnerObservation::NotObserved => {
                    any_unknown = true;
                }
            }
        }
        if !any_process || any_unknown {
            OwnerState::Unknown
        } else if any_replaced {
            OwnerState::Replaced
        } else {
            OwnerState::Gone
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, name, pid};

    fn owner_of(identities: &[ProcessIdentity]) -> Owner {
        let evidence = Evidence::processes(identities.to_vec()).unwrap();
        Owner::new(name("agent"), evidence)
    }

    fn observed(
        pairs: &[(ProcessIdentity, OwnerObservation)],
    ) -> HashMap<ProcessIdentity, OwnerObservation> {
        pairs.iter().copied().collect()
    }

    fn present(p: ProcessIdentity) -> OwnerObservation {
        OwnerObservation::Present {
            started_at: p.started_at(),
        }
    }

    #[test]
    fn heartbeat_only_is_unknown_whatever_was_observed() {
        let owner = Owner::new(name("agent"), Evidence::HeartbeatOnly);
        let unrelated = pid(1, 10);
        let map = observed(&[(unrelated, present(unrelated))]);
        assert_eq!(owner.assess(&map), OwnerState::Unknown);
    }

    #[test]
    fn one_process_present_with_its_start_time_is_alive_even_if_another_is_gone() {
        let (a, b) = (pid(1, 10), pid(2, 20));
        let owner = owner_of(&[a, b]);
        let map = observed(&[(a, OwnerObservation::Absent), (b, present(b))]);
        assert_eq!(owner.assess(&map), OwnerState::Alive);
    }

    #[test]
    fn alive_wins_over_a_process_that_could_not_be_read() {
        let (a, b) = (pid(1, 10), pid(2, 20));
        let owner = owner_of(&[a, b]);
        let map = observed(&[(a, OwnerObservation::Unreadable), (b, present(b))]);
        assert_eq!(owner.assess(&map), OwnerState::Alive);
    }

    #[test]
    fn every_process_absent_is_gone() {
        let (a, b) = (pid(1, 10), pid(2, 20));
        let owner = owner_of(&[a, b]);
        let map = observed(&[(a, OwnerObservation::Absent), (b, OwnerObservation::Absent)]);
        assert_eq!(owner.assess(&map), OwnerState::Gone);
    }

    #[test]
    fn a_process_id_held_by_a_process_with_another_start_time_is_replaced() {
        let a = pid(1, 10);
        let reused = OwnerObservation::Present { started_at: at(99) };
        let owner = owner_of(&[a]);
        assert_eq!(
            owner.assess(&observed(&[(a, reused)])),
            OwnerState::Replaced
        );
    }

    #[test]
    fn replaced_and_absent_together_are_replaced_not_gone() {
        let (a, b) = (pid(1, 10), pid(2, 20));
        let owner = owner_of(&[a, b]);
        let map = observed(&[
            (a, OwnerObservation::Absent),
            (b, OwnerObservation::Present { started_at: at(99) }),
        ]);
        assert_eq!(owner.assess(&map), OwnerState::Replaced);
    }

    #[test]
    fn an_unreadable_process_leaves_the_owner_unknown_not_gone() {
        let (a, b) = (pid(1, 10), pid(2, 20));
        let owner = owner_of(&[a, b]);
        let map = observed(&[
            (a, OwnerObservation::Absent),
            (b, OwnerObservation::Unreadable),
        ]);
        assert_eq!(owner.assess(&map), OwnerState::Unknown);
    }

    #[test]
    fn a_process_missing_from_the_map_counts_as_not_observed_and_so_unknown() {
        let (a, b) = (pid(1, 10), pid(2, 20));
        let owner = owner_of(&[a, b]);
        let only_a = observed(&[(a, OwnerObservation::Absent)]);
        assert_eq!(owner.assess(&only_a), OwnerState::Unknown);
        let b_not_observed = observed(&[
            (a, OwnerObservation::Absent),
            (b, OwnerObservation::NotObserved),
        ]);
        assert_eq!(owner.assess(&b_not_observed), OwnerState::Unknown);
    }

    #[test]
    fn unknown_beats_replaced_when_a_process_could_not_be_read() {
        let (a, b) = (pid(1, 10), pid(2, 20));
        let owner = owner_of(&[a, b]);
        let map = observed(&[
            (a, OwnerObservation::Present { started_at: at(99) }),
            (b, OwnerObservation::Unreadable),
        ]);
        assert_eq!(owner.assess(&map), OwnerState::Unknown);
    }

    #[test]
    fn adding_a_process_to_heartbeat_only_evidence_makes_a_list_of_that_one() {
        let child = pid(7, 70);
        let mut owner = Owner::new(name("agent"), Evidence::HeartbeatOnly);
        owner.add_process(child);
        assert_eq!(owner.evidence(), &Evidence::process(child));
    }

    #[test]
    fn adding_a_process_appends_it_once() {
        let (a, child) = (pid(1, 10), pid(7, 70));
        let mut owner = owner_of(&[a]);
        owner.add_process(child);
        owner.add_process(child);
        owner.add_process(a);
        let listed: Vec<_> = owner.evidence().identities().copied().collect();
        assert_eq!(listed, vec![a, child]);
    }

    #[test]
    fn an_empty_process_list_is_not_evidence() {
        assert_eq!(Evidence::processes(Vec::new()), None);
        assert_eq!(Evidence::HeartbeatOnly.identities().count(), 0);
    }
}
