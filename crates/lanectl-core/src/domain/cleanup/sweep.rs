//! A sweep: a program the user named for what belongs to no workspace, such as
//! a cache that every build system of the machine shares, and whether it runs
//! now (rules R-U7 to R-U12 of the cleanup, decision DEC-12).
//!
//! A workspace is cleaned under the hold of that workspace. A sweep has no
//! workspace to hold and what it removes can be in use by a build anywhere, so
//! it is the most disruptive kind of cleaning, and it runs only when nothing
//! builds on the machine and every known workspace could be held for it.
//!
//! ```text
//!   settings [[cleanup.sweeps]] ──> ParsedSweep::parse ──> Plain(Sweep { name, program, args, frees, blocked_by })
//!                                                     └──> PerVolume(VolumeSweep)   `{volume}` in an argument:
//!                                                            VolumeSweep::for_volume(volume) ──> Sweep, one per volume a
//!                                                            container store of the ledger names
//!
//!   Sweep::decide(&SweepFacts) ──> SweepStep
//!        Skip(SweepSkip)      it does not run, and this is why (the first reason below that holds)
//!        Ask(SweepAsk)        the facts so far do not decide it: this is what is needed next
//!        Run                  it runs
//!
//!   the reasons, in order, and what is asked when none of the earlier ones holds:
//!        mode off                                         Skip(ModeOff)
//!        a directory under a root could not be read       Skip(DiscoveryIncomplete)
//!        scope over a volume:   volume not asked yet      Ask(Volume(the volume of the disk alert))
//!                               `frees` on another volume Skip(OtherVolume)
//!                               `frees` volume not known  Skip(VolumeUnknown)
//!        the process lanectl runs as could not be read    Skip(OwnProcessUnreadable)  (it holds nothing)
//!        every known workspace: not held yet              Ask(Hold(the process lanectl runs as))
//!                               refused                   Skip(InUse(why))
//!        builds anywhere (looked at after the hold):
//!                               not looked at yet         Ask(Builds)
//!                               some run                  Skip(BuildsRunning(n))
//!                               not known                 Skip(BuildsUnknown(why it is not known))
//!                               none                      Run
//!
//!   the use case:  loop { match decide(facts) { Ask(a) => ask it, put the answer in the facts;
//!                                               Skip | Run => stop } }
//!   a sweep that ran or did not ──> SweepRun { name, program, args, result: SweepResult }
//! ```
//!
//! # Invariants
//!
//! - [`Sweep::decide`] is the one place that decides whether a sweep runs, and
//!   in what order the reasons are looked at: the mode, whether the walk of the
//!   roots was complete, the volume, the hold, the builds. A caller matches on
//!   the [`SweepStep`] it gives and never on a reason: it does not compare the
//!   mode, the volume, the hold or the builds itself.
//! - What is asked is what the reasons that came before did not already
//!   decide. A sweep that the mode, an unreadable root or the volume rules out
//!   never has its workspaces held and never has the process table looked at,
//!   because [`SweepFacts`] says what has not been asked yet
//!   ([`Fact::NotYet`]) and [`Sweep::decide`] answers [`SweepStep::Ask`] for the
//!   first thing that is needed, and only then. The hold is taken before the
//!   builds are looked at, so a build that starts between the two is seen, and
//!   jobs of the known workspaces already wait.
//! - A keep does not stop a sweep: a sweep touches no workspace, so nothing in
//!   the facts is about keeps.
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
//! - A sweep's arguments hold no marker of a tool's scope (`{workspace}`,
//!   `{place}`): a sweep is given no workspace, and the settings refuse one
//!   ([`InvalidSweep::Marker`]). Its program is an absolute path, which the
//!   entry checks before it makes a [`ToolProgram`], as for a tool.
//! - [`ParsedSweep::parse`] is the one place a marker in a sweep's arguments is
//!   judged, and a [`Sweep`] has no other constructor than it and
//!   [`VolumeSweep::for_volume`]. A sweep with `{volume}` in an argument is a
//!   [`VolumeSweep`], which has no command and no [`Sweep::decide`]: what runs
//!   is the [`Sweep`] it makes for one volume, so a sweep that holds a marker
//!   is never started as written. Which holding may name which of the two is the
//!   ledger's ([`Ledger::new`](crate::domain::holding::Ledger::new)).
//! - A sweep is started as the program of a tool is, with the environment of
//!   the process that runs it, in its own process group, in the directory
//!   `frees`; what it removes is its own promise, which lanectl does not check.
//!   Whether it stops build daemons is up to whoever wrote it; a daemon does not
//!   stop it from running ([`builds_anywhere`](crate::domain::guard::builds_anywhere)).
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
//! [`InvalidSweep`] names what is wrong with the arguments of a sweep written
//! in the settings.

use core::fmt;

use thiserror::Error;

use super::{
    CleanMode, CleanScope, Discovery, StopCause, ToolEnd, ToolProgram, ToolScope, VolumeAnswer,
};
use crate::domain::guard::{BuildsAnywhere, Unsures};
use crate::domain::health::VolumeName;
use crate::domain::holding::ContainerVolume;
use crate::domain::ids::{InvalidName, RecipeName, SweepName};
use crate::domain::job::CommandLine;
use crate::domain::names::named;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{AllHold, Cleaning, InUse};

/// The directory a sweep frees space on, as text: it says which volume the
/// sweep is for, and it is where the program starts. It is not empty. That it
/// is absolute is the entry's, and what it leads to is the adapter's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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

/// Why a sweep written in the settings was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidSweep {
    /// The arguments hold the marker of a tool's scope.
    #[error(
        "the arguments must not hold {marker}: a sweep is given no directory, only the arguments written"
    )]
    Marker {
        /// The marker that was found.
        marker: &'static str,
    },
}

/// The marker of a volume in the arguments of a sweep.
const VOLUME_MARKER: &str = "{volume}";

/// What a sweep written in the settings is, once its arguments are read. This
/// is the one place a marker in a sweep's arguments is judged.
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
pub enum ParsedSweep {
    /// No marker: a sweep that runs as written.
    Plain(Sweep),
    /// `{volume}` in at least one argument: not runnable by itself. It runs
    /// only as the sweeps [`VolumeSweep::for_volume`] makes, one per volume a
    /// container store names.
    PerVolume(VolumeSweep),
}

impl ParsedSweep {
    /// Reads the arguments of a sweep. `blocked_by` are the recipes whose
    /// heavy processes stop it from running; none named means every recipe.
    ///
    /// # Errors
    ///
    /// [`InvalidSweep::Marker`] when an argument holds `{workspace}` or
    /// `{place}`, the markers of a tool's scope.
    pub fn parse(
        name: SweepName,
        program: ToolProgram,
        args: Vec<String>,
        frees: SweepDir,
        blocked_by: Vec<RecipeName>,
    ) -> Result<Self, InvalidSweep> {
        for scope in ToolScope::ALL {
            if args.iter().any(|arg| arg.contains(scope.marker())) {
                return Err(InvalidSweep::Marker {
                    marker: scope.marker(),
                });
            }
        }
        if args.iter().any(|arg| arg.contains(VOLUME_MARKER)) {
            return Ok(Self::PerVolume(VolumeSweep {
                name,
                program,
                args,
                frees,
                blocked_by,
            }));
        }
        Ok(Self::Plain(Sweep::assemble(
            name, program, args, frees, blocked_by,
        )))
    }

    /// The name, unique among the sweeps.
    pub fn name(&self) -> &SweepName {
        match self {
            Self::Plain(sweep) => sweep.name(),
            Self::PerVolume(sweep) => sweep.name(),
        }
    }

    /// The program.
    pub fn program(&self) -> &ToolProgram {
        match self {
            Self::Plain(sweep) => sweep.program(),
            Self::PerVolume(sweep) => sweep.program(),
        }
    }

    /// The arguments, as written.
    pub fn args(&self) -> &[String] {
        match self {
            Self::Plain(sweep) => sweep.args(),
            Self::PerVolume(sweep) => sweep.args(),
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
            self.program.clone(),
            args,
            self.frees.clone(),
            self.blocked_by.clone(),
        )
    }
}

/// A program the user named for what belongs to no workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sweep {
    name: SweepName,
    program: ToolProgram,
    args: Vec<String>,
    frees: SweepDir,
    blocked_by: Vec<RecipeName>,
}

impl Sweep {
    /// A sweep, from what [`ParsedSweep::parse`] or [`VolumeSweep::for_volume`]
    /// has already read. It is not public: those two are the only ways to make
    /// one.
    fn assemble(
        name: SweepName,
        program: ToolProgram,
        args: Vec<String>,
        frees: SweepDir,
        blocked_by: Vec<RecipeName>,
    ) -> Self {
        Self {
            name,
            program,
            args,
            frees,
            blocked_by,
        }
    }

    /// The name, unique among the sweeps.
    pub fn name(&self) -> &SweepName {
        &self.name
    }

    /// The program.
    pub fn program(&self) -> &ToolProgram {
        &self.program
    }

    /// The arguments, as written.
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

    /// The program with its arguments, as a command to start.
    pub fn command(&self) -> CommandLine {
        CommandLine::new(self.program.as_str().to_owned(), self.args.clone())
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
        match &facts.hold {
            Fact::NotYet => {
                return match facts.holder {
                    Holder::Process(process) => SweepStep::Ask(SweepAsk::Hold(process)),
                    Holder::Unreadable => SweepStep::Skip(SweepSkip::OwnProcessUnreadable),
                };
            }
            Fact::Known(AllHold::Refused(why)) => {
                return SweepStep::Skip(SweepSkip::InUse(*why));
            }
            Fact::Known(AllHold::AllHeld(_)) => {}
        }
        match &facts.builds {
            Fact::NotYet => SweepStep::Ask(SweepAsk::Builds),
            Fact::Known(BuildsAnywhere::Running(count)) => {
                SweepStep::Skip(SweepSkip::BuildsRunning(*count))
            }
            Fact::Known(BuildsAnywhere::Unknown(unsures)) => {
                SweepStep::Skip(SweepSkip::BuildsUnknown(unsures.clone()))
            }
            Fact::Known(BuildsAnywhere::None) => SweepStep::Run,
        }
    }
}

/// Something that is known, or has not been asked yet because the reasons
/// before it did not decide.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// Whether `frees` is on the volume of the scope. Not read for a scope that
    /// has no volume.
    pub volume: Fact<VolumeAnswer>,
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
    ) -> Self {
        Self {
            mode,
            scope,
            discovery,
            holder,
            volume: Fact::NotYet,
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
    /// To hold every known workspace, for this process.
    Hold(ProcessIdentity),
    /// To look at the process table, now that the workspaces are held, for
    /// whether a build runs anywhere.
    Builds,
}

/// What [`Sweep::decide`] says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SweepStep {
    /// The sweep runs.
    Run,
    /// It does not, for this reason.
    Skip(SweepSkip),
    /// It is not decided yet: this is needed next.
    Ask(SweepAsk),
}

/// Why a sweep did not run.
#[derive(Debug, Clone, PartialEq, Eq)]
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
pub enum SweepResult {
    /// It did not run, for this reason.
    Skipped(SweepSkip),
    /// It would run, and was not started: a dry run.
    WouldRun,
    /// It was started, and ended this way.
    Ran(ToolEnd),
}

/// One sweep, for the report: what it is and what came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepRun {
    /// The sweep's name.
    pub name: SweepName,
    /// The program.
    pub program: ToolProgram,
    /// Its arguments.
    pub args: Vec<String>,
    /// What came of it.
    pub result: SweepResult,
}

impl SweepRun {
    /// What came of `sweep`.
    pub fn of(sweep: &Sweep, result: SweepResult) -> Self {
        Self {
            name: sweep.name().clone(),
            program: sweep.program().clone(),
            args: sweep.args().to_vec(),
            result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::cleanup::ScanDir;
    use crate::domain::guard::Unsure;
    use crate::domain::health::{Conditioned, DiskReaction, Reaction, ReactionOrder};
    use crate::domain::ids::WorkspaceKey;
    use crate::domain::queue::Queue;
    use crate::domain::testkit::{at, name, pid, queue_of, recipe_name};

    fn parse(args: &[&str], blocked_by: &[&str]) -> Result<ParsedSweep, InvalidSweep> {
        ParsedSweep::parse(
            SweepName::new("caches").unwrap(),
            ToolProgram::new("/opt/tools/bin/free-caches").unwrap(),
            args.iter().map(|arg| (*arg).to_owned()).collect(),
            SweepDir::new("/work").unwrap(),
            blocked_by.iter().map(|raw| recipe_name(raw)).collect(),
        )
    }

    fn sweep(blocked_by: &[&str]) -> Sweep {
        match parse(&["--all"], blocked_by).unwrap() {
            ParsedSweep::Plain(sweep) => sweep,
            other => panic!("a sweep without a marker is not plain: {other:?}"),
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

    /// The facts of a run over `scope` with this discovery, nothing asked.
    fn start<'a>(
        mode: CleanMode,
        scope: &'a CleanScope,
        discovery: &'a Discovery,
    ) -> SweepFacts<'a> {
        SweepFacts::at_start(mode, scope, discovery, Holder::Process(pid(7, 1)))
    }

    fn unreadable() -> Discovery {
        Discovery {
            found: Vec::new(),
            unreadable: vec![ScanDir::new("/work/secret").unwrap()],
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
            Ok(ParsedSweep::Plain(sweep)) if sweep.args() == ["--all"]
        ));
    }

    #[test]
    fn a_volume_marker_makes_a_sweep_that_runs_only_for_a_volume() {
        let parsed = parse(&["volume", "rm", "{volume}"], &["gradle"]).unwrap();
        let ParsedSweep::PerVolume(per_volume) = parsed.clone() else {
            panic!("a {{volume}} sweep is not per volume: {parsed:?}");
        };
        assert_eq!(parsed.args(), ["volume", "rm", "{volume}"]);
        assert_eq!(parsed.name(), per_volume.name());
        let volume = ContainerVolume::new("lanectl-verify-target").unwrap();
        let sweep = per_volume.for_volume(&volume);
        assert_eq!(sweep.name().as_str(), "caches");
        assert_eq!(
            sweep.command().args(),
            ["volume", "rm", "lanectl-verify-target"]
        );
        assert!(sweep.args().iter().all(|arg| !arg.contains("{volume}")));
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
        assert_eq!(sweep.args(), ["--filter=name=a.b_c"]);
    }

    #[test]
    fn a_sweep_says_what_it_is_made_of_and_the_command_it_starts() {
        let sweep = sweep(&["gradle"]);
        assert_eq!(sweep.name().as_str(), "caches");
        assert_eq!(sweep.frees().as_str(), "/work");
        assert_eq!(sweep.blocked_by(), [recipe_name("gradle")]);
        let command = sweep.command();
        assert_eq!(command.program(), "/opt/tools/bin/free-caches");
        assert_eq!(command.args(), ["--all"]);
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
            SweepStep::Ask(SweepAsk::Hold(pid(7, 1)))
        );
    }

    #[test]
    fn a_scope_over_every_workspace_does_not_ask_the_volume_and_does_not_read_one() {
        let (scope, discovery) = (CleanScope::All, Discovery::default());
        let mut facts = start(CleanMode::On, &scope, &discovery);
        let hold = SweepStep::Ask(SweepAsk::Hold(pid(7, 1)));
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
            let facts = SweepFacts::at_start(mode, &scope, &discovery, Holder::Unreadable);
            assert_eq!(
                sweep(&[]).decide(&facts),
                SweepStep::Skip(SweepSkip::OwnProcessUnreadable),
                "{mode:?}"
            );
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
            (BuildsAnywhere::None, SweepStep::Run),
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
        assert_eq!(sweep(&[]).decide(&facts), SweepStep::Run);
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
    fn what_is_asked_for_is_asked_once_in_the_order_volume_hold_builds() {
        let (scope, discovery) = (disk_scope(), Discovery::default());
        let sweep = sweep(&[]);
        let mut facts = start(CleanMode::On, &scope, &discovery);
        let mut asked = Vec::new();
        let step = loop {
            match sweep.decide(&facts) {
                SweepStep::Ask(ask) => {
                    match &ask {
                        SweepAsk::Volume(_) => facts.volume = Fact::Known(VolumeAnswer::Same),
                        SweepAsk::Hold(_) => facts.hold = Fact::Known(all_held()),
                        SweepAsk::Builds => facts.builds = Fact::Known(BuildsAnywhere::None),
                    }
                    asked.push(ask);
                }
                done => break done,
            }
        };
        assert_eq!(step, SweepStep::Run);
        assert_eq!(
            asked,
            [
                SweepAsk::Volume(VolumeName::new("/").unwrap()),
                SweepAsk::Hold(pid(7, 1)),
                SweepAsk::Builds
            ]
        );
    }

    #[test]
    fn only_a_mode_that_is_off_is_left_out_of_the_record_and_every_kind_has_one_name() {
        let skips = [
            (SweepSkip::ModeOff, false),
            (SweepSkip::DiscoveryIncomplete, true),
            (SweepSkip::OtherVolume, true),
            (SweepSkip::VolumeUnknown, true),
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
        let blind = SweepFacts::at_start(CleanMode::On, &scope, &discovery, Holder::Unreadable);
        assert!(blind.own_holders().is_empty());
    }

    #[test]
    fn a_report_of_a_sweep_has_what_it_is_and_what_came_of_it() {
        let run = SweepRun::of(&sweep(&[]), SweepResult::Ran(ToolEnd::Exited(0)));
        assert_eq!(run.name.as_str(), "caches");
        assert_eq!(run.program.as_str(), "/opt/tools/bin/free-caches");
        assert_eq!(run.args, ["--all"]);
        assert_eq!(run.result, SweepResult::Ran(ToolEnd::Exited(0)));
    }
}
