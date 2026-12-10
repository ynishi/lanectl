//! Whether a holding is reclaimed, and where a warned holding stands against its
//! cap.
//!
//! The two are different questions with different answers, so they are two
//! entry points with two argument types: a reclaim takes a [`Reclaimable`], a
//! warning a [`Warnable`], and the ledger makes the two from different
//! holdings.

use super::cap::ReclaimWhen;
use super::kind::FactKind;
use super::ledger::{Reclaimable, ReclaimableKind, Warnable};
use super::volume::{ContainerVolume, Volumes};
use crate::domain::cleanup::{KeepAnswer, KeepRef, KeptWhole};
use crate::domain::health::Bytes;
use crate::domain::ids::SweepName;
use crate::domain::time::Timestamp;
use crate::domain::worktree::Read;

/// Whether a container uses the volumes a container store names. A busy that
/// could not be read is [`Read::Failed`] around it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Busy {
    /// No container uses any of them.
    Idle,
    /// A container uses these volumes of the ones named.
    InUse(Vec<ContainerVolume>),
}

/// When something below the root of a holding was last written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastWritten {
    /// The newest time found.
    At(Timestamp),
    /// Nothing below the root has a time.
    Empty,
}

/// What the application read for a reclaimable holding. `None` is not asked
/// (it is not in [`Reclaimable::needs`]); `Some(Read::Failed)` is asked and
/// could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReclaimFacts {
    /// How much the holding takes.
    pub size: Option<Read<Bytes>>,
    /// When something below its root was last written.
    pub last_written: Option<Read<LastWritten>>,
    /// Whether a container uses the volumes it names.
    pub busy: Option<Read<Busy>>,
    /// What the keeps in force say of its root: from
    /// [`Keeps::in_force`](crate::domain::cleanup::Keeps::in_force), the
    /// adapter's relation of each keep, and [`KeepAnswer::of`].
    pub keep: KeepAnswer,
}

/// What the application read for a warnable holding: its size only. A keep is
/// not asked, because a keep is a word about what is removed and a warning
/// removes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarnFacts {
    /// How much the holding takes: `None` is not asked, `Some(Read::Failed)`
    /// is asked and could not be read.
    pub size: Option<Read<Bytes>>,
}

/// What is done with a holding that is reclaimed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Action {
    /// A cache: run its sweep once, as written.
    Sweep(SweepName),
    /// A container store: run its sweep once for each of `volumes`.
    SweepVolumes {
        /// The sweep.
        sweep: SweepName,
        /// The volumes no container uses, not empty.
        volumes: Volumes,
        /// The named volumes a container uses now, which are left.
        held_back: Vec<ContainerVolume>,
    },
}

/// Why a holding is kept. Only a reclaim has these; a warning has its own
/// doubts ([`WarnDoubt`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum KeepWhy {
    /// A keep covers its root.
    Kept(KeepRef),
    /// Keeps lie inside its root, and a sweep cannot go around them.
    KeepInside(Vec<KeepRef>),
    /// Whether a keep covers its root could not be told, for this keep.
    KeepUnknown(KeepRef),
    /// A fact it needs was not asked (a caller's slip keeps).
    NotRead(FactKind),
    /// A fact it needs could not be read.
    Unreadable(FactKind),
    /// Every volume it names is in use.
    Busy(Vec<ContainerVolume>),
    /// Something below its root was written too lately.
    RecentlyWritten {
        /// When it was written.
        at: Timestamp,
        /// When the idle time ends.
        idle_until: Timestamp,
    },
    /// Nothing below its root has a time, so it cannot be told to be idle.
    NothingWritten,
    /// It is not above its cap.
    UnderCap {
        /// What it takes.
        size: Bytes,
        /// The high mark.
        high: Bytes,
    },
}

impl From<KeptWhole> for KeepWhy {
    /// What [`KeepAnswer::whole`] decided, as the reason a holding is kept.
    fn from(kept: KeptWhole) -> Self {
        match kept {
            KeptWhole::Covers(keep) => Self::Kept(keep),
            KeptWhole::Unknown(keep) => Self::KeepUnknown(keep),
            KeptWhole::Inside(keeps) => Self::KeepInside(keeps.into()),
        }
    }
}

/// What [`plan_reclaim`] says.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ReclaimDecision {
    /// It is reclaimed this way, through the sweep gates.
    Reclaim(Action),
    /// It is kept, for this reason.
    Keep(KeepWhy),
}

/// Why the size of a warnable holding is not known. A warning has no other
/// doubt: it looks only at the size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarnDoubt {
    /// The size was not asked (a caller's slip).
    NotRead,
    /// The size could not be read.
    Unreadable,
}

/// Where a warnable holding stands against its cap. Only `Over` and `Under`
/// move a warning; `Between` and `Unknown` leave it as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarnVerdict {
    /// The size is above the high mark.
    Over(Bytes),
    /// The size is above the low mark and not above the high mark.
    Between(Bytes),
    /// The size is at or under the low mark.
    Under(Bytes),
    /// The size is not known.
    Unknown(WarnDoubt),
}

/// A fact the reclaim needs: its value, or why the holding is kept.
fn got<T>(kind: FactKind, read: Option<&Read<T>>) -> Result<&T, KeepWhy> {
    match read {
        None => Err(KeepWhy::NotRead(kind)),
        Some(Read::Failed) => Err(KeepWhy::Unreadable(kind)),
        Some(Read::Got(value)) => Ok(value),
    }
}

/// Whether a holding is reclaimed: the one decision, from the holding, what
/// was read of it and the time. The first of these that decides is the answer,
/// and a doubt keeps the holding:
///
/// 1. the keeps: one that covers its root, one that could not be read, or one
///    inside it (a sweep cannot go around a keep, so the whole is kept);
/// 2. a fact it [needs](Reclaimable::needs) that was not asked or could not be
///    read;
/// 3. for a container store, the volumes in use: when all the volumes it names
///    are, it is kept; when some are, the rest are reclaimed and the others are
///    `held_back`;
/// 4. `reclaim_when`: an idle time that has not passed (or no time at all), a
///    size that is not above the high mark;
/// 5. otherwise it is reclaimed.
///
/// What a reclaim still has to pass (the holds, the builds, the volume of a
/// disk alert) is the sweep's ([`Sweep::decide`](crate::domain::cleanup::Sweep::decide)).
pub fn plan_reclaim(
    holding: &Reclaimable<'_>,
    facts: &ReclaimFacts,
    now: Timestamp,
) -> ReclaimDecision {
    use ReclaimDecision::{Keep, Reclaim};
    if let Some(why) = facts.keep.whole() {
        return Keep(why.into());
    }
    let size = got(FactKind::Size, facts.size.as_ref());
    let last_written = got(FactKind::LastWritten, facts.last_written.as_ref());
    let busy = got(FactKind::Busy, facts.busy.as_ref());
    for kind in holding.needs().iter() {
        let unread = match kind {
            FactKind::Size => size.as_ref().err(),
            FactKind::LastWritten => last_written.as_ref().err(),
            FactKind::Busy => busy.as_ref().err(),
        };
        if let Some(why) = unread {
            return Keep(why.clone());
        }
    }
    let action = match holding.kind() {
        ReclaimableKind::Cache { sweep, .. } => Action::Sweep(sweep.name().clone()),
        ReclaimableKind::ContainerStore {
            holding: store,
            sweep,
        } => {
            let in_use: &[ContainerVolume] = match busy {
                Ok(Busy::Idle) => &[],
                Ok(Busy::InUse(volumes)) => volumes,
                Err(why) => return Keep(why),
            };
            match store.volumes().apart_from(in_use) {
                Some((volumes, held_back)) => Action::SweepVolumes {
                    sweep: sweep.name().clone(),
                    volumes,
                    held_back,
                },
                None => return Keep(KeepWhy::Busy(in_use.to_vec())),
            }
        }
    };
    match holding.when() {
        ReclaimWhen::IdleFor(idle) => match last_written {
            Err(why) => return Keep(why),
            Ok(LastWritten::Empty) => return Keep(KeepWhy::NothingWritten),
            Ok(LastWritten::At(at)) => {
                let idle_until = at.saturating_add(*idle);
                if idle_until > now {
                    return Keep(KeepWhy::RecentlyWritten {
                        at: *at,
                        idle_until,
                    });
                }
            }
        },
        ReclaimWhen::Above(cap) => match size {
            Err(why) => return Keep(why),
            Ok(size) => {
                if *size <= cap.high() {
                    return Keep(KeepWhy::UnderCap {
                        size: *size,
                        high: cap.high(),
                    });
                }
            }
        },
    }
    Reclaim(action)
}

/// Where a warnable holding stands against its cap, from its size alone: above
/// the high mark, at or under the low mark, between, or not known. It does not
/// take whether the holding is warned about now: entering and leaving a warning
/// is [`Warnings::step`](super::Warnings::step)'s.
pub fn plan_warn(holding: &Warnable<'_>, facts: &WarnFacts) -> WarnVerdict {
    let size = match &facts.size {
        None => return WarnVerdict::Unknown(WarnDoubt::NotRead),
        Some(Read::Failed) => return WarnVerdict::Unknown(WarnDoubt::Unreadable),
        Some(Read::Got(size)) => *size,
    };
    let cap = holding.cap();
    if size > cap.high() {
        WarnVerdict::Over(size)
    } else if size <= cap.low() {
        WarnVerdict::Under(size)
    } else {
        WarnVerdict::Between(size)
    }
}

#[cfg(test)]
mod tests {
    use super::super::holding::tests::{bare, caps, gib, holding_name, root, sweep_name, volume};
    use super::super::holding::{CapParts, HoldingParts, WhenParts};
    use super::super::kind::HoldingKind;
    use super::super::ledger::{Ledger, ledger_of, plain_sweep, volume_sweep};
    use super::*;
    use crate::domain::cleanup::{Keep, KeepPath};
    use crate::domain::testkit::{at, secs};

    fn cache_with(when: WhenParts) -> Ledger {
        ledger_of(
            vec![HoldingParts {
                name: holding_name("gradle"),
                root: root("/gradle"),
                sweep: Some(sweep_name("gradle-caches")),
                when: Some(when),
                ..bare(HoldingKind::Cache)
            }],
            vec![plain_sweep("gradle-caches")],
        )
    }

    fn store_with(when: WhenParts) -> Ledger {
        ledger_of(
            vec![HoldingParts {
                name: holding_name("docker"),
                root: root("/docker"),
                sweep: Some(sweep_name("docker-volumes")),
                when: Some(when),
                engine: Some(crate::domain::cleanup::ToolProgram::new("/bin/docker").unwrap()),
                volumes: Some(vec![volume("a"), volume("b")]),
                ..bare(HoldingKind::ContainerStore)
            }],
            vec![volume_sweep("docker-volumes")],
        )
    }

    fn above(high: u64, low: u64) -> WhenParts {
        WhenParts::Above(CapParts {
            high: gib(high),
            low: gib(low),
        })
    }

    fn idle_for_a_week() -> WhenParts {
        WhenParts::IdleFor(secs(7 * 86_400))
    }

    fn nothing_read() -> ReclaimFacts {
        ReclaimFacts {
            size: None,
            last_written: None,
            busy: None,
            keep: KeepAnswer::NotCovered,
        }
    }

    /// The time of the start of this day, counted from day 0.
    fn day(number: i64) -> Timestamp {
        at(number * 86_400)
    }

    /// Day 100 is now.
    fn plan_of(ledger: &Ledger, facts: &ReclaimFacts) -> ReclaimDecision {
        plan_reclaim(&ledger.reclaimable()[0], facts, day(100))
    }

    fn written(days_ago: i64) -> Option<Read<LastWritten>> {
        Some(Read::Got(LastWritten::At(day(100 - days_ago))))
    }

    fn settings_keep(path: &str) -> KeepRef {
        KeepRef::Settings(KeepPath::new(path).unwrap())
    }

    fn sweeps_cache() -> ReclaimDecision {
        ReclaimDecision::Reclaim(Action::Sweep(sweep_name("gradle-caches")))
    }

    #[test]
    fn a_keep_that_covers_leaves_it_without_looking_at_the_size() {
        let facts = ReclaimFacts {
            keep: KeepAnswer::Covers(settings_keep("/k")),
            ..nothing_read()
        };
        assert_eq!(
            plan_of(&cache_with(above(15, 8)), &facts),
            ReclaimDecision::Keep(KeepWhy::Kept(settings_keep("/k")))
        );
    }

    #[test]
    fn a_keep_that_could_not_be_read_and_one_inside_both_keep_it() {
        let ledger = cache_with(above(15, 8));
        let unknown = ReclaimFacts {
            keep: KeepAnswer::Unknown(settings_keep("/k")),
            ..nothing_read()
        };
        assert_eq!(
            plan_of(&ledger, &unknown),
            ReclaimDecision::Keep(KeepWhy::KeepUnknown(settings_keep("/k")))
        );
        let inside = ReclaimFacts {
            keep: KeepAnswer::Inside(vec![Keep::Settings {
                path: KeepPath::new("/gradle/keep").unwrap(),
            }]),
            ..nothing_read()
        };
        assert_eq!(
            plan_of(&ledger, &inside),
            ReclaimDecision::Keep(KeepWhy::KeepInside(vec![settings_keep("/gradle/keep")]))
        );
    }

    #[test]
    fn a_size_that_was_not_asked_or_could_not_be_read_keeps_the_cache() {
        let ledger = cache_with(above(15, 8));
        assert_eq!(
            plan_of(&ledger, &nothing_read()),
            ReclaimDecision::Keep(KeepWhy::NotRead(FactKind::Size))
        );
        let failed = ReclaimFacts {
            size: Some(Read::Failed),
            ..nothing_read()
        };
        assert_eq!(
            plan_of(&ledger, &failed),
            ReclaimDecision::Keep(KeepWhy::Unreadable(FactKind::Size))
        );
    }

    #[test]
    fn a_cache_is_reclaimed_only_above_its_high_mark() {
        let ledger = cache_with(above(15, 8));
        let sized = |size: u64| ReclaimFacts {
            size: Some(Read::Got(gib(size))),
            ..nothing_read()
        };
        assert_eq!(
            plan_of(&ledger, &sized(10)),
            ReclaimDecision::Keep(KeepWhy::UnderCap {
                size: gib(10),
                high: gib(15)
            })
        );
        assert_eq!(
            plan_of(&ledger, &sized(15)),
            ReclaimDecision::Keep(KeepWhy::UnderCap {
                size: gib(15),
                high: gib(15)
            })
        );
        assert_eq!(plan_of(&ledger, &sized(16)), sweeps_cache());
    }

    #[test]
    fn a_cache_is_reclaimed_only_once_it_has_been_idle_for_its_time() {
        let ledger = cache_with(idle_for_a_week());
        let last = |last_written| ReclaimFacts {
            last_written,
            ..nothing_read()
        };
        assert_eq!(
            plan_of(&ledger, &last(written(1))),
            ReclaimDecision::Keep(KeepWhy::RecentlyWritten {
                at: day(99),
                idle_until: day(106)
            })
        );
        assert_eq!(plan_of(&ledger, &last(written(8))), sweeps_cache());
        assert_eq!(
            plan_of(&ledger, &last(Some(Read::Got(LastWritten::Empty)))),
            ReclaimDecision::Keep(KeepWhy::NothingWritten)
        );
        assert_eq!(
            plan_of(&ledger, &last(None)),
            ReclaimDecision::Keep(KeepWhy::NotRead(FactKind::LastWritten))
        );
        assert_eq!(
            plan_of(&ledger, &last(Some(Read::Failed))),
            ReclaimDecision::Keep(KeepWhy::Unreadable(FactKind::LastWritten))
        );
    }

    fn container(
        busy: Option<Read<Busy>>,
        last_written: Option<Read<LastWritten>>,
    ) -> ReclaimFacts {
        ReclaimFacts {
            busy,
            last_written,
            ..nothing_read()
        }
    }

    fn in_use(names: &[&str]) -> Option<Read<Busy>> {
        Some(Read::Got(Busy::InUse(
            names.iter().map(|name| volume(name)).collect(),
        )))
    }

    #[test]
    fn a_container_store_whose_busy_could_not_be_read_is_kept() {
        assert_eq!(
            plan_of(
                &store_with(idle_for_a_week()),
                &container(Some(Read::Failed), written(8))
            ),
            ReclaimDecision::Keep(KeepWhy::Unreadable(FactKind::Busy))
        );
    }

    #[test]
    fn a_container_store_with_every_volume_in_use_is_kept() {
        assert_eq!(
            plan_of(
                &store_with(idle_for_a_week()),
                &container(in_use(&["a", "b"]), written(8))
            ),
            ReclaimDecision::Keep(KeepWhy::Busy(vec![volume("a"), volume("b")]))
        );
    }

    #[test]
    fn a_container_store_reclaims_the_volumes_that_are_not_in_use_and_holds_back_the_rest() {
        let ledger = store_with(idle_for_a_week());
        let ReclaimDecision::Reclaim(Action::SweepVolumes {
            sweep,
            volumes,
            held_back,
        }) = plan_of(&ledger, &container(in_use(&["a"]), written(8)))
        else {
            panic!("not reclaimed");
        };
        assert_eq!(sweep, sweep_name("docker-volumes"));
        assert_eq!(volumes.as_slice(), [volume("b")]);
        assert_eq!(held_back, [volume("a")]);
        let ReclaimDecision::Reclaim(Action::SweepVolumes {
            volumes, held_back, ..
        }) = plan_of(&ledger, &container(Some(Read::Got(Busy::Idle)), written(8)))
        else {
            panic!("not reclaimed");
        };
        assert_eq!(volumes.as_slice(), [volume("a"), volume("b")]);
        assert!(held_back.is_empty());
    }

    #[test]
    fn a_container_store_written_lately_is_kept_even_with_a_volume_to_spare() {
        let decision = plan_of(
            &store_with(idle_for_a_week()),
            &container(in_use(&["a"]), written(1)),
        );
        assert!(matches!(
            decision,
            ReclaimDecision::Keep(KeepWhy::RecentlyWritten { .. })
        ));
    }

    #[test]
    fn a_keep_that_could_not_be_read_comes_before_a_volume_in_use() {
        let facts = ReclaimFacts {
            keep: KeepAnswer::Unknown(settings_keep("/k")),
            ..container(in_use(&["a", "b"]), written(8))
        };
        assert_eq!(
            plan_of(&store_with(idle_for_a_week()), &facts),
            ReclaimDecision::Keep(KeepWhy::KeepUnknown(settings_keep("/k")))
        );
    }

    #[test]
    fn a_container_store_above_a_cap_asks_for_the_size_and_the_busy() {
        let ledger = store_with(above(15, 8));
        let facts = ReclaimFacts {
            size: Some(Read::Got(gib(20))),
            ..container(Some(Read::Got(Busy::Idle)), None)
        };
        assert!(matches!(
            plan_of(&ledger, &facts),
            ReclaimDecision::Reclaim(Action::SweepVolumes { .. })
        ));
        assert_eq!(
            plan_of(&ledger, &container(Some(Read::Got(Busy::Idle)), None)),
            ReclaimDecision::Keep(KeepWhy::NotRead(FactKind::Size))
        );
    }

    #[test]
    fn a_fact_that_was_not_needed_is_not_looked_at() {
        let ledger = cache_with(above(15, 8));
        let facts = ReclaimFacts {
            size: Some(Read::Got(gib(16))),
            last_written: Some(Read::Failed),
            busy: Some(Read::Failed),
            keep: KeepAnswer::NotCovered,
        };
        assert_eq!(plan_of(&ledger, &facts), sweeps_cache());
    }

    fn transcript() -> Ledger {
        ledger_of(
            vec![HoldingParts {
                name: holding_name("claude"),
                root: root("/claude"),
                warn_above: Some(caps(30, 20)),
                ..bare(HoldingKind::Transcript)
            }],
            Vec::new(),
        )
    }

    fn warned(size: Option<Read<Bytes>>) -> WarnVerdict {
        plan_warn(&transcript().warnable()[0], &WarnFacts { size })
    }

    #[test]
    fn a_warning_is_over_between_or_under_by_its_marks() {
        assert_eq!(warned(Some(Read::Got(gib(31)))), WarnVerdict::Over(gib(31)));
        assert_eq!(
            warned(Some(Read::Got(gib(30)))),
            WarnVerdict::Between(gib(30))
        );
        assert_eq!(
            warned(Some(Read::Got(gib(25)))),
            WarnVerdict::Between(gib(25))
        );
        assert_eq!(
            warned(Some(Read::Got(gib(21)))),
            WarnVerdict::Between(gib(21))
        );
        assert_eq!(
            warned(Some(Read::Got(gib(20)))),
            WarnVerdict::Under(gib(20))
        );
    }

    #[test]
    fn a_size_that_is_not_known_is_a_doubt_about_the_size_alone() {
        assert_eq!(
            warned(Some(Read::Failed)),
            WarnVerdict::Unknown(WarnDoubt::Unreadable)
        );
        assert_eq!(warned(None), WarnVerdict::Unknown(WarnDoubt::NotRead));
    }
}
