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
//!   Every entry may carry `min_interval` and `timeout` (seconds); `[health.env]`
//!   is a table of names and values. A `when`, of an entry or of a schedule,
//!   was removed: it is read as anything at all and refused naming its key.
//!   `[health.pressure]` has no limits, so its DTO has `hold`, `on_alert` and
//!   `critical` only and a key such as `below` is refused as unknown.
//!   `[[health.schedule]]` has its own DTO, and so do its `run` entries, which
//!   read `do` (`command` or `clean`) and `argv` only.
//! - The format is the one in [`config_toml`](super)'s module doc; only the
//!   shape is read here.
//! - A key that was removed ([`RemovedKey`], [`RemovedRecipeKey`]) is read as
//!   anything at all, so that whatever it holds, the file is refused naming
//!   it and what replaced it, before anything else of the file is read.
//!
//! # Errors
//!
//! [`ConfigReadError::Parse`] with the file as the origin: the TOML error
//! (with its line), or the key whose value has the wrong shape.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::IgnoredAny;

use super::values::{self, ValueError};
use super::{ConfigOrigin, ConfigReadError};
use crate::app::settings::key::{
    self, CensusKey, CleanupKey, DaemonKey, DefaultsKey, GuardKey, HealthKey, ProjectField,
    PushField, ReactionEntry, ReactionField, ReactionList, RemovedKey, RemovedRecipeKey, RuleField,
    ScheduleField, SpaceKey, StepEntry, StepField, TimingKey, health_rule,
};
use crate::app::settings::{
    PartialAges, PartialCensus, PartialCleanup, PartialDaemon, PartialDisk, PartialGuard,
    PartialHealth, PartialLane, PartialLevel, PartialMemory, PartialNotify, PartialPressure,
    PartialProcesses, PartialProject, PartialPush, PartialRecipe, PartialResource, PartialSchedule,
    PartialSettings, PartialSpace, PartialStage, PartialSwap, PartialTiming, PartialWorktrees,
    max_hold_key,
};
use crate::domain::guard::ProcessPattern;
use crate::domain::health::{
    Amount, Bytes, Cadence, Conditioned, DiskName, DiskReaction, DiskSlot, DoKind, DoPlace,
    GaugeId, GroupName, Level, Limit, NotHere, ScheduledReaction, alert_here,
};
use crate::domain::ids::{EnvName, LaneName, RecipeName, ResourceClass};
use crate::domain::job::{CommandLine, Priority};
use crate::domain::queue::HoldLimit;
use crate::domain::space::ResourceName;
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
    /// Removed ([`RemovedKey::Holdings`]): read as anything, to be refused.
    holdings: Option<IgnoredAny>,
    census: Option<CensusDto>,
    space: Option<SpaceDto>,
    #[serde(default)]
    max_hold: BTreeMap<String, HoldLimitDto>,
}

/// `[space]`: the root, the rules, the free space to recover above, the
/// resources, the ages by kind and the claims by class. The names are the
/// last parts of the keys of [`SpaceKey`].
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SpaceDto {
    root: Option<String>,
    allow: Option<Vec<String>>,
    deny: Option<Vec<String>>,
    recover_above: Option<SizeDto>,
    resources: Option<Vec<ResourceDto>>,
    ages: Option<BTreeMap<String, AgesDto>>,
    claims: Option<BTreeMap<String, Vec<String>>>,
}

/// One entry of `[[space.resources]]`. `name`, `kind` and `locations` are
/// required; `copies` is 1 unless written.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourceDto {
    name: Option<String>,
    kind: Option<String>,
    locations: Option<Vec<String>>,
    copies: Option<u16>,
}

/// `[space.ages.<kind>]`: seconds untouched before idle, and before stale.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgesDto {
    idle_after: Option<Seconds>,
    stale_after: Option<Seconds>,
}

/// One value of `[max_hold]`: seconds, or `"none"`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum HoldLimitDto {
    Seconds(Seconds),
    Text(String),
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

/// `[cleanup]`: `max_hold` and `keep`. The other fields are the keys that were
/// removed ([`RemovedKey`]), read as anything so that the file is refused
/// naming them.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanupDto {
    max_hold: Option<Seconds>,
    keep: Option<Vec<String>>,
    mode: Option<IgnoredAny>,
    idle_after: Option<IgnoredAny>,
    roots: Option<IgnoredAny>,
    work_budget: Option<IgnoredAny>,
    targets: Option<IgnoredAny>,
    sweep_budget: Option<IgnoredAny>,
    sweeps: Option<IgnoredAny>,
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
    /// Removed: read only to refuse it.
    when: Option<IgnoredAny>,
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
    /// Removed: read only to refuse it.
    when: Option<IgnoredAny>,
    min_interval: Option<Seconds>,
    timeout: Option<Seconds>,
}

/// One entry of `[[health.schedule]]`. A field that is missing is refused
/// naming its key, and so is an entry that has both `every` and `at` or
/// neither, and one that still writes `when`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleDto {
    name: Option<String>,
    every: Option<Seconds>,
    at: Option<String>,
    /// Removed: read only to refuse it.
    when: Option<IgnoredAny>,
    timeout: Option<Seconds>,
    run: Option<Vec<RunActionDto>>,
}

/// One entry of the `run` list of a schedule. What a schedule does is a
/// command or the cleaning of every volume, and the entry has no terms of its
/// own: the time limit is the schedule's.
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
    /// Removed ([`RemovedRecipeKey`]): read as anything, to be refused.
    artifacts: Option<IgnoredAny>,
    /// Removed ([`RemovedRecipeKey`]): read as anything, to be refused.
    clean: Option<IgnoredAny>,
    /// Removed ([`RemovedRecipeKey`]): read as anything, to be refused.
    output_clock: Option<IgnoredAny>,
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

/// Refuses the first key of the file that was removed, naming it and what
/// replaced it: the keys of `[cleanup]` and `[[holdings]]` in the order of
/// [`RemovedKey::ALL`], then the recipes in name order.
fn refuse_removed(dto: &FileDto) -> Result<(), ValueError> {
    let cleanup = &dto.cleanup;
    let written = |removed: RemovedKey| match removed {
        RemovedKey::CleanupMode => cleanup.mode.is_some(),
        RemovedKey::CleanupIdleAfter => cleanup.idle_after.is_some(),
        RemovedKey::CleanupRoots => cleanup.roots.is_some(),
        RemovedKey::CleanupWorkBudget => cleanup.work_budget.is_some(),
        RemovedKey::CleanupTargets => cleanup.targets.is_some(),
        RemovedKey::CleanupSweepBudget => cleanup.sweep_budget.is_some(),
        RemovedKey::CleanupSweeps => cleanup.sweeps.is_some(),
        RemovedKey::Holdings => dto.holdings.is_some(),
    };
    if let Some(removed) = RemovedKey::ALL
        .into_iter()
        .find(|removed| written(*removed))
    {
        return Err(values::removed(removed.key(), removed.instead()));
    }
    for (raw, recipe) in &dto.recipes {
        let written = |removed: RemovedRecipeKey| match removed {
            RemovedRecipeKey::Artifacts => recipe.artifacts.is_some(),
            RemovedRecipeKey::Clean => recipe.clean.is_some(),
            RemovedRecipeKey::OutputClock => recipe.output_clock.is_some(),
        };
        if let Some(removed) = RemovedRecipeKey::ALL
            .into_iter()
            .find(|removed| written(*removed))
        {
            return Err(values::removed(removed.key(raw), removed.instead()));
        }
    }
    Ok(())
}

fn layer(dto: FileDto) -> Result<PartialSettings, ValueError> {
    refuse_removed(&dto)?;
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
        census: dto.census.map(census).transpose()?,
        space: dto.space.map(space).transpose()?,
        max_hold: max_hold(dto.max_hold)?,
    })
}

/// `[space]`. A resource's `name`, `kind` and `locations` are required, a kind
/// is one of the domain's names, and a name is checked; whether the rules
/// parse and the ages are in order are the layering's checks.
fn space(dto: SpaceDto) -> Result<PartialSpace, ValueError> {
    let recover_above = size(SpaceKey::RecoverAbove.key(), dto.recover_above)?;
    let resources = dto
        .resources
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(index, entry)| space_resource(index, entry))
        .collect::<Result<Vec<_>, _>>()?;
    let mut ages = BTreeMap::new();
    for (raw, entry) in dto.ages.unwrap_or_default() {
        let kind = values::space_kind(SpaceKey::Ages.key(), &raw)?;
        let partial = PartialAges {
            idle_after: span(&key::space_ages_key(&raw, "idle_after"), entry.idle_after)?,
            stale_after: span(&key::space_ages_key(&raw, "stale_after"), entry.stale_after)?,
        };
        ages.insert(kind, partial);
    }
    let mut claims = BTreeMap::new();
    for (raw, names) in dto.claims.unwrap_or_default() {
        let class = values::name(key::space_claim_key(&raw, None), &raw, ResourceClass::new)?;
        let names = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                values::name(
                    key::space_claim_key(&raw, Some(index)),
                    name,
                    ResourceName::new,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        claims.insert(class, names);
    }
    Ok(PartialSpace {
        root: dto.root.map(PathBuf::from),
        allow: dto.allow.unwrap_or_default(),
        deny: dto.deny.unwrap_or_default(),
        recover_above,
        resources,
        ages,
        claims,
    })
}

/// One entry of `[[space.resources]]`, named by its position.
fn space_resource(index: usize, dto: ResourceDto) -> Result<PartialResource, ValueError> {
    let field = |name: &str| key::space_entry_key(SpaceKey::Resources, index, Some(name));
    let name = dto
        .name
        .ok_or_else(|| values::space_missing(field("name")))?;
    let kind = dto
        .kind
        .ok_or_else(|| values::space_missing(field("kind")))?;
    let locations = dto
        .locations
        .ok_or_else(|| values::space_missing(field("locations")))?;
    Ok(PartialResource {
        name: values::name(field("name"), &name, ResourceName::new)?,
        kind: values::space_kind(field("kind"), &kind)?,
        locations,
        copies: dto.copies.unwrap_or(1),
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

/// `[cleanup]`: `max_hold` and `keep` (the keys that were removed are refused
/// before, by [`refuse_removed`]).
fn cleanup(dto: CleanupDto) -> Result<PartialCleanup, ValueError> {
    Ok(PartialCleanup {
        max_hold: span(CleanupKey::MaxHold.key(), dto.max_hold)?,
        keep: dto
            .keep
            .map(|paths| paths.into_iter().map(PathBuf::from).collect()),
    })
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
                    let min_interval = cooldown(at, entry.when.is_some(), entry.min_interval)?;
                    let limit = limit(at, entry.timeout)?;
                    let line = pending.build(entry.argv).map_err(|error| {
                        values::invalid_do(&at.field(ReactionField::Argv), error)
                    })?;
                    Ok(Conditioned::limited(line, min_interval, limit))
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
                    let min_interval = cooldown(at, entry.when.is_some(), entry.min_interval)?;
                    let limit = limit(at, entry.timeout)?;
                    let what = pending.build(entry.argv).map_err(|error| {
                        values::invalid_do(&at.field(ReactionField::Argv), error)
                    })?;
                    Ok(Conditioned::limited(what, min_interval, limit))
                })
                .collect()
        })
        .transpose()
}

/// What `when` was removed for: the words a file that still writes it is
/// refused with.
const WHEN_REMOVED: &str = "a reaction is no longer held for a quiet machine; the shortage is \
    the trigger, and a reaction runs at every round its `min_interval` allows";

/// The cooldown of one `on_alert` entry: `min_interval`, none unless written.
/// A zero is passed on, because refusing it is the layering's check. An entry
/// that writes `when` (`has_when`) is refused naming that key: it was removed.
fn cooldown(
    entry: ReactionEntry<'_>,
    has_when: bool,
    min_interval: Option<Seconds>,
) -> Result<Option<Span>, ValueError> {
    if has_when {
        return Err(values::removed(
            entry.field(ReactionField::When),
            WHEN_REMOVED.to_owned(),
        ));
    }
    span(&entry.field(ReactionField::MinInterval), min_interval)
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
    if dto.when.is_some() {
        return Err(values::removed(
            at(ScheduleField::When),
            "a schedule is no longer held for a quiet machine; it runs at the first round it \
             is due and the reaction loop is free"
                .to_owned(),
        ));
    }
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
            };
            Ok((name, recipe))
        })
        .collect()
}

/// The keys of the DTOs are the names the settings declare, so that a key is
/// spelled once ([`CensusKey`], [`DaemonKey`], [`SpaceKey`], and the removed
/// keys of [`RemovedKey`] and [`RemovedRecipeKey`]).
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
    fn the_keys_of_space_end_the_keys_the_settings_name() {
        let tails: Vec<&str> = SpaceKey::ALL
            .iter()
            .filter_map(|key| key.key().strip_prefix("space."))
            .collect();
        assert_eq!(tails.len(), SpaceKey::ALL.len());
        assert_eq!(keys_of("[space]\nbogus = 0\n"), sorted(&tails));
    }

    #[test]
    fn the_keys_of_cleanup_are_the_ones_it_has_and_the_ones_that_were_removed() {
        let mut names: Vec<&str> = CleanupKey::ALL
            .iter()
            .filter_map(|key| key.key().strip_prefix("cleanup."))
            .collect();
        names.extend(
            RemovedKey::ALL
                .iter()
                .filter_map(|key| key.key().strip_prefix("cleanup.")),
        );
        assert_eq!(keys_of("[cleanup]\nbogus = 0\n"), sorted(&names));
    }

    #[test]
    fn every_removed_key_of_a_recipe_is_a_key_the_recipe_reads_to_refuse_it() {
        let keys = keys_of("[recipes.cargo]\nbogus = 0\n");
        for removed in RemovedRecipeKey::ALL {
            assert!(
                keys.contains(&removed.name().to_owned()),
                "{}",
                removed.name()
            );
        }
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
