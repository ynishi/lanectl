//! The settings file: TOML into DTOs of this module, then into a layer.
//!
//! ```text
//!   text ──toml::from_str──> FileDto ──layer──> PartialSettings (names checked, kinds and seconds read)
//! ```
//!
//! # Invariants
//!
//! - The DTOs refuse a key they do not have, so a misspelt key is an error.
//! - The resources of `[health]` have a DTO of their own each (a group of
//!   processes too, whose `match` has a DTO of its own that takes `program`,
//!   `any_arg` and `no_arg` and refuses every other key, `lead` and `script`
//!   among them), and so do their `on_alert` entries: what the disk may do on
//!   an alert is read by the disk's entry type alone, and the entries of
//!   memory, swap and a group read only `command`. Only memory's limits are
//!   read as a size or a share (`values::amount`). A `do` that an entry does not know is refused naming its key.
//!   Every entry may carry `when` (`always` or `quiet`), `min_interval` and
//!   `timeout` (seconds); `[health.env]` is a table of names and values.
//!   `[health.pressure]` has no limits, so its DTO has `hold`, `on_alert` and
//!   `critical` only and a key such as `below` is refused as unknown.
//!   `[[health.schedule]]` has its own DTO, and so do its `run` entries, which
//!   read `do` (`command` or `clean`) and `argv` only.
//! - The format is the one in [`config_toml`](super)'s module doc; only the
//!   shape is read here.
//!
//! # Errors
//!
//! [`ConfigReadError::Parse`] with the file as the origin: the TOML error
//! (with its line), or the key whose value has the wrong shape.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::values::{self, ValueError};
use super::{ConfigOrigin, ConfigReadError};
use crate::app::settings::key::{
    self, CensusKey, CleanupKey, DaemonKey, DefaultsKey, GuardKey, HealthKey, ProjectField,
    PushField, ReactionEntry, ReactionField, ReactionList, RuleField, ScheduleField, StepEntry,
    StepField, SweepField, TimingKey, ToolAt, ToolField, health_rule, holding_key,
};
use crate::app::settings::{
    PartialCensus, PartialCleanup, PartialDaemon, PartialDisk, PartialGuard, PartialHealth,
    PartialHolding, PartialLane, PartialLevel, PartialMemory, PartialNotify, PartialPressure,
    PartialProcesses, PartialProject, PartialPush, PartialRecipe, PartialSchedule,
    PartialSettings, PartialStage, PartialSwap, PartialSweep, PartialTarget, PartialTiming,
    PartialTool, PartialWorktrees, max_hold_key,
};
use crate::domain::cleanup::ArtifactRule;
use crate::domain::guard::ProcessPattern;
use crate::domain::health::{
    Amount, Bytes, Cadence, Conditioned, DiskName, DiskReaction, DiskSlot, DoKind, DoPlace,
    GaugeId, GroupName, Level, Limit, NotHere, ReactionTerms, ScheduledReaction, When, alert_here,
};
use crate::domain::holding::{
    CapParts, ContainerVolume, HoldingKeyPath, HoldingPart, ReclaimWhenPart, SizeCapPart, WhenParts,
};
use crate::domain::ids::{EnvName, HoldingName, LaneName, RecipeName, ResourceClass, SweepName};
use crate::domain::job::{CommandLine, Priority};
use crate::domain::queue::HoldLimit;
use crate::domain::time::Span;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileDto {
    #[serde(default)]
    defaults: DefaultsDto,
    #[serde(default)]
    timing: TimingDto,
    #[serde(default)]
    lanes: BTreeMap<String, LaneDto>,
    #[serde(default)]
    recipes: BTreeMap<String, RecipeDto>,
    #[serde(default)]
    guard: GuardDto,
    #[serde(default)]
    health: HealthDto,
    #[serde(default)]
    cleanup: CleanupDto,
    #[serde(default)]
    #[serde(rename = "worktrees")]
    trees: WorktreesDto,
    #[serde(default)]
    notify: NotifyDto,
    #[serde(default)]
    daemon: DaemonDto,
    holdings: Option<Vec<HoldingDto>>,
    census: Option<CensusDto>,
    #[serde(default)]
    max_hold: BTreeMap<String, HoldLimitDto>,
}

/// One value of `[max_hold]`: seconds, or `"none"`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum HoldLimitDto {
    Seconds(Seconds),
    Text(String),
}

/// One entry of `[[holdings]]`. The field names are the ones of
/// [`HoldingPart`]; a test holds the two together. `name`, `kind` and `root`
/// are required, and a field that the kind of the entry does not take is not
/// refused here: that is [`Holding::from_parts`](crate::domain::holding::Holding::from_parts)'s
/// judgement, which names the key.
///
/// `owner` is `"job"`, or `"session:"` and the name of a session.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct HoldingDto {
    name: Option<String>,
    kind: Option<String>,
    root: Option<String>,
    owner: Option<String>,
    grace: Option<Seconds>,
    warn_above: Option<SizeCapDto>,
    reclaim_when: Option<ReclaimWhenDto>,
    sweep: Option<String>,
    engine: Option<String>,
    volumes: Option<Vec<String>>,
}

/// A size cap as the file writes it: `{ high = "30GiB", low = "20GiB" }`. The
/// field names are the ones of [`SizeCapPart`].
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SizeCapDto {
    high: Option<SizeDto>,
    low: Option<SizeDto>,
}

/// `reclaim_when`: `{ above = { high, low } }` or `{ idle_for = 604800 }`, one
/// of them. The field names are the ones of [`ReclaimWhenPart`].
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReclaimWhenDto {
    above: Option<SizeCapDto>,
    idle_for: Option<Seconds>,
}

/// `[census]`. Every key is required, and its name is the last part of the key
/// of [`CensusKey`].
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CensusDto {
    scan: Option<Vec<String>>,
    top: Option<u16>,
    min_size: Option<SizeDto>,
    min_growth: Option<SizeDto>,
}

/// `[notify]`: how far back a use counts, how often the push loop runs, and
/// the push rules.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct NotifyDto {
    lookback: Option<Seconds>,
    every: Option<Seconds>,
    push: Option<Vec<PushDto>>,
}

/// `[daemon]`: the address the daemon's local server listens on. Its name is
/// the last part of the key of [`DaemonKey::Listen`].
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DaemonDto {
    listen: Option<String>,
}

/// One entry of `[[notify.push]]`. A field that is missing is refused naming
/// its key (`timeout` is 30 seconds unless written).
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PushDto {
    name: Option<String>,
    kinds: Option<Vec<String>>,
    argv: Option<Vec<String>>,
    timeout: Option<Seconds>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanupDto {
    mode: Option<String>,
    idle_after: Option<Seconds>,
    max_hold: Option<Seconds>,
    work_budget: Option<Seconds>,
    keep: Option<Vec<String>>,
    roots: Option<Vec<String>>,
    targets: Option<Vec<TargetDto>>,
    sweep_budget: Option<Seconds>,
    sweeps: Option<Vec<SweepDto>>,
}

/// One entry of `[[cleanup.sweeps]]`. A `name` or `frees` that is missing is
/// refused naming its key. Which of `program`, `remove` and `empty` is written
/// (exactly one) is the layering's check, not this reader's.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SweepDto {
    name: Option<String>,
    program: Option<String>,
    args: Option<Vec<String>>,
    frees: Option<String>,
    blocked_by: Option<Vec<String>>,
    remove: Option<Vec<String>>,
    empty: Option<bool>,
}

/// A tool as the file writes it. A field that is missing is refused naming the
/// key of the tool, so that what is wrong is told by one message.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolDto {
    program: Option<String>,
    args: Option<Vec<String>>,
    scope: Option<String>,
}

/// One entry of `[[cleanup.targets]]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetDto {
    under: Option<String>,
    tool: Option<ToolDto>,
}

/// The `[recipes.<r>.clean]` table: the directory rules or the tool, which
/// together are the recipe's means.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanDto {
    dirs: Option<Vec<ArtifactDto>>,
    tool: Option<ToolDto>,
}

/// One output directory of a recipe as the file writes it. A missing `beside`
/// is empty, so the domain refuses it with its own message, and a missing
/// `cachedir_tag` is `false`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ArtifactDto {
    #[serde(default)]
    dir: String,
    #[serde(default)]
    beside: Vec<String>,
    #[serde(default)]
    cachedir_tag: bool,
}

/// A size as the file writes it: a whole number of bytes, or text with a unit.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum SizeDto {
    Bytes(u64),
    Text(String),
}

/// One entry of the `on_alert` list of memory or swap. The only `do` they
/// have is `command`. It is a type of its own, apart from the disk's, so that
/// what only the disk may do is written in one place.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandActionDto {
    #[serde(rename = "do")]
    action: String,
    argv: Option<Vec<String>>,
    when: Option<String>,
    min_interval: Option<Seconds>,
    timeout: Option<Seconds>,
}

/// One entry of the `on_alert` list of the disk.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiskActionDto {
    #[serde(rename = "do")]
    action: String,
    argv: Option<Vec<String>>,
    when: Option<String>,
    min_interval: Option<Seconds>,
    timeout: Option<Seconds>,
}

/// One entry of `[[health.schedule]]`. A field that is missing is refused
/// naming its key (`when` is `always` unless written), and so is an entry that
/// has both `every` and `at` or neither.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleDto {
    name: Option<String>,
    every: Option<Seconds>,
    at: Option<String>,
    when: Option<String>,
    timeout: Option<Seconds>,
    run: Option<Vec<RunActionDto>>,
}

/// One entry of the `run` list of a schedule. What a schedule does is a
/// command or the cleaning of every volume, and the entry has no terms of its
/// own: the condition is the schedule's.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunActionDto {
    #[serde(rename = "do")]
    action: String,
    argv: Option<Vec<String>>,
    /// The project a `worktrees` entry is for; every project when left out.
    project: Option<String>,
}

/// `[worktrees]`: the git to run, and the projects by name.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorktreesDto {
    git: Option<String>,
    #[serde(default)]
    projects: BTreeMap<String, ProjectDto>,
}

/// `[worktrees.projects.<name>]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectDto {
    repo: Option<String>,
    mode: Option<String>,
    grace: Option<Seconds>,
    pushed: Option<bool>,
    merged: Option<bool>,
    idle: Option<Seconds>,
    main_branch: Option<String>,
}

/// The table of a disk: `[health.disk]`, and each `[health.disks.<name>]`. The
/// name of `critical` is the name of the level ([`Level::name`]); a test holds
/// the two together.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiskDto {
    path: Option<String>,
    below: Option<SizeDto>,
    recover_above: Option<SizeDto>,
    hold: Option<Seconds>,
    on_alert: Option<Vec<DiskActionDto>>,
    critical: Option<DiskCriticalDto>,
}

/// The `critical` table of a disk: the fields of its rule but the `path`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiskCriticalDto {
    below: Option<SizeDto>,
    recover_above: Option<SizeDto>,
    hold: Option<Seconds>,
    on_alert: Option<Vec<DiskActionDto>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryDto {
    below: Option<SizeDto>,
    recover_above: Option<SizeDto>,
    hold: Option<Seconds>,
    on_alert: Option<Vec<CommandActionDto>>,
    critical: Option<MemoryCriticalDto>,
}

/// The `critical` table of memory.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryCriticalDto {
    below: Option<SizeDto>,
    recover_above: Option<SizeDto>,
    hold: Option<Seconds>,
    on_alert: Option<Vec<CommandActionDto>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SwapDto {
    above: Option<SizeDto>,
    recover_below: Option<SizeDto>,
    hold: Option<Seconds>,
    on_alert: Option<Vec<CommandActionDto>>,
    critical: Option<SwapCriticalDto>,
}

/// The `critical` table of swap, whose limits are named as swap's are.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SwapCriticalDto {
    above: Option<SizeDto>,
    recover_below: Option<SizeDto>,
    hold: Option<Seconds>,
    on_alert: Option<Vec<CommandActionDto>>,
}

/// The table of the memory pressure, `[health.pressure]`. It has no limits: the
/// stages are the operating system's, so a key such as `below` or `above` is
/// refused as one the table does not have. Its first level reports at the
/// stage `elevated`, and `critical` at the stage `critical`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PressureDto {
    hold: Option<Seconds>,
    on_alert: Option<Vec<CommandActionDto>>,
    critical: Option<PressureCriticalDto>,
}

/// The `critical` table of the memory pressure.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PressureCriticalDto {
    hold: Option<Seconds>,
    on_alert: Option<Vec<CommandActionDto>>,
}

/// One pattern of the `match` of a group of processes: `program`, `any_arg`
/// and `no_arg` only. It has no `lead` and no `script`, so a key that is not
/// one of the three is refused naming it, which is what keeps a group from a
/// judgment that needs the options of a recipe that take a value.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupPatternDto {
    #[serde(default)]
    program: Vec<String>,
    #[serde(default)]
    any_arg: Vec<String>,
    #[serde(default)]
    no_arg: Vec<String>,
}

/// The table of a group of processes, `[health.processes.<name>]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessesDto {
    #[serde(rename = "match")]
    patterns: Option<Vec<GroupPatternDto>>,
    older_than: Option<Seconds>,
    larger_than: Option<SizeDto>,
    above: Option<SizeDto>,
    recover_below: Option<SizeDto>,
    hold: Option<Seconds>,
    on_alert: Option<Vec<CommandActionDto>>,
    critical: Option<ProcessesCriticalDto>,
}

/// The `critical` table of a group of processes.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessesCriticalDto {
    above: Option<SizeDto>,
    recover_below: Option<SizeDto>,
    hold: Option<Seconds>,
    on_alert: Option<Vec<CommandActionDto>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct HealthDto {
    repeat_after: Option<Seconds>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    schedule: Option<Vec<ScheduleDto>>,
    disk: Option<DiskDto>,
    #[serde(default)]
    disks: BTreeMap<String, DiskDto>,
    memory: Option<MemoryDto>,
    swap: Option<SwapDto>,
    pressure: Option<PressureDto>,
    #[serde(default)]
    processes: BTreeMap<String, ProcessesDto>,
}

/// A process pattern as the file writes it. A missing list is empty, so a
/// pattern without `program` is refused by the domain with its own message.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PatternDto {
    #[serde(default)]
    program: Vec<String>,
    #[serde(default)]
    any_arg: Vec<String>,
    #[serde(default)]
    no_arg: Vec<String>,
    #[serde(default)]
    lead: Vec<String>,
    #[serde(default)]
    script: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GuardDto {
    mode: Option<String>,
    confirm_after: Option<Seconds>,
    stop_grace: Option<Seconds>,
    exempt_ancestors: Option<Vec<PatternDto>>,
    stop_scope: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultsDto {
    class: Option<String>,
    priority: Option<i8>,
}

/// A length of time in seconds, whole or with a fraction.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(untagged)]
enum Seconds {
    Whole(u64),
    Fraction(f64),
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TimingDto {
    heartbeat_interval: Option<Seconds>,
    heartbeat_within: Option<Seconds>,
    poll_interval: Option<Seconds>,
    waiter_stale_after: Option<Seconds>,
    wait_timeout: Option<Seconds>,
    signal_grace: Option<Seconds>,
    daemon_tick: Option<Seconds>,
    guard_tick: Option<Seconds>,
    probe_timeout: Option<Seconds>,
    wait_notice_every: Option<Seconds>,
    burst_settle: Option<Seconds>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LaneDto {
    kind: Option<String>,
    #[serde(default)]
    capacity: BTreeMap<String, u32>,
    #[serde(default)]
    burst: BTreeMap<String, u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecipeDto {
    detect: Option<Vec<String>>,
    class: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    heavy: Option<Vec<PatternDto>>,
    light: Option<Vec<PatternDto>>,
    heavy_add: Option<Vec<PatternDto>>,
    light_add: Option<Vec<PatternDto>>,
    value_flags: Option<Vec<String>>,
    daemons: Option<Vec<PatternDto>>,
    artifacts: Option<Vec<ArtifactDto>>,
    clean: Option<CleanDto>,
    output_clock: Option<String>,
}

/// The layer the file at `path` writes, from its text.
pub(super) fn parse(text: &str, path: &Path) -> Result<PartialSettings, ConfigReadError> {
    let origin = || ConfigOrigin::File(path.to_path_buf());
    let dto: FileDto = toml::from_str(text).map_err(|error| ConfigReadError::Parse {
        origin: origin(),
        source: Box::new(error),
    })?;
    layer(dto).map_err(|error| ConfigReadError::Parse {
        origin: origin(),
        source: Box::new(error),
    })
}

fn layer(dto: FileDto) -> Result<PartialSettings, ValueError> {
    let class = dto
        .defaults
        .class
        .map(|raw| values::name(DefaultsKey::Class.key(), &raw, ResourceClass::new))
        .transpose()?;
    Ok(PartialSettings {
        lanes: lanes(dto.lanes)?,
        default_class: class,
        default_priority: dto.defaults.priority.map(Priority::new),
        timing: timing(dto.timing)?,
        recipes: recipes(dto.recipes)?,
        guard: guard(dto.guard)?,
        health: health(dto.health)?,
        cleanup: cleanup(dto.cleanup)?,
        trees: worktrees(dto.trees)?,
        notify: notify(dto.notify)?,
        daemon: daemon(dto.daemon)?,
        holdings: dto
            .holdings
            .map(|entries| {
                entries
                    .into_iter()
                    .enumerate()
                    .map(|(index, entry)| holding(index, entry))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?,
        census: dto.census.map(census).transpose()?,
        max_hold: max_hold(dto.max_hold)?,
    })
}

/// `[max_hold]`: a limit for each class it names.
fn max_hold(
    dtos: BTreeMap<String, HoldLimitDto>,
) -> Result<BTreeMap<ResourceClass, HoldLimit>, ValueError> {
    dtos.into_iter()
        .map(|(raw, dto)| {
            let class = values::name("max_hold", &raw, ResourceClass::new)?;
            let key = max_hold_key(&class);
            let limit = match dto {
                HoldLimitDto::Seconds(secs) => HoldLimit::Within(seconds(&key, secs)?),
                HoldLimitDto::Text(text) => values::hold_limit_text(&key, &text)?,
            };
            Ok((class, limit))
        })
        .collect()
}

/// One entry of `[[holdings]]`, named by its position. A field that is missing
/// and a text that is no kind, owner, name or volume are refused here, naming
/// the key. Whether the kind takes the field, whether the paths are absolute
/// and whether the caps and lengths are in order are the layering's checks.
fn holding(index: usize, dto: HoldingDto) -> Result<PartialHolding, ValueError> {
    let at = |path| holding_key(index, path);
    let field = |part| at(HoldingKeyPath::Field(part));
    let name = dto
        .name
        .ok_or_else(|| values::holding_missing(field(HoldingPart::Name), HoldingPart::Name))?;
    let kind = dto
        .kind
        .ok_or_else(|| values::holding_missing(field(HoldingPart::Kind), HoldingPart::Kind))?;
    let root = dto
        .root
        .ok_or_else(|| values::holding_missing(field(HoldingPart::Root), HoldingPart::Root))?;
    let volumes = dto
        .volumes
        .map(|names| {
            names
                .iter()
                .map(|raw| values::container_volume(field(HoldingPart::Volumes), raw))
                .collect::<Result<Vec<ContainerVolume>, _>>()
        })
        .transpose()?;
    let warn_above = dto
        .warn_above
        .map(|cap| cap_parts(cap, |part| at(HoldingKeyPath::WarnAbove(part))))
        .transpose()?;
    Ok(PartialHolding {
        name: values::name(field(HoldingPart::Name), &name, HoldingName::new)?,
        kind: values::holding_kind(field(HoldingPart::Kind), &kind)?,
        root: PathBuf::from(root),
        owner: dto
            .owner
            .map(|raw| values::work_owner(field(HoldingPart::Owner), &raw))
            .transpose()?,
        grace: span(&field(HoldingPart::Grace), dto.grace)?,
        warn_above,
        when: dto
            .reclaim_when
            .map(|when| when_parts(index, when))
            .transpose()?,
        sweep: dto
            .sweep
            .map(|raw| values::name(field(HoldingPart::Sweep), &raw, SweepName::new))
            .transpose()?,
        engine: dto.engine.map(PathBuf::from),
        volumes,
    })
}

/// A size cap; `key` names one of its marks. A cap needs both marks.
fn cap_parts(dto: SizeCapDto, key: impl Fn(SizeCapPart) -> String) -> Result<CapParts, ValueError> {
    let mark = |part: SizeCapPart, written: Option<SizeDto>| {
        size(&key(part), written)?.ok_or_else(|| values::cap_missing(key(part), part))
    };
    Ok(CapParts {
        high: mark(SizeCapPart::High, dto.high)?,
        low: mark(SizeCapPart::Low, dto.low)?,
    })
}

/// The `reclaim_when` of the entry at `index`: one of `above` and `idle_for`.
/// Both or neither is refused naming `reclaim_when`.
fn when_parts(index: usize, dto: ReclaimWhenDto) -> Result<WhenParts, ValueError> {
    let at = |path| holding_key(index, path);
    match (dto.above, dto.idle_for) {
        (Some(cap), None) => Ok(WhenParts::Above(cap_parts(cap, |part| {
            at(HoldingKeyPath::ReclaimAbove(part))
        })?)),
        (None, Some(idle)) => Ok(WhenParts::IdleFor(seconds(
            &at(HoldingKeyPath::ReclaimWhen(ReclaimWhenPart::IdleFor)),
            idle,
        )?)),
        (Some(_), Some(_)) | (None, None) => Err(values::when_forms(at(HoldingKeyPath::Field(
            HoldingPart::When,
        )))),
    }
}

/// `[census]`. Every key is required.
fn census(dto: CensusDto) -> Result<PartialCensus, ValueError> {
    let scan = dto
        .scan
        .ok_or_else(|| values::census_missing(CensusKey::Scan.key()))?;
    let top = dto
        .top
        .ok_or_else(|| values::census_missing(CensusKey::Top.key()))?;
    let min_size = size(CensusKey::MinSize.key(), dto.min_size)?
        .ok_or_else(|| values::census_missing(CensusKey::MinSize.key()))?;
    let min_growth = size(CensusKey::MinGrowth.key(), dto.min_growth)?
        .ok_or_else(|| values::census_missing(CensusKey::MinGrowth.key()))?;
    Ok(PartialCensus {
        scan: scan.into_iter().map(PathBuf::from).collect(),
        top,
        min_size,
        min_growth,
    })
}

/// `[notify]`. Whether the lengths are longer than zero, the names differ and
/// the kinds may be pushed are the layering's checks; a field that is missing
/// and a kind that is no kind of event are refused here, naming the key.
fn notify(dto: NotifyDto) -> Result<PartialNotify, ValueError> {
    let push = dto
        .push
        .map(|entries| {
            entries
                .into_iter()
                .enumerate()
                .map(|(index, entry)| push_rule(index, entry))
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    Ok(PartialNotify {
        lookback: span(key::NOTIFY_LOOKBACK, dto.lookback)?,
        every: span(key::NOTIFY_EVERY, dto.every)?,
        push,
    })
}

/// `[daemon]`. A `listen` whose host is not 127.0.0.1 or ::1, or that is not
/// a host and a port, is refused here, naming the key.
fn daemon(dto: DaemonDto) -> Result<PartialDaemon, ValueError> {
    Ok(PartialDaemon {
        listen: dto
            .listen
            .map(|raw| values::listen_addr(DaemonKey::Listen.key(), &raw))
            .transpose()?,
    })
}

/// One entry of `[[notify.push]]`.
fn push_rule(index: usize, dto: PushDto) -> Result<PartialPush, ValueError> {
    let at = |field| key::notify_push_field(index, field);
    let name = dto
        .name
        .ok_or_else(|| values::push_missing(at(PushField::Name), "a `name`"))?;
    let kinds_key = at(PushField::Kinds);
    let kinds = dto.kinds.ok_or_else(|| {
        values::push_missing(&kinds_key, "`kinds`, the kinds of event it runs for")
    })?;
    let kinds = kinds
        .iter()
        .map(|raw| values::push_kind(&kinds_key, raw))
        .collect::<Result<Vec<_>, _>>()?;
    let argv = dto.argv.ok_or_else(|| {
        values::push_missing(at(PushField::Argv), "`argv`, the program and its arguments")
    })?;
    Ok(PartialPush {
        name: values::push_name(at(PushField::Name), &name)?,
        kinds,
        argv,
        timeout: span(&at(PushField::Timeout), dto.timeout)?,
    })
}

/// The tables of `[worktrees.projects]`, by name. A name that no project can
/// have is refused naming its table. Whether the repo is there and absolute,
/// and whether the terms mean something, are the layering's checks.
fn worktrees(dto: WorktreesDto) -> Result<PartialWorktrees, ValueError> {
    let projects = dto
        .projects
        .into_iter()
        .map(|(raw, project_dto)| {
            let name = values::project_name(key::worktrees_project(&raw), &raw)?;
            let at = |field| key::worktrees_project_field(&raw, field);
            let project = PartialProject {
                repo: project_dto.repo.map(PathBuf::from),
                mode: project_dto
                    .mode
                    .map(|text| values::clean_mode(at(ProjectField::Mode), &text))
                    .transpose()?,
                grace: span(&at(ProjectField::Grace), project_dto.grace)?,
                pushed: project_dto.pushed,
                merged: project_dto.merged,
                idle: span(&at(ProjectField::Idle), project_dto.idle)?,
                main_branch: project_dto
                    .main_branch
                    .map(|text| values::branch_name(at(ProjectField::MainBranch), &text))
                    .transpose()?,
            };
            Ok((name, project))
        })
        .collect::<Result<_, ValueError>>()?;
    Ok(PartialWorktrees {
        git: dto.git.map(PathBuf::from),
        projects,
    })
}

fn cleanup(dto: CleanupDto) -> Result<PartialCleanup, ValueError> {
    let mode = dto
        .mode
        .map(|raw| values::clean_mode(CleanupKey::Mode.key(), &raw))
        .transpose()?;
    Ok(PartialCleanup {
        mode,
        idle_after: span(CleanupKey::IdleAfter.key(), dto.idle_after)?,
        max_hold: span(CleanupKey::MaxHold.key(), dto.max_hold)?,
        work_budget: span(CleanupKey::WorkBudget.key(), dto.work_budget)?,
        keep: dto
            .keep
            .map(|paths| paths.into_iter().map(PathBuf::from).collect()),
        roots: dto
            .roots
            .map(|paths| paths.into_iter().map(PathBuf::from).collect()),
        targets: dto
            .targets
            .map(|entries| {
                entries
                    .into_iter()
                    .enumerate()
                    .map(|(index, entry)| target(index, entry))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?,
        sweep_budget: span(CleanupKey::SweepBudget.key(), dto.sweep_budget)?,
        sweeps: dto
            .sweeps
            .map(|entries| {
                entries
                    .into_iter()
                    .enumerate()
                    .map(|(index, entry)| sweep(index, entry))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?,
    })
}

/// One entry of `[[cleanup.sweeps]]`, named by its position. Whether exactly
/// one of `program`, `remove` and `empty` is written, whether the program and
/// the directory are absolute, whether the entries are plain relative paths,
/// and whether `blocked_by` names recipes that exist, are the layering's
/// checks.
fn sweep(index: usize, dto: SweepDto) -> Result<PartialSweep, ValueError> {
    let at = |field| key::cleanup_sweep_field(index, field);
    let name = dto
        .name
        .ok_or_else(|| values::sweep_missing(at(SweepField::Name), "a `name`"))?;
    let frees = dto.frees.ok_or_else(|| {
        values::sweep_missing(
            at(SweepField::Frees),
            "`frees`, the directory it frees space on",
        )
    })?;
    let blocked_by = dto
        .blocked_by
        .map(|names| {
            names
                .iter()
                .map(|raw| values::name(at(SweepField::BlockedBy), raw, RecipeName::new))
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    Ok(PartialSweep {
        name: values::name(at(SweepField::Name), &name, SweepName::new)?,
        program: dto.program.map(PathBuf::from),
        args: dto.args.unwrap_or_default(),
        frees: PathBuf::from(frees),
        blocked_by,
        remove: dto.remove,
        empty: dto.empty,
    })
}

/// A tool from what the file wrote at `at`; the program, the scope and the
/// arguments are what it is made of, and whether they fit each other is the
/// layering's check.
fn tool(at: ToolAt<'_>, dto: ToolDto) -> Result<PartialTool, ValueError> {
    let program = dto
        .program
        .ok_or_else(|| values::tool_missing(at.field(ToolField::Program), "a `program`"))?;
    let scope = dto
        .scope
        .ok_or_else(|| values::tool_missing(at.field(ToolField::Scope), "a `scope`"))?;
    Ok(PartialTool {
        program: PathBuf::from(program),
        args: dto.args.unwrap_or_default(),
        scope: values::tool_scope(at.field(ToolField::Scope), &scope)?,
    })
}

/// One entry of `[[cleanup.targets]]`, named by its position.
fn target(index: usize, dto: TargetDto) -> Result<PartialTarget, ValueError> {
    let key = key::cleanup_target(index);
    let (Some(under), Some(tool_dto)) = (dto.under, dto.tool) else {
        return Err(values::target_missing(key));
    };
    Ok(PartialTarget {
        under: PathBuf::from(under),
        tool: tool(ToolAt::Target(index), tool_dto)?,
    })
}

/// The output directories of the list at `key`; each is named by its position
/// when it is refused.
fn artifacts(
    key: &str,
    dtos: Option<Vec<ArtifactDto>>,
) -> Result<Option<Vec<ArtifactRule>>, ValueError> {
    dtos.map(|dtos| {
        dtos.into_iter()
            .enumerate()
            .map(|(at, dto)| {
                values::artifact(
                    format!("{key}[{at}]"),
                    dto.dir,
                    dto.beside,
                    dto.cachedir_tag,
                )
            })
            .collect()
    })
    .transpose()
}

/// A size of the rule at `key`, from the number or the text the file wrote.
fn size(key: &str, dto: Option<SizeDto>) -> Result<Option<Bytes>, ValueError> {
    dto.map(|dto| match dto {
        SizeDto::Bytes(count) => Ok(Bytes::new(count)),
        SizeDto::Text(text) => values::size(key, &text),
    })
    .transpose()
}

/// A limit of the memory rule at `key`: a size, or a share of the total, from
/// the number or the text the file wrote.
fn amount(key: &str, dto: Option<SizeDto>) -> Result<Option<Amount>, ValueError> {
    dto.map(|dto| match dto {
        SizeDto::Bytes(count) => Ok(Amount::from(Bytes::new(count))),
        SizeDto::Text(text) => values::amount(key, &text),
    })
    .transpose()
}

/// The commands of an `on_alert` list of memory or swap; each entry is named by
/// its position when it is refused.
fn commands(
    list: ReactionList<'_>,
    entries: Option<Vec<CommandActionDto>>,
) -> Result<Option<Vec<Conditioned<CommandLine>>>, ValueError> {
    entries
        .map(|entries| {
            entries
                .into_iter()
                .enumerate()
                .map(|(index, entry)| {
                    let at = list.entry(index);
                    // `do` is checked first, so an entry wrong in both says so
                    // of `do`.
                    let pending = DoKind::from_name(&entry.action)
                        .ok_or(NotHere)
                        .and_then(alert_here)
                        .map_err(|NotHere| {
                            values::not_here(
                                at.field(ReactionField::Do),
                                DoPlace::ResourceAlert,
                                &entry.action,
                            )
                        })?;
                    let terms = terms(at, entry.when.as_deref(), entry.min_interval)?;
                    let limit = limit(at, entry.timeout)?;
                    let line = pending.build(entry.argv).map_err(|error| {
                        values::invalid_do(&at.field(ReactionField::Argv), error)
                    })?;
                    Ok(Conditioned::limited(line, terms, limit))
                })
                .collect()
        })
        .transpose()
}

/// What an alert of the disk does, from its `on_alert` list.
fn reactions(
    list: ReactionList<'_>,
    entries: Option<Vec<DiskActionDto>>,
) -> Result<Option<Vec<Conditioned<DiskReaction>>>, ValueError> {
    entries
        .map(|entries| {
            entries
                .into_iter()
                .enumerate()
                .map(|(index, entry)| {
                    let at = list.entry(index);
                    // `do` is checked first, so an entry wrong in both says so
                    // of `do`.
                    let pending = DoKind::from_name(&entry.action)
                        .ok_or(NotHere)
                        .and_then(DiskReaction::here)
                        .map_err(|NotHere| {
                            values::not_here(
                                at.field(ReactionField::Do),
                                DoPlace::DiskAlert,
                                &entry.action,
                            )
                        })?;
                    let terms = terms(at, entry.when.as_deref(), entry.min_interval)?;
                    let limit = limit(at, entry.timeout)?;
                    let what = pending.build(entry.argv).map_err(|error| {
                        values::invalid_do(&at.field(ReactionField::Argv), error)
                    })?;
                    Ok(Conditioned::limited(what, terms, limit))
                })
                .collect()
        })
        .transpose()
}

/// The terms of one `on_alert` entry: `when` is `always` unless written, and
/// `min_interval` is none unless written. A zero is passed on, because refusing
/// it is the layering's check.
fn terms(
    entry: ReactionEntry<'_>,
    when: Option<&str>,
    min_interval: Option<Seconds>,
) -> Result<ReactionTerms, ValueError> {
    Ok(ReactionTerms {
        when: when
            .map(|raw| values::when(entry.field(ReactionField::When), raw))
            .transpose()?
            .unwrap_or(When::Always),
        min_interval: span(&entry.field(ReactionField::MinInterval), min_interval)?,
    })
}

/// The time limit of one `on_alert` entry: none unless `timeout` is written.
/// A zero is passed on, because refusing it is the layering's check.
fn limit(entry: ReactionEntry<'_>, timeout: Option<Seconds>) -> Result<Limit, ValueError> {
    Ok(span(&entry.field(ReactionField::Timeout), timeout)?.map_or(Limit::None, Limit::Within))
}

/// The entries of `[[health.schedule]]`, each named by its position when it is
/// refused. Whether the lengths are longer than zero, the list is not empty
/// and the names differ are the layering's checks.
fn schedules(
    entries: Option<Vec<ScheduleDto>>,
) -> Result<Option<Vec<PartialSchedule>>, ValueError> {
    entries
        .map(|entries| {
            entries
                .into_iter()
                .enumerate()
                .map(|(index, entry)| schedule(index, entry))
                .collect()
        })
        .transpose()
}

/// One entry of `[[health.schedule]]`.
fn schedule(index: usize, dto: ScheduleDto) -> Result<PartialSchedule, ValueError> {
    let at = |field| key::health_schedule_field(index, field);
    let name = dto
        .name
        .ok_or_else(|| values::schedule_missing(at(ScheduleField::Name), "a `name`"))?;
    let every = span(&at(ScheduleField::Every), dto.every)?;
    let cadence = match (every, dto.at.as_deref()) {
        (Some(_), Some(_)) => {
            return Err(values::schedule_cadence_twice(at(ScheduleField::At)));
        }
        (Some(every), None) => Cadence::Every(every),
        (None, Some(raw)) => Cadence::Daily(values::time_of_day(at(ScheduleField::At), raw)?),
        (None, None) => {
            return Err(values::schedule_missing(
                at(ScheduleField::Every),
                "`every`, how often it runs, in seconds, or `at`, the time of day it runs",
            ));
        }
    };
    let timeout = span(&at(ScheduleField::Timeout), dto.timeout)?.ok_or_else(|| {
        values::schedule_missing(
            at(ScheduleField::Timeout),
            "`timeout`, how long each reaction may run, in seconds",
        )
    })?;
    let when = dto
        .when
        .as_deref()
        .map(|raw| values::when(at(ScheduleField::When), raw))
        .transpose()?
        .unwrap_or(When::Always);
    let run = dto
        .run
        .ok_or_else(|| values::schedule_missing(at(ScheduleField::Run), "a `run` list"))?;
    let run = run
        .into_iter()
        .enumerate()
        .map(|(step, entry)| {
            let at = StepEntry {
                schedule: index,
                step,
            };
            let pending = DoKind::from_name(&entry.action)
                .ok_or(NotHere)
                .and_then(ScheduledReaction::here)
                .map_err(|NotHere| {
                    values::not_here(
                        at.field(StepField::Do),
                        DoPlace::ScheduleStep,
                        &entry.action,
                    )
                })?;
            pending
                .build(entry.argv, entry.project)
                .map_err(|error| values::refused_step(at, error))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PartialSchedule {
        name: values::schedule_name(at(ScheduleField::Name), &name)?,
        cadence,
        when,
        timeout,
        run,
    })
}

/// The variables of `[health.env]`; the names are checked as a recipe's are.
fn health_env(vars: BTreeMap<String, String>) -> Result<BTreeMap<EnvName, String>, ValueError> {
    vars.into_iter()
        .map(|(variable, value)| {
            let env_key = key::health_env(&variable);
            Ok((values::name(env_key, &variable, EnvName::new)?, value))
        })
        .collect()
}

/// The limits, the hold and the alert of one level, written by the fields the
/// DTO of the level has: the keys they are named by in an error are the
/// level's. `limit` reads a limit: [`size`] for a rule in sizes, [`amount`]
/// for the one that may be a share.
fn level<R, A>(
    gauge: &GaugeId,
    level: Level,
    written: LevelFields,
    limit: fn(&str, Option<SizeDto>) -> Result<Option<A>, ValueError>,
    listed: impl FnOnce(ReactionList<'_>) -> Result<Option<Vec<Conditioned<R>>>, ValueError>,
) -> Result<PartialLevel<R, A>, ValueError> {
    let key = |field| health_rule(gauge, Some(level), field);
    Ok(PartialLevel {
        enter: limit(&key(RuleField::Enter), written.enter)?,
        leave: limit(&key(RuleField::Leave), written.leave)?,
        hold: span(&key(RuleField::Hold), written.hold)?,
        on_alert: listed(ReactionList { gauge, level })?,
    })
}

/// The fields every table of a level has, whatever the resource calls its
/// limits.
struct LevelFields {
    enter: Option<SizeDto>,
    leave: Option<SizeDto>,
    hold: Option<Seconds>,
}

fn disk(gauge: &GaugeId, dto: DiskDto) -> Result<PartialDisk, ValueError> {
    let own = level(
        gauge,
        Level::Warning,
        LevelFields {
            enter: dto.below,
            leave: dto.recover_above,
            hold: dto.hold,
        },
        size,
        |key| reactions(key, dto.on_alert),
    )?;
    let critical = dto
        .critical
        .map(|critical| {
            level(
                gauge,
                Level::Critical,
                LevelFields {
                    enter: critical.below,
                    leave: critical.recover_above,
                    hold: critical.hold,
                },
                size,
                |key| reactions(key, critical.on_alert),
            )
        })
        .transpose()?;
    Ok(PartialDisk {
        path: dto.path.map(PathBuf::from),
        below: own.enter,
        recover_above: own.leave,
        hold: own.hold,
        on_alert: own.on_alert,
        critical,
    })
}

fn memory(dto: MemoryDto) -> Result<PartialMemory, ValueError> {
    let gauge = GaugeId::Memory;
    let own = level(
        &gauge,
        Level::Warning,
        LevelFields {
            enter: dto.below,
            leave: dto.recover_above,
            hold: dto.hold,
        },
        amount,
        |key| commands(key, dto.on_alert),
    )?;
    let critical = dto
        .critical
        .map(|critical| {
            level(
                &gauge,
                Level::Critical,
                LevelFields {
                    enter: critical.below,
                    leave: critical.recover_above,
                    hold: critical.hold,
                },
                amount,
                |key| commands(key, critical.on_alert),
            )
        })
        .transpose()?;
    Ok(PartialMemory {
        below: own.enter,
        recover_above: own.leave,
        hold: own.hold,
        on_alert: own.on_alert,
        critical,
    })
}

fn swap(dto: SwapDto) -> Result<PartialSwap, ValueError> {
    let gauge = GaugeId::Swap;
    let own = level(
        &gauge,
        Level::Warning,
        LevelFields {
            enter: dto.above,
            leave: dto.recover_below,
            hold: dto.hold,
        },
        size,
        |key| commands(key, dto.on_alert),
    )?;
    let critical = dto
        .critical
        .map(|critical| {
            level(
                &gauge,
                Level::Critical,
                LevelFields {
                    enter: critical.above,
                    leave: critical.recover_below,
                    hold: critical.hold,
                },
                size,
                |key| commands(key, critical.on_alert),
            )
        })
        .transpose()?;
    Ok(PartialSwap {
        above: own.enter,
        recover_below: own.leave,
        hold: own.hold,
        on_alert: own.on_alert,
        critical,
    })
}

/// The hold and the alert of one level of the memory pressure, named in an
/// error by that level's keys.
fn stage(
    level: Level,
    hold: Option<Seconds>,
    on_alert: Option<Vec<CommandActionDto>>,
) -> Result<PartialStage, ValueError> {
    let gauge = GaugeId::Pressure;
    Ok(PartialStage {
        hold: span(&health_rule(&gauge, Some(level), RuleField::Hold), hold)?,
        on_alert: commands(
            ReactionList {
                gauge: &gauge,
                level,
            },
            on_alert,
        )?,
    })
}

fn pressure(dto: PressureDto) -> Result<PartialPressure, ValueError> {
    let own = stage(Level::Warning, dto.hold, dto.on_alert)?;
    let critical = dto
        .critical
        .map(|critical| stage(Level::Critical, critical.hold, critical.on_alert))
        .transpose()?;
    Ok(PartialPressure {
        hold: own.hold,
        on_alert: own.on_alert,
        critical,
    })
}

/// The patterns of the `match` of a group of processes at `key`; each is named
/// by its position when it is refused. A pattern is made of `program`,
/// `any_arg` and `no_arg` alone.
fn group_patterns(
    key: &str,
    dtos: Option<Vec<GroupPatternDto>>,
) -> Result<Option<Vec<ProcessPattern>>, ValueError> {
    dtos.map(|dtos| {
        dtos.into_iter()
            .enumerate()
            .map(|(at, dto)| {
                values::group_pattern(
                    format!("{key}[{at}]"),
                    values::GroupPatternWords {
                        program: dto.program,
                        any_arg: dto.any_arg,
                        no_arg: dto.no_arg,
                    },
                )
            })
            .collect()
    })
    .transpose()
}

fn processes(gauge: &GaugeId, dto: ProcessesDto) -> Result<PartialProcesses, ValueError> {
    let key = |field| health_rule(gauge, None, field);
    let own = level(
        gauge,
        Level::Warning,
        LevelFields {
            enter: dto.above,
            leave: dto.recover_below,
            hold: dto.hold,
        },
        size,
        |key| commands(key, dto.on_alert),
    )?;
    let critical = dto
        .critical
        .map(|critical| {
            level(
                gauge,
                Level::Critical,
                LevelFields {
                    enter: critical.above,
                    leave: critical.recover_below,
                    hold: critical.hold,
                },
                size,
                |key| commands(key, critical.on_alert),
            )
        })
        .transpose()?;
    Ok(PartialProcesses {
        patterns: group_patterns(&key(RuleField::Match), dto.patterns)?,
        older_than: span(&key(RuleField::OlderThan), dto.older_than)?,
        larger_than: size(&key(RuleField::LargerThan), dto.larger_than)?,
        above: own.enter,
        recover_below: own.leave,
        hold: own.hold,
        on_alert: own.on_alert,
        critical,
    })
}

/// The tables of `[health.processes]`, by name. A name that no group can have
/// is refused naming its table.
fn processes_tables(
    dtos: BTreeMap<String, ProcessesDto>,
) -> Result<BTreeMap<GroupName, PartialProcesses>, ValueError> {
    dtos.into_iter()
        .map(|(raw, dto)| {
            let name = values::group_name(key::health_group_written(&raw), &raw)?;
            let gauge = GaugeId::Processes(name.clone());
            Ok((name, processes(&gauge, dto)?))
        })
        .collect()
}

/// The tables of `[health.disks]`, by name. A name that no disk can have is
/// refused naming its table.
fn disks(dtos: BTreeMap<String, DiskDto>) -> Result<BTreeMap<DiskName, PartialDisk>, ValueError> {
    dtos.into_iter()
        .map(|(raw, dto)| {
            let name = values::disk_name(key::health_disk_written(&raw), &raw)?;
            let gauge = GaugeId::Disk(DiskSlot::Named(name.clone()));
            Ok((name, disk(&gauge, dto)?))
        })
        .collect()
}

fn health(dto: HealthDto) -> Result<PartialHealth, ValueError> {
    Ok(PartialHealth {
        repeat_after: span(HealthKey::RepeatAfter.key(), dto.repeat_after)?,
        env: health_env(dto.env)?,
        schedules: schedules(dto.schedule)?,
        disk: dto
            .disk
            .map(|dto| disk(&GaugeId::Disk(DiskSlot::Main), dto))
            .transpose()?,
        disks: disks(dto.disks)?,
        memory: dto.memory.map(memory).transpose()?,
        swap: dto.swap.map(swap).transpose()?,
        pressure: dto.pressure.map(pressure).transpose()?,
        processes: processes_tables(dto.processes)?,
    })
}

/// The patterns of the list at `key`; each is named by its position when it is
/// refused.
fn patterns(
    key: &str,
    dtos: Option<Vec<PatternDto>>,
) -> Result<Option<Vec<ProcessPattern>>, ValueError> {
    dtos.map(|dtos| {
        dtos.into_iter()
            .enumerate()
            .map(|(at, dto)| {
                values::pattern(
                    format!("{key}[{at}]"),
                    values::PatternWords {
                        program: dto.program,
                        any_arg: dto.any_arg,
                        no_arg: dto.no_arg,
                        lead: dto.lead,
                        script: dto.script,
                    },
                )
            })
            .collect()
    })
    .transpose()
}

fn guard(dto: GuardDto) -> Result<PartialGuard, ValueError> {
    let mode = dto
        .mode
        .map(|raw| values::guard_mode(GuardKey::Mode.key(), &raw))
        .transpose()?;
    let stop_scope = dto
        .stop_scope
        .map(|raw| values::stop_scope(GuardKey::StopScope.key(), &raw))
        .transpose()?;
    Ok(PartialGuard {
        mode,
        confirm_after: span(GuardKey::ConfirmAfter.key(), dto.confirm_after)?,
        stop_grace: span(GuardKey::StopGrace.key(), dto.stop_grace)?,
        exempt_ancestors: patterns(GuardKey::ExemptAncestors.key(), dto.exempt_ancestors)?,
        stop_scope,
    })
}

/// One length of time of the value at `key`.
fn seconds(key: &str, written: Seconds) -> Result<Span, ValueError> {
    match written {
        Seconds::Whole(secs) => values::whole_seconds(key, secs),
        Seconds::Fraction(secs) => values::fractional_seconds(key, secs),
    }
}

fn span(key: &str, written: Option<Seconds>) -> Result<Option<Span>, ValueError> {
    written.map(|written| seconds(key, written)).transpose()
}

fn timing(dto: TimingDto) -> Result<PartialTiming, ValueError> {
    let mut timing = PartialTiming::default();
    // The DTO's field names are the file's shape; the keys in errors come from
    // the settings' table.
    let written = [
        (TimingKey::HeartbeatInterval, dto.heartbeat_interval),
        (TimingKey::HeartbeatWithin, dto.heartbeat_within),
        (TimingKey::PollInterval, dto.poll_interval),
        (TimingKey::WaiterStaleAfter, dto.waiter_stale_after),
        (TimingKey::WaitTimeout, dto.wait_timeout),
        (TimingKey::SignalGrace, dto.signal_grace),
        (TimingKey::DaemonTick, dto.daemon_tick),
        (TimingKey::GuardTick, dto.guard_tick),
        (TimingKey::ProbeTimeout, dto.probe_timeout),
        (TimingKey::WaitNoticeEvery, dto.wait_notice_every),
        (TimingKey::BurstSettle, dto.burst_settle),
    ];
    for (key, seconds) in written {
        *key.slot(&mut timing) = span(key.key(), seconds)?;
    }
    Ok(timing)
}

fn lanes(dtos: BTreeMap<String, LaneDto>) -> Result<BTreeMap<LaneName, PartialLane>, ValueError> {
    dtos.into_iter()
        .map(|(raw, dto)| {
            let key = key::lane(&raw);
            let name = values::name(key.clone(), &raw, LaneName::new)?;
            let kind = dto
                .kind
                .map(|kind| values::kind(key::lane_kind(&raw), &kind))
                .transpose()?;
            let capacities = dto
                .capacity
                .into_iter()
                .map(|(class, slots)| {
                    let class_key = key::lane_capacity(&raw, &class);
                    Ok((values::name(class_key, &class, ResourceClass::new)?, slots))
                })
                .collect::<Result<_, ValueError>>()?;
            let bursts = dto
                .burst
                .into_iter()
                .map(|(class, slots)| {
                    let class_key = key::lane_burst(&raw, &class);
                    Ok((values::name(class_key, &class, ResourceClass::new)?, slots))
                })
                .collect::<Result<_, ValueError>>()?;
            Ok((
                name,
                PartialLane {
                    kind,
                    capacities,
                    bursts,
                },
            ))
        })
        .collect()
}

fn recipes(
    dtos: BTreeMap<String, RecipeDto>,
) -> Result<BTreeMap<RecipeName, PartialRecipe>, ValueError> {
    dtos.into_iter()
        .map(|(raw, dto)| {
            let key = key::recipe(&raw);
            let name = values::name(key.clone(), &raw, RecipeName::new)?;
            let class = dto
                .class
                .map(|class| values::name(key::recipe_class(&raw), &class, ResourceClass::new))
                .transpose()?;
            let env = dto
                .env
                .into_iter()
                .map(|(variable, value)| {
                    let env_key = key::recipe_env(&raw, &variable);
                    Ok((values::name(env_key, &variable, EnvName::new)?, value))
                })
                .collect::<Result<_, ValueError>>()?;
            // `artifacts` is another name for `clean.dirs`: written in either
            // place it is the recipe's directory rules, and not in both.
            let (clean_dirs, clean_tool) = match dto.clean {
                Some(clean) => (clean.dirs, clean.tool),
                None => (None, None),
            };
            if dto.artifacts.is_some() && clean_dirs.is_some() {
                return Err(values::dirs_twice(key::recipe_clean_dirs(&raw)));
            }
            let (dirs_key, dirs) = if clean_dirs.is_some() {
                (key::recipe_clean_dirs(&raw), clean_dirs)
            } else {
                (key::recipe_artifacts(&raw), dto.artifacts)
            };
            let recipe = PartialRecipe {
                detect: dto.detect,
                class,
                env,
                heavy: patterns(&key::recipe_heavy(&raw), dto.heavy)?,
                light: patterns(&key::recipe_light(&raw), dto.light)?,
                heavy_add: patterns(&format!("{}_add", key::recipe_heavy(&raw)), dto.heavy_add)?,
                light_add: patterns(&format!("{}_add", key::recipe_light(&raw)), dto.light_add)?,
                value_flags: dto.value_flags,
                daemons: patterns(&key::recipe_daemons(&raw), dto.daemons)?,
                artifacts: artifacts(&dirs_key, dirs)?,
                tool: clean_tool
                    .map(|tool_dto| tool(ToolAt::Recipe(&name), tool_dto))
                    .transpose()?,
                output_clock: dto
                    .output_clock
                    .map(|text| values::output_clock(key::recipe_output_clock(&raw), &text))
                    .transpose()?,
            };
            Ok((name, recipe))
        })
        .collect()
}

/// The keys of the DTOs of a holding are the names the domain declares, so that
/// a key is spelled once ([`HoldingPart`], [`SizeCapPart`], [`ReclaimWhenPart`],
/// [`CensusKey`] and [`DaemonKey`]).
#[cfg(test)]
mod key_tests {
    use super::*;

    /// The keys a DTO says it has: what the refusal of a key it does not have
    /// lists as the ones expected.
    fn keys_of(text: &str) -> Vec<String> {
        let error = toml::from_str::<FileDto>(text).unwrap_err();
        let message = error.message();
        let (_, expected) = message
            .split_once("expected ")
            .unwrap_or_else(|| panic!("no list of keys in {message:?}"));
        let mut keys: Vec<String> = expected
            .split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect();
        keys.sort_unstable();
        keys
    }

    fn sorted(names: &[&str]) -> Vec<String> {
        let mut names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn the_keys_of_a_holding_are_the_parts_the_domain_names() {
        assert_eq!(
            keys_of("[[holdings]]\nbogus = 0\n"),
            sorted(&HoldingPart::NAMES)
        );
    }

    #[test]
    fn the_keys_of_a_cap_are_the_parts_the_domain_names() {
        assert_eq!(
            keys_of("[[holdings]]\nwarn_above = { bogus = 0 }\n"),
            sorted(&SizeCapPart::NAMES)
        );
    }

    #[test]
    fn the_forms_of_reclaim_when_are_the_parts_the_domain_names() {
        assert_eq!(
            keys_of("[[holdings]]\nreclaim_when = { bogus = 0 }\n"),
            sorted(&ReclaimWhenPart::NAMES)
        );
    }

    #[test]
    fn the_keys_of_the_census_end_the_keys_the_settings_name() {
        let tails: Vec<&str> = CensusKey::ALL
            .iter()
            .filter_map(|key| key.key().strip_prefix("census."))
            .collect();
        assert_eq!(tails.len(), CensusKey::ALL.len());
        assert_eq!(keys_of("[census]\nbogus = 0\n"), sorted(&tails));
    }

    #[test]
    fn the_keys_of_the_daemon_end_the_keys_the_settings_name() {
        let tails: Vec<&str> = DaemonKey::ALL
            .iter()
            .filter_map(|key| key.key().strip_prefix("daemon."))
            .collect();
        assert_eq!(tails.len(), DaemonKey::ALL.len());
        assert_eq!(keys_of("[daemon]\nbogus = 0\n"), sorted(&tails));
    }
}
