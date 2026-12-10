//! A sweep: a program the user named for what belongs to no workspace, such as
//! a cache that every build system of the machine shares, or what lanectl
//! itself removes in such a directory, and whether it runs now (rules R-U7 to
//! R-U12 of the cleanup, decision DEC-12; requirement REQ-37, decision DEC-35).
//!
//! A workspace is cleaned under the hold of that workspace. A sweep has no
//! workspace to hold and what it removes can be in use by a build anywhere, so
//! it is the most disruptive kind of cleaning, and it runs only when nothing
//! builds on the machine and every known workspace could be held for it. The
//! one exception is the reaction to a critical shortage of disk
//! ([`Urgency::Critical`]): the space is needed more than the builds are safe,
//! so it runs while builds run, holds only the workspaces nothing uses and
//! leaves the ones in use alone.
//!
//! ```text
//!   settings [[cleanup.sweeps]] ──> ParsedSweep::parse(name, SweepAction, frees, blocked_by)
//!        SweepAction::Program { program, args }   a program that is started, and removes what it chooses
//!        SweepAction::Remove(RemovalSpec)         lanectl removes: `remove = [..]` (Entries, relative to `frees`)
//!                                                 or `empty = true` (Contents: all that is in `frees`)
//!        ──> Plain(Sweep { name, action, frees, blocked_by })
//!        └─> PerVolume(VolumeSweep)   `{volume}` in an argument of a Program:
//!               VolumeSweep::for_volume(volume) ──> Sweep, one per volume a
//!               container store of the ledger names
//!
//!   Sweep::decide(&SweepFacts) ──> SweepStep
//!        Skip(SweepSkip)      it does not run, and this is why (the first reason below that holds)
//!        Ask(SweepAsk)        the facts so far do not decide it: this is what is needed next
//!        Run(SweepLaunch)     it runs: Program(CommandLine) is started, Remove(RemovalPlan) is carried out
//!                             under a stored hold (the `sweep_removal` module)
//!
//!   the reasons, in order, and what is asked when none of the earlier ones holds:
//!        mode off                                         Skip(ModeOff)
//!        a directory under a root could not be read       Skip(DiscoveryIncomplete)
//!        scope over a volume:   volume not asked yet      Ask(Volume(the volume of the disk alert))
//!                               `frees` on another volume Skip(OtherVolume)
//!                               `frees` volume not known  Skip(VolumeUnknown)
//!        a sweep that removes only:
//!                               place not asked yet       Ask(Place)
//!                               PlaceProblem::of(place)   Skip(Unplaced(why))   (not there, not a plain directory,
//!                                                          overlapping a holding's root, a workspace lanectl knows or a
//!                                                          guarded directory, not known)
//!        the keeps:             not asked yet             Ask(Keeps)
//!                               KeepAnswer::whole         Skip(Kept(why))   (a keep is or holds `frees`,
//!                                                          one lies inside it, or one could not be told)
//!        the process lanectl runs as could not be read    Skip(OwnProcessUnreadable)  (it holds nothing)
//!        the workspaces:       not held yet              Ask(Hold(the process lanectl runs as, HoldScope))
//!                               (Routine: HoldScope::All, every known workspace;
//!                                Critical: HoldScope::Idle, those nothing uses)
//!                               refused                   Skip(InUse(why))    (never for HoldScope::Idle)
//!        Critical:                                        Run(launch)         (the builds are not looked at)
//!        builds anywhere, Routine only (looked at after the hold):
//!                               not looked at yet         Ask(Builds)
//!                               some run                  Skip(BuildsRunning(n))
//!                               not known                 Skip(BuildsUnknown(why it is not known))
//!                               none                      Run(launch)
//!
//!   the use case:  loop { match decide(facts) { Ask(a) => ask it, put the answer in the facts;
//!                                               Skip | Run => stop } }
//!   a sweep that ran or did not ──> SweepRun { name, action, result: SweepResult }
//!        SweepResult::{ Skipped(why) | WouldRun | Ran(ToolEnd) | Removed(RemovalEnd) }
//! ```
//!
//! # Invariants
//!
//! - [`Sweep::decide`] is the one place that decides whether a sweep runs, and
//!   in what order the reasons are looked at: the mode, whether the walk of the
//!   roots was complete, the volume, the place (a sweep that removes, so that
//!   a `frees` that is not there is unplaced and not kept), the keeps, the
//!   hold, the builds. A caller matches on the [`SweepStep`] it
//!   gives and never on a reason: it does not compare the mode, the volume, the
//!   keeps, the place, the hold, the builds or the [`Urgency`] itself.
//! - [`Urgency::Critical`] is read here and nowhere else in the cleanup: it
//!   changes which workspaces are held ([`HoldScope::Idle`], which a hold
//!   cannot refuse, and which leaves a workspace in use, a waiting one and one
//!   another hold has out of the hold) and drops the question of the builds, so
//!   `blocked_by` does not apply to it either. [`Urgency::Routine`] is what a
//!   sweep always did. What a critical sweep that removes may touch is
//!   unchanged: it is placed apart from every workspace and every other root
//!   before anything is held ([`PlaceProblem::of`]), and a sweep that is a
//!   program is its own promise, as ever.
//! - What is asked is what the reasons that came before did not already
//!   decide. A sweep that the mode, an unreadable root or the volume rules out
//!   never has its workspaces held and never has the process table looked at,
//!   because [`SweepFacts`] says what has not been asked yet
//!   ([`Fact::NotYet`]) and [`Sweep::decide`] answers [`SweepStep::Ask`] for the
//!   first thing that is needed, and only then. The hold is taken before the
//!   builds are looked at, so a build that starts between the two is seen, and
//!   jobs of the known workspaces already wait.
//! - A keep stops a sweep, whatever its urgency, when it is `frees` or holds
//!   it, when it lies inside `frees`, or when how it stands to `frees` could not
//!   be told ([`KeepAnswer::whole`]): a sweep acts on `frees` whole, so there is
//!   no going around a keep as the cleaning of a workspace does. A program
//!   removes what it chooses, so the keeps are asked of it as of a sweep that
//!   removes. The keeps are those in force, asked of `frees` the way a holding's
//!   root is asked, before anything is held.
//! - A mode that does not inspect ([`CleanMode::inspects`]) is
//!   [`SweepSkip::ModeOff`]; a dry run decides exactly as a real run does, on
//!   the same facts, and differs only in what the use case does with
//!   [`SweepStep::Run`] ([`CleanMode::removes`]).
//! - A volume is asked only for a scope over one (a disk alert): a manual
//!   cleaning has none, and the facts' volume is not read then, as for a
//!   workspace in [`plan`](super::plan). `frees` is used for nothing else: it
//!   says which volume the sweep frees space on, and where the program starts.
//! - Not knowing is not a go: a volume, a process or a hold that is not known
//!   is a reason not to run.
//! - A sweep's arguments and entries hold no marker of a tool's scope
//!   (`{workspace}`, `{place}`): a sweep is given no workspace, and the settings
//!   refuse one ([`InvalidSweep::Marker`]); `{volume}` is for the arguments of a
//!   program only. Its program is an absolute path, which the entry checks
//!   before it makes a [`ToolProgram`], as for a tool.
//! - [`ParsedSweep::parse`] is the one place a marker in a sweep's arguments or
//!   entries is judged (with one table of markers), and a [`Sweep`] has no other
//!   constructor than it and [`VolumeSweep::for_volume`]. A sweep with `{volume}`
//!   in an argument is a [`VolumeSweep`], which has no command and no
//!   [`Sweep::decide`]: what runs is the [`Sweep`] it makes for one volume, so a
//!   sweep that holds a marker is never started as written. Which holding may
//!   name which of the two is the ledger's
//!   ([`Ledger::new`](crate::domain::holding::Ledger::new)).
//! - What an entry may look like is [`SweepEntry::parse`] alone; whether the set
//!   of entries may stand (not none, none twice, none inside another) is
//!   [`RemovalSpec::entries`] alone; whether the entries are program, entries or
//!   `empty` is the settings'.
//! - A sweep that is a program is started as the program of a tool is, with the
//!   environment of the process that runs it, in its own process group, in the
//!   directory `frees`; what it removes is its own promise, which lanectl does
//!   not check. Whether it stops build daemons is up to whoever wrote it; a
//!   daemon does not stop it from running
//!   ([`builds_anywhere`](crate::domain::guard::builds_anywhere)).
//! - A sweep that removes is carried out by lanectl: only under a hold that was
//!   written to the store ([`RemovalPlan::confirm`] takes the
//!   [`AllHoldReceipt`](crate::domain::queue::AllHoldReceipt) of one), one
//!   entry at a time, and each entry only through the checks of the adapter that
//!   removes (no link on the way or at the top, nothing outside `frees` or on
//!   another volume, no directory so near the top that it would take a home).
//!   Where `frees` stands is asked before the hold ([`SweepAsk::Place`]) and a
//!   place with a problem is [`SweepSkip::Unplaced`], by the same question a
//!   work copy asks ([`PlaceProblem::of`]). Unlike a work copy, `frees` is also
//!   told apart from the workspaces lanectl knows (it may neither hold one nor
//!   lie inside one); the answer is the adapter's, an
//!   [`OverlapWith::Workspace`](crate::domain::holding::OverlapWith::Workspace).
//! - [`SweepSkip::is_recorded`] is the one place that decides which skips go to
//!   the record: a skip that every run repeats for as long as the settings
//!   stay as they are (a mode that is off) is in the report and is not
//!   recorded; the others are.
//! - [`SweepSkip::Stopped`] is not a result of [`Sweep::decide`]: it is what a
//!   sweep that was to run, and whose budget was over or whose cleaning was
//!   cancelled before the program could be started, is told as.
//!
//! # Errors
//!
//! [`InvalidSweep`] names what is wrong with the arguments or the entries of a
//! sweep written in the settings, and [`InvalidSweepEntry`] with one entry.

use core::fmt;

use thiserror::Error;

use super::{
    CleanMode, CleanScope, Discovery, HoldScope, KeepAnswer, KeptWhole, RemovalEnd, RemovalPlan,
    StopCause, ToolEnd, ToolProgram, ToolScope, Urgency, VolumeAnswer,
};
use crate::domain::guard::{BuildsAnywhere, Unsures};
use crate::domain::health::VolumeName;
use crate::domain::holding::{ContainerVolume, PlaceProblem, RootPlace};
use crate::domain::ids::{InvalidName, RecipeName, SweepName};
use crate::domain::job::CommandLine;
use crate::domain::names::named;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{AllHold, Cleaning, InUse};

/// The directory a sweep frees space on, as text: it says which volume the
/// sweep is for, and it is where the program starts. It is not empty. That it
/// is absolute is the entry's, and what it leads to is the adapter's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct SweepDir(String);

impl SweepDir {
    /// Wraps a directory written the same way every time (no trailing
    /// separator).
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when `raw` is empty.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty {
                kind: "directory a sweep frees space on",
            });
        }
        Ok(Self(raw))
    }

    /// The directory as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SweepDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a name written to be removed in the settings was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidSweepEntry {
    /// The entry is empty.
    #[error("must not be empty")]
    Empty,
    /// The entry starts with a separator: it is relative to the directory the
    /// sweep frees space on.
    #[error("must be relative to the directory the sweep frees space on, not absolute")]
    Absolute,
    /// A part of the entry is not a plain name: it is empty, `.`, `..`, or holds
    /// a NUL.
    #[error("{part:?} is not a plain name (no empty part, `.`, `..` or NUL)")]
    NotPlain {
        /// The part.
        part: String,
    },
}

/// One thing a sweep removes: a path relative to the directory the sweep frees
/// space on, of plain names only. [`SweepEntry::parse`] is the one place the
/// form of such a path is judged, for an entry written in the settings and for
/// a name that a listing found ([`SweepRemoval::listed`](super::SweepRemoval::listed)).
/// What the path leads to is the adapter's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct SweepEntry(String);

impl SweepEntry {
    /// An entry from text: not empty, not starting with `/`, every part a plain
    /// name (no empty part, `.` or `..`), and no NUL. A marker is not looked
    /// for: that is [`ParsedSweep::parse`]'s.
    ///
    /// # Errors
    ///
    /// [`InvalidSweepEntry`], naming what is wrong.
    pub fn parse(raw: &str) -> Result<Self, InvalidSweepEntry> {
        if raw.is_empty() {
            return Err(InvalidSweepEntry::Empty);
        }
        if raw.starts_with('/') {
            return Err(InvalidSweepEntry::Absolute);
        }
        for part in raw.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains('\0') {
                return Err(InvalidSweepEntry::NotPlain {
                    part: part.to_owned(),
                });
            }
        }
        Ok(Self(raw.to_owned()))
    }

    /// The path as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The parts of the path, in order.
    pub fn parts(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }
}

impl fmt::Display for SweepEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The entries of a sweep that removes named things: not none, none twice, and
/// none inside another. Only [`RemovalSpec::entries`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Entries(Vec<SweepEntry>);

impl Entries {
    /// The entries, in the order written.
    pub fn as_slice(&self) -> &[SweepEntry] {
        &self.0
    }

    /// The entries, given up, in the order written.
    pub(super) fn into_vec(self) -> Vec<SweepEntry> {
        self.0
    }
}

/// What a sweep that removes removes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum RemovalSpec {
    /// These entries, relative to the directory the sweep frees space on.
    Entries(Entries),
    /// Everything in that directory (`empty = true`), but not the directory
    /// itself.
    Contents,
}

impl RemovalSpec {
    /// The spec of named entries, the one place their set is judged: there is
    /// at least one, none is written twice, and none lies inside another
    /// (`a` and `a/b`).
    ///
    /// # Errors
    ///
    /// [`InvalidSweep::NoEntries`], [`InvalidSweep::Duplicate`] or
    /// [`InvalidSweep::Nested`].
    pub fn entries(entries: Vec<SweepEntry>) -> Result<Self, InvalidSweep> {
        if entries.is_empty() {
            return Err(InvalidSweep::NoEntries);
        }
        for (at, entry) in entries.iter().enumerate() {
            for other in entries.iter().skip(at + 1) {
                if other == entry {
                    return Err(InvalidSweep::Duplicate {
                        entry: entry.to_string(),
                    });
                }
                let (outer, inner) = if inside(entry, other) {
                    (other, entry)
                } else if inside(other, entry) {
                    (entry, other)
                } else {
                    continue;
                };
                return Err(InvalidSweep::Nested {
                    outer: outer.to_string(),
                    inner: inner.to_string(),
                });
            }
        }
        Ok(Self::Entries(Entries(entries)))
    }
}

/// Whether `inner` lies below `outer`, by parts.
fn inside(inner: &SweepEntry, outer: &SweepEntry) -> bool {
    let mut outer_parts = outer.parts();
    let mut inner_parts = inner.parts();
    loop {
        match (outer_parts.next(), inner_parts.next()) {
            (None, Some(_)) => return true,
            (Some(a), Some(b)) if a == b => {}
            _ => return false,
        }
    }
}

/// What a sweep does: starts a program, or removes itself.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum SweepAction {
    /// Starts this program with these arguments, in the directory it frees
    /// space on. What it removes is its own promise.
    Program {
        /// The program, an absolute path.
        program: ToolProgram,
        /// Its arguments, as written.
        args: Vec<String>,
    },
    /// Removes what the spec says, in the directory it frees space on, itself.
    Remove(RemovalSpec),
}

/// Why a sweep written in the settings was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidSweep {
    /// The arguments or the entries hold a marker: of a tool's scope, or of a
    /// volume where it has no place.
    #[error("must not hold {marker}: a sweep is given no directory, only what is written")]
    Marker {
        /// The marker that was found.
        marker: &'static str,
    },
    /// A sweep that removes names no entry.
    #[error("must name at least one entry (use `empty = true` to empty the directory)")]
    NoEntries,
    /// An entry is written twice.
    #[error("{entry}: is written twice")]
    Duplicate {
        /// The entry.
        entry: String,
    },
    /// An entry lies inside another, so one removal would take the other.
    #[error("{inner}: is inside {outer}, which is removed too")]
    Nested {
        /// The entry that holds the other.
        outer: String,
        /// The entry that lies inside.
        inner: String,
    },
}

/// The marker of a volume in the arguments of a sweep.
const VOLUME_MARKER: &str = "{volume}";

/// The marker in `text`, if there is one: the one table of the markers, those
/// of a tool's scope ([`ToolScope::ALL`]) first and then `{volume}`. The
/// arguments of a program and the entries of a removal are both looked at with
/// it.
fn marker_in(text: &str) -> Option<&'static str> {
    ToolScope::ALL
        .into_iter()
        .map(ToolScope::marker)
        .chain(std::iter::once(VOLUME_MARKER))
        .find(|marker| text.contains(marker))
}

/// What a sweep written in the settings is, once its action is read. This is
/// the one place a marker in a sweep's arguments or entries is judged.
///
/// A [`Sweep`] has no public constructor: it comes from [`ParsedSweep::parse`]
/// or from [`VolumeSweep::for_volume`], so a sweep whose arguments hold
/// `{workspace}` or `{place}` does not exist, and one that holds `{volume}` is
/// not a [`Sweep`] but a [`VolumeSweep`], which cannot be run as written.
///
/// A [`VolumeSweep`] cannot be given where a [`Sweep`] is taken:
///
/// ```compile_fail
/// use lanectl_core::domain::cleanup::{Sweep, VolumeSweep};
///
/// fn runs(_: &Sweep) {}
/// fn tries(per_volume: &VolumeSweep) {
///     runs(per_volume)
/// }
/// ```
///
/// A [`Sweep`] cannot be made outside this module, because its fields are
/// private and it has no public constructor:
///
/// ```compile_fail
/// use lanectl_core::domain::cleanup::{Sweep, SweepDir, ToolProgram};
/// use lanectl_core::domain::ids::SweepName;
///
/// let _ = Sweep {
///     name: SweepName::new("caches").unwrap(),
///     program: ToolProgram::new("/opt/bin/free").unwrap(),
///     args: Vec::new(),
///     frees: SweepDir::new("/").unwrap(),
///     blocked_by: Vec::new(),
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ParsedSweep {
    /// No marker: a sweep that runs as written.
    Plain(Sweep),
    /// `{volume}` in at least one argument: not runnable by itself. It runs
    /// only as the sweeps [`VolumeSweep::for_volume`] makes, one per volume a
    /// container store names.
    PerVolume(VolumeSweep),
}

impl ParsedSweep {
    /// Reads the action of a sweep. `blocked_by` are the recipes whose heavy
    /// processes stop it from running; none named means every recipe.
    ///
    /// A program's arguments and the entries of a removal are looked at with
    /// the one table of markers (`marker_in`): the markers of a tool's scope
    /// are refused in both; `{volume}` makes a program a [`VolumeSweep`] and is
    /// refused in an entry, which is no argument to be filled in for a volume.
    ///
    /// # Errors
    ///
    /// [`InvalidSweep::Marker`] when an argument holds `{workspace}` or
    /// `{place}`, or an entry holds a marker.
    pub fn parse(
        name: SweepName,
        action: SweepAction,
        frees: SweepDir,
        blocked_by: Vec<RecipeName>,
    ) -> Result<Self, InvalidSweep> {
        match action {
            SweepAction::Program { program, args } => {
                let markers: Vec<&'static str> =
                    args.iter().filter_map(|arg| marker_in(arg)).collect();
                if let Some(marker) = markers.iter().find(|marker| **marker != VOLUME_MARKER) {
                    return Err(InvalidSweep::Marker { marker });
                }
                if !markers.is_empty() {
                    return Ok(Self::PerVolume(VolumeSweep {
                        name,
                        program,
                        args,
                        frees,
                        blocked_by,
                    }));
                }
                Ok(Self::Plain(Sweep::assemble(
                    name,
                    SweepAction::Program { program, args },
                    frees,
                    blocked_by,
                )))
            }
            SweepAction::Remove(spec) => {
                let marker = match &spec {
                    RemovalSpec::Entries(entries) => entries
                        .as_slice()
                        .iter()
                        .find_map(|entry| marker_in(entry.as_str())),
                    RemovalSpec::Contents => None,
                };
                if let Some(marker) = marker {
                    return Err(InvalidSweep::Marker { marker });
                }
                Ok(Self::Plain(Sweep::assemble(
                    name,
                    SweepAction::Remove(spec),
                    frees,
                    blocked_by,
                )))
            }
        }
    }

    /// The name, unique among the sweeps.
    pub fn name(&self) -> &SweepName {
        match self {
            Self::Plain(sweep) => sweep.name(),
            Self::PerVolume(sweep) => sweep.name(),
        }
    }

    /// What it does, as written: for a sweep with `{volume}` in its arguments,
    /// with the marker in them.
    pub fn action(&self) -> SweepAction {
        match self {
            Self::Plain(sweep) => sweep.action().clone(),
            Self::PerVolume(sweep) => SweepAction::Program {
                program: sweep.program().clone(),
                args: sweep.args().to_vec(),
            },
        }
    }

    /// The directory the sweep frees space on, and starts in.
    pub fn frees(&self) -> &SweepDir {
        match self {
            Self::Plain(sweep) => sweep.frees(),
            Self::PerVolume(sweep) => sweep.frees(),
        }
    }

    /// The recipes whose heavy processes stop it; empty means every recipe.
    pub fn blocked_by(&self) -> &[RecipeName] {
        match self {
            Self::Plain(sweep) => sweep.blocked_by(),
            Self::PerVolume(sweep) => sweep.blocked_by(),
        }
    }
}

/// A sweep whose arguments hold `{volume}`. It has no command and no
/// [`decide`](Sweep::decide); the use case that runs a sweep takes a
/// [`Sweep`], so this cannot be run as written (see [`ParsedSweep`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct VolumeSweep {
    name: SweepName,
    program: ToolProgram,
    args: Vec<String>,
    frees: SweepDir,
    blocked_by: Vec<RecipeName>,
}

impl VolumeSweep {
    /// The name, unique among the sweeps.
    pub fn name(&self) -> &SweepName {
        &self.name
    }

    /// The program.
    pub fn program(&self) -> &ToolProgram {
        &self.program
    }

    /// The arguments, as written, with the marker in them.
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The directory the sweep frees space on, and starts in.
    pub fn frees(&self) -> &SweepDir {
        &self.frees
    }

    /// The recipes whose heavy processes stop it; empty means every recipe.
    pub fn blocked_by(&self) -> &[RecipeName] {
        &self.blocked_by
    }

    /// The sweep for one volume: the marker replaced by its name. Always a
    /// plain sweep, because a [`ContainerVolume`] holds no marker.
    pub fn for_volume(&self, volume: &ContainerVolume) -> Sweep {
        let args = self
            .args
            .iter()
            .map(|arg| arg.replace(VOLUME_MARKER, volume.as_str()))
            .collect();
        Sweep::assemble(
            self.name.clone(),
            SweepAction::Program {
                program: self.program.clone(),
                args,
            },
            self.frees.clone(),
            self.blocked_by.clone(),
        )
    }
}

/// What the user named for what belongs to no workspace: a program to start,
/// or what to remove in a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Sweep {
    name: SweepName,
    action: SweepAction,
    frees: SweepDir,
    blocked_by: Vec<RecipeName>,
}

impl Sweep {
    /// A sweep, from what [`ParsedSweep::parse`] or [`VolumeSweep::for_volume`]
    /// has already read. It is not public: those two are the only ways to make
    /// one.
    fn assemble(
        name: SweepName,
        action: SweepAction,
        frees: SweepDir,
        blocked_by: Vec<RecipeName>,
    ) -> Self {
        Self {
            name,
            action,
            frees,
            blocked_by,
        }
    }

    /// The name, unique among the sweeps.
    pub fn name(&self) -> &SweepName {
        &self.name
    }

    /// What it does.
    pub fn action(&self) -> &SweepAction {
        &self.action
    }

    /// The directory the sweep frees space on, and starts in.
    pub fn frees(&self) -> &SweepDir {
        &self.frees
    }

    /// The recipes whose heavy processes stop it; empty means every recipe.
    pub fn blocked_by(&self) -> &[RecipeName] {
        &self.blocked_by
    }

    /// What `decide` says runs: the program with its arguments, as a command
    /// to start, or the plan of what is removed.
    fn launch(&self) -> SweepLaunch {
        match &self.action {
            SweepAction::Program { program, args } => {
                SweepLaunch::Program(CommandLine::new(program.as_str().to_owned(), args.clone()))
            }
            SweepAction::Remove(spec) => {
                SweepLaunch::Remove(RemovalPlan::new(self.frees.clone(), spec.clone()))
            }
        }
    }

    /// Whether the sweep runs, from what is known so far (rule R-U10 and, for
    /// a disk alert, R-U12): the one decision, in the order the module doc
    /// gives.
    ///
    /// [`SweepStep::Ask`] says that what is known does not decide it yet and
    /// what is needed next; the caller puts the answer in the facts and asks
    /// again.
    pub fn decide(&self, facts: &SweepFacts<'_>) -> SweepStep {
        if !facts.mode.inspects() {
            return SweepStep::Skip(SweepSkip::ModeOff);
        }
        if !facts.discovery.unreadable.is_empty() {
            return SweepStep::Skip(SweepSkip::DiscoveryIncomplete);
        }
        if let Some(volume) = facts.scope.volume() {
            match &facts.volume {
                Fact::NotYet => return SweepStep::Ask(SweepAsk::Volume(volume.clone())),
                Fact::Known(VolumeAnswer::Same) => {}
                Fact::Known(VolumeAnswer::Other) => return SweepStep::Skip(SweepSkip::OtherVolume),
                Fact::Known(VolumeAnswer::Unknown) => {
                    return SweepStep::Skip(SweepSkip::VolumeUnknown);
                }
            }
        }
        // A sweep that removes itself is asked where `frees` stands, as a work
        // copy is, and before the keeps: a `frees` that is not there is
        // unplaced, not kept. A program is its own promise and is not asked.
        if let SweepAction::Remove(_) = &self.action {
            match &facts.place {
                Fact::NotYet => return SweepStep::Ask(SweepAsk::Place),
                Fact::Known(place) => {
                    if let Err(problem) = PlaceProblem::of(place.clone()) {
                        return SweepStep::Skip(SweepSkip::Unplaced(problem));
                    }
                }
            }
        }
        match &facts.keep {
            Fact::NotYet => return SweepStep::Ask(SweepAsk::Keeps),
            Fact::Known(answer) => {
                if let Some(why) = answer.whole() {
                    return SweepStep::Skip(SweepSkip::Kept(why));
                }
            }
        }
        match &facts.hold {
            Fact::NotYet => {
                let scope = match facts.urgency {
                    Urgency::Routine => HoldScope::All,
                    Urgency::Critical => HoldScope::Idle,
                };
                return match facts.holder {
                    Holder::Process(process) => SweepStep::Ask(SweepAsk::Hold(process, scope)),
                    Holder::Unreadable => SweepStep::Skip(SweepSkip::OwnProcessUnreadable),
                };
            }
            Fact::Known(AllHold::Refused(why)) => {
                return SweepStep::Skip(SweepSkip::InUse(*why));
            }
            Fact::Known(AllHold::AllHeld(_)) => {}
        }
        // A critical cleaning does not wait for the builds: the space is needed
        // more than they are safe, and what is in use was left out of the hold.
        // `blocked_by` is a question about builds, so it is not asked either.
        if facts.urgency == Urgency::Critical {
            return SweepStep::Run(self.launch());
        }
        match &facts.builds {
            Fact::NotYet => SweepStep::Ask(SweepAsk::Builds),
            Fact::Known(BuildsAnywhere::Running(count)) => {
                SweepStep::Skip(SweepSkip::BuildsRunning(*count))
            }
            Fact::Known(BuildsAnywhere::Unknown(unsures)) => {
                SweepStep::Skip(SweepSkip::BuildsUnknown(unsures.clone()))
            }
            Fact::Known(BuildsAnywhere::None) => SweepStep::Run(self.launch()),
        }
    }
}

/// Something that is known, or has not been asked yet because the reasons
/// before it did not decide.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Fact<T> {
    /// Not asked.
    NotYet,
    /// Asked, and this is what was found.
    Known(T),
}

/// The process lanectl runs as, which a hold needs: a hold is kept by a
/// process, and so is what the cleaning starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    /// It could be read: this is the process.
    Process(ProcessIdentity),
    /// It could not.
    Unreadable,
}

/// What is known about whether a sweep runs.
#[derive(Debug, Clone)]
pub struct SweepFacts<'a> {
    /// The mode of the run.
    pub mode: CleanMode,
    /// Which workspaces the run is for: over a volume, for a disk alert.
    pub scope: &'a CleanScope,
    /// What the walk of the roots found and could not read, as the run made
    /// it.
    pub discovery: &'a Discovery,
    /// The process a hold is kept by, if it could be read.
    pub holder: Holder,
    /// How pressing the run is: what a critical shortage of disk asked for is
    /// not stopped by the builds.
    pub urgency: Urgency,
    /// Whether `frees` is on the volume of the scope. Not read for a scope that
    /// has no volume.
    pub volume: Fact<VolumeAnswer>,
    /// What the keeps in force say of `frees`.
    pub keep: Fact<KeepAnswer>,
    /// Where `frees` stands, which only a sweep that removes asks.
    pub place: Fact<RootPlace>,
    /// What came of holding every known workspace.
    pub hold: Fact<AllHold>,
    /// Whether a build runs anywhere, looked at after the hold.
    pub builds: Fact<BuildsAnywhere>,
}

impl<'a> SweepFacts<'a> {
    /// The facts at the start: what the run itself knows, and nothing asked.
    pub fn at_start(
        mode: CleanMode,
        scope: &'a CleanScope,
        discovery: &'a Discovery,
        holder: Holder,
        urgency: Urgency,
    ) -> Self {
        Self {
            mode,
            scope,
            discovery,
            holder,
            urgency,
            volume: Fact::NotYet,
            keep: Fact::NotYet,
            place: Fact::NotYet,
            hold: Fact::NotYet,
            builds: Fact::NotYet,
        }
    }

    /// The holds taken so far: none until the hold was asked for, and none
    /// when it was refused or there was no workspace.
    pub fn holds(&self) -> &[Cleaning] {
        match &self.hold {
            Fact::NotYet => &[],
            Fact::Known(hold) => hold.holds(),
        }
    }

    /// The processes that hold the holds of this cleaning, which what the
    /// cleaning starts descends from: what runs below them is not a build the
    /// sweep waits for ([`builds_anywhere`](crate::domain::guard::builds_anywhere)).
    pub fn own_holders(&self) -> Vec<ProcessIdentity> {
        match self.holder {
            Holder::Process(process) => vec![process],
            Holder::Unreadable => Vec::new(),
        }
    }
}

/// What is needed next to decide whether a sweep runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SweepAsk {
    /// Whether the directory the sweep frees space on is on this volume (the
    /// one of the disk alert).
    Volume(VolumeName),
    /// What the keeps in force say of the directory the sweep frees space on.
    Keeps,
    /// Where the directory the sweep frees space on stands: a sweep that
    /// removes asks it.
    Place,
    /// To hold the workspaces of the scope (every known one, or those nothing
    /// uses), for this process.
    Hold(ProcessIdentity, HoldScope),
    /// To look at the process table, now that the workspaces are held, for
    /// whether a build runs anywhere.
    Builds,
}

/// What a sweep that runs does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SweepLaunch {
    /// Start this program, in the directory the sweep frees space on.
    Program(CommandLine),
    /// Remove what the plan says, itself, under the hold.
    Remove(RemovalPlan),
}

/// What [`Sweep::decide`] says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SweepStep {
    /// The sweep runs, this way.
    Run(SweepLaunch),
    /// It does not, for this reason.
    Skip(SweepSkip),
    /// It is not decided yet: this is needed next.
    Ask(SweepAsk),
}

/// Why a sweep did not run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum SweepSkip {
    /// Cleaning is turned off.
    ModeOff,
    /// A directory under a root could not be read, so the workspaces of the
    /// run are not all known, and with them what a sweep would take from
    /// under.
    DiscoveryIncomplete,
    /// A disk alert on a volume asked, and the sweep frees space on another.
    OtherVolume,
    /// A disk alert on a volume asked, and which volume the sweep frees space
    /// on could not be told.
    VolumeUnknown,
    /// A keep stands in the way of the directory it frees space on
    /// ([`KeepAnswer::whole`]).
    Kept(KeptWhole),
    /// A sweep that removes: the directory it frees space on is not a plain
    /// directory apart from every holding's root, every workspace lanectl
    /// knows and every guarded directory.
    Unplaced(PlaceProblem),
    /// The process lanectl runs as could not be read, so nothing could be held.
    OwnProcessUnreadable,
    /// Not every known workspace could be held: something in the queue uses
    /// one.
    InUse(InUse),
    /// This many builds run on the machine.
    BuildsRunning(usize),
    /// Whether a build runs could not be told, for these reasons (a process
    /// could not be read, or the processes could not be listed).
    BuildsUnknown(Unsures),
    /// The budget was over, or the cleaning was cancelled, before the program
    /// was started. Never a result of [`Sweep::decide`].
    Stopped(StopCause),
}

named! {
    /// The kinds of [`SweepSkip`], without what they carry. The name is the
    /// one the report, the record and the output give a reason.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum SweepSkipKind {
        /// [`SweepSkip::ModeOff`].
        ModeOff => "mode_off",
        /// [`SweepSkip::DiscoveryIncomplete`].
        DiscoveryIncomplete => "discovery_incomplete",
        /// [`SweepSkip::OtherVolume`].
        OtherVolume => "other_volume",
        /// [`SweepSkip::VolumeUnknown`].
        VolumeUnknown => "volume_unknown",
        /// [`SweepSkip::Kept`].
        Kept => "kept",
        /// [`SweepSkip::Unplaced`].
        Unplaced => "unplaced",
        /// [`SweepSkip::OwnProcessUnreadable`].
        OwnProcessUnreadable => "own_process_unreadable",
        /// [`SweepSkip::InUse`].
        InUse => "in_use",
        /// [`SweepSkip::BuildsRunning`].
        BuildsRunning => "builds_running",
        /// [`SweepSkip::BuildsUnknown`].
        BuildsUnknown => "builds_unknown",
        /// [`SweepSkip::Stopped`].
        Stopped => "stopped",
    }
}

impl SweepSkip {
    /// The kind, without what it carries.
    pub const fn kind(&self) -> SweepSkipKind {
        match self {
            Self::ModeOff => SweepSkipKind::ModeOff,
            Self::DiscoveryIncomplete => SweepSkipKind::DiscoveryIncomplete,
            Self::OtherVolume => SweepSkipKind::OtherVolume,
            Self::VolumeUnknown => SweepSkipKind::VolumeUnknown,
            Self::Kept(_) => SweepSkipKind::Kept,
            Self::Unplaced(_) => SweepSkipKind::Unplaced,
            Self::OwnProcessUnreadable => SweepSkipKind::OwnProcessUnreadable,
            Self::InUse(_) => SweepSkipKind::InUse,
            Self::BuildsRunning(_) => SweepSkipKind::BuildsRunning,
            Self::BuildsUnknown(_) => SweepSkipKind::BuildsUnknown,
            Self::Stopped(_) => SweepSkipKind::Stopped,
        }
    }

    /// Whether the daemon's record keeps this, as a
    /// [`SweepSkipped`](crate::domain::watch::WatchEvent::SweepSkipped) event.
    /// This is the one place that decides it; a use case filters by it and does
    /// not look at the reasons.
    ///
    /// A mode that is off is the same at every run for as long as the settings
    /// say so, so it is in the report and not in the record. Every other
    /// reason is something that happened to this run and that a person may
    /// want to look into, so it is recorded.
    pub const fn is_recorded(&self) -> bool {
        match self {
            Self::ModeOff => false,
            Self::DiscoveryIncomplete
            | Self::OtherVolume
            | Self::VolumeUnknown
            | Self::Kept(_)
            | Self::Unplaced(_)
            | Self::OwnProcessUnreadable
            | Self::InUse(_)
            | Self::BuildsRunning(_)
            | Self::BuildsUnknown(_)
            | Self::Stopped(_) => true,
        }
    }
}

/// What came of one sweep.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum SweepResult {
    /// It did not run, for this reason.
    Skipped(SweepSkip),
    /// It would run, and was not started: a dry run.
    WouldRun,
    /// Its program was started, and ended this way.
    Ran(ToolEnd),
    /// It removed what it names itself, and ended this way.
    Removed(RemovalEnd),
}

/// One sweep, for the report: what it is and what came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct SweepRun {
    /// The sweep's name.
    pub name: SweepName,
    /// What it does: the program with its arguments, or what it removes.
    pub action: SweepAction,
    /// What came of it.
    pub result: SweepResult,
}

impl SweepRun {
    /// What came of `sweep`.
    pub fn of(sweep: &Sweep, result: SweepResult) -> Self {
        Self {
            name: sweep.name().clone(),
            action: sweep.action().clone(),
            result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::cleanup::LeftTally;
    use crate::domain::cleanup::ScanDir;
    use crate::domain::cleanup::{Keep, KeepPath, KeepRef, KeepRefs};
    use crate::domain::guard::Unsure;
    use crate::domain::health::{Conditioned, DiskReaction, Reaction, ReactionOrder};
    use crate::domain::holding::OverlapWith;
    use crate::domain::ids::{HoldingName, WorkspaceKey};
    use crate::domain::queue::Queue;
    use crate::domain::testkit::{at, name, pid, queue_of, recipe_name};

    fn program_action(args: &[&str]) -> SweepAction {
        SweepAction::Program {
            program: ToolProgram::new("/opt/tools/bin/free-caches").unwrap(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        }
    }

    fn parse(args: &[&str], blocked_by: &[&str]) -> Result<ParsedSweep, InvalidSweep> {
        parse_action(program_action(args), blocked_by)
    }

    fn parse_action(action: SweepAction, blocked_by: &[&str]) -> Result<ParsedSweep, InvalidSweep> {
        ParsedSweep::parse(
            SweepName::new("caches").unwrap(),
            action,
            SweepDir::new("/work").unwrap(),
            blocked_by.iter().map(|raw| recipe_name(raw)).collect(),
        )
    }

    fn entry(raw: &str) -> SweepEntry {
        SweepEntry::parse(raw).unwrap()
    }

    fn entries(raws: &[&str]) -> Result<RemovalSpec, InvalidSweep> {
        RemovalSpec::entries(raws.iter().map(|raw| entry(raw)).collect())
    }

    fn sweep(blocked_by: &[&str]) -> Sweep {
        match parse(&["--all"], blocked_by).unwrap() {
            ParsedSweep::Plain(sweep) => sweep,
            other => panic!("a sweep without a marker is not plain: {other:?}"),
        }
    }

    /// A sweep that removes these entries, in `/work`.
    fn remover(raws: &[&str]) -> Sweep {
        let action = SweepAction::Remove(entries(raws).unwrap());
        match parse_action(action, &[]).unwrap() {
            ParsedSweep::Plain(sweep) => sweep,
            other => panic!("a sweep that removes is not plain: {other:?}"),
        }
    }

    /// A sweep that empties `/work`.
    fn emptier() -> Sweep {
        match parse_action(SweepAction::Remove(RemovalSpec::Contents), &[]).unwrap() {
            ParsedSweep::Plain(sweep) => sweep,
            other => panic!("a sweep that empties is not plain: {other:?}"),
        }
    }

    /// What `decide` says runs a program sweep.
    fn runs(args: &[&str]) -> SweepStep {
        SweepStep::Run(SweepLaunch::Program(CommandLine::new(
            "/opt/tools/bin/free-caches".to_owned(),
            args.iter().map(|arg| (*arg).to_owned()).collect(),
        )))
    }

    fn launch(sweep: &Sweep, facts: &SweepFacts<'_>) -> SweepLaunch {
        match sweep.decide(facts) {
            SweepStep::Run(launch) => launch,
            other => panic!("it does not run: {other:?}"),
        }
    }

    fn disk_scope() -> CleanScope {
        let order = ReactionOrder::Disk {
            alarm: crate::domain::testkit::disk_alarm(),
            volume: VolumeName::new("/").unwrap(),
            since: at(0),
            reactions: vec![Conditioned::always(DiskReaction::Clean)],
        };
        match order.reactions().into_iter().next().map(|step| step.what) {
            Some(Reaction::Clean(scope)) => scope,
            other => panic!("no cleaning in the order: {other:?}"),
        }
    }

    fn all_held() -> AllHold {
        let mut queue: Queue = queue_of(&[("local", &[("build", 1)])]);
        queue.hold_all(
            &[WorkspaceKey::new("/work/a").unwrap()],
            name("lanectl-clean"),
            pid(7, 1),
            at(1),
            at(100),
        )
    }

    /// The facts of a run over `scope` with this discovery, nothing asked but
    /// the keeps, none of which is near `frees`: the tests of the keeps set
    /// them themselves.
    fn start<'a>(
        mode: CleanMode,
        scope: &'a CleanScope,
        discovery: &'a Discovery,
    ) -> SweepFacts<'a> {
        let mut facts = SweepFacts::at_start(
            mode,
            scope,
            discovery,
            Holder::Process(pid(7, 1)),
            Urgency::Routine,
        );
        facts.keep = Fact::Known(KeepAnswer::NotCovered);
        facts
    }

    fn settings_keep(path: &str) -> KeepRef {
        KeepRef::Settings(KeepPath::new(path).unwrap())
    }

    /// Like [`start`], for a critical run.
    fn start_critical<'a>(
        mode: CleanMode,
        scope: &'a CleanScope,
        discovery: &'a Discovery,
    ) -> SweepFacts<'a> {
        let mut facts = SweepFacts::at_start(
            mode,
            scope,
            discovery,
            Holder::Process(pid(7, 1)),
            Urgency::Critical,
        );
        facts.keep = Fact::Known(KeepAnswer::NotCovered);
        facts
    }

    fn unreadable() -> Discovery {
        Discovery {
            found: Vec::new(),
            unreadable: vec![ScanDir::new("/work/secret").unwrap()],
            roots: super::super::WalkedRoots::NotWalked,
        }
    }

    #[test]
    fn a_sweep_is_given_no_workspace_or_place() {
        for marker in ["{workspace}", "{place}"] {
            let refused = parse(&["--dir", &format!("x{marker}")], &[]);
            assert_eq!(refused, Err(InvalidSweep::Marker { marker }));
        }
        assert!(SweepDir::new("").is_err());
        assert_eq!(SweepDir::new("/work").unwrap().to_string(), "/work");
    }

    #[test]
    fn arguments_without_a_marker_are_a_plain_sweep() {
        assert!(matches!(
            parse(&["--all"], &[]),
            Ok(ParsedSweep::Plain(sweep)) if *sweep.action() == program_action(&["--all"])
        ));
    }

    #[test]
    fn a_volume_marker_makes_a_sweep_that_runs_only_for_a_volume() {
        let parsed = parse(&["volume", "rm", "{volume}"], &["gradle"]).unwrap();
        let ParsedSweep::PerVolume(per_volume) = parsed.clone() else {
            panic!("a {{volume}} sweep is not per volume: {parsed:?}");
        };
        assert_eq!(
            parsed.action(),
            program_action(&["volume", "rm", "{volume}"])
        );
        assert_eq!(parsed.name(), per_volume.name());
        let volume = ContainerVolume::new("lanectl-verify-target").unwrap();
        let sweep = per_volume.for_volume(&volume);
        assert_eq!(sweep.name().as_str(), "caches");
        assert_eq!(
            *sweep.action(),
            program_action(&["volume", "rm", "lanectl-verify-target"])
        );
        assert_eq!(sweep.blocked_by(), [recipe_name("gradle")]);
        assert_eq!(sweep.frees().as_str(), "/work");
    }

    #[test]
    fn a_marker_inside_an_argument_is_replaced_where_it_stands() {
        let ParsedSweep::PerVolume(per_volume) = parse(&["--filter=name={volume}"], &[]).unwrap()
        else {
            panic!("not per volume");
        };
        let sweep = per_volume.for_volume(&ContainerVolume::new("a.b_c").unwrap());
        assert_eq!(*sweep.action(), program_action(&["--filter=name=a.b_c"]));
    }

    #[test]
    fn a_marker_of_a_tool_wins_over_a_volume_marker_in_the_arguments() {
        assert_eq!(
            parse(&["{volume}", "x{place}"], &[]),
            Err(InvalidSweep::Marker { marker: "{place}" })
        );
    }

    #[test]
    fn a_sweep_says_what_it_is_made_of_and_the_command_it_starts() {
        let sweep = sweep(&["gradle"]);
        assert_eq!(sweep.name().as_str(), "caches");
        assert_eq!(sweep.frees().as_str(), "/work");
        assert_eq!(sweep.blocked_by(), [recipe_name("gradle")]);
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        let mut facts = start(CleanMode::On, &scope, &discovery);
        facts.hold = Fact::Known(all_held());
        facts.builds = Fact::Known(BuildsAnywhere::None);
        assert_eq!(
            launch(&sweep, &facts),
            SweepLaunch::Program(CommandLine::new(
                "/opt/tools/bin/free-caches".to_owned(),
                vec!["--all".to_owned()]
            ))
        );
    }

    // ── what is written to be removed ────────────────────────────────────────

    #[test]
    fn an_entry_is_a_relative_path_of_plain_names() {
        for good in [
            "a",
            "8.12/transforms",
            "build-cache-1",
            "a/b/c",
            ".hidden",
            "a b",
        ] {
            assert_eq!(SweepEntry::parse(good).unwrap().as_str(), good, "{good}");
        }
        assert_eq!(SweepEntry::parse(""), Err(InvalidSweepEntry::Empty));
        assert_eq!(SweepEntry::parse("/etc"), Err(InvalidSweepEntry::Absolute));
        let bad_part = |raw: &str, part: &str| {
            assert_eq!(
                SweepEntry::parse(raw),
                Err(InvalidSweepEntry::NotPlain {
                    part: part.to_owned()
                }),
                "{raw:?}"
            );
        };
        bad_part("..", "..");
        bad_part("a/../b", "..");
        bad_part(".", ".");
        bad_part("a/./b", ".");
        bad_part("a//b", "");
        bad_part("a/", "");
        bad_part("a\0b", "a\0b");
        assert_eq!(SweepEntry::parse("a/b").unwrap().parts().count(), 2);
        assert_eq!(SweepEntry::parse("a/b").unwrap().to_string(), "a/b");
    }

    #[test]
    fn a_set_of_entries_is_not_empty_has_none_twice_and_none_inside_another() {
        assert_eq!(entries(&[]), Err(InvalidSweep::NoEntries));
        assert_eq!(
            entries(&["a", "b", "a"]),
            Err(InvalidSweep::Duplicate {
                entry: "a".to_owned()
            })
        );
        for (first, second) in [("a", "a/b"), ("a/b", "a")] {
            assert_eq!(
                entries(&[first, "z", second]),
                Err(InvalidSweep::Nested {
                    outer: "a".to_owned(),
                    inner: "a/b".to_owned()
                }),
                "{first} {second}"
            );
        }
        assert!(
            entries(&["a/b", "a/c", "ab"]).is_ok(),
            "siblings, and a longer name"
        );
        let Ok(RemovalSpec::Entries(kept)) = entries(&["b", "a"]) else {
            panic!("not entries");
        };
        assert_eq!(
            kept.as_slice()
                .iter()
                .map(SweepEntry::as_str)
                .collect::<Vec<_>>(),
            ["b", "a"],
            "in the order written"
        );
    }

    #[test]
    fn a_marker_in_an_entry_is_refused_by_the_one_table_of_markers() {
        for marker in ["{workspace}", "{place}", "{volume}"] {
            let action = SweepAction::Remove(entries(&["a", &format!("b/{marker}")]).unwrap());
            assert_eq!(
                parse_action(action, &[]),
                Err(InvalidSweep::Marker { marker }),
                "{marker}"
            );
        }
        let plain = SweepAction::Remove(entries(&["a/b"]).unwrap());
        assert!(matches!(
            parse_action(plain, &[]),
            Ok(ParsedSweep::Plain(_))
        ));
        assert!(matches!(
            parse_action(SweepAction::Remove(RemovalSpec::Contents), &[]),
            Ok(ParsedSweep::Plain(_))
        ));
    }

    #[test]
    fn the_action_of_a_parsed_sweep_is_what_was_written() {
        let removes = SweepAction::Remove(entries(&["a"]).unwrap());
        assert_eq!(
            parse_action(removes.clone(), &[]).unwrap().action(),
            removes
        );
        assert_eq!(
            parse(&["--all"], &[]).unwrap().action(),
            program_action(&["--all"])
        );
    }

    #[test]
    fn a_mode_that_does_not_inspect_is_the_first_reason_and_nothing_is_asked() {
        let (scope, discovery) = (disk_scope(), unreadable());
        let mut facts = start(CleanMode::Off, &scope, &discovery);
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::ModeOff)
        );
        facts.hold = Fact::Known(AllHold::Refused(InUse::Leased));
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::ModeOff)
        );
    }

    #[test]
    fn a_root_that_could_not_be_read_stops_it_before_a_volume_or_a_hold_is_asked() {
        let (scope, discovery) = (disk_scope(), unreadable());
        for mode in [CleanMode::DryRun, CleanMode::On] {
            let facts = start(mode, &scope, &discovery);
            assert_eq!(
                sweep(&[]).decide(&facts),
                SweepStep::Skip(SweepSkip::DiscoveryIncomplete),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn under_a_scope_over_a_volume_it_is_asked_which_volume_and_only_the_same_one_goes_on() {
        let (scope, discovery) = (disk_scope(), Discovery::default());
        let mut facts = start(CleanMode::On, &scope, &discovery);
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Ask(SweepAsk::Volume(VolumeName::new("/").unwrap()))
        );
        facts.volume = Fact::Known(VolumeAnswer::Other);
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::OtherVolume)
        );
        facts.volume = Fact::Known(VolumeAnswer::Unknown);
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::VolumeUnknown)
        );
        facts.volume = Fact::Known(VolumeAnswer::Same);
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Ask(SweepAsk::Hold(pid(7, 1), HoldScope::All))
        );
    }

    #[test]
    fn a_scope_over_every_workspace_does_not_ask_the_volume_and_does_not_read_one() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        let mut facts = start(CleanMode::On, &scope, &discovery);
        let hold = SweepStep::Ask(SweepAsk::Hold(pid(7, 1), HoldScope::All));
        assert_eq!(sweep(&[]).decide(&facts), hold);
        facts.volume = Fact::Known(VolumeAnswer::Other);
        assert_eq!(
            sweep(&[]).decide(&facts),
            hold,
            "an answer nobody needed is not read"
        );
    }

    #[test]
    fn nothing_is_held_when_the_process_a_hold_is_kept_by_could_not_be_read() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        for mode in [CleanMode::DryRun, CleanMode::On] {
            for urgency in [Urgency::Routine, Urgency::Critical] {
                let mut facts =
                    SweepFacts::at_start(mode, &scope, &discovery, Holder::Unreadable, urgency);
                facts.keep = Fact::Known(KeepAnswer::NotCovered);
                assert_eq!(
                    sweep(&[]).decide(&facts),
                    SweepStep::Skip(SweepSkip::OwnProcessUnreadable),
                    "{mode:?} {urgency:?}"
                );
            }
        }
    }

    #[test]
    fn a_hold_that_was_refused_is_the_reason_and_the_builds_are_not_looked_at() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        for why in [InUse::Leased, InUse::Waiting, InUse::AlreadyHeld] {
            let mut facts = start(CleanMode::On, &scope, &discovery);
            facts.hold = Fact::Known(AllHold::Refused(why));
            assert_eq!(
                sweep(&[]).decide(&facts),
                SweepStep::Skip(SweepSkip::InUse(why))
            );
            assert!(facts.holds().is_empty());
        }
    }

    #[test]
    fn after_the_hold_the_builds_are_asked_and_decide_whether_it_runs() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        let mut facts = start(CleanMode::On, &scope, &discovery);
        assert!(facts.holds().is_empty());
        facts.hold = Fact::Known(all_held());
        assert_eq!(facts.holds().len(), 1);
        assert_eq!(sweep(&[]).decide(&facts), SweepStep::Ask(SweepAsk::Builds));
        let cases = [
            (BuildsAnywhere::None, runs(&["--all"])),
            (
                BuildsAnywhere::Running(2),
                SweepStep::Skip(SweepSkip::BuildsRunning(2)),
            ),
            (
                BuildsAnywhere::unlisted(),
                SweepStep::Skip(SweepSkip::BuildsUnknown(
                    Unsures::of(vec![Unsure::Listing]).unwrap(),
                )),
            ),
        ];
        for (builds, expected) in cases {
            facts.builds = Fact::Known(builds.clone());
            assert_eq!(sweep(&[]).decide(&facts), expected, "{builds:?}");
        }
    }

    #[test]
    fn with_no_workspace_to_hold_it_counts_as_held_and_the_builds_still_decide() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        let mut facts = start(CleanMode::DryRun, &scope, &discovery);
        facts.hold = Fact::Known(AllHold::AllHeld(Vec::new()));
        facts.builds = Fact::Known(BuildsAnywhere::None);
        assert_eq!(sweep(&[]).decide(&facts), runs(&["--all"]));
    }

    #[test]
    fn the_reasons_are_given_in_the_order_of_the_module_doc() {
        let (scope, discovery, readable) = (disk_scope(), unreadable(), Discovery::default());
        // Everything is against it: the first reason is the one given.
        let mut facts = start(CleanMode::On, &scope, &discovery);
        facts.volume = Fact::Known(VolumeAnswer::Other);
        facts.hold = Fact::Known(AllHold::Refused(InUse::Waiting));
        facts.builds = Fact::Known(BuildsAnywhere::Running(3));
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::DiscoveryIncomplete)
        );
        facts.discovery = &readable;
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::OtherVolume)
        );
        facts.volume = Fact::Known(VolumeAnswer::Same);
        facts.keep = Fact::Known(KeepAnswer::Covers(settings_keep("/cache")));
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::Kept(KeptWhole::Covers(settings_keep("/cache"))))
        );
        facts.keep = Fact::Known(KeepAnswer::NotCovered);
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::InUse(InUse::Waiting))
        );
        facts.hold = Fact::Known(all_held());
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::BuildsRunning(3))
        );
    }

    #[test]
    fn what_is_asked_for_is_asked_once_in_the_order_volume_keeps_hold_builds() {
        let (scope, discovery) = (disk_scope(), Discovery::default());
        let sweep = sweep(&[]);
        let mut facts = start(CleanMode::On, &scope, &discovery);
        facts.keep = Fact::NotYet;
        let mut asked = Vec::new();
        let step = loop {
            match sweep.decide(&facts) {
                SweepStep::Ask(ask) => {
                    match &ask {
                        SweepAsk::Volume(_) => facts.volume = Fact::Known(VolumeAnswer::Same),
                        SweepAsk::Keeps => facts.keep = Fact::Known(KeepAnswer::NotCovered),
                        SweepAsk::Place => facts.place = Fact::Known(RootPlace::Plain),
                        SweepAsk::Hold(..) => facts.hold = Fact::Known(all_held()),
                        SweepAsk::Builds => facts.builds = Fact::Known(BuildsAnywhere::None),
                    }
                    asked.push(ask);
                }
                done => break done,
            }
        };
        assert_eq!(step, runs(&["--all"]));
        assert_eq!(
            asked,
            [
                SweepAsk::Volume(VolumeName::new("/").unwrap()),
                SweepAsk::Keeps,
                SweepAsk::Hold(pid(7, 1), HoldScope::All),
                SweepAsk::Builds
            ],
            "a program is not asked where it stands"
        );
    }

    #[test]
    fn a_keep_that_is_holds_or_lies_inside_frees_or_cannot_be_told_stops_every_sweep() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        let inner = Keep::Settings {
            path: KeepPath::new("/cache/keep").unwrap(),
        };
        let cases = [
            (
                KeepAnswer::Covers(settings_keep("/cache")),
                Some(KeptWhole::Covers(settings_keep("/cache"))),
            ),
            (
                KeepAnswer::Unknown(settings_keep("/gone")),
                Some(KeptWhole::Unknown(settings_keep("/gone"))),
            ),
            (
                KeepAnswer::Inside(vec![inner]),
                Some(KeptWhole::Inside(KeepRefs::one(settings_keep(
                    "/cache/keep",
                )))),
            ),
            (KeepAnswer::NotCovered, None),
        ];
        for (answer, kept) in cases {
            for (sweep, critical) in [
                (sweep(&[]), false),
                (remover(&["a"]), false),
                (sweep(&[]), true),
                (remover(&["a"]), true),
            ] {
                let mut facts = if critical {
                    start_critical(CleanMode::On, &scope, &discovery)
                } else {
                    start(CleanMode::On, &scope, &discovery)
                };
                facts.place = Fact::Known(RootPlace::Plain);
                facts.keep = Fact::Known(answer.clone());
                let step = sweep.decide(&facts);
                match &kept {
                    Some(why) => assert_eq!(
                        step,
                        SweepStep::Skip(SweepSkip::Kept(why.clone())),
                        "{answer:?} critical {critical}"
                    ),
                    None => assert!(
                        matches!(step, SweepStep::Ask(SweepAsk::Hold(..))),
                        "{answer:?} critical {critical}: {step:?}"
                    ),
                }
            }
        }
    }

    #[test]
    fn a_critical_run_holds_only_what_is_idle_and_does_not_ask_the_builds() {
        let (scope, discovery) = (disk_scope(), Discovery::default());
        // `blocked_by` names a recipe: it is a question about builds, and a
        // critical run asks none.
        let sweep = sweep(&["gradle"]);
        let mut facts = start_critical(CleanMode::On, &scope, &discovery);
        facts.keep = Fact::NotYet;
        let mut asked = Vec::new();
        let step = loop {
            match sweep.decide(&facts) {
                SweepStep::Ask(ask) => {
                    match &ask {
                        SweepAsk::Volume(_) => facts.volume = Fact::Known(VolumeAnswer::Same),
                        SweepAsk::Keeps => facts.keep = Fact::Known(KeepAnswer::NotCovered),
                        SweepAsk::Place => facts.place = Fact::Known(RootPlace::Plain),
                        SweepAsk::Hold(..) => facts.hold = Fact::Known(all_held()),
                        SweepAsk::Builds => facts.builds = Fact::Known(BuildsAnywhere::None),
                    }
                    asked.push(ask);
                }
                done => break done,
            }
        };
        assert_eq!(step, runs(&["--all"]));
        assert_eq!(
            asked,
            [
                SweepAsk::Volume(VolumeName::new("/").unwrap()),
                SweepAsk::Keeps,
                SweepAsk::Hold(pid(7, 1), HoldScope::Idle),
            ],
            "the builds are never asked"
        );
    }

    #[test]
    fn a_critical_run_goes_on_whatever_the_builds_are_and_a_routine_one_does_not() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        for builds in [
            BuildsAnywhere::Running(3),
            BuildsAnywhere::unlisted(),
            BuildsAnywhere::None,
        ] {
            let mut critical = start_critical(CleanMode::On, &scope, &discovery);
            critical.hold = Fact::Known(all_held());
            critical.builds = Fact::Known(builds.clone());
            assert_eq!(sweep(&["gradle"]).decide(&critical), runs(&["--all"]));
            let mut routine = start(CleanMode::On, &scope, &discovery);
            routine.hold = Fact::Known(all_held());
            routine.builds = Fact::Known(builds.clone());
            assert_eq!(
                sweep(&["gradle"]).decide(&routine) == runs(&["--all"]),
                builds == BuildsAnywhere::None,
                "{builds:?}"
            );
        }
    }

    #[test]
    fn a_critical_run_is_still_stopped_by_the_reasons_before_the_hold() {
        let (scope, discovery) = (disk_scope(), unreadable());
        let facts = start_critical(CleanMode::Off, &scope, &discovery);
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::ModeOff)
        );
        let facts = start_critical(CleanMode::On, &scope, &discovery);
        assert_eq!(
            sweep(&[]).decide(&facts),
            SweepStep::Skip(SweepSkip::DiscoveryIncomplete)
        );
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        let mut facts = start_critical(CleanMode::On, &scope, &discovery);
        facts.place = Fact::Known(RootPlace::Missing);
        assert_eq!(
            remover(&["a"]).decide(&facts),
            SweepStep::Skip(SweepSkip::Unplaced(PlaceProblem::Missing)),
            "the place of a sweep that removes is checked before anything is held"
        );
    }

    #[test]
    fn a_sweep_that_removes_is_asked_where_it_stands_after_the_volume_and_before_the_hold() {
        let (scope, discovery) = (disk_scope(), Discovery::default());
        let sweep = remover(&["a"]);
        let mut facts = start(CleanMode::On, &scope, &discovery);
        facts.keep = Fact::NotYet;
        let mut asked = Vec::new();
        let step = loop {
            match sweep.decide(&facts) {
                SweepStep::Ask(ask) => {
                    match &ask {
                        SweepAsk::Volume(_) => facts.volume = Fact::Known(VolumeAnswer::Same),
                        SweepAsk::Keeps => facts.keep = Fact::Known(KeepAnswer::NotCovered),
                        SweepAsk::Place => facts.place = Fact::Known(RootPlace::Plain),
                        SweepAsk::Hold(..) => facts.hold = Fact::Known(all_held()),
                        SweepAsk::Builds => facts.builds = Fact::Known(BuildsAnywhere::None),
                    }
                    asked.push(ask);
                }
                done => break done,
            }
        };
        assert_eq!(
            asked,
            [
                SweepAsk::Volume(VolumeName::new("/").unwrap()),
                SweepAsk::Place,
                SweepAsk::Keeps,
                SweepAsk::Hold(pid(7, 1), HoldScope::All),
                SweepAsk::Builds
            ],
            "a sweep that removes is asked where it stands before the keeps"
        );
        assert!(
            matches!(step, SweepStep::Run(SweepLaunch::Remove(_))),
            "{step:?}"
        );
    }

    #[test]
    fn a_sweep_that_removes_and_whose_frees_is_missing_is_unplaced_and_not_kept() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        for sweep in [remover(&["a"]), emptier()] {
            let mut facts = start(CleanMode::On, &scope, &discovery);
            facts.place = Fact::Known(RootPlace::Missing);
            // What the keeps say of a directory that is not there: its path
            // could not be read.
            facts.keep = Fact::Known(KeepAnswer::Unknown(settings_keep("/work")));
            assert_eq!(
                sweep.decide(&facts),
                SweepStep::Skip(SweepSkip::Unplaced(PlaceProblem::Missing))
            );
            facts.keep = Fact::NotYet;
            assert_eq!(
                sweep.decide(&facts),
                SweepStep::Skip(SweepSkip::Unplaced(PlaceProblem::Missing)),
                "the keeps are not asked of what is not there"
            );
        }
    }

    #[test]
    fn a_place_that_is_not_plain_skips_a_sweep_that_removes_before_anything_is_held() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        let guarded = OverlapWith::Holding(HoldingName::new("copy").unwrap());
        let cases = [
            (RootPlace::Missing, PlaceProblem::Missing),
            (RootPlace::NotPlainDir, PlaceProblem::NotPlainDir),
            (
                RootPlace::Overlaps(guarded.clone()),
                PlaceProblem::Overlaps(guarded),
            ),
            (RootPlace::Unknown, PlaceProblem::Unknown),
        ];
        for (place, problem) in cases {
            for sweep in [remover(&["a"]), emptier()] {
                let mut facts = start(CleanMode::On, &scope, &discovery);
                facts.place = Fact::Known(place.clone());
                assert_eq!(
                    sweep.decide(&facts),
                    SweepStep::Skip(SweepSkip::Unplaced(problem.clone())),
                    "{place:?}"
                );
                assert!(facts.holds().is_empty());
            }
        }
        // The volume and an incomplete discovery come before the place; a
        // program sweep does not look at it at all.
        let mut facts = start(CleanMode::On, &scope, &discovery);
        facts.place = Fact::Known(RootPlace::Missing);
        facts.hold = Fact::Known(all_held());
        facts.builds = Fact::Known(BuildsAnywhere::None);
        assert_eq!(sweep(&[]).decide(&facts), runs(&["--all"]));
        let blind = unreadable();
        facts.discovery = &blind;
        assert_eq!(
            remover(&["a"]).decide(&facts),
            SweepStep::Skip(SweepSkip::DiscoveryIncomplete)
        );
        let off = start(CleanMode::Off, &scope, &discovery);
        assert_eq!(
            remover(&["a"]).decide(&off),
            SweepStep::Skip(SweepSkip::ModeOff)
        );
    }

    #[test]
    fn a_sweep_that_removes_runs_as_the_plan_of_what_it_frees_and_what_it_names() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        let mut facts = start(CleanMode::On, &scope, &discovery);
        facts.place = Fact::Known(RootPlace::Plain);
        facts.hold = Fact::Known(all_held());
        facts.builds = Fact::Known(BuildsAnywhere::None);
        let SweepLaunch::Remove(plan) = launch(&remover(&["a", "b/c"]), &facts) else {
            panic!("not a plan to remove");
        };
        assert_eq!(plan.frees().as_str(), "/work");
        let RemovalSpec::Entries(entries) = plan.spec() else {
            panic!("not entries");
        };
        assert_eq!(
            entries
                .as_slice()
                .iter()
                .map(SweepEntry::as_str)
                .collect::<Vec<_>>(),
            ["a", "b/c"]
        );
        let SweepLaunch::Remove(plan) = launch(&emptier(), &facts) else {
            panic!("not a plan to remove");
        };
        assert_eq!(*plan.spec(), RemovalSpec::Contents);
    }

    #[test]
    fn only_a_mode_that_is_off_is_left_out_of_the_record_and_every_kind_has_one_name() {
        let skips = [
            (SweepSkip::ModeOff, false),
            (SweepSkip::DiscoveryIncomplete, true),
            (SweepSkip::OtherVolume, true),
            (SweepSkip::VolumeUnknown, true),
            (
                SweepSkip::Kept(KeptWhole::Covers(settings_keep("/k"))),
                true,
            ),
            (SweepSkip::Unplaced(PlaceProblem::Missing), true),
            (SweepSkip::OwnProcessUnreadable, true),
            (SweepSkip::InUse(InUse::Leased), true),
            (SweepSkip::BuildsRunning(1), true),
            (
                SweepSkip::BuildsUnknown(Unsures::of(vec![Unsure::Listing]).unwrap()),
                true,
            ),
            (SweepSkip::Stopped(StopCause::Budget), true),
        ];
        assert_eq!(skips.len(), SweepSkipKind::ALL.len());
        let mut names = Vec::new();
        for ((skip, recorded), kind) in skips.iter().zip(SweepSkipKind::ALL) {
            assert_eq!(skip.is_recorded(), *recorded, "{skip:?}");
            assert_eq!(skip.kind(), kind, "{skip:?}");
            assert_eq!(SweepSkipKind::from_name(kind.name()), Some(kind));
            names.push(kind.name());
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), SweepSkipKind::ALL.len());
        assert_eq!(SweepSkipKind::from_name("tired"), None);
    }

    #[test]
    fn the_process_a_cleaning_runs_as_is_the_only_holder_whose_descendants_are_its_own() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        let known = start(CleanMode::On, &scope, &discovery);
        assert_eq!(known.own_holders(), [pid(7, 1)]);
        let blind = SweepFacts::at_start(
            CleanMode::On,
            &scope,
            &discovery,
            Holder::Unreadable,
            Urgency::Routine,
        );
        assert!(blind.own_holders().is_empty());
    }

    #[test]
    fn a_report_of_a_sweep_has_what_it_is_and_what_came_of_it() {
        let run = SweepRun::of(&sweep(&[]), SweepResult::Ran(ToolEnd::Exited(0)));
        assert_eq!(run.name.as_str(), "caches");
        assert_eq!(run.action, program_action(&["--all"]));
        assert_eq!(run.result, SweepResult::Ran(ToolEnd::Exited(0)));
        let run = SweepRun::of(
            &remover(&["a"]),
            SweepResult::Removed(RemovalEnd::Done {
                removed: 1,
                absent: 0,
                left: LeftTally::default(),
                kept_mounts: 0,
            }),
        );
        assert!(matches!(run.action, SweepAction::Remove(_)));
    }
}
