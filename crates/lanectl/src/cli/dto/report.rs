//! The JSON of `status` and `config show`.

use std::collections::BTreeMap;

use lanectl::app::settings::ConfigValue;
use lanectl::app::{Change, ConfigLine, ExpiringLease, LaneStatus, StatusReport, WaitingEntry};
use lanectl::domain::cleanup::{ArtifactRule, CleanTool, ParsedSweep, TargetRule};
use lanectl::domain::guard::ProcessPattern;
use lanectl::domain::health::{
    Cadence, DiskReaction, DoKind, Limit, ReactionTerms, Schedule, ScheduledReaction, When,
};
use lanectl::domain::holding::Holding;
use lanectl::domain::inbox::PushRule;
use lanectl::domain::job::{CommandLine, JobState, Work, WorkKind};
use lanectl::domain::lane::{LaneKind, Slot};
use lanectl::domain::lease::ActiveLease;
use lanectl::domain::queue::Placement;
use lanectl::domain::time::Span;
use serde::Serialize;

use super::clean::{CleaningDto, SweepActionDto, top_level_program};
use super::daemon::{DaemonStateDto, WhyDto};
use super::guard::GuardDto;
use super::health::HealthDto;
use super::keep::KeepDto;
use super::{LeaseExpiryDto, WaitReasonDto};
use crate::cli::error::causes;
use crate::cli::exit::DaemonConfig;
use crate::cli::text::lane_kind;

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum WorkKindDto {
    Command,
    Manual,
}

impl From<WorkKind> for WorkKindDto {
    fn from(kind: WorkKind) -> Self {
        match kind {
            WorkKind::Command => Self::Command,
            WorkKind::Manual => Self::Manual,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum WorkDto {
    Command { program: String, args: Vec<String> },
    Manual { what: String },
}

impl From<&Work> for WorkDto {
    fn from(work: &Work) -> Self {
        match work {
            Work::Command(line) => Self::Command {
                program: line.program().to_owned(),
                args: line.args().to_vec(),
            },
            Work::Manual { what } => Self::Manual { what: what.clone() },
        }
    }
}

#[derive(Debug, Serialize)]
struct LeaseDto {
    lease: String,
    owner: String,
    class: String,
    work: WorkKindDto,
    granted_at_micros: i64,
    heartbeat_at_micros: i64,
    /// `burst` for a lease granted above the capacity; left out for one
    /// within it, so such a lease is written as it always was.
    #[serde(skip_serializing_if = "Option::is_none")]
    slot: Option<&'static str>,
}

impl LeaseDto {
    /// `lease`, granted in `slot`.
    fn of(lease: &ActiveLease, slot: Slot) -> Self {
        Self {
            lease: lease.id().to_string(),
            owner: lease.holder().name().to_string(),
            class: lease.class().to_string(),
            work: lease.kind().into(),
            granted_at_micros: lease.granted_at().as_micros(),
            heartbeat_at_micros: lease.heartbeat_at().as_micros(),
            slot: match slot {
                Slot::Capacity => None,
                Slot::Burst => Some(slot.name()),
            },
        }
    }
}

impl From<&ActiveLease> for LeaseDto {
    /// A lease whose slot is not known here (one the next command reclaims)
    /// is written as one within the capacity.
    fn from(lease: &ActiveLease) -> Self {
        Self::of(lease, Slot::Capacity)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum LaneKindDto {
    Local,
    Ssh,
    CiRunner,
    ManagedEnv,
}

impl From<LaneKind> for LaneKindDto {
    fn from(kind: LaneKind) -> Self {
        match kind {
            LaneKind::Local => Self::Local,
            LaneKind::Ssh => Self::Ssh,
            LaneKind::CiRunner => Self::CiRunner,
            LaneKind::ManagedEnv => Self::ManagedEnv,
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct LaneDto {
    name: String,
    kind: LaneKindDto,
    capacities: BTreeMap<String, u32>,
    /// Left out when no burst is written, so a lane without one is written as
    /// it always was.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    bursts: BTreeMap<String, u32>,
    leases: Vec<LeaseDto>,
}

impl From<&LaneStatus> for LaneDto {
    fn from(lane: &LaneStatus) -> Self {
        Self {
            name: lane.name.to_string(),
            kind: lane.kind.into(),
            capacities: lane
                .capacities
                .iter()
                .map(|(class, capacity)| (class.to_string(), capacity.get()))
                .collect(),
            bursts: lane
                .bursts
                .iter()
                .map(|(class, burst)| (class.to_string(), burst.get()))
                .collect(),
            leases: lane
                .leases
                .iter()
                .map(|lease| {
                    let slot = if lane.burst_leases.contains(&lease.id()) {
                        Slot::Burst
                    } else {
                        Slot::Capacity
                    };
                    LeaseDto::of(lease, slot)
                })
                .collect(),
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct ExpiringDto {
    lane: String,
    reason: LeaseExpiryDto,
    #[serde(flatten)]
    lease: LeaseDto,
}

impl From<&ExpiringLease> for ExpiringDto {
    fn from(expiring: &ExpiringLease) -> Self {
        Self {
            lane: expiring.lease.lane().to_string(),
            reason: expiring.reason.into(),
            lease: (&expiring.lease).into(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PlacementDto {
    Open { lane: String },
    Burst { lane: String },
    Waiting { ahead: usize, reason: WaitReasonDto },
}

impl From<&Placement> for PlacementDto {
    fn from(placement: &Placement) -> Self {
        match placement {
            Placement::Open { lane } => Self::Open {
                lane: lane.to_string(),
            },
            Placement::Burst { lane } => Self::Burst {
                lane: lane.to_string(),
            },
            Placement::Waiting { ahead, reason } => Self::Waiting {
                ahead: *ahead,
                reason: reason.into(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct WaitingDto {
    job: String,
    owner: String,
    class: String,
    priority: i8,
    work: WorkDto,
    queued_at_micros: Option<i64>,
    placement: PlacementDto,
}

impl From<&WaitingEntry> for WaitingDto {
    fn from(entry: &WaitingEntry) -> Self {
        let job = &entry.job;
        let queued_at_micros = match job.state() {
            JobState::Queued { queued_at, .. } => Some(queued_at.as_micros()),
            _ => None,
        };
        Self {
            job: job.id().to_string(),
            owner: job.owner().name().to_string(),
            class: job.class().to_string(),
            priority: job.priority().get(),
            work: job.work().into(),
            queued_at_micros,
            placement: (&entry.placement).into(),
        }
    }
}

/// The JSON of `status`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum StatusDto {
    Status {
        lanes: Vec<LaneDto>,
        expiring: Vec<ExpiringDto>,
        waiting: Vec<WaitingDto>,
        cleaning: Vec<CleaningDto>,
        keeps: Vec<KeepDto>,
        daemon: DaemonStateDto,
        guard: GuardDto,
        health: HealthDto,
    },
}

impl From<&StatusReport> for StatusDto {
    fn from(report: &StatusReport) -> Self {
        Self::Status {
            lanes: report.lanes.iter().map(LaneDto::from).collect(),
            expiring: report.expiring.iter().map(ExpiringDto::from).collect(),
            waiting: report.waiting.iter().map(WaitingDto::from).collect(),
            cleaning: report.cleanings.iter().map(CleaningDto::from).collect(),
            keeps: report.keeps.iter().map(KeepDto::from).collect(),
            daemon: DaemonStateDto::of(&report.daemon, &report.from),
            guard: (&report.guard).into(),
            health: (&report.health).into(),
        }
    }
}

/// What an alert does, as the settings file writes it. A cleaning has no
/// `argv`, and a command always has at least its program. `when` and
/// `min_interval` (seconds) are there only when the entry has terms, so an
/// entry without any is the document it always was.
#[derive(Debug, Serialize)]
struct ActionDto {
    #[serde(rename = "do")]
    action: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    argv: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_interval: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout: Option<f64>,
}

impl ActionDto {
    fn command(line: &CommandLine, terms: &ReactionTerms, limit: Limit) -> Self {
        Self::with_terms(DoKind::Command, line.words(), terms, limit)
    }

    fn with_terms(action: DoKind, argv: Vec<String>, terms: &ReactionTerms, limit: Limit) -> Self {
        Self {
            action: action.name(),
            argv,
            when: (terms.when != When::Always).then(|| terms.when.name()),
            min_interval: terms
                .min_interval
                .map(|interval| interval.as_micros() as f64 / 1_000_000.0),
            timeout: match limit {
                Limit::None => None,
                Limit::Within(span) => Some(span.as_micros() as f64 / 1_000_000.0),
            },
        }
    }
}

/// One schedule, as the settings file writes it. `when` is there only when it
/// is not `always`, and exactly one of `every` (seconds) and `at` (a time of
/// day with its offset) is there.
#[derive(Debug, Serialize)]
struct ScheduleDto {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    every: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<&'static str>,
    timeout: f64,
    run: Vec<RunDto>,
}

/// One entry of a schedule's `run`: a cleaning has no `argv`.
#[derive(Debug, Serialize)]
struct RunDto {
    #[serde(rename = "do")]
    action: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    argv: Vec<String>,
    /// The project a removal of worktrees is for; every project when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
}

impl From<&Schedule> for ScheduleDto {
    fn from(schedule: &Schedule) -> Self {
        let seconds = |span: Span| span.as_micros() as f64 / 1_000_000.0;
        let (every, at) = match schedule.cadence() {
            Cadence::Every(every) => (Some(seconds(every)), None),
            Cadence::Daily(time) => (None, Some(time.to_string())),
        };
        Self {
            name: schedule.name().as_str().to_owned(),
            every,
            at,
            when: (schedule.when() != When::Always).then(|| schedule.when().name()),
            timeout: seconds(schedule.timeout()),
            run: schedule
                .run()
                .iter()
                .map(|step| {
                    let (argv, project) = match step {
                        ScheduledReaction::Command(line) => (line.words(), None),
                        ScheduledReaction::CleanAll | ScheduledReaction::Census => {
                            (Vec::new(), None)
                        }
                        ScheduledReaction::Worktrees(project) => {
                            (Vec::new(), project.as_ref().map(ToString::to_string))
                        }
                    };
                    RunDto {
                        action: step.kind().name(),
                        argv,
                        project,
                    }
                })
                .collect(),
        }
    }
}

/// One output directory of a recipe, as the settings file writes it.
#[derive(Debug, Serialize)]
struct ArtifactDto {
    dir: String,
    beside: Vec<String>,
    cachedir_tag: bool,
}

impl From<&ArtifactRule> for ArtifactDto {
    fn from(rule: &ArtifactRule) -> Self {
        Self {
            dir: rule.dir().to_string(),
            beside: rule.beside().to_vec(),
            cachedir_tag: rule.cachedir_tag(),
        }
    }
}

/// A tool, as the settings file writes it.
#[derive(Debug, Serialize)]
struct ToolDto {
    program: String,
    args: Vec<String>,
    scope: &'static str,
}

impl From<&CleanTool> for ToolDto {
    fn from(tool: &CleanTool) -> Self {
        Self {
            program: tool.program().to_string(),
            args: tool.args().to_vec(),
            scope: tool.scope().name(),
        }
    }
}

/// One entry of `cleanup.targets`, as the settings file writes it.
#[derive(Debug, Serialize)]
struct TargetDto {
    under: String,
    tool: ToolDto,
}

impl From<&TargetRule> for TargetDto {
    fn from(rule: &TargetRule) -> Self {
        Self {
            under: rule.under.to_string(),
            tool: ToolDto::from(&rule.tool),
        }
    }
}

/// One entry of `cleanup.sweeps`, as the settings file writes it, with its
/// `action` (`program`, `remove` or `empty`). A program sweep keeps `program`
/// and `args` at the top, as before the action was there; a future version will
/// have them in the action only. A sweep that is blocked by every recipe has no
/// `blocked_by`, as in the file.
#[derive(Debug, Serialize)]
struct SweepDto {
    name: String,
    action: SweepActionDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    program: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<Vec<String>>,
    frees: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    blocked_by: Vec<String>,
}

impl From<&ParsedSweep> for SweepDto {
    fn from(sweep: &ParsedSweep) -> Self {
        let action = sweep.action();
        let (program, args) = top_level_program(&action);
        Self {
            name: sweep.name().to_string(),
            action: (&action).into(),
            program,
            args,
            frees: sweep.frees().to_string(),
            blocked_by: sweep.blocked_by().iter().map(ToString::to_string).collect(),
        }
    }
}

/// One entry of `holdings`: what holds the space, and where.
#[derive(Debug, Serialize)]
struct HoldingDto {
    name: String,
    kind: &'static str,
    root: String,
}

impl From<&Holding> for HoldingDto {
    fn from(holding: &Holding) -> Self {
        Self {
            name: holding.name().to_string(),
            kind: holding.kind().name(),
            root: holding.root().to_string(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum ValueDto {
    Text(String),
    Bool(bool),
    Integer(i64),
    Seconds(f64),
    List(Vec<String>),
    Processes(Vec<PatternDto>),
    Actions(Vec<ActionDto>),
    Artifacts(Vec<ArtifactDto>),
    Tool(Option<ToolDto>),
    Targets(Vec<TargetDto>),
    Sweeps(Vec<SweepDto>),
    Holdings(Vec<HoldingDto>),
    Schedules(Vec<ScheduleDto>),
    Pushes(Vec<PushDto>),
}

/// One push rule, as the settings file writes it.
#[derive(Debug, Serialize)]
struct PushDto {
    name: String,
    kinds: Vec<&'static str>,
    argv: Vec<String>,
    timeout: f64,
}

impl From<&PushRule> for PushDto {
    fn from(rule: &PushRule) -> Self {
        let mut argv = vec![rule.argv().program().to_owned()];
        argv.extend(rule.argv().args().iter().cloned());
        Self {
            name: rule.name().as_str().to_owned(),
            kinds: rule
                .kinds()
                .iter()
                .map(|kind| kind.log_kind().name())
                .collect(),
            argv,
            timeout: rule.timeout().as_micros() as f64 / 1_000_000.0,
        }
    }
}

impl From<&ConfigValue> for ValueDto {
    fn from(value: &ConfigValue) -> Self {
        match value {
            ConfigValue::Class(class) => Self::Text(class.to_string()),
            ConfigValue::Priority(priority) => Self::Integer(i64::from(priority.get())),
            ConfigValue::Span(span) => Self::Seconds(span.as_micros() as f64 / 1_000_000.0),
            ConfigValue::Capacity(capacity) => Self::Integer(i64::from(capacity.get())),
            ConfigValue::Kind(kind) => Self::Text(lane_kind(*kind).to_owned()),
            ConfigValue::Patterns(patterns) => Self::List(patterns.clone()),
            ConfigValue::Text(text) => Self::Text(text.clone()),
            ConfigValue::Bool(on) => Self::Bool(*on),
            ConfigValue::GuardMode(mode) => Self::Text(mode.name().to_owned()),
            ConfigValue::StopScope(scope) => Self::Text(scope.name().to_owned()),
            ConfigValue::OutputClock(clock) => Self::Text(clock.name().to_owned()),
            ConfigValue::Processes(patterns) => {
                Self::Processes(patterns.iter().map(PatternDto::from).collect())
            }
            ConfigValue::Size(size) => Self::Text(size.unit_text()),
            ConfigValue::Amount(amount) => Self::Text(amount.unit_text()),
            ConfigValue::Path(path) => Self::Text(path.display().to_string()),
            ConfigValue::Paths(paths) => Self::List(
                paths
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect(),
            ),
            ConfigValue::Commands(commands) => Self::Actions(
                commands
                    .iter()
                    .map(|step| ActionDto::command(&step.what, &step.terms, step.limit))
                    .collect(),
            ),
            ConfigValue::Reactions(reactions) => Self::Actions(
                reactions
                    .iter()
                    .map(|step| {
                        let argv = match &step.what {
                            DiskReaction::Command(line) => line.words(),
                            DiskReaction::Clean | DiskReaction::Census => Vec::new(),
                        };
                        ActionDto::with_terms(step.what.kind(), argv, &step.terms, step.limit)
                    })
                    .collect(),
            ),
            ConfigValue::Schedules(schedules) => {
                Self::Schedules(schedules.iter().map(ScheduleDto::from).collect())
            }
            ConfigValue::Pushes(rules) => Self::Pushes(rules.iter().map(PushDto::from).collect()),
            ConfigValue::CleanMode(mode) => Self::Text(mode.name().to_owned()),
            ConfigValue::Artifacts(rules) => {
                Self::Artifacts(rules.iter().map(ArtifactDto::from).collect())
            }
            ConfigValue::Tool(tool) => Self::Tool(tool.as_ref().map(ToolDto::from)),
            ConfigValue::Targets(rules) => {
                Self::Targets(rules.iter().map(TargetDto::from).collect())
            }
            ConfigValue::Sweeps(sweeps) => {
                Self::Sweeps(sweeps.iter().map(SweepDto::from).collect())
            }
            ConfigValue::Holdings(holdings) => {
                Self::Holdings(holdings.iter().map(HoldingDto::from).collect())
            }
            ConfigValue::Count(count) => Self::Integer(i64::from(*count)),
        }
    }
}

/// A process pattern, as the settings file writes it.
#[derive(Debug, Serialize)]
struct PatternDto {
    program: Vec<String>,
    any_arg: Vec<String>,
    no_arg: Vec<String>,
    lead: Vec<String>,
    script: Vec<String>,
}

impl From<&ProcessPattern> for PatternDto {
    fn from(pattern: &ProcessPattern) -> Self {
        Self {
            program: pattern.program().to_vec(),
            any_arg: pattern.any_arg().to_vec(),
            no_arg: pattern.no_arg().to_vec(),
            lead: pattern.lead().to_vec(),
            script: pattern.script().to_vec(),
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct SettingDto {
    key: String,
    value: ValueDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<&'static str>,
}

/// The JSON of `config show`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum ConfigDto {
    Config { settings: Vec<SettingDto> },
}

impl From<&[ConfigLine]> for ConfigDto {
    fn from(lines: &[ConfigLine]) -> Self {
        Self::Config {
            settings: lines
                .iter()
                .map(|line| SettingDto {
                    key: line.key.clone(),
                    value: (&line.value).into(),
                    origin: line.layer.map(|layer| layer.as_str()),
                })
                .collect(),
        }
    }
}

/// A setting that differs between the daemon and this call, with its value on
/// each side in the form `config show --json` gives (`null` when that side has
/// none).
#[derive(Debug, Serialize)]
pub(super) struct ChangeDto {
    key: String,
    daemon: Option<ValueDto>,
    here: Option<ValueDto>,
}

impl From<&Change> for ChangeDto {
    fn from(change: &Change) -> Self {
        Self {
            key: change.key.clone(),
            daemon: change.daemon.as_ref().map(ValueDto::from),
            here: change.here.as_ref().map(ValueDto::from),
        }
    }
}

/// The JSON of `config show --daemon`: the settings in the form of `config show
/// --json`, or, when there are none, why (`no_record`, `withheld` with its
/// `reason`, or `unreadable` with the `error` and its causes).
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum DaemonConfigDto {
    Config {
        settings: Vec<SettingDto>,
    },
    #[serde(rename = "config_unavailable")]
    Unavailable {
        #[serde(flatten)]
        why: WhyDto,
    },
}

impl From<&DaemonConfig> for DaemonConfigDto {
    fn from(shown: &DaemonConfig) -> Self {
        match shown {
            DaemonConfig::Lines(lines) => match ConfigDto::from(lines.as_slice()) {
                ConfigDto::Config { settings } => Self::Config { settings },
            },
            DaemonConfig::NoRecord => Self::Unavailable {
                why: WhyDto::NoRecord,
            },
            DaemonConfig::Withheld(reason) => Self::Unavailable {
                why: WhyDto::Withheld {
                    reason: (*reason).into(),
                },
            },
            DaemonConfig::Unreadable(error) => Self::Unavailable {
                why: WhyDto::Unreadable {
                    error: causes(error),
                },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::json_of;
    use super::*;
    use crate::cli::exit::CliOutcome;
    use crate::cli::testkit;
    use lanectl::app::Layer;
    use lanectl::domain::queue::WaitReason;
    use lanectl::domain::time::Span;
    use serde_json::json;

    #[test]
    fn status_lists_each_lane_with_its_leases() {
        let (_, lease) = testkit::granted();
        let status = json_of(CliOutcome::Status(testkit::status_holding(lease.clone())));
        assert_eq!(
            status,
            json!({
                "outcome": "status",
                "lanes": [{
                    "name": "local",
                    "kind": "local",
                    "capacities": {"build": 1},
                    "leases": [{
                        "lease": lease.id().to_string(),
                        "owner": "alpha",
                        "class": "build",
                        "work": "manual",
                        "granted_at_micros": 1_000_000,
                        "heartbeat_at_micros": 1_000_000,
                    }],
                }],
                "expiring": [],
                "waiting": [],
                "cleaning": [],
                "keeps": [],
                "daemon": {"state": "never_ran"},
                "guard": {
                    "mode": "shadow",
                    "current": true,
                    "strays": [],
                    "recently_cleared": [],
                    "loads": [],
                },
                "health": {"current": true, "watched": []},
            })
        );
    }

    #[test]
    fn a_lease_granted_above_the_capacity_says_its_slot_and_one_within_it_does_not() {
        let (_, lease) = testkit::granted();
        let within = json_of(CliOutcome::Status(testkit::status_holding(lease.clone())));
        assert!(within["lanes"][0]["leases"][0].get("slot").is_none());

        let mut report = testkit::status_holding(lease.clone());
        report
            .lanes
            .first_mut()
            .unwrap()
            .burst_leases
            .insert(lease.id());
        let above = json_of(CliOutcome::Status(report));
        assert_eq!(
            above["lanes"][0]["leases"][0],
            json!({
                "lease": lease.id().to_string(),
                "owner": "alpha",
                "class": "build",
                "work": "manual",
                "granted_at_micros": 1_000_000,
                "heartbeat_at_micros": 1_000_000,
                "slot": "burst",
            })
        );
    }

    #[test]
    fn a_lane_with_a_burst_writes_it_next_to_its_capacities_and_a_burst_placement_names_its_lane() {
        let (_, lease) = testkit::granted();
        let mut report = testkit::status_holding(lease);
        let lane = report.lanes.first_mut().unwrap();
        let class = lane.capacities.keys().next().unwrap().clone();
        lane.bursts
            .insert(class, lanectl::domain::lane::Capacity::new(3).unwrap());
        let status = json_of(CliOutcome::Status(report));
        assert_eq!(status["lanes"][0]["bursts"], json!({"build": 3}));
        assert_eq!(status["lanes"][0]["capacities"], json!({"build": 1}));

        let burst = Placement::Burst {
            lane: lanectl::domain::ids::LaneName::new("local").unwrap(),
        };
        assert_eq!(
            serde_json::to_value(PlacementDto::from(&burst)).unwrap(),
            json!({"kind": "burst", "lane": "local"})
        );
        let short = Placement::Waiting {
            ahead: 0,
            reason: WaitReason::ResourcesShort,
        };
        assert_eq!(
            serde_json::to_value(PlacementDto::from(&short)).unwrap(),
            json!({"kind": "waiting", "ahead": 0, "reason": {"kind": "resources_short"}})
        );
    }

    #[test]
    fn status_shows_a_waiting_job_with_its_placement() {
        let (mut queue, _) = testkit::granted();
        let job = testkit::waiting_behind(&mut queue);
        let entry = WaitingEntry {
            job: job.clone(),
            placement: Placement::Waiting {
                ahead: 0,
                reason: WaitReason::BehindOthers,
            },
        };
        let mut report = testkit::empty_status();
        report.waiting.push(entry);
        assert_eq!(
            json_of(CliOutcome::Status(report)),
            json!({
                "outcome": "status",
                "lanes": [],
                "expiring": [],
                "waiting": [{
                    "job": job.id().to_string(),
                    "owner": "beta",
                    "class": "build",
                    "priority": 3,
                    "work": {"kind": "manual", "what": "testing"},
                    "queued_at_micros": 5_000_000,
                    "placement": {
                        "kind": "waiting",
                        "ahead": 0,
                        "reason": {"kind": "behind_others"},
                    },
                }],
                "cleaning": [],
                "keeps": [],
                "daemon": {"state": "never_ran"},
                "guard": {
                    "mode": "shadow",
                    "current": true,
                    "strays": [],
                    "recently_cleared": [],
                    "loads": [],
                },
                "health": {"current": true, "watched": []},
            })
        );
    }

    #[test]
    fn config_lines_show_the_origin_only_when_it_was_asked_for() {
        let lines = |layer| {
            vec![ConfigLine {
                key: "timing.poll_interval".into(),
                value: ConfigValue::Span(Span::from_micros(500_000)),
                layer,
            }]
        };
        assert_eq!(
            json_of(CliOutcome::ConfigShow(lines(None))),
            json!({"outcome": "config", "settings": [{"key": "timing.poll_interval", "value": 0.5}]})
        );
        assert_eq!(
            json_of(CliOutcome::ConfigShow(lines(Some(Layer::File)))),
            json!({
                "outcome": "config",
                "settings": [{"key": "timing.poll_interval", "value": 0.5, "origin": "file"}],
            })
        );
    }
}
