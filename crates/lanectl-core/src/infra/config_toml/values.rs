//! Turning the text and numbers of a layer into the typed values of
//! [`PartialSettings`](crate::app::settings::PartialSettings), with the key
//! each came from.
//!
//! ```text
//!   raw value + key ──name / kind / guard_mode / stop_scope / pattern / size / command / whole_seconds / fractional_seconds / seconds_text──> value | ValueError { key }
//! ```
//!
//! # Invariants
//!
//! - A length is rounded to the microsecond and must be finite, not negative
//!   and at most about 285 years; a zero is passed on, because refusing it is
//!   the layering's check.
//! - A size is a whole number of bytes, or a whole number and a unit of
//!   [`Bytes`]; a fraction, another unit or a number past what a `u64` holds
//!   is refused naming the key, and the refusal lists the units from the same
//!   table. Whether two limits fit each other is the layering's check.
//! - A limit of the memory rule is a size as above, or a whole number from 0
//!   to 100 followed by `%` ([`amount`]); the refusal names both forms. No
//!   other limit takes a `%`.
//! - A pattern of a group of processes is made of `program`, `any_arg` and
//!   `no_arg` alone ([`group_pattern`]).
//! - The owner of a work copy is `job`, or `session:` and a name
//!   ([`work_owner`]); a kind of holding is one of the names of the domain's
//!   table, which the refusal lists. A volume is checked by the domain's own
//!   rule ([`container_volume`]).
//! - A command is the words of `argv`: the first is the program. An empty
//!   `argv` or none is refused naming the key.
//! - A time of day is `HH:MM` and then `Z`, `+HH:MM` or `-HH:MM`, each number
//!   of two digits ([`time_of_day`]); a text of another shape is refused
//!   naming the key, and so is a number out of range (the domain's check).
//! - The address of the daemon's server is read by the domain's
//!   [`ListenAddr::parse`] ([`listen_addr`]); a refusal names the key and
//!   carries the domain's reason.
//!
//! # Errors
//!
//! `ValueError` names the key and what is wrong; the callers put it in a
//! [`ConfigReadError::Parse`](super::ConfigReadError::Parse) with the origin.

use thiserror::Error;

use crate::app::settings::key::{StepEntry, StepField};
use crate::domain::cleanup::{
    ArtifactRule, CleanMode, InvalidArtifactRule, OutputClock, ToolScope, UnknownOutputClock,
};
use crate::domain::guard::{GuardMode, InvalidPattern, ProcessPattern, StopScope};
use crate::domain::health::{
    Amount, Bytes, DiskName, DoKind, DoPlace, GroupName, InvalidDiskName, InvalidDo,
    InvalidGroupName, InvalidScheduleName, InvalidTimeOfDay, Percent, ProjectWithoutWorktrees,
    RefusedStep, ScheduleName, TimeOfDay, When,
};
use crate::domain::history::LogKind;
use crate::domain::holding::{
    ContainerVolume, HoldingKind, HoldingPart, InvalidContainerVolume, ReclaimWhenPart,
    SizeCapPart, WorkOwner,
};
use crate::domain::ids::{InvalidName, OwnerName, PushName};
use crate::domain::lane::LaneKind;
use crate::domain::listen::{ListenAddr, ListenAddrError};
use crate::domain::names::listed;
use crate::domain::queue::HoldLimit;
use crate::domain::time::Span;
use crate::domain::worktree::{BranchName, InvalidBranchName, InvalidProjectName, ProjectName};

/// Why one value has the wrong shape. Names the key, as `config show` does.
#[derive(Debug, Error)]
#[error("{key}: {problem}")]
pub(super) struct ValueError {
    pub(super) key: String,
    #[source]
    pub(super) problem: Problem,
}

/// What is wrong with a value.
#[derive(Debug, Error)]
pub(super) enum Problem {
    #[error("not a valid name")]
    Name(#[source] InvalidName),
    #[error("{0:?} is not a lane kind")]
    Kind(String),
    #[error("{0:?} is not a length of time in seconds")]
    Seconds(String),
    #[error("{0:?} is not a limit: write a number of seconds, or \"none\"")]
    HoldLimit(String),
    #[error("{0:?} is not a priority from -128 to 127")]
    Priority(String),
    #[error("the value is not valid UTF-8")]
    NotUnicode,
    #[error("{text:?} is not a guard mode; the modes are {modes}")]
    GuardMode { text: String, modes: String },
    #[error("{text:?} is not a stop scope; the scopes are {scopes}")]
    StopScope { text: String, scopes: String },
    #[error("not a valid process pattern")]
    Pattern(#[source] InvalidPattern),
    #[error(
        "{text:?} is not a size; write a whole number of bytes, or a whole number with one of \
         the units {units}"
    )]
    Size { text: String, units: String },
    #[error("{text:?} is not something {}", not_here_what(.place))]
    NotHere { text: String, place: DoPlace },
    #[error("{text:?} is not a condition for a reaction; the ones are {names}")]
    When { text: String, names: String },
    #[error("cleaning takes no argv: write `{{ do = \"clean\" }}`")]
    CleanWithArgv,
    #[error("a command needs a program: argv must name at least one word")]
    EmptyArgv,
    #[error("the command is missing its argv")]
    NoArgv,
    #[error("{text:?} is not a cleanup mode; the modes are {modes}")]
    CleanMode { text: String, modes: String },
    #[error("not a valid rule for build output")]
    Artifact(#[source] InvalidArtifactRule),
    #[error("not a valid output clock")]
    OutputClock(#[source] UnknownOutputClock),
    #[error("{text:?} is not a scope for a tool; the scopes are {scopes}")]
    ToolScope { text: String, scopes: String },
    #[error("a tool needs {0}")]
    ToolMissing(&'static str),
    #[error("`artifacts` is another name for `clean.dirs`: write the directory rules once")]
    DirsTwice,
    #[error("a target needs a directory in `under` and a `tool`")]
    TargetMissing,
    #[error("a sweep needs {0}")]
    SweepMissing(&'static str),
    #[error("not a valid schedule name")]
    ScheduleName(#[source] InvalidScheduleName),
    #[error("not a valid disk name")]
    DiskName(#[source] InvalidDiskName),
    #[error("not a valid process group name")]
    GroupName(#[source] InvalidGroupName),
    #[error(
        "{text:?} is not a size or a share; write a size (a whole number of bytes, or a whole \
         number with one of the units {units}), or a share of the total (a whole number from 0 \
         to 100 followed by %, such as \"15%\")"
    )]
    Amount { text: String, units: String },
    #[error("a schedule needs {0}")]
    ScheduleMissing(&'static str),
    #[error("a schedule runs every so many seconds (`every`) or at a time of day (`at`), not both")]
    ScheduleCadenceTwice,
    #[error(
        "{0:?} is not a time of day with its offset from UTC; write HH:MM and then Z, +HH:MM or \
         -HH:MM, such as \"03:00+09:00\""
    )]
    TimeOfDayShape(String),
    #[error("not a valid time of day")]
    TimeOfDay(#[source] InvalidTimeOfDay),
    #[error("not a valid project name")]
    ProjectName(#[source] InvalidProjectName),
    #[error("not a valid ref name for a branch")]
    BranchName(#[source] InvalidBranchName),
    #[error("a removal of worktrees takes no argv: write `{{ do = \"worktrees\" }}`")]
    WorktreesWithArgv,
    #[error("a census takes no argv: write `{{ do = \"census\" }}`")]
    CensusWithArgv,
    #[error(transparent)]
    ProjectWithoutWorktrees(ProjectWithoutWorktrees),
    #[error("a push rule needs {0}")]
    PushMissing(&'static str),
    #[error("{0:?} is not a kind of event")]
    PushKind(String),
    #[error("a holding needs `{0}`")]
    HoldingMissing(&'static str),
    #[error("{text:?} is not a kind of holding; the kinds are {kinds}")]
    HoldingKind { text: String, kinds: String },
    #[error("{0:?} is not an owner; write \"job\", or \"session:\" and the name of the session")]
    WorkOwner(String),
    #[error("not a valid name of a session")]
    WorkOwnerName(#[source] InvalidName),
    #[error("not a valid name of a volume")]
    Volume(#[source] InvalidContainerVolume),
    #[error("a size cap needs a `{0}` mark")]
    CapMissing(&'static str),
    #[error("write one of {forms}, and not both")]
    WhenForms { forms: String },
    #[error("the census needs this key")]
    CensusMissing,
    #[error(transparent)]
    Listen(ListenAddrError),
}

impl Problem {
    pub(super) fn at(self, key: impl Into<String>) -> ValueError {
        ValueError {
            key: key.into(),
            problem: self,
        }
    }
}

/// A checked name, or the error naming `key`.
pub(super) fn name<T>(
    key: impl Into<String>,
    raw: &str,
    make: impl FnOnce(String) -> Result<T, InvalidName>,
) -> Result<T, ValueError> {
    make(raw.to_owned()).map_err(|error| Problem::Name(error).at(key))
}

/// The guard mode a setting names. The refusal lists the modes from the
/// domain's own table.
pub(super) fn guard_mode(key: impl Into<String>, raw: &str) -> Result<GuardMode, ValueError> {
    GuardMode::from_name(raw).ok_or_else(|| {
        Problem::GuardMode {
            text: raw.to_owned(),
            modes: GuardMode::names_text(),
        }
        .at(key)
    })
}

/// The stop scope a setting names. The refusal lists the scopes from the
/// domain's own table.
pub(super) fn stop_scope(key: impl Into<String>, raw: &str) -> Result<StopScope, ValueError> {
    StopScope::from_name(raw).ok_or_else(|| {
        Problem::StopScope {
            text: raw.to_owned(),
            scopes: StopScope::names_text(),
        }
        .at(key)
    })
}

/// The lists a pattern is written with, as the file gives them.
pub(super) struct PatternWords {
    pub(super) program: Vec<String>,
    pub(super) any_arg: Vec<String>,
    pub(super) no_arg: Vec<String>,
    pub(super) lead: Vec<String>,
    pub(super) script: Vec<String>,
}

/// The lists a pattern of a group of processes is written with. It has no
/// `lead` and no `script`: those read the first word of the arguments, which
/// needs the options of a recipe that take a value, and a group has none.
pub(super) struct GroupPatternWords {
    pub(super) program: Vec<String>,
    pub(super) any_arg: Vec<String>,
    pub(super) no_arg: Vec<String>,
}

/// A process pattern of a group from its lists.
pub(super) fn group_pattern(
    key: impl Into<String>,
    words: GroupPatternWords,
) -> Result<ProcessPattern, ValueError> {
    ProcessPattern::new(words.program, words.any_arg, words.no_arg)
        .map_err(|error| Problem::Pattern(error).at(key))
}

/// A process pattern from its lists.
pub(super) fn pattern(
    key: impl Into<String>,
    words: PatternWords,
) -> Result<ProcessPattern, ValueError> {
    ProcessPattern::new(words.program, words.any_arg, words.no_arg)
        .and_then(|built| built.with_lead(words.lead, words.script))
        .map_err(|error| Problem::Pattern(error).at(key))
}

/// An amount of data: a whole number of bytes, or a whole number with one of
/// the units [`Bytes::unit_names`] lists (binary, as [`Bytes::unit_text`]
/// writes it). Space between the number and the unit is allowed. This only
/// splits the text; which units there are and what each is worth is
/// [`Bytes::of_unit`]'s.
pub(super) fn size(key: impl Into<String>, raw: &str) -> Result<Bytes, ValueError> {
    let text = raw.trim();
    let (digits, unit) = text.split_at(
        text.find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len()),
    );
    digits
        .parse::<u64>()
        .ok()
        .and_then(|count| Bytes::of_unit(count, unit.trim()))
        .ok_or_else(|| {
            Problem::Size {
                text: raw.to_owned(),
                units: Bytes::unit_names().collect::<Vec<_>>().join(", "),
            }
            .at(key)
        })
}

/// A limit that is a size or a share of the total: a size as [`size`] reads
/// it, or a whole number from 0 to 100 followed by `%` (space between them is
/// allowed). Only the memory rule takes a share, so only it calls this; the
/// other limits are read by [`size`], which refuses a `%`. The refusal names
/// both forms.
pub(super) fn amount(key: impl Into<String>, raw: &str) -> Result<Amount, ValueError> {
    let key = key.into();
    let refusal = || {
        Problem::Amount {
            text: raw.to_owned(),
            units: Bytes::unit_names().collect::<Vec<_>>().join(", "),
        }
        .at(key.clone())
    };
    let text = raw.trim();
    let Some(number) = text.strip_suffix('%') else {
        return size(key.clone(), raw)
            .map(Amount::from)
            .map_err(|_| refusal());
    };
    let number = number.trim();
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refusal());
    }
    number
        .parse::<u8>()
        .map_err(|_| refusal())
        .and_then(|value| Percent::new(value).map_err(|_| refusal()))
        .map(Amount::from)
}

/// The error for the words of an `argv` that do not fit the kind the entry
/// wrote as its `do` (the domain's rule: a command needs words, the first being
/// the program, and a cleaning takes none). `key` is the key of the `argv` of
/// the entry.
pub(super) fn invalid_do(key: &str, error: InvalidDo) -> ValueError {
    let problem = match error {
        InvalidDo::CommandWithoutArgv => Problem::NoArgv,
        InvalidDo::CommandWithEmptyArgv => Problem::EmptyArgv,
        InvalidDo::CleanWithArgv => Problem::CleanWithArgv,
        InvalidDo::WorktreesWithArgv => Problem::WorktreesWithArgv,
        InvalidDo::CensusWithArgv => Problem::CensusWithArgv,
    };
    problem.at(key)
}

/// The error for a step of a schedule that the domain refused: each part of
/// the entry is told at its own key.
pub(super) fn refused_step(at: StepEntry, error: RefusedStep) -> ValueError {
    match error {
        RefusedStep::Project(error) => {
            Problem::ProjectWithoutWorktrees(error).at(at.field(StepField::Project))
        }
        RefusedStep::Words(error) => invalid_do(&at.field(StepField::Argv), error),
        RefusedStep::ProjectName(error) => {
            Problem::ProjectName(error).at(at.field(StepField::Project))
        }
    }
}

/// The error for an entry whose `do` is not something `place` does; `key` is
/// the key of the `do`.
pub(super) fn not_here(key: String, place: DoPlace, text: &str) -> ValueError {
    Problem::NotHere {
        text: text.to_owned(),
        place,
    }
    .at(key)
}

/// The rest of the message of [`Problem::NotHere`]: the phrase for the place,
/// and the kinds it allows, from the place itself.
fn not_here_what(place: &DoPlace) -> String {
    let phrase = match place {
        DoPlace::ResourceAlert => "to do on an alert",
        DoPlace::DiskAlert => "to do on an alert of the disk",
        DoPlace::ScheduleStep => "a schedule does",
    };
    let names: Vec<&'static str> = place.admitted().into_iter().map(DoKind::name).collect();
    let lead = if names.len() == 1 {
        "the only one is"
    } else {
        "the ones are"
    };
    format!("{phrase}; {lead} {}", listed(&names))
}

/// The `when` of an entry: `always` or `quiet`. `key` is the key of the
/// `when`.
pub(super) fn when(key: String, raw: &str) -> Result<When, ValueError> {
    When::from_name(raw).ok_or_else(|| {
        Problem::When {
            text: raw.to_owned(),
            names: When::names_text(),
        }
        .at(key)
    })
}

/// The cleanup mode a setting names.
pub(super) fn clean_mode(key: impl Into<String>, raw: &str) -> Result<CleanMode, ValueError> {
    CleanMode::from_name(raw).ok_or_else(|| {
        Problem::CleanMode {
            text: raw.to_owned(),
            modes: listed(&CleanMode::NAMES),
        }
        .at(key)
    })
}

/// The output clock a setting names. The refusal lists the clocks from the
/// domain's own table.
pub(super) fn output_clock(key: impl Into<String>, raw: &str) -> Result<OutputClock, ValueError> {
    OutputClock::parse(raw).map_err(|error| Problem::OutputClock(error).at(key))
}

/// The scope of a tool a setting names. The refusal lists the scopes from the
/// domain's own table.
pub(super) fn tool_scope(key: impl Into<String>, raw: &str) -> Result<ToolScope, ValueError> {
    ToolScope::from_name(raw).ok_or_else(|| {
        Problem::ToolScope {
            text: raw.to_owned(),
            scopes: ToolScope::names_text(),
        }
        .at(key)
    })
}

/// The error for a tool that lacks a field (`what` is "a `program`" and the
/// like).
pub(super) fn tool_missing(key: impl Into<String>, what: &'static str) -> ValueError {
    Problem::ToolMissing(what).at(key)
}

/// The error for a recipe that wrote its directory rules as `artifacts` and as
/// `clean.dirs`.
pub(super) fn dirs_twice(key: impl Into<String>) -> ValueError {
    Problem::DirsTwice.at(key)
}

/// The error for an entry of `cleanup.targets` without its directory or tool.
pub(super) fn target_missing(key: impl Into<String>) -> ValueError {
    Problem::TargetMissing.at(key)
}

/// The error for an entry of `cleanup.sweeps` that lacks a field (`what` is
/// "a `name`" and the like).
pub(super) fn sweep_missing(key: impl Into<String>, what: &'static str) -> ValueError {
    Problem::SweepMissing(what).at(key)
}

/// A checked schedule name, or the error naming `key`.
pub(super) fn schedule_name(key: impl Into<String>, raw: &str) -> Result<ScheduleName, ValueError> {
    ScheduleName::new(raw).map_err(|error| Problem::ScheduleName(error).at(key))
}

/// A checked disk name, or the error naming `key`.
pub(super) fn disk_name(key: impl Into<String>, raw: &str) -> Result<DiskName, ValueError> {
    DiskName::new(raw).map_err(|error| Problem::DiskName(error).at(key))
}

/// A checked group name, or the error naming `key`.
pub(super) fn group_name(key: impl Into<String>, raw: &str) -> Result<GroupName, ValueError> {
    GroupName::new(raw).map_err(|error| Problem::GroupName(error).at(key))
}

/// The error for a field a `[[health.schedule]]` entry needs and does not have.
pub(super) fn schedule_missing(key: impl Into<String>, what: &'static str) -> ValueError {
    Problem::ScheduleMissing(what).at(key)
}

/// The error for a `[[health.schedule]]` entry that has both `every` and `at`.
pub(super) fn schedule_cadence_twice(key: impl Into<String>) -> ValueError {
    Problem::ScheduleCadenceTwice.at(key)
}

/// A time of day with its offset, such as `03:00+09:00` or `03:00Z`, or the
/// error naming `key`. The hour and the minute have two digits, and so do the
/// hour and the minute of the offset; the offset is required.
pub(super) fn time_of_day(key: impl Into<String>, raw: &str) -> Result<TimeOfDay, ValueError> {
    let Some((hour, minute, offset_minutes)) = time_of_day_parts(raw) else {
        return Err(Problem::TimeOfDayShape(raw.to_owned()).at(key));
    };
    TimeOfDay::new(hour, minute, offset_minutes).map_err(|error| Problem::TimeOfDay(error).at(key))
}

/// The hour, the minute and the offset in minutes of `HH:MM` followed by `Z`,
/// `+HH:MM` or `-HH:MM`; `None` when the text has another shape. Whether the
/// numbers are in range is [`TimeOfDay::new`]'s check, except for the minutes
/// of the offset, which are not part of its value.
fn time_of_day_parts(raw: &str) -> Option<(u8, u8, i16)> {
    let (clock, zone) = raw.split_at_checked(5)?;
    let (hour, minute) = clock_parts(clock)?;
    if zone == "Z" {
        return Some((hour, minute, 0));
    }
    if zone.len() != 6 {
        return None;
    }
    let sign: i16 = match zone.get(0..1)? {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let (offset_hour, offset_minute) = clock_parts(zone.get(1..)?)?;
    if offset_minute > 59 {
        return None;
    }
    let minutes = i16::from(offset_hour)
        .saturating_mul(60)
        .saturating_add(i16::from(offset_minute));
    Some((hour, minute, minutes.saturating_mul(sign)))
}

/// The two numbers of `HH:MM`, each of two digits.
fn clock_parts(text: &str) -> Option<(u8, u8)> {
    let (hour, minute) = text.split_once(':')?;
    Some((two_digits(hour)?, two_digits(minute)?))
}

/// A number written with two digits.
fn two_digits(text: &str) -> Option<u8> {
    if text.len() == 2 && text.bytes().all(|byte| byte.is_ascii_digit()) {
        text.parse().ok()
    } else {
        None
    }
}

/// A checked push rule name, or the error naming `key`.
pub(super) fn push_name(key: impl Into<String>, raw: &str) -> Result<PushName, ValueError> {
    name(key, raw, PushName::new)
}

/// The error for a field an entry of `[[notify.push]]` needs and does not have.
pub(super) fn push_missing(key: impl Into<String>, what: &'static str) -> ValueError {
    Problem::PushMissing(what).at(key)
}

/// The kind of event a push rule names, or the error naming `key`. Whether the
/// kind may be pushed is the layering's check.
pub(super) fn push_kind(key: impl Into<String>, raw: &str) -> Result<LogKind, ValueError> {
    LogKind::parse(raw).map_err(|_| Problem::PushKind(raw.to_owned()).at(key))
}

/// The error for a field an entry of `[[holdings]]` needs and does not have.
pub(super) fn holding_missing(key: impl Into<String>, part: HoldingPart) -> ValueError {
    Problem::HoldingMissing(part.name()).at(key)
}

/// The kind of holding a setting names. The refusal lists the kinds from the
/// domain's own table.
pub(super) fn holding_kind(key: impl Into<String>, raw: &str) -> Result<HoldingKind, ValueError> {
    HoldingKind::from_name(raw).ok_or_else(|| {
        let names: Vec<&'static str> = HoldingKind::ALL.iter().map(|kind| kind.name()).collect();
        Problem::HoldingKind {
            text: raw.to_owned(),
            kinds: listed(&names),
        }
        .at(key)
    })
}

/// Who a work copy belongs to: `job`, or `session:` and the name of the
/// session. This is the one place that spells the two.
pub(super) fn work_owner(key: impl Into<String>, raw: &str) -> Result<WorkOwner, ValueError> {
    if raw == WORK_OWNER_JOB {
        return Ok(WorkOwner::Job);
    }
    match raw.strip_prefix(WORK_OWNER_SESSION) {
        Some(session) => OwnerName::new(session)
            .map(WorkOwner::Session)
            .map_err(|error| Problem::WorkOwnerName(error).at(key)),
        None => Err(Problem::WorkOwner(raw.to_owned()).at(key)),
    }
}

/// The spelling of the owner of a work copy that is a job.
const WORK_OWNER_JOB: &str = "job";

/// The spelling that a session's name follows, for the owner of a work copy.
const WORK_OWNER_SESSION: &str = "session:";

/// A checked name of a volume, or the error naming `key`.
pub(super) fn container_volume(
    key: impl Into<String>,
    raw: &str,
) -> Result<ContainerVolume, ValueError> {
    ContainerVolume::new(raw).map_err(|error| Problem::Volume(error).at(key))
}

/// The error for a size cap that lacks a mark.
pub(super) fn cap_missing(key: impl Into<String>, part: SizeCapPart) -> ValueError {
    Problem::CapMissing(part.name()).at(key)
}

/// The error for a `reclaim_when` that has both forms or neither.
pub(super) fn when_forms(key: impl Into<String>) -> ValueError {
    Problem::WhenForms {
        forms: listed(&ReclaimWhenPart::NAMES),
    }
    .at(key)
}

/// The error for a key of `[census]` that is missing.
pub(super) fn census_missing(key: impl Into<String>) -> ValueError {
    Problem::CensusMissing.at(key)
}

/// The address the daemon's server listens on, or the error naming `key`.
/// Which hosts are accepted is [`ListenAddr::parse`]'s rule.
pub(super) fn listen_addr(key: impl Into<String>, raw: &str) -> Result<ListenAddr, ValueError> {
    ListenAddr::parse(raw).map_err(|error| Problem::Listen(error).at(key))
}

/// A checked project name, or the error naming `key`.
pub(super) fn project_name(key: impl Into<String>, raw: &str) -> Result<ProjectName, ValueError> {
    ProjectName::new(raw).map_err(|error| Problem::ProjectName(error).at(key))
}

/// A checked branch name, or the error naming `key`.
pub(super) fn branch_name(key: impl Into<String>, raw: &str) -> Result<BranchName, ValueError> {
    BranchName::new(raw).map_err(|error| Problem::BranchName(error).at(key))
}

/// A rule for the output of a build from the keys of its entry.
pub(super) fn artifact(
    key: impl Into<String>,
    dir: String,
    beside: Vec<String>,
    cachedir_tag: bool,
) -> Result<ArtifactRule, ValueError> {
    ArtifactRule::new(dir, beside, cachedir_tag).map_err(|error| Problem::Artifact(error).at(key))
}

/// A lane kind by its name.
pub(super) fn kind(key: impl Into<String>, raw: &str) -> Result<LaneKind, ValueError> {
    LaneKind::from_name(raw).ok_or_else(|| Problem::Kind(raw.to_owned()).at(key))
}

/// The longest length a value may give, in microseconds: the largest whole
/// number an `f64` holds exactly, about 285 years.
const MAX_MICROS: f64 = 9_007_199_254_740_992.0;

/// [`MAX_MICROS`] as an integer, the same limit for a whole number of seconds.
const MAX_WHOLE_MICROS: u64 = 9_007_199_254_740_992;

/// Whole seconds as a length, at most [`MAX_WHOLE_MICROS`], so that every
/// length a layer gives can be stored.
pub(super) fn whole_seconds(key: impl Into<String>, secs: u64) -> Result<Span, ValueError> {
    secs.checked_mul(1_000_000)
        .filter(|micros| *micros <= MAX_WHOLE_MICROS)
        .map(Span::from_micros)
        .ok_or_else(|| Problem::Seconds(secs.to_string()).at(key))
}

/// Seconds with a fraction as a length, rounded to the microsecond.
pub(super) fn fractional_seconds(key: impl Into<String>, secs: f64) -> Result<Span, ValueError> {
    let micros = (secs * 1_000_000.0).round();
    if micros.is_finite() && (0.0..=MAX_MICROS).contains(&micros) {
        // In range and whole, so the conversion is exact.
        Ok(Span::from_micros(micros as u64))
    } else {
        Err(Problem::Seconds(secs.to_string()).at(key))
    }
}

/// A limit of how long a run holds its slot written as text: only `none`
/// is one (a number is written as a number).
pub(super) fn hold_limit_text(key: &str, raw: &str) -> Result<HoldLimit, ValueError> {
    if raw == "none" {
        Ok(HoldLimit::Unlimited)
    } else {
        Err(Problem::HoldLimit(raw.to_owned()).at(key))
    }
}

/// Seconds written as text: a whole number or a decimal fraction.
pub(super) fn seconds_text(key: &str, raw: &str) -> Result<Span, ValueError> {
    if let Ok(secs) = raw.parse::<u64>() {
        return whole_seconds(key, secs);
    }
    match raw.parse::<f64>() {
        Ok(secs) if raw.bytes().all(|b| b.is_ascii_digit() || b == b'.') => {
            fractional_seconds(key, secs)
        }
        Ok(_) | Err(_) => Err(Problem::Seconds(raw.to_owned()).at(key)),
    }
}
