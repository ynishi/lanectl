//! A holding: what holds disk space, and what its kind lets it carry.

use core::fmt;

use thiserror::Error;

use super::cap::{InvalidSizeCap, ReclaimWhen, SizeCap};
use super::kind::{
    FactKind, HoldingKeyPath, HoldingKind, HoldingPart, ReclaimWhenPart, SizeCapPart,
};
use super::volume::{ContainerVolume, InvalidVolumes, Volumes};
use crate::domain::cleanup::ToolProgram;
use crate::domain::health::Bytes;
use crate::domain::ids::{HoldingName, InvalidName, OwnerName, SweepName};
use crate::domain::time::Span;

/// The root a holding accounts for: absolute, spelled the way a keep is (no
/// trailing separator, no `.`). The entry makes the spelling; the domain never
/// compares it with another path except by equality.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct HoldingRoot(String);

impl HoldingRoot {
    /// Wraps a root the entry has made absolute and written the same way
    /// every time.
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when `raw` is empty.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty {
                kind: "holding root",
            });
        }
        Ok(Self(raw))
    }

    /// The root as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HoldingRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Who a work copy belongs to. What is read to tell whether the owner has
/// ended is [`WorkOwner::holder_ask`], and whether and when it has is
/// [`HolderEnd::of`](super::HolderEnd::of).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum WorkOwner {
    /// The jobs lanectl ran in the root of the copy or in a workspace inside
    /// it: it has ended when none of them is open.
    Job,
    /// An agent session of this name: lanectl holds no process of a session, so
    /// it is taken to have ended when no job of its name is open.
    Session(OwnerName),
}

/// The transcripts of an agent. Measured, and warned about when `warn_above`
/// is written; never removed by lanectl.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Transcript {
    name: HoldingName,
    root: HoldingRoot,
    warn_above: Option<SizeCap>,
}

impl Transcript {
    /// The name.
    pub fn name(&self) -> &HoldingName {
        &self.name
    }

    /// The root.
    pub fn root(&self) -> &HoldingRoot {
        &self.root
    }

    /// The cap a warning is made against, when one is written.
    pub fn warn_above(&self) -> Option<&SizeCap> {
        self.warn_above.as_ref()
    }
}

/// A cache, reclaimed by a sweep.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Cache {
    name: HoldingName,
    root: HoldingRoot,
    sweep: SweepName,
    when: ReclaimWhen,
}

impl Cache {
    /// The name.
    pub fn name(&self) -> &HoldingName {
        &self.name
    }

    /// The root.
    pub fn root(&self) -> &HoldingRoot {
        &self.root
    }

    /// The sweep that reclaims it.
    pub fn sweep(&self) -> &SweepName {
        &self.sweep
    }

    /// When it is reclaimed.
    pub fn when(&self) -> &ReclaimWhen {
        &self.when
    }
}

/// The volumes of a container engine that the ledger names, reclaimed by a
/// sweep that runs once for each volume that is not in use.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ContainerStore {
    name: HoldingName,
    /// The engine's disk image, for the census.
    root: HoldingRoot,
    /// Absolute; asked which volumes are in use.
    engine: ToolProgram,
    volumes: Volumes,
    /// Must name a per-volume sweep ([`Ledger::new`](super::Ledger::new)).
    sweep: SweepName,
    when: ReclaimWhen,
}

impl ContainerStore {
    /// The name.
    pub fn name(&self) -> &HoldingName {
        &self.name
    }

    /// The root: the disk image of the engine.
    pub fn root(&self) -> &HoldingRoot {
        &self.root
    }

    /// The engine, which is asked which volumes are in use.
    pub fn engine(&self) -> &ToolProgram {
        &self.engine
    }

    /// The volumes the ledger names, and the only ones that are reclaimed.
    pub fn volumes(&self) -> &Volumes {
        &self.volumes
    }

    /// The sweep that reclaims a volume.
    pub fn sweep(&self) -> &SweepName {
        &self.sweep
    }

    /// When it is reclaimed.
    pub fn when(&self) -> &ReclaimWhen {
        &self.when
    }
}

/// The build output of workspaces, reclaimed by the cleanup of lanectl; the
/// ledger only accounts for it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct BuildOutput {
    name: HoldingName,
    root: HoldingRoot,
}

impl BuildOutput {
    /// The name.
    pub fn name(&self) -> &HoldingName {
        &self.name
    }

    /// The root.
    pub fn root(&self) -> &HoldingRoot {
        &self.root
    }
}

/// A copy of a work tree that an owner has; removed whole once its owner has
/// ended and its grace has passed ([`plan_remove`](super::plan_remove)). The
/// root is the copy itself: the directory that is removed, and not a directory
/// of copies.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct WorkCopy {
    name: HoldingName,
    root: HoldingRoot,
    owner: WorkOwner,
    grace: Span,
}

impl WorkCopy {
    /// The name.
    pub fn name(&self) -> &HoldingName {
        &self.name
    }

    /// The root.
    pub fn root(&self) -> &HoldingRoot {
        &self.root
    }

    /// Who it belongs to.
    pub fn owner(&self) -> &WorkOwner {
        &self.owner
    }

    /// How long after its owner has ended it is left alone.
    pub fn grace(&self) -> Span {
        self.grace
    }
}

/// A log. Measured, and warned about when `warn_above` is written; never
/// removed by lanectl.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Log {
    name: HoldingName,
    root: HoldingRoot,
    warn_above: Option<SizeCap>,
}

impl Log {
    /// The name.
    pub fn name(&self) -> &HoldingName {
        &self.name
    }

    /// The root.
    pub fn root(&self) -> &HoldingRoot {
        &self.root
    }

    /// The cap a warning is made against, when one is written.
    pub fn warn_above(&self) -> Option<&SizeCap> {
        self.warn_above.as_ref()
    }
}

/// A holder of disk space, by kind. Each variant carries only what its kind
/// allows; [`Holding::from_parts`] is the one place that knows which.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Holding {
    /// See [`Transcript`].
    Transcript(Transcript),
    /// See [`Cache`].
    Cache(Cache),
    /// See [`ContainerStore`].
    ContainerStore(ContainerStore),
    /// See [`BuildOutput`].
    BuildOutput(BuildOutput),
    /// See [`WorkCopy`].
    WorkCopy(WorkCopy),
    /// See [`Log`].
    Log(Log),
}

/// A cap as the settings layer read it, before it is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapParts {
    /// The high mark.
    pub high: Bytes,
    /// The low mark.
    pub low: Bytes,
}

/// `reclaim_when` as the settings layer read it: one of the two forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenParts {
    /// `above`.
    Above(CapParts),
    /// `idle_for`.
    IdleFor(Span),
}

/// Typed but kind-agnostic, and not yet checked against each other: what the
/// settings layer read. [`Holding::from_parts`] is the one place that knows
/// which kind takes which field, and the one place a cap or a span of a
/// holding is checked, so that each refusal names its key by a
/// [`HoldingKeyPath`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldingParts {
    /// `name`.
    pub name: HoldingName,
    /// `kind`.
    pub kind: HoldingKind,
    /// `root`.
    pub root: HoldingRoot,
    /// `owner`.
    pub owner: Option<WorkOwner>,
    /// `grace`.
    pub grace: Option<Span>,
    /// `warn_above`.
    pub warn_above: Option<CapParts>,
    /// `reclaim_when`.
    pub when: Option<WhenParts>,
    /// `sweep`.
    pub sweep: Option<SweepName>,
    /// `engine`.
    pub engine: Option<ToolProgram>,
    /// `volumes`.
    pub volumes: Option<Vec<ContainerVolume>>,
}

/// Why the parts of a holding were refused. The settings layer turns `at` into
/// the key with `holding_key`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidHolding {
    /// The kind does not take this field (for example a transcript with a
    /// `sweep`: lanectl does not remove a transcript).
    #[error("a {} holding does not take this field", .kind.name())]
    NotAllowed {
        /// The kind.
        kind: HoldingKind,
        /// The field.
        at: HoldingKeyPath,
    },
    /// The kind needs this field and it is not written.
    #[error("a {} holding needs this field", .kind.name())]
    Missing {
        /// The kind.
        kind: HoldingKind,
        /// The field.
        at: HoldingKeyPath,
    },
    /// A length of time that must be longer than zero is zero.
    #[error("a length of time must be longer than zero")]
    Zero {
        /// The field: `grace` or `reclaim_when.idle_for`.
        at: HoldingKeyPath,
    },
    /// The marks of a cap are not in order.
    #[error("{error}")]
    Cap {
        /// The high mark of the cap.
        at: HoldingKeyPath,
        /// What is wrong with the marks.
        error: InvalidSizeCap,
    },
    /// A container store names no volume.
    #[error("a container store must name at least one volume")]
    NoVolume {
        /// The field `volumes`.
        at: HoldingKeyPath,
    },
    /// A container store names a volume twice.
    #[error("the volume {volume} is named twice")]
    VolumeTwice {
        /// The field `volumes`.
        at: HoldingKeyPath,
        /// The volume.
        volume: ContainerVolume,
    },
}

/// Whether a kind takes a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    Required,
    Optional,
    Forbidden,
}

/// The one table of which kind takes which field. `name`, `kind` and `root` are
/// required of every kind; the rest are as the table of the module doc says.
const fn need(kind: HoldingKind, part: HoldingPart) -> Need {
    use HoldingPart as P;
    use Need::{Forbidden, Optional, Required};
    match (kind, part) {
        (_, P::Name | P::Kind | P::Root) => Required,
        (
            HoldingKind::Transcript | HoldingKind::Log,
            P::Owner | P::Grace | P::When | P::Sweep | P::Engine | P::Volumes,
        ) => Forbidden,
        (HoldingKind::Transcript | HoldingKind::Log, P::WarnAbove) => Optional,
        (
            HoldingKind::BuildOutput,
            P::Owner | P::Grace | P::WarnAbove | P::When | P::Sweep | P::Engine | P::Volumes,
        ) => Forbidden,
        (HoldingKind::Cache, P::Sweep | P::When) => Required,
        (HoldingKind::Cache, P::Owner | P::Grace | P::WarnAbove | P::Engine | P::Volumes) => {
            Forbidden
        }
        (HoldingKind::ContainerStore, P::Sweep | P::When | P::Engine | P::Volumes) => Required,
        (HoldingKind::ContainerStore, P::Owner | P::Grace | P::WarnAbove) => Forbidden,
        (HoldingKind::WorkCopy, P::Owner | P::Grace) => Required,
        (HoldingKind::WorkCopy, P::WarnAbove | P::When | P::Sweep | P::Engine | P::Volumes) => {
            Forbidden
        }
    }
}

impl HoldingParts {
    /// Whether the parts carry this field.
    fn has(&self, part: HoldingPart) -> bool {
        match part {
            HoldingPart::Name | HoldingPart::Kind | HoldingPart::Root => true,
            HoldingPart::Owner => self.owner.is_some(),
            HoldingPart::Grace => self.grace.is_some(),
            HoldingPart::WarnAbove => self.warn_above.is_some(),
            HoldingPart::When => self.when.is_some(),
            HoldingPart::Sweep => self.sweep.is_some(),
            HoldingPart::Engine => self.engine.is_some(),
            HoldingPart::Volumes => self.volumes.is_some(),
        }
    }
}

/// A field the kind needs; its absence is `Missing`.
fn required<T>(
    kind: HoldingKind,
    part: HoldingPart,
    value: Option<T>,
) -> Result<T, InvalidHolding> {
    value.ok_or(InvalidHolding::Missing {
        kind,
        at: HoldingKeyPath::Field(part),
    })
}

/// A length of time that must be longer than zero.
fn longer_than_zero(span: Span, at: HoldingKeyPath) -> Result<Span, InvalidHolding> {
    if span.as_micros() == 0 {
        Err(InvalidHolding::Zero { at })
    } else {
        Ok(span)
    }
}

/// The cap of `warn_above`, when one is written.
fn warn_cap(written: Option<CapParts>) -> Result<Option<SizeCap>, InvalidHolding> {
    written
        .map(|parts| {
            SizeCap::new(parts.high, parts.low).map_err(|error| InvalidHolding::Cap {
                at: HoldingKeyPath::WarnAbove(SizeCapPart::High),
                error,
            })
        })
        .transpose()
}

/// `reclaim_when` as the domain takes it.
fn reclaim_when(written: WhenParts) -> Result<ReclaimWhen, InvalidHolding> {
    match written {
        WhenParts::IdleFor(span) => {
            longer_than_zero(span, HoldingKeyPath::ReclaimWhen(ReclaimWhenPart::IdleFor))
                .map(ReclaimWhen::IdleFor)
        }
        WhenParts::Above(parts) => SizeCap::new(parts.high, parts.low)
            .map(ReclaimWhen::Above)
            .map_err(|error| InvalidHolding::Cap {
                at: HoldingKeyPath::ReclaimAbove(SizeCapPart::High),
                error,
            }),
    }
}

/// The volumes of a container store.
fn volumes_of(written: Vec<ContainerVolume>) -> Result<Volumes, InvalidHolding> {
    let at = HoldingKeyPath::Field(HoldingPart::Volumes);
    Volumes::of(written).map_err(|fault| match fault {
        InvalidVolumes::Empty => InvalidHolding::NoVolume { at },
        InvalidVolumes::Twice(volume) => InvalidHolding::VolumeTwice { at, volume },
    })
}

impl Holding {
    /// The holding these parts make: the one place that judges which kind takes
    /// which field, and whether the caps and lengths of time are in order. It
    /// looks at the fields in the order of [`HoldingPart`], and a refusal
    /// names the first that is wrong.
    ///
    /// # Errors
    ///
    /// [`InvalidHolding::NotAllowed`] for a field the kind does not take,
    /// [`InvalidHolding::Missing`] for one it needs, and the other variants
    /// for a value that is out of range.
    pub fn from_parts(parts: HoldingParts) -> Result<Self, InvalidHolding> {
        let kind = parts.kind;
        for part in HoldingPart::ALL {
            match (need(kind, part), parts.has(part)) {
                (Need::Forbidden, true) => {
                    return Err(InvalidHolding::NotAllowed {
                        kind,
                        at: HoldingKeyPath::Field(part),
                    });
                }
                (Need::Required, false) => {
                    return Err(InvalidHolding::Missing {
                        kind,
                        at: HoldingKeyPath::Field(part),
                    });
                }
                (Need::Forbidden, false) | (Need::Required, true) | (Need::Optional, _) => {}
            }
        }
        let HoldingParts {
            name,
            root,
            owner,
            grace,
            warn_above,
            when,
            sweep,
            engine,
            volumes,
            kind: _,
        } = parts;
        match kind {
            HoldingKind::Transcript => Ok(Self::Transcript(Transcript {
                name,
                root,
                warn_above: warn_cap(warn_above)?,
            })),
            HoldingKind::Log => Ok(Self::Log(Log {
                name,
                root,
                warn_above: warn_cap(warn_above)?,
            })),
            HoldingKind::BuildOutput => Ok(Self::BuildOutput(BuildOutput { name, root })),
            HoldingKind::WorkCopy => {
                let owner = required(kind, HoldingPart::Owner, owner)?;
                let grace = longer_than_zero(
                    required(kind, HoldingPart::Grace, grace)?,
                    HoldingKeyPath::Field(HoldingPart::Grace),
                )?;
                Ok(Self::WorkCopy(WorkCopy {
                    name,
                    root,
                    owner,
                    grace,
                }))
            }
            HoldingKind::Cache => {
                let sweep = required(kind, HoldingPart::Sweep, sweep)?;
                let when = reclaim_when(required(kind, HoldingPart::When, when)?)?;
                Ok(Self::Cache(Cache {
                    name,
                    root,
                    sweep,
                    when,
                }))
            }
            HoldingKind::ContainerStore => {
                let engine = required(kind, HoldingPart::Engine, engine)?;
                let volumes = volumes_of(required(kind, HoldingPart::Volumes, volumes)?)?;
                let sweep = required(kind, HoldingPart::Sweep, sweep)?;
                let when = reclaim_when(required(kind, HoldingPart::When, when)?)?;
                Ok(Self::ContainerStore(ContainerStore {
                    name,
                    root,
                    engine,
                    volumes,
                    sweep,
                    when,
                }))
            }
        }
    }

    /// The name.
    pub fn name(&self) -> &HoldingName {
        match self {
            Self::Transcript(holding) => holding.name(),
            Self::Cache(holding) => holding.name(),
            Self::ContainerStore(holding) => holding.name(),
            Self::BuildOutput(holding) => holding.name(),
            Self::WorkCopy(holding) => holding.name(),
            Self::Log(holding) => holding.name(),
        }
    }

    /// The root.
    pub fn root(&self) -> &HoldingRoot {
        match self {
            Self::Transcript(holding) => holding.root(),
            Self::Cache(holding) => holding.root(),
            Self::ContainerStore(holding) => holding.root(),
            Self::BuildOutput(holding) => holding.root(),
            Self::WorkCopy(holding) => holding.root(),
            Self::Log(holding) => holding.root(),
        }
    }

    /// The kind.
    pub const fn kind(&self) -> HoldingKind {
        match self {
            Self::Transcript(_) => HoldingKind::Transcript,
            Self::Cache(_) => HoldingKind::Cache,
            Self::ContainerStore(_) => HoldingKind::ContainerStore,
            Self::BuildOutput(_) => HoldingKind::BuildOutput,
            Self::WorkCopy(_) => HoldingKind::WorkCopy,
            Self::Log(_) => HoldingKind::Log,
        }
    }
}

/// The facts a reclaim needs, as a set of [`FactKind`]. Built only by
/// [`Reclaimable::needs`](super::Reclaimable::needs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactSet(Vec<FactKind>);

impl FactSet {
    /// The set of these kinds, each once, in the order of [`FactKind::ALL`].
    pub(super) fn of(kinds: &[FactKind]) -> Self {
        Self(
            FactKind::ALL
                .into_iter()
                .filter(|kind| kinds.contains(kind))
                .collect(),
        )
    }

    /// Whether the set holds this kind.
    pub fn contains(&self, kind: FactKind) -> bool {
        self.0.contains(&kind)
    }

    /// The kinds, in the order of [`FactKind::ALL`].
    pub fn iter(&self) -> impl Iterator<Item = FactKind> + '_ {
        self.0.iter().copied()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::domain::testkit::secs;

    pub(in crate::domain::holding) fn holding_name(raw: &str) -> HoldingName {
        HoldingName::new(raw).unwrap()
    }

    pub(in crate::domain::holding) fn root(raw: &str) -> HoldingRoot {
        HoldingRoot::new(raw).unwrap()
    }

    pub(in crate::domain::holding) fn volume(raw: &str) -> ContainerVolume {
        ContainerVolume::new(raw).unwrap()
    }

    pub(in crate::domain::holding) fn sweep_name(raw: &str) -> SweepName {
        SweepName::new(raw).unwrap()
    }

    pub(in crate::domain::holding) fn gib(count: u64) -> Bytes {
        Bytes::new(count * 1024 * 1024 * 1024)
    }

    pub(in crate::domain::holding) fn caps(high: u64, low: u64) -> CapParts {
        CapParts {
            high: gib(high),
            low: gib(low),
        }
    }

    /// The parts of a holding of this kind with nothing but what every kind
    /// needs.
    pub(in crate::domain::holding) fn bare(kind: HoldingKind) -> HoldingParts {
        HoldingParts {
            name: holding_name("held"),
            kind,
            root: root("/held"),
            owner: None,
            grace: None,
            warn_above: None,
            when: None,
            sweep: None,
            engine: None,
            volumes: None,
        }
    }

    /// The parts with a valid value of this field written.
    fn with(mut parts: HoldingParts, part: HoldingPart) -> HoldingParts {
        match part {
            HoldingPart::Name | HoldingPart::Kind | HoldingPart::Root => {}
            HoldingPart::Owner => parts.owner = Some(WorkOwner::Job),
            HoldingPart::Grace => parts.grace = Some(secs(60)),
            HoldingPart::WarnAbove => parts.warn_above = Some(caps(30, 20)),
            HoldingPart::When => parts.when = Some(WhenParts::IdleFor(secs(7 * 86_400))),
            HoldingPart::Sweep => parts.sweep = Some(sweep_name("sweeping")),
            HoldingPart::Engine => parts.engine = Some(ToolProgram::new("/bin/engine").unwrap()),
            HoldingPart::Volumes => parts.volumes = Some(vec![volume("a")]),
        }
        parts
    }

    use HoldingKind as K;
    use HoldingPart as P;

    /// What each kind takes, written out on its own (not by `need`): the
    /// fields it needs, the ones it may have, and the ones it does not take.
    #[allow(clippy::type_complexity)]
    const TABLE: [(HoldingKind, &[HoldingPart], &[HoldingPart], &[HoldingPart]); 6] = [
        (
            K::Transcript,
            &[],
            &[P::WarnAbove],
            &[P::Owner, P::Grace, P::When, P::Sweep, P::Engine, P::Volumes],
        ),
        (
            K::Log,
            &[],
            &[P::WarnAbove],
            &[P::Owner, P::Grace, P::When, P::Sweep, P::Engine, P::Volumes],
        ),
        (
            K::BuildOutput,
            &[],
            &[],
            &[
                P::Owner,
                P::Grace,
                P::WarnAbove,
                P::When,
                P::Sweep,
                P::Engine,
                P::Volumes,
            ],
        ),
        (
            K::Cache,
            &[P::When, P::Sweep],
            &[],
            &[P::Owner, P::Grace, P::WarnAbove, P::Engine, P::Volumes],
        ),
        (
            K::ContainerStore,
            &[P::When, P::Sweep, P::Engine, P::Volumes],
            &[],
            &[P::Owner, P::Grace, P::WarnAbove],
        ),
        (
            K::WorkCopy,
            &[P::Owner, P::Grace],
            &[],
            &[P::WarnAbove, P::When, P::Sweep, P::Engine, P::Volumes],
        ),
    ];

    fn base(kind: HoldingKind, required: &[HoldingPart]) -> HoldingParts {
        required
            .iter()
            .fold(bare(kind), |parts, part| with(parts, *part))
    }

    fn at(part: HoldingPart) -> HoldingKeyPath {
        HoldingKeyPath::Field(part)
    }

    #[test]
    fn every_kind_takes_what_the_table_says_and_refuses_the_rest_by_key() {
        for (kind, required, optional, forbidden) in TABLE {
            assert_eq!(
                required.len() + optional.len() + forbidden.len(),
                HoldingPart::ALL.len() - 3,
                "{kind:?}: the table names every field once"
            );
            let made = Holding::from_parts(base(kind, required)).unwrap();
            assert_eq!(made.kind(), kind);
            assert_eq!(made.name(), &holding_name("held"));
            assert_eq!(made.root(), &root("/held"));
            for part in optional {
                assert!(
                    Holding::from_parts(with(base(kind, required), *part)).is_ok(),
                    "{kind:?} may have {part:?}"
                );
            }
            for part in forbidden {
                assert_eq!(
                    Holding::from_parts(with(base(kind, required), *part)),
                    Err(InvalidHolding::NotAllowed {
                        kind,
                        at: at(*part)
                    }),
                    "{kind:?} does not take {part:?}"
                );
            }
            for missing in required {
                let others: Vec<HoldingPart> = required
                    .iter()
                    .copied()
                    .filter(|part| part != missing)
                    .collect();
                assert_eq!(
                    Holding::from_parts(base(kind, &others)),
                    Err(InvalidHolding::Missing {
                        kind,
                        at: at(*missing)
                    }),
                    "{kind:?} needs {missing:?}"
                );
            }
        }
    }

    #[test]
    fn a_transcript_with_a_sweep_is_refused_because_lanectl_does_not_remove_it() {
        let mut parts = bare(K::Transcript);
        parts.sweep = Some(sweep_name("sweeping"));
        assert_eq!(
            Holding::from_parts(parts),
            Err(InvalidHolding::NotAllowed {
                kind: K::Transcript,
                at: at(P::Sweep)
            })
        );
    }

    #[test]
    fn a_transcript_with_only_a_cap_is_a_transcript_that_warns() {
        let mut parts = bare(K::Transcript);
        parts.warn_above = Some(caps(30, 20));
        let Holding::Transcript(transcript) = Holding::from_parts(parts).unwrap() else {
            panic!("not a transcript");
        };
        let cap = transcript.warn_above().unwrap();
        assert_eq!((cap.high(), cap.low()), (gib(30), gib(20)));
    }

    #[test]
    fn a_cache_needs_a_sweep_and_a_time_to_reclaim() {
        let mut parts = bare(K::Cache);
        parts.when = Some(WhenParts::IdleFor(secs(10)));
        assert_eq!(
            Holding::from_parts(parts.clone()),
            Err(InvalidHolding::Missing {
                kind: K::Cache,
                at: at(P::Sweep)
            })
        );
        parts.sweep = Some(sweep_name("sweeping"));
        parts.when = None;
        assert_eq!(
            Holding::from_parts(parts),
            Err(InvalidHolding::Missing {
                kind: K::Cache,
                at: at(P::When)
            })
        );
    }

    #[test]
    fn a_container_store_names_one_or_more_volumes_each_once() {
        let store = |volumes: Vec<ContainerVolume>| {
            let mut parts = base(K::ContainerStore, &[P::When, P::Sweep, P::Engine]);
            parts.volumes = Some(volumes);
            Holding::from_parts(parts)
        };
        assert_eq!(
            store(Vec::new()),
            Err(InvalidHolding::NoVolume { at: at(P::Volumes) })
        );
        assert_eq!(
            store(vec![volume("a"), volume("b"), volume("a")]),
            Err(InvalidHolding::VolumeTwice {
                at: at(P::Volumes),
                volume: volume("a")
            })
        );
        let Holding::ContainerStore(made) = store(vec![volume("a"), volume("b")]).unwrap() else {
            panic!("not a container store");
        };
        assert_eq!(made.volumes().as_slice(), [volume("a"), volume("b")]);
        assert_eq!(made.engine().as_str(), "/bin/engine");
    }

    #[test]
    fn a_work_copy_needs_an_owner_and_a_grace_longer_than_zero() {
        let mut parts = bare(K::WorkCopy);
        parts.grace = Some(secs(60));
        assert_eq!(
            Holding::from_parts(parts.clone()),
            Err(InvalidHolding::Missing {
                kind: K::WorkCopy,
                at: at(P::Owner)
            })
        );
        parts.owner = Some(WorkOwner::Session(OwnerName::new("agent").unwrap()));
        parts.grace = Some(secs(0));
        assert_eq!(
            Holding::from_parts(parts),
            Err(InvalidHolding::Zero { at: at(P::Grace) })
        );
    }

    #[test]
    fn an_idle_time_of_zero_names_the_idle_key() {
        let mut parts = base(K::Cache, &[P::Sweep]);
        parts.when = Some(WhenParts::IdleFor(secs(0)));
        assert_eq!(
            Holding::from_parts(parts),
            Err(InvalidHolding::Zero {
                at: HoldingKeyPath::ReclaimWhen(ReclaimWhenPart::IdleFor)
            })
        );
    }

    #[test]
    fn a_cap_whose_high_mark_is_not_above_the_low_mark_names_the_high_key() {
        let mut cache = base(K::Cache, &[P::Sweep]);
        cache.when = Some(WhenParts::Above(caps(8, 8)));
        assert_eq!(
            Holding::from_parts(cache),
            Err(InvalidHolding::Cap {
                at: HoldingKeyPath::ReclaimAbove(SizeCapPart::High),
                error: InvalidSizeCap::NotAbove {
                    high: gib(8),
                    low: gib(8)
                }
            })
        );
        let mut transcript = bare(K::Transcript);
        transcript.warn_above = Some(caps(10, 20));
        assert_eq!(
            Holding::from_parts(transcript),
            Err(InvalidHolding::Cap {
                at: HoldingKeyPath::WarnAbove(SizeCapPart::High),
                error: InvalidSizeCap::NotAbove {
                    high: gib(10),
                    low: gib(20)
                }
            })
        );
    }

    #[test]
    fn a_root_is_not_empty() {
        assert!(HoldingRoot::new("").is_err());
        assert_eq!(HoldingRoot::new("/a").unwrap().to_string(), "/a");
    }

    #[test]
    fn a_set_of_facts_holds_each_kind_once_in_one_order() {
        let facts = FactSet::of(&[FactKind::Busy, FactKind::Size, FactKind::Busy]);
        assert_eq!(
            facts.iter().collect::<Vec<_>>(),
            [FactKind::Size, FactKind::Busy]
        );
        assert!(facts.contains(FactKind::Size));
        assert!(!facts.contains(FactKind::LastWritten));
    }
}
