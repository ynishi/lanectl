//! Whether a waiting job gets a slot now, and if not, why not.
//!
//! [`Queue::place`] is the only code that decides this. [`Waiter::try_grant`]
//! asks it before every grant and [`Queue::waiting`] asks it for the status
//! listing, so the slot a status shows is the slot the job will take.
//!
//! ```text
//!   job's workspace in the group of a hold ──────────────────────────────> WorkspaceBeingCleaned
//!   job's class ──> lanes that run it and are usable ──┬─ none, some run it but all off ─> LaneOff
//!                                                      ├─ none run it ──────────────────> NoCapableLane
//!                                                      └─ some:
//!                                                           ahead = earlier waiting jobs of this
//!                                                                   class that share one of the lanes
//!                                                           free  = sum of Lane::room over them
//!                                                           free == 0      ─> NoFreeSlot { holders }
//!                                                           free > ahead   ─> Open { lane }
//!                                                           otherwise      ─> BehindOthers
//! ```
//!
//! # Invariants
//!
//! - Order is compared only among waiting jobs of the same class that could use
//!   a common lane. A job of another class, a job that no lane can take
//!   (`NoCapableLane`, `LaneOff`) and a job for a workspace held for a cleaning
//!   (`WorkspaceBeingCleaned`) is never counted ahead of another, so it
//!   cannot hold up jobs it does not compete with.
//! - A job for a workspace in the group of a hold in force waits, whatever the
//!   free slots are: this is checked first, and it is the only way a hold
//!   stops a job, because this function is the only one that grants a slot.
//!   The holds are those in the queue, so a caller reaps before it asks.
//! - `Open { lane }` names the lane deterministically: the usable lanes in
//!   name order, free slots counted from the first, skipping one slot for each
//!   job ahead. The job takes the next free slot, so two jobs never get the
//!   same slot.
//! - Room is counted only through [`Lane::room`](crate::domain::lane::Lane::room).

use super::Queue;
use crate::domain::ids::{LaneName, OwnerName};
use crate::domain::job::{Job, QueuedJob};
use crate::domain::lane::Lane;

/// Why a waiting job has no slot yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitReason {
    /// Every slot of its class on the lanes it can use is held.
    NoFreeSlot {
        /// The holders of those slots, one entry per lease.
        holders: Vec<OwnerName>,
    },
    /// Free slots exist, but jobs ahead in line will take them.
    BehindOthers,
    /// No lane runs this class at all.
    NoCapableLane,
    /// Some lane runs this class, but every such lane is turned off.
    LaneOff,
    /// The workspace is held for a cleaning that removes its output; the job
    /// waits until the hold ends.
    WorkspaceBeingCleaned,
}

/// Where a waiting job stands with regard to a slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// A slot is free for it now, on this lane.
    Open {
        /// The lane whose slot it would take.
        lane: LaneName,
    },
    /// It must keep waiting.
    Waiting {
        /// How many jobs it competes with are ahead of it. Zero when no lane
        /// could take it.
        ahead: usize,
        /// Why it cannot have a slot now.
        reason: WaitReason,
    },
}

impl Queue {
    /// Decides whether `entry` can take a slot now. `entry` is a waiting job of
    /// this queue.
    pub(in crate::domain) fn place(&self, entry: &QueuedJob) -> Placement {
        if self.is_being_cleaned(entry.job().workspace()) {
            return Placement::Waiting {
                ahead: 0,
                reason: WaitReason::WorkspaceBeingCleaned,
            };
        }
        let class = entry.job().class();
        let candidates = self.usable_lanes_for(class);
        if candidates.is_empty() {
            let reason = if self.lanes.iter().any(|lane| lane.capacity(class).is_some()) {
                WaitReason::LaneOff
            } else {
                WaitReason::NoCapableLane
            };
            return Placement::Waiting { ahead: 0, reason };
        }

        let ahead = self
            .waiting
            .iter()
            .take_while(|other| other.id() != entry.id())
            .filter(|other| {
                other.job().class() == class
                    && self.shares_a_lane(other, &candidates)
                    && !self.is_being_cleaned(other.job().workspace())
            })
            .count();

        let (mut skip, mut free, mut chosen) = (ahead, 0_usize, None);
        for lane in &candidates {
            let room =
                usize::try_from(lane.room(class, self.active_leases())).unwrap_or(usize::MAX);
            free = free.saturating_add(room);
            if chosen.is_none() {
                if skip < room {
                    chosen = Some(lane.name().clone());
                } else {
                    skip -= room;
                }
            }
        }
        match chosen {
            Some(lane) => Placement::Open { lane },
            None if free == 0 => Placement::Waiting {
                ahead,
                reason: WaitReason::NoFreeSlot {
                    holders: self.holders_on(&candidates, entry),
                },
            },
            None => Placement::Waiting {
                ahead,
                reason: WaitReason::BehindOthers,
            },
        }
    }

    /// The waiting jobs in line order, each with where it stands. The status
    /// listing is this value and nothing else.
    pub fn waiting(&self) -> Vec<(&Job, Placement)> {
        self.waiting
            .iter()
            .map(|entry| (entry.job(), self.place(entry)))
            .collect()
    }

    /// The lanes that run `class` and may be used, in name order.
    fn usable_lanes_for(&self, class: &crate::domain::ids::ResourceClass) -> Vec<&Lane> {
        self.lanes
            .iter()
            .filter(|lane| lane.usable() && lane.capacity(class).is_some())
            .collect()
    }

    /// Whether `other` could take a slot on one of `candidates`.
    fn shares_a_lane(&self, other: &QueuedJob, candidates: &[&Lane]) -> bool {
        self.usable_lanes_for(other.job().class())
            .iter()
            .any(|lane| candidates.iter().any(|mine| mine.name() == lane.name()))
    }

    /// Who holds the slots of `entry`'s class on `candidates`.
    fn holders_on(&self, candidates: &[&Lane], entry: &QueuedJob) -> Vec<OwnerName> {
        self.held
            .iter()
            .filter(|held| {
                held.lease.class() == entry.job().class()
                    && candidates
                        .iter()
                        .any(|lane| lane.name() == held.lease.lane())
            })
            .map(|held| held.lease.holder().name().clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::job::Priority;
    use crate::domain::testkit::{
        at, enqueue_job, grant_next, lane, lane_name, owner_named, queue_of, queue_with,
        remote_lane,
    };

    fn placements(queue: &Queue) -> Vec<Placement> {
        queue.waiting().into_iter().map(|(_, p)| p).collect()
    }

    fn open(lane: &str) -> Placement {
        Placement::Open {
            lane: lane_name(lane),
        }
    }

    #[test]
    fn a_higher_priority_goes_first_and_equal_priorities_go_in_order_of_arrival() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_job(&mut queue, 1, Priority::new(0), "build", at(1));
        enqueue_job(&mut queue, 2, Priority::new(0), "build", at(2));
        enqueue_job(&mut queue, 3, Priority::new(5), "build", at(3));
        let order: Vec<_> = queue
            .waiting()
            .into_iter()
            .map(|(job, _)| job.id())
            .collect();
        let expected = [3, 1, 2].map(crate::domain::testkit::job_id);
        assert_eq!(order, expected);
        // Only the head can take the single slot; the rest are behind it.
        assert_eq!(
            placements(&queue),
            vec![
                open("local"),
                Placement::Waiting {
                    ahead: 1,
                    reason: WaitReason::BehindOthers
                },
                Placement::Waiting {
                    ahead: 2,
                    reason: WaitReason::BehindOthers
                },
            ]
        );
    }

    #[test]
    fn a_waiter_gets_a_slot_only_while_the_capacity_has_room() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        assert_eq!(placements(&queue), vec![open("local")]);

        grant_next(&mut queue, 1, at(2));
        enqueue_job(&mut queue, 2, Priority::default(), "build", at(3));
        let holders = vec![owner_named("agent").name().clone()];
        assert_eq!(
            placements(&queue),
            vec![Placement::Waiting {
                ahead: 0,
                reason: WaitReason::NoFreeSlot { holders }
            }]
        );
    }

    #[test]
    fn with_capacity_two_and_two_free_slots_both_waiters_are_open() {
        let mut queue = queue_of(&[("local", &[("build", 2)])]);
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        enqueue_job(&mut queue, 2, Priority::default(), "build", at(2));
        assert_eq!(placements(&queue), vec![open("local"), open("local")]);
    }

    #[test]
    fn with_capacity_two_and_one_free_slot_the_head_is_open_and_the_next_is_behind_it() {
        let mut queue = queue_of(&[("local", &[("build", 2)])]);
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        grant_next(&mut queue, 1, at(2));
        enqueue_job(&mut queue, 2, Priority::default(), "build", at(3));
        enqueue_job(&mut queue, 3, Priority::default(), "build", at(4));
        assert_eq!(
            placements(&queue),
            vec![
                open("local"),
                Placement::Waiting {
                    ahead: 1,
                    reason: WaitReason::BehindOthers
                }
            ]
        );
    }

    #[test]
    fn a_waiter_of_another_class_is_never_behind_others_of_a_different_class() {
        let mut queue = queue_of(&[("local", &[("build", 1), ("server", 1)])]);
        enqueue_job(&mut queue, 1, Priority::new(9), "build", at(1));
        grant_next(&mut queue, 1, at(2));
        // A high-priority build waits for its slot; a server job is unrelated.
        enqueue_job(&mut queue, 2, Priority::new(9), "build", at(3));
        enqueue_job(&mut queue, 3, Priority::new(0), "server", at(4));
        let found = placements(&queue);
        assert!(matches!(
            found.first(),
            Some(Placement::Waiting {
                reason: WaitReason::NoFreeSlot { .. },
                ..
            })
        ));
        assert_eq!(found.get(1), Some(&open("local")));
    }

    #[test]
    fn a_waiter_no_lane_can_take_does_not_hold_up_the_one_behind_it() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_job(&mut queue, 1, Priority::new(9), "gpu", at(1));
        enqueue_job(&mut queue, 2, Priority::new(0), "build", at(2));
        assert_eq!(
            placements(&queue),
            vec![
                Placement::Waiting {
                    ahead: 0,
                    reason: WaitReason::NoCapableLane
                },
                open("local")
            ]
        );
    }

    #[test]
    fn a_waiter_whose_only_lanes_are_off_waits_for_the_lane_not_for_a_slot() {
        let mut queue = queue_with(vec![
            lane("local", &[("build", 1)], true),
            remote_lane("remote", &[("gpu", 1)], false),
        ]);
        enqueue_job(&mut queue, 1, Priority::new(9), "gpu", at(1));
        enqueue_job(&mut queue, 2, Priority::new(0), "build", at(2));
        assert_eq!(
            placements(&queue),
            vec![
                Placement::Waiting {
                    ahead: 0,
                    reason: WaitReason::LaneOff
                },
                open("local")
            ]
        );
    }

    #[test]
    fn open_names_lanes_in_name_order_and_gives_each_waiter_a_different_slot() {
        let mut queue = queue_of(&[("b", &[("build", 1)]), ("a", &[("build", 1)])]);
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        enqueue_job(&mut queue, 2, Priority::default(), "build", at(2));
        enqueue_job(&mut queue, 3, Priority::default(), "build", at(3));
        assert_eq!(
            placements(&queue),
            vec![
                open("a"),
                open("b"),
                Placement::Waiting {
                    ahead: 2,
                    reason: WaitReason::BehindOthers
                }
            ]
        );
    }

    #[test]
    fn a_slot_freed_on_the_first_lane_is_the_one_a_waiter_is_offered() {
        let mut queue = queue_of(&[("a", &[("build", 1)]), ("b", &[("build", 1)])]);
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        grant_next(&mut queue, 1, at(2));
        enqueue_job(&mut queue, 2, Priority::default(), "build", at(3));
        // Job 1 took "a" (the first open lane), so job 2 is offered "b".
        assert_eq!(placements(&queue), vec![open("b")]);
    }

    #[test]
    fn a_remote_lane_that_is_turned_on_takes_the_job() {
        let mut queue = queue_with(vec![remote_lane("remote", &[("gpu", 1)], true)]);
        enqueue_job(&mut queue, 1, Priority::default(), "gpu", at(1));
        assert_eq!(placements(&queue), vec![open("remote")]);
    }

    /// Queues job `n` of class `build` for the workspace `workspace`.
    fn enqueue_in(queue: &mut Queue, n: u8, priority: Priority, workspace: &str) {
        let spec = crate::domain::job::JobSpec::new(
            owner_named("agent"),
            crate::domain::testkit::command_work(),
            crate::domain::ids::WorkspaceKey::new(workspace).unwrap(),
            crate::domain::testkit::class("build"),
            priority,
        );
        queue.enqueue(spec, crate::domain::testkit::job_id(n), at(i64::from(n)));
    }

    /// Holds the workspaces `target` and `others` for a cleaning.
    fn hold(queue: &mut Queue, target: &str, others: &[&str]) {
        let key = |raw: &str| crate::domain::ids::WorkspaceKey::new(raw).unwrap();
        let group = crate::domain::cleanup::WorkspaceGroup::new(
            key(target),
            others.iter().map(|other| key(other)),
        );
        let decision = queue.hold_for_cleaning(
            group,
            crate::domain::testkit::name("lanectl-daemon"),
            crate::domain::testkit::pid(7, 1),
            at(0),
            at(1000),
        );
        assert!(matches!(
            decision,
            crate::domain::queue::HoldDecision::Held(_)
        ));
    }

    #[test]
    fn a_job_for_a_held_workspace_waits_for_the_cleaning_however_many_slots_are_free() {
        let mut queue = queue_of(&[("local", &[("build", 4)])]);
        hold(&mut queue, "/w/a", &["/w/a/inner"]);
        enqueue_in(&mut queue, 1, Priority::default(), "/w/a");
        enqueue_in(&mut queue, 2, Priority::default(), "/w/a/inner");
        let cleaned = Placement::Waiting {
            ahead: 0,
            reason: WaitReason::WorkspaceBeingCleaned,
        };
        assert_eq!(placements(&queue), vec![cleaned.clone(), cleaned]);
    }

    #[test]
    fn jobs_for_a_held_workspace_are_not_counted_ahead_of_jobs_for_another() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        hold(&mut queue, "/w/a", &[]);
        // Two high-priority jobs for the held workspace, then two for another.
        enqueue_in(&mut queue, 1, Priority::new(9), "/w/a");
        enqueue_in(&mut queue, 2, Priority::new(9), "/w/a");
        enqueue_in(&mut queue, 3, Priority::new(0), "/w/b");
        enqueue_in(&mut queue, 4, Priority::new(0), "/w/b");
        let held = Placement::Waiting {
            ahead: 0,
            reason: WaitReason::WorkspaceBeingCleaned,
        };
        assert_eq!(
            placements(&queue),
            vec![
                held.clone(),
                held,
                open("local"),
                Placement::Waiting {
                    ahead: 1,
                    reason: WaitReason::BehindOthers
                }
            ]
        );
    }

    #[test]
    fn a_hold_changes_neither_the_order_nor_the_place_of_jobs_for_other_workspaces() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        enqueue_in(&mut queue, 1, Priority::new(0), "/w/b");
        enqueue_in(&mut queue, 2, Priority::new(0), "/w/b");
        let before = placements(&queue);
        let order = |queue: &Queue| -> Vec<_> {
            queue
                .waiting()
                .into_iter()
                .map(|(job, _)| job.id())
                .collect()
        };
        let order_before = order(&queue);
        // A hold of another workspace is taken, and a held job joins the line.
        hold(&mut queue, "/w/a", &[]);
        enqueue_in(&mut queue, 3, Priority::new(9), "/w/a");
        let after: Vec<_> = placements(&queue).into_iter().skip(1).collect();
        assert_eq!(after, before);
        assert_eq!(
            order(&queue).into_iter().skip(1).collect::<Vec<_>>(),
            order_before
        );
    }

    #[test]
    fn when_the_hold_is_released_the_job_is_placed_as_any_other() {
        let mut queue = queue_of(&[("local", &[("build", 1)])]);
        hold(&mut queue, "/w/a", &[]);
        enqueue_in(&mut queue, 1, Priority::default(), "/w/a");
        assert_eq!(
            placements(&queue),
            vec![Placement::Waiting {
                ahead: 0,
                reason: WaitReason::WorkspaceBeingCleaned
            }]
        );
        let key = crate::domain::ids::WorkspaceKey::new("/w/a").unwrap();
        assert!(queue.release_cleaning(&key).is_some());
        assert_eq!(placements(&queue), vec![open("local")]);
    }
}
