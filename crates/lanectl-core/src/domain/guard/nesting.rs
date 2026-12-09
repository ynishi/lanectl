//! Whether a `run` is called from inside the slot of another (rules R-N1 to
//! R-N3).
//!
//! A command that holds a slot may itself call `lanectl run`, and a `run` that
//! queued for a slot of the class its own parent holds would wait for it until
//! its timeout. [`Nesting::of`] says, from the nearest holder above the
//! caller, whether the call is inside a slot it may use. The walk reads only
//! the leases of the class wanted ([`Nesting::lease_of_class`]), so a lease of
//! another class between the caller and the lease it wants is passed over.
//!
//! ```text
//!   Covers::above_where(chain of the caller, leases of the class wanted)   the walk, once, in `judge`
//!        │ Err(why it could not be read) ──────────────> Unknown(why)           R-N3
//!        │ Ok(None) | Ok(Some(Cleaning)) ──────────────> Outside                R-N2
//!        │ Ok(Some(Lease(id)))
//!        │      the lease is not active in the queue ──> Outside                R-N2
//!        │      its class is not the class wanted ─────> Outside                R-N2
//!        │      its class is the class wanted ─────────> Inside { lease, holder }   R-N1
//! ```
//!
//! # Invariants
//!
//! - The nearest holder is read from [`Covers::above`](super::Covers::above)
//!   and nowhere else: this module walks no chain.
//! - A caller whose process list, own process or place in the list could not be
//!   read is [`Nesting::Unknown`], never [`Nesting::Outside`]: not knowing is
//!   not the same as not being inside, and the caller says so.
//! - Only a lease can put a call inside. A cleaning does not: what a cleaning
//!   runs is not a build that a slot is held for.
//! - A lease that covers a process by its working directory (its holder names
//!   no process) is not in any chain, so it never puts a call inside.

use super::judge::Above;
use crate::domain::ids::{LeaseId, OwnerName, ResourceClass};
use crate::domain::queue::Queue;

/// Why it could not be told whether a call is inside a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum NestingUnknown {
    /// The list of processes could not be read.
    ListUnreadable,
    /// The process the call runs as could not be read.
    SelfUnreadable,
    /// The process the call runs as is not in the list.
    SelfNotListed,
}

/// Whether a `run` is inside the slot of another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nesting {
    /// The nearest holder above the call holds a lease of the class the call
    /// wants: the command runs in that slot, with no new one.
    Inside {
        /// The lease whose slot the command runs in.
        lease: LeaseId,
        /// Who holds it.
        holder: OwnerName,
    },
    /// The call takes its own place in the line.
    Outside,
    /// It could not be told, so the call takes its own place in the line.
    Unknown(NestingUnknown),
}

impl Nesting {
    /// Which leases of `queue` the walk reads for a call that wants a slot of
    /// `wanted`: the active ones of that class. Give it to
    /// [`Covers::above_where`](super::Covers::above_where).
    pub fn lease_of_class<'q>(
        queue: &'q Queue,
        wanted: &'q ResourceClass,
    ) -> impl Fn(LeaseId) -> bool + 'q {
        move |lease| {
            queue
                .active_leases()
                .any(|active| active.id() == lease && active.class() == wanted)
        }
    }

    /// What the nearest holder above a call, as [`Covers::above`] gave it or
    /// as its reading failed, makes of a call that wants a slot of
    /// `wanted`. `queue` is the one read for this call.
    ///
    /// [`Covers::above`]: super::Covers::above
    pub fn of(
        above: Result<Option<Above>, NestingUnknown>,
        queue: &Queue,
        wanted: &ResourceClass,
    ) -> Self {
        let lease = match above {
            Err(unknown) => return Self::Unknown(unknown),
            Ok(None | Some(Above::Cleaning(_))) => return Self::Outside,
            Ok(Some(Above::Lease(lease))) => lease,
        };
        queue
            .active_leases()
            .find(|active| active.id() == lease && active.class() == wanted)
            .map_or(Self::Outside, |active| Self::Inside {
                lease,
                holder: active.holder().name().clone(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::fixtures::{grant_class, grant_in, holder_of, id, roomy_queue};
    use crate::domain::testkit::{at, class, lease_id, name};

    fn queue_with_two_leases() -> Queue {
        let mut queue = roomy_queue();
        grant_in(
            &mut queue,
            1,
            holder_of("agent-a", &[10]),
            "/opt/u/a",
            at(1),
        );
        grant_class(
            &mut queue,
            2,
            holder_of("agent-b", &[20]),
            "/opt/u/b",
            "test",
            at(2),
        );
        queue
    }

    #[test]
    fn a_lease_of_the_class_wanted_puts_the_call_inside_with_its_holder() {
        let queue = queue_with_two_leases();
        let nesting = Nesting::of(Ok(Some(Above::Lease(lease_id(1)))), &queue, &class("build"));
        assert_eq!(
            nesting,
            Nesting::Inside {
                lease: lease_id(1),
                holder: name("agent-a"),
            }
        );
    }

    #[test]
    fn a_lease_of_another_class_leaves_the_call_outside() {
        let queue = queue_with_two_leases();
        let nesting = Nesting::of(Ok(Some(Above::Lease(lease_id(2)))), &queue, &class("build"));
        assert_eq!(nesting, Nesting::Outside);
    }

    #[test]
    fn no_holder_above_or_a_cleaning_leaves_the_call_outside() {
        let queue = queue_with_two_leases();
        assert_eq!(
            Nesting::of(Ok(None), &queue, &class("build")),
            Nesting::Outside
        );
        assert_eq!(
            Nesting::of(Ok(Some(Above::Cleaning(id(30)))), &queue, &class("build")),
            Nesting::Outside
        );
    }

    #[test]
    fn a_lease_the_queue_no_longer_holds_leaves_the_call_outside() {
        let queue = queue_with_two_leases();
        let nesting = Nesting::of(Ok(Some(Above::Lease(lease_id(9)))), &queue, &class("build"));
        assert_eq!(nesting, Nesting::Outside);
    }

    #[test]
    fn only_the_active_leases_of_the_class_wanted_are_read() {
        let queue = queue_with_two_leases();
        let build = class("build");
        let read = Nesting::lease_of_class(&queue, &build);
        assert!(read(lease_id(1)));
        assert!(!read(lease_id(2)));
        assert!(!read(lease_id(9)));
    }

    #[test]
    fn a_lease_of_another_class_between_the_call_and_its_lease_is_passed_over() {
        use crate::domain::guard::ProcessOwner;
        use crate::domain::guard::fixtures::process;
        use crate::domain::guard::{Covers, classify_all};
        use crate::domain::recipe::Recipes;
        // build (10) > test (11) > the run (12), which wants build.
        let queue = queue_with_two_leases_on(10, 11);
        let processes = [
            process(10, Some(1), "zsh", &[], ProcessOwner::Mine),
            process(11, Some(10), "zsh", &[], ProcessOwner::Mine),
            process(12, Some(11), "lanectl", &["run"], ProcessOwner::Mine),
        ];
        let classified = classify_all(&processes, &Recipes::builtin(), &[]);
        let build = class("build");
        let above = Covers::of(&queue, queue.cleaning_holders()).above_where(
            &classified,
            &id(12),
            Nesting::lease_of_class(&queue, &build),
        );
        assert_eq!(
            Nesting::of(Ok(above), &queue, &build),
            Nesting::Inside {
                lease: lease_id(1),
                holder: name("agent-a"),
            }
        );
    }

    fn queue_with_two_leases_on(build_pid: u32, test_pid: u32) -> Queue {
        let mut queue = roomy_queue();
        grant_in(
            &mut queue,
            1,
            holder_of("agent-a", &[build_pid]),
            "/opt/u/a",
            at(1),
        );
        grant_class(
            &mut queue,
            2,
            holder_of("agent-b", &[test_pid]),
            "/opt/u/b",
            "test",
            at(2),
        );
        queue
    }

    #[test]
    fn what_could_not_be_read_is_unknown_and_not_outside() {
        let queue = queue_with_two_leases();
        for why in [
            NestingUnknown::ListUnreadable,
            NestingUnknown::SelfUnreadable,
            NestingUnknown::SelfNotListed,
        ] {
            assert_eq!(
                Nesting::of(Err(why), &queue, &class("build")),
                Nesting::Unknown(why)
            );
        }
    }
}
