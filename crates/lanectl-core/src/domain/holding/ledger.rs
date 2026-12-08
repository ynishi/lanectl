//! The ledger: every holding of the settings, with the sweeps resolved.

use thiserror::Error;

use super::cap::{ReclaimWhen, SizeCap};
use super::holder::HolderAsk;
use super::holding::{Cache, ContainerStore, FactSet, Holding, HoldingRoot, WorkCopy};
use super::kind::FactKind;
use crate::domain::cleanup::{ParsedSweep, Sweep, VolumeSweep};
use crate::domain::ids::{HoldingName, SweepName};
use crate::domain::time::Span;

/// Why a ledger was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidLedger {
    /// Two holdings have the same name.
    #[error("the holding {0} is named twice")]
    DuplicateName(HoldingName),
    /// Two holdings have the same root.
    #[error("the root {0} is accounted for by two holdings")]
    DuplicateRoot(HoldingRoot),
    /// A holding names a sweep that is not written.
    #[error("the holding {holding} names the sweep {sweep}, and there is no such sweep")]
    NoSuchSweep {
        /// The holding.
        holding: HoldingName,
        /// The sweep it names.
        sweep: SweepName,
    },
    /// Two holdings name one sweep, which would reclaim by two paths.
    #[error("the sweep {sweep} is named by two holdings; a sweep reclaims for one holding")]
    SweepClaimedTwice {
        /// The sweep.
        sweep: SweepName,
    },
    /// A container store names a sweep that has no `{volume}` in its arguments.
    #[error(
        "the container store {holding} names the sweep {sweep}, which has no {{volume}} in its arguments"
    )]
    NotPerVolume {
        /// The container store.
        holding: HoldingName,
        /// The sweep it names.
        sweep: SweepName,
    },
    /// A sweep with `{volume}` in its arguments is free, or a cache's: it runs
    /// only for the volumes of a container store.
    #[error("the sweep {sweep} has {{volume}} in its arguments, and no container store names it")]
    PerVolumeElsewhere {
        /// The sweep.
        sweep: SweepName,
    },
}

/// A cache or a container store, with the sweep the ledger attached to it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Attached {
    Cache {
        holding: Cache,
        sweep: Sweep,
    },
    Store {
        holding: ContainerStore,
        sweep: VolumeSweep,
    },
}

/// The ledger, with every sweep of the settings resolved: a holding's sweep is
/// attached to it, the rest are free.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    holdings: Vec<Holding>,
    attached: Vec<Attached>,
    free: Vec<Sweep>,
}

/// What became of the sweep a holding names.
enum Taken {
    Plain(Sweep),
    PerVolume(VolumeSweep),
    Missing,
    Twice,
}

/// A sweep of the settings: still there for a holding to name, or taken.
enum Slot {
    Open(ParsedSweep),
    Claimed,
}

/// Takes the sweep `name` out of the pool, once.
fn take(pool: &mut [(SweepName, Slot)], name: &SweepName) -> Taken {
    let Some((_, slot)) = pool.iter_mut().find(|(sweep, _)| sweep == name) else {
        return Taken::Missing;
    };
    match core::mem::replace(slot, Slot::Claimed) {
        Slot::Claimed => Taken::Twice,
        Slot::Open(ParsedSweep::Plain(sweep)) => Taken::Plain(sweep),
        Slot::Open(ParsedSweep::PerVolume(sweep)) => Taken::PerVolume(sweep),
    }
}

impl Ledger {
    /// The ledger of these holdings and sweeps: the one place that checks the
    /// holdings against each other and assigns the sweeps. It is always called,
    /// even with no holding, so that a sweep with `{volume}` that no container
    /// store names is refused. It does not look into a sweep's arguments: it
    /// looks at which [`ParsedSweep`] variant each is.
    ///
    /// # Errors
    ///
    /// [`InvalidLedger`], naming the first thing that is wrong: a name or a
    /// root used twice, a sweep that does not exist or is named twice, a
    /// container store whose sweep is not per volume, a per-volume sweep that
    /// no container store names.
    pub fn new(holdings: Vec<Holding>, sweeps: Vec<ParsedSweep>) -> Result<Self, InvalidLedger> {
        for (at, holding) in holdings.iter().enumerate() {
            for other in holdings.iter().skip(at + 1) {
                if other.name() == holding.name() {
                    return Err(InvalidLedger::DuplicateName(holding.name().clone()));
                }
                if other.root() == holding.root() {
                    return Err(InvalidLedger::DuplicateRoot(holding.root().clone()));
                }
            }
        }
        let mut pool: Vec<(SweepName, Slot)> = sweeps
            .into_iter()
            .map(|sweep| (sweep.name().clone(), Slot::Open(sweep)))
            .collect();
        let mut attached = Vec::new();
        for holding in &holdings {
            match holding {
                Holding::Cache(cache) => match take(&mut pool, cache.sweep()) {
                    Taken::Plain(sweep) => attached.push(Attached::Cache {
                        holding: cache.clone(),
                        sweep,
                    }),
                    Taken::PerVolume(_) => {
                        return Err(InvalidLedger::PerVolumeElsewhere {
                            sweep: cache.sweep().clone(),
                        });
                    }
                    Taken::Missing => {
                        return Err(InvalidLedger::NoSuchSweep {
                            holding: cache.name().clone(),
                            sweep: cache.sweep().clone(),
                        });
                    }
                    Taken::Twice => {
                        return Err(InvalidLedger::SweepClaimedTwice {
                            sweep: cache.sweep().clone(),
                        });
                    }
                },
                Holding::ContainerStore(store) => match take(&mut pool, store.sweep()) {
                    Taken::PerVolume(sweep) => attached.push(Attached::Store {
                        holding: store.clone(),
                        sweep,
                    }),
                    Taken::Plain(_) => {
                        return Err(InvalidLedger::NotPerVolume {
                            holding: store.name().clone(),
                            sweep: store.sweep().clone(),
                        });
                    }
                    Taken::Missing => {
                        return Err(InvalidLedger::NoSuchSweep {
                            holding: store.name().clone(),
                            sweep: store.sweep().clone(),
                        });
                    }
                    Taken::Twice => {
                        return Err(InvalidLedger::SweepClaimedTwice {
                            sweep: store.sweep().clone(),
                        });
                    }
                },
                Holding::Transcript(_)
                | Holding::BuildOutput(_)
                | Holding::WorkCopy(_)
                | Holding::Log(_) => {}
            }
        }
        let mut free = Vec::new();
        for (_, slot) in pool {
            match slot {
                Slot::Open(ParsedSweep::Plain(sweep)) => free.push(sweep),
                Slot::Open(ParsedSweep::PerVolume(sweep)) => {
                    return Err(InvalidLedger::PerVolumeElsewhere {
                        sweep: sweep.name().clone(),
                    });
                }
                Slot::Claimed => {}
            }
        }
        Ok(Self {
            holdings,
            attached,
            free,
        })
    }

    /// Every holding, in the order written.
    pub fn holdings(&self) -> &[Holding] {
        &self.holdings
    }

    /// The name and the root of every holding but `except` (every one when
    /// `None`), of whatever kind, in the order written, for the adapter to say
    /// whether a root is, contains or lies inside one of them
    /// (`DiskLedgerProbe::root_place`). This is the one place that lists the
    /// other roots: [`Removable::other_roots`], [`Reclaimable::other_roots`] and
    /// [`all_roots`](Self::all_roots) are it. The ledger compares no root with
    /// another itself: a root is not made canonical until it is looked at, and
    /// only the adapter can do that.
    pub fn roots_besides(&self, except: Option<&HoldingName>) -> Vec<(HoldingName, HoldingRoot)> {
        self.holdings
            .iter()
            .filter(|holding| except != Some(holding.name()))
            .map(|holding| (holding.name().clone(), holding.root().clone()))
            .collect()
    }

    /// The root of every holding: what a sweep no holding names is placed
    /// against.
    pub fn all_roots(&self) -> Vec<(HoldingName, HoldingRoot)> {
        self.roots_besides(None)
    }

    /// The holdings that may be reclaimed, each with the sweep the ledger
    /// attached to it, in the order written.
    pub fn reclaimable(&self) -> Vec<Reclaimable<'_>> {
        self.attached
            .iter()
            .map(|attached| Reclaimable {
                kind: match attached {
                    Attached::Cache { holding, sweep } => ReclaimableKind::Cache { holding, sweep },
                    Attached::Store { holding, sweep } => {
                        ReclaimableKind::ContainerStore { holding, sweep }
                    }
                },
                ledger: self,
            })
            .collect()
    }

    /// The holdings whose size is warned about: the transcripts and the logs
    /// that wrote `warn_above`, in the order written.
    pub fn warnable(&self) -> Vec<Warnable<'_>> {
        self.holdings
            .iter()
            .filter_map(|holding| match holding {
                Holding::Transcript(transcript) => transcript.warn_above().map(|cap| Warnable {
                    name: transcript.name(),
                    root: transcript.root(),
                    cap,
                }),
                Holding::Log(log) => log.warn_above().map(|cap| Warnable {
                    name: log.name(),
                    root: log.root(),
                    cap,
                }),
                Holding::Cache(_)
                | Holding::ContainerStore(_)
                | Holding::BuildOutput(_)
                | Holding::WorkCopy(_) => None,
            })
            .collect()
    }

    /// The work copies, which may be removed whole once their owner has ended
    /// ([`plan_remove`](super::plan_remove)), in the order written. A work copy
    /// is never reclaimable, and a reclaimable is never removable.
    pub fn removable(&self) -> Vec<Removable<'_>> {
        self.holdings
            .iter()
            .filter_map(|holding| match holding {
                Holding::WorkCopy(work_copy) => Some(Removable {
                    work_copy,
                    ledger: self,
                }),
                Holding::Transcript(_)
                | Holding::Cache(_)
                | Holding::ContainerStore(_)
                | Holding::BuildOutput(_)
                | Holding::Log(_) => None,
            })
            .collect()
    }

    /// The sweeps no holding names, in the order written: the ones the cleanup
    /// runs as they are. Never a [`VolumeSweep`].
    pub fn free_sweeps(&self) -> &[Sweep] {
        &self.free
    }
}

/// A holding that may be reclaimed, with the sweep the ledger attached to it.
/// Its field is private: only [`Ledger::reclaimable`] makes one, so a holding
/// and a sweep the ledger did not pair cannot reach
/// [`plan_reclaim`](super::plan_reclaim).
///
/// ```compile_fail
/// use lanectl_core::domain::holding::{Reclaimable, ReclaimableKind};
///
/// fn forge(kind: ReclaimableKind<'_>) -> Reclaimable<'_> {
///     Reclaimable { kind }
/// }
/// ```
///
/// The view [`kind`](Self::kind) gives is for reading; it is not a
/// `Reclaimable`:
///
/// ```compile_fail
/// use lanectl_core::domain::holding::{plan_reclaim, ReclaimFacts, ReclaimableKind};
/// use lanectl_core::domain::time::Timestamp;
///
/// fn tries(kind: &ReclaimableKind<'_>, facts: &ReclaimFacts, now: Timestamp) {
///     plan_reclaim(kind, facts, now);
/// }
/// ```
#[derive(Debug, Clone)]
pub struct Reclaimable<'a> {
    kind: ReclaimableKind<'a>,
    ledger: &'a Ledger,
}

/// A read-only view of a [`Reclaimable`], to match on. Building one does not
/// make a [`Reclaimable`]: [`plan_reclaim`](super::plan_reclaim) and
/// [`needs`](Reclaimable::needs) take a `&Reclaimable`.
#[derive(Debug, Clone, Copy)]
pub enum ReclaimableKind<'a> {
    /// A cache, and its sweep, which runs as written.
    Cache {
        /// The cache.
        holding: &'a Cache,
        /// Its sweep.
        sweep: &'a Sweep,
    },
    /// A container store, and its sweep, which runs once for each volume.
    ContainerStore {
        /// The container store.
        holding: &'a ContainerStore,
        /// Its sweep.
        sweep: &'a VolumeSweep,
    },
}

impl<'a> Reclaimable<'a> {
    /// The read-only view, to match on.
    pub fn kind(&self) -> ReclaimableKind<'a> {
        self.kind
    }

    /// The name of the holding.
    pub fn name(&self) -> &'a HoldingName {
        match self.kind {
            ReclaimableKind::Cache { holding, .. } => holding.name(),
            ReclaimableKind::ContainerStore { holding, .. } => holding.name(),
        }
    }

    /// The root of the holding.
    pub fn root(&self) -> &'a HoldingRoot {
        match self.kind {
            ReclaimableKind::Cache { holding, .. } => holding.root(),
            ReclaimableKind::ContainerStore { holding, .. } => holding.root(),
        }
    }

    /// When the holding is reclaimed.
    pub(super) fn when(&self) -> &'a ReclaimWhen {
        match self.kind {
            ReclaimableKind::Cache { holding, .. } => holding.when(),
            ReclaimableKind::ContainerStore { holding, .. } => holding.when(),
        }
    }

    /// The name and the root of every other holding of the ledger, which the
    /// sweep of this one is placed against ([`Ledger::roots_besides`]).
    pub fn other_roots(&self) -> Vec<(HoldingName, HoldingRoot)> {
        self.ledger.roots_besides(Some(self.name()))
    }

    /// The facts [`plan_reclaim`](super::plan_reclaim) needs to decide: a cache
    /// above a cap, its size; a cache left idle, when it was last written; a
    /// container store, which volumes are in use and what its `reclaim_when`
    /// needs.
    pub fn needs(&self) -> FactSet {
        let from_when = match self.when() {
            ReclaimWhen::Above(_) => FactKind::Size,
            ReclaimWhen::IdleFor(_) => FactKind::LastWritten,
        };
        match self.kind {
            ReclaimableKind::Cache { .. } => FactSet::of(&[from_when]),
            ReclaimableKind::ContainerStore { .. } => FactSet::of(&[FactKind::Busy, from_when]),
        }
    }
}

/// A holding whose size is warned about (`warn_above` written). Its fields are
/// private: only [`Ledger::warnable`] makes one.
///
/// ```compile_fail
/// use lanectl_core::domain::holding::{HoldingRoot, SizeCap, Warnable};
/// use lanectl_core::domain::ids::HoldingName;
///
/// fn forge<'a>(name: &'a HoldingName, root: &'a HoldingRoot, cap: &'a SizeCap) -> Warnable<'a> {
///     Warnable { name, root, cap }
/// }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Warnable<'a> {
    name: &'a HoldingName,
    root: &'a HoldingRoot,
    cap: &'a SizeCap,
}

impl<'a> Warnable<'a> {
    /// The name of the holding.
    pub fn name(&self) -> &'a HoldingName {
        self.name
    }

    /// The root of the holding.
    pub fn root(&self) -> &'a HoldingRoot {
        self.root
    }

    /// The cap the size is warned against.
    pub fn cap(&self) -> &'a SizeCap {
        self.cap
    }
}

/// A work copy that may be removed whole, once its owner has ended and its
/// grace has passed ([`plan_remove`](super::plan_remove)). Its fields are
/// private: only [`Ledger::removable`] makes one.
///
/// ```compile_fail
/// use lanectl_core::domain::holding::{Ledger, Removable, WorkCopy};
///
/// fn forge<'a>(work_copy: &'a WorkCopy, ledger: &'a Ledger) -> Removable<'a> {
///     Removable { work_copy, ledger }
/// }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Removable<'a> {
    work_copy: &'a WorkCopy,
    ledger: &'a Ledger,
}

impl<'a> Removable<'a> {
    /// The work copy.
    pub fn work_copy(&self) -> &'a WorkCopy {
        self.work_copy
    }

    /// The name of the holding.
    pub fn name(&self) -> &'a HoldingName {
        self.work_copy.name()
    }

    /// The root of the holding: the copy itself, which is removed whole.
    pub fn root(&self) -> &'a HoldingRoot {
        self.work_copy.root()
    }

    /// How long after its owner has ended the copy is left alone.
    pub fn grace(&self) -> Span {
        self.work_copy.grace()
    }

    /// What to read to tell whether its owner has ended.
    pub fn holder_ask(&self) -> HolderAsk {
        self.work_copy.owner().holder_ask()
    }

    /// The name and the root of every other holding, of whatever kind, for the
    /// adapter to say whether this root is, contains or lies inside one of them
    /// (`DiskLedgerProbe::root_place`). The ledger compares no root with another itself: a root is not made
    /// canonical until a copy is looked at, and only the adapter can do that.
    pub fn other_roots(&self) -> Vec<(HoldingName, HoldingRoot)> {
        self.ledger.roots_besides(Some(self.work_copy.name()))
    }
}

/// The ledger of these parts and sweeps, for the tests of the modules that
/// take a [`Reclaimable`] or a [`Warnable`], which only a ledger makes.
#[cfg(test)]
pub(crate) fn ledger_of(
    holdings: Vec<super::holding::HoldingParts>,
    sweeps: Vec<ParsedSweep>,
) -> Ledger {
    use crate::domain::testkit::must;
    let holdings = holdings
        .into_iter()
        .map(|parts| must(Holding::from_parts(parts)))
        .collect();
    must(Ledger::new(holdings, sweeps))
}

/// A sweep without a marker, for the tests.
#[cfg(test)]
pub(crate) fn plain_sweep(name: &str) -> ParsedSweep {
    parsed_sweep(name, &["--all"])
}

/// A sweep with `{volume}` in its arguments, for the tests.
#[cfg(test)]
pub(crate) fn volume_sweep(name: &str) -> ParsedSweep {
    parsed_sweep(name, &["volume", "rm", "{volume}"])
}

#[cfg(test)]
fn parsed_sweep(name: &str, args: &[&str]) -> ParsedSweep {
    use crate::domain::cleanup::{SweepAction, SweepDir, ToolProgram};
    use crate::domain::testkit::must;
    must(ParsedSweep::parse(
        must(SweepName::new(name)),
        SweepAction::Program {
            program: must(ToolProgram::new("/opt/bin/free")),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        },
        must(SweepDir::new("/work")),
        Vec::new(),
    ))
}

#[cfg(test)]
mod tests {
    use super::super::cap::SizeCap;
    use super::super::holding::tests::{bare, caps, gib, holding_name, root, sweep_name, volume};
    use super::super::holding::{HoldingParts, WhenParts, WorkOwner};
    use super::super::kind::HoldingKind;
    use super::*;
    use crate::domain::testkit::secs;

    fn work_copy(name: &str, at: &str, owner: WorkOwner) -> HoldingParts {
        HoldingParts {
            name: holding_name(name),
            root: root(at),
            owner: Some(owner),
            grace: Some(secs(600)),
            ..bare(HoldingKind::WorkCopy)
        }
    }

    fn cache(name: &str, at: &str, sweep: &str) -> HoldingParts {
        HoldingParts {
            name: holding_name(name),
            root: root(at),
            sweep: Some(sweep_name(sweep)),
            when: Some(WhenParts::IdleFor(secs(60))),
            ..bare(HoldingKind::Cache)
        }
    }

    fn store(name: &str, at: &str, sweep: &str) -> HoldingParts {
        HoldingParts {
            name: holding_name(name),
            root: root(at),
            sweep: Some(sweep_name(sweep)),
            when: Some(WhenParts::IdleFor(secs(60))),
            engine: Some(crate::domain::cleanup::ToolProgram::new("/bin/engine").unwrap()),
            volumes: Some(vec![volume("a")]),
            ..bare(HoldingKind::ContainerStore)
        }
    }

    fn transcript(name: &str, at: &str, warn: bool) -> HoldingParts {
        HoldingParts {
            name: holding_name(name),
            root: root(at),
            warn_above: warn.then(|| caps(30, 20)),
            ..bare(HoldingKind::Transcript)
        }
    }

    fn holdings(parts: Vec<HoldingParts>) -> Vec<Holding> {
        parts
            .into_iter()
            .map(|parts| Holding::from_parts(parts).unwrap())
            .collect()
    }

    #[test]
    fn a_name_or_a_root_used_twice_is_refused() {
        let twice_named = holdings(vec![cache("c", "/a", "s"), cache("c", "/b", "t")]);
        assert_eq!(
            Ledger::new(twice_named, vec![plain_sweep("s"), plain_sweep("t")]),
            Err(InvalidLedger::DuplicateName(holding_name("c")))
        );
        let twice_rooted = holdings(vec![cache("c", "/a", "s"), cache("d", "/a", "t")]);
        assert_eq!(
            Ledger::new(twice_rooted, vec![plain_sweep("s"), plain_sweep("t")]),
            Err(InvalidLedger::DuplicateRoot(root("/a")))
        );
    }

    #[test]
    fn a_sweep_that_is_not_written_is_refused() {
        assert_eq!(
            Ledger::new(holdings(vec![cache("c", "/a", "s")]), Vec::new()),
            Err(InvalidLedger::NoSuchSweep {
                holding: holding_name("c"),
                sweep: sweep_name("s")
            })
        );
    }

    #[test]
    fn two_holdings_that_name_one_sweep_are_refused() {
        assert_eq!(
            Ledger::new(
                holdings(vec![cache("c", "/a", "s"), cache("d", "/b", "s")]),
                vec![plain_sweep("s")]
            ),
            Err(InvalidLedger::SweepClaimedTwice {
                sweep: sweep_name("s")
            })
        );
    }

    #[test]
    fn a_container_store_needs_a_sweep_with_a_volume_and_a_cache_needs_one_without() {
        assert_eq!(
            Ledger::new(
                holdings(vec![store("d", "/a", "s")]),
                vec![plain_sweep("s")]
            ),
            Err(InvalidLedger::NotPerVolume {
                holding: holding_name("d"),
                sweep: sweep_name("s")
            })
        );
        assert_eq!(
            Ledger::new(
                holdings(vec![cache("c", "/a", "s")]),
                vec![volume_sweep("s")]
            ),
            Err(InvalidLedger::PerVolumeElsewhere {
                sweep: sweep_name("s")
            })
        );
    }

    #[test]
    fn a_sweep_with_a_volume_is_refused_even_when_the_ledger_is_empty() {
        assert_eq!(
            Ledger::new(Vec::new(), vec![volume_sweep("s")]),
            Err(InvalidLedger::PerVolumeElsewhere {
                sweep: sweep_name("s")
            })
        );
    }

    #[test]
    fn with_no_holding_every_plain_sweep_is_free() {
        let ledger = Ledger::new(Vec::new(), vec![plain_sweep("s"), plain_sweep("t")]).unwrap();
        let names: Vec<&str> = ledger
            .free_sweeps()
            .iter()
            .map(|sweep| sweep.name().as_str())
            .collect();
        assert_eq!(names, ["s", "t"]);
        assert!(ledger.holdings().is_empty());
        assert!(ledger.reclaimable().is_empty());
        assert!(ledger.warnable().is_empty());
    }

    #[test]
    fn the_sweep_of_a_cache_is_attached_to_it_and_no_longer_free() {
        let ledger = ledger_of(
            vec![cache("c", "/a", "s")],
            vec![plain_sweep("s"), plain_sweep("t")],
        );
        let free: Vec<&str> = ledger
            .free_sweeps()
            .iter()
            .map(|sweep| sweep.name().as_str())
            .collect();
        assert_eq!(free, ["t"]);
        let reclaimable = ledger.reclaimable();
        assert_eq!(reclaimable.len(), 1);
        assert!(matches!(
            reclaimable[0].kind(),
            ReclaimableKind::Cache { sweep, .. } if sweep.name().as_str() == "s"
        ));
    }

    #[test]
    fn the_sweep_of_a_container_store_is_attached_per_volume_and_never_free() {
        let ledger = ledger_of(vec![store("d", "/a", "s")], vec![volume_sweep("s")]);
        assert!(ledger.free_sweeps().is_empty());
        let reclaimable = ledger.reclaimable();
        assert!(matches!(
            reclaimable[0].kind(),
            ReclaimableKind::ContainerStore { sweep, .. } if sweep.name().as_str() == "s"
        ));
    }

    #[test]
    fn only_caches_and_container_stores_are_reclaimable_in_the_order_written() {
        let ledger = ledger_of(
            vec![
                cache("c", "/a", "s"),
                transcript("t", "/b", true),
                store("d", "/c", "v"),
            ],
            vec![plain_sweep("s"), volume_sweep("v")],
        );
        let names: Vec<&str> = ledger
            .reclaimable()
            .iter()
            .map(|reclaimable| reclaimable.name().as_str())
            .collect();
        assert_eq!(names, ["c", "d"]);
        assert_eq!(ledger.reclaimable()[0].root(), &root("/a"));
    }

    #[test]
    fn only_a_transcript_or_a_log_with_a_cap_is_warnable_with_that_cap() {
        let log = HoldingParts {
            name: holding_name("l"),
            root: root("/d"),
            warn_above: Some(caps(5, 1)),
            ..bare(HoldingKind::Log)
        };
        let ledger = ledger_of(
            vec![
                transcript("t", "/a", true),
                transcript("quiet", "/b", false),
                cache("c", "/c", "s"),
                log,
            ],
            vec![plain_sweep("s")],
        );
        let warnable = ledger.warnable();
        assert_eq!(warnable.len(), 2);
        assert_eq!(warnable[0].name(), &holding_name("t"));
        assert_eq!(warnable[0].root(), &root("/a"));
        assert_eq!(warnable[0].cap(), &SizeCap::new(gib(30), gib(20)).unwrap());
        assert_eq!(warnable[1].name(), &holding_name("l"));
        assert_eq!(warnable[1].cap(), &SizeCap::new(gib(5), gib(1)).unwrap());
    }

    #[test]
    fn a_work_copy_is_removable_and_neither_reclaimable_nor_warnable() {
        let ledger = ledger_of(
            vec![
                cache("c", "/a", "s"),
                work_copy("first", "/w/one", WorkOwner::Job),
                transcript("t", "/b", true),
                work_copy(
                    "second",
                    "/w/two",
                    WorkOwner::Session(crate::domain::testkit::name("agent-1")),
                ),
            ],
            vec![plain_sweep("s")],
        );
        let removable = ledger.removable();
        let names: Vec<&str> = removable.iter().map(|one| one.name().as_str()).collect();
        assert_eq!(names, ["first", "second"], "in the order written");
        assert_eq!(removable[0].root(), &root("/w/one"));
        assert_eq!(removable[0].grace(), secs(600));
        assert_eq!(removable[0].holder_ask(), HolderAsk::Workspaces);
        assert!(matches!(removable[1].holder_ask(), HolderAsk::Session(_)));
        let reclaimable: Vec<&str> = ledger
            .reclaimable()
            .iter()
            .map(|one| one.name().as_str())
            .collect();
        assert_eq!(reclaimable, ["c"]);
        assert_eq!(ledger.warnable().len(), 1);
    }

    #[test]
    fn the_other_roots_of_a_work_copy_are_every_holding_but_itself() {
        let ledger = ledger_of(
            vec![
                work_copy("first", "/w/one", WorkOwner::Job),
                cache("c", "/a", "s"),
                work_copy("second", "/w/two", WorkOwner::Job),
            ],
            vec![plain_sweep("s")],
        );
        let removable = ledger.removable();
        assert_eq!(
            removable[0].other_roots(),
            [
                (holding_name("c"), root("/a")),
                (holding_name("second"), root("/w/two"))
            ]
        );
        assert_eq!(
            removable[1].other_roots(),
            [
                (holding_name("first"), root("/w/one")),
                (holding_name("c"), root("/a"))
            ]
        );
    }

    #[test]
    fn the_roots_besides_one_holding_are_every_other_root_and_all_roots_is_every_root() {
        let ledger = ledger_of(
            vec![
                work_copy("first", "/w/one", WorkOwner::Job),
                cache("c", "/a", "s"),
                cache("d", "/b", "t"),
            ],
            vec![plain_sweep("s"), plain_sweep("t")],
        );
        assert_eq!(
            ledger.roots_besides(Some(&holding_name("c"))),
            [
                (holding_name("first"), root("/w/one")),
                (holding_name("d"), root("/b"))
            ]
        );
        assert_eq!(ledger.roots_besides(None), ledger.all_roots());
        assert_eq!(ledger.all_roots().len(), 3);
        assert_eq!(
            ledger.reclaimable()[1].other_roots(),
            [
                (holding_name("first"), root("/w/one")),
                (holding_name("c"), root("/a"))
            ],
            "a cache's sweep is placed against every holding but the cache"
        );
        assert_eq!(
            ledger.removable()[0].other_roots(),
            ledger.roots_besides(Some(&holding_name("first")))
        );
    }

    #[test]
    fn a_ledger_with_no_work_copy_has_nothing_removable() {
        assert!(ledger_of(Vec::new(), Vec::new()).removable().is_empty());
    }

    #[test]
    fn what_a_reclaim_needs_follows_the_kind_and_when() {
        let above = WhenParts::Above(caps(15, 8));
        let idle = WhenParts::IdleFor(secs(60));
        let cases = [
            (HoldingKind::Cache, above, vec![FactKind::Size]),
            (HoldingKind::Cache, idle, vec![FactKind::LastWritten]),
            (
                HoldingKind::ContainerStore,
                above,
                vec![FactKind::Size, FactKind::Busy],
            ),
            (
                HoldingKind::ContainerStore,
                idle,
                vec![FactKind::LastWritten, FactKind::Busy],
            ),
        ];
        for (kind, when, expected) in cases {
            let mut parts = match kind {
                HoldingKind::Cache => cache("h", "/h", "s"),
                _ => store("h", "/h", "s"),
            };
            parts.when = Some(when);
            let sweeps = match kind {
                HoldingKind::Cache => vec![plain_sweep("s")],
                _ => vec![volume_sweep("s")],
            };
            let ledger = ledger_of(vec![parts], sweeps);
            let needs = ledger.reclaimable()[0].needs();
            assert_eq!(needs.iter().count(), expected.len(), "{kind:?} {when:?}");
            for fact in expected {
                assert!(needs.contains(fact), "{kind:?} {when:?} needs {fact:?}");
            }
        }
    }
}
