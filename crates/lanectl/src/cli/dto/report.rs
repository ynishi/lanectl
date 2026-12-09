//! The JSON of `status` and `config show`.
//!
//! ```text
//!   StatusReport ──From──> StatusDto ──serde──> the JSON of `status --json`
//!                              │  ^
//!                              │  └──serde── the JSON a client reads back
//!                              └──> text::status_text ──> the text of `status`
//! ```
//!
//! [`StatusDto`] is the one form `status` is shown from: the JSON is it
//! written, and the text is drawn from it (by the command that made the report,
//! or by one that read the JSON back). So it is read back as well as written,
//! and it carries what the text says that the use case decided, not only the
//! values the decision was made from:
//!
//! - a setting that differs between the daemon and this call has
//!   `daemon_text` and `here_text` beside `daemon` and `here`: the value as
//!   `config show` writes it in text, left out for a side that has none (the
//!   value form of `--json` cannot always tell; `null` is both a cleaning tool
//!   of `none` and a side with no setting);
//! - see the modules of the daemon's, the guard's and the health check's parts
//!   for theirs (`root_started_at_micros`, `stale`).
//!
//! # Invariants
//!
//! - What `status --json` prints for a report is the same before and after the
//!   keys above were added, but for them; each is left out where it says
//!   nothing.
//! - Writing a [`StatusDto`], reading it back and writing it again gives the
//!   same text, and the text drawn from what was read back is the text drawn
//!   from what was written.

use std::collections::BTreeMap;

use lanectl::app::settings::ConfigValue;
use lanectl::app::{Change, ConfigLine, ExpiringLease, LaneStatus, StatusReport, WaitingEntry};
use lanectl::domain::cleanup::{ArtifactRule, CleanTool, ParsedSweep, TargetRule, ToolScope};
use lanectl::domain::guard::ProcessPattern;
use lanectl::domain::health::{
    Cadence, DiskReaction, DoKind, Limit, ReactionTerms, Schedule, ScheduledReaction, When,
};
use lanectl::domain::holding::{Holding, HoldingKind};
use lanectl::domain::inbox::PushRule;
use lanectl::domain::job::{CommandLine, JobState, Work, WorkKind};
use lanectl::domain::lane::{LaneKind, Slot};
use lanectl::domain::lease::ActiveLease;
use lanectl::domain::queue::{HoldLimit, Placement};
use lanectl::domain::time::Span;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::clean::{CleaningDto, SweepActionDto, top_level_program};
use super::daemon::{DaemonStateDto, WhyDto};
use super::guard::GuardDto;
use super::health::{DoKindDto, HealthDto};
use super::keep::KeepDto;
use super::{LeaseExpiryDto, WaitReasonDto};
use crate::cli::error::causes;
use crate::cli::exit::DaemonConfig;
use crate::cli::text::{lane_kind, value_text};

/// Whether lanectl runs the work of a job (`command`) or its requester does
/// (`manual`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum WorkKindDto {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::cli) enum WorkDto {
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

/// The slot of a lease granted above the capacity: `burst`. A lease within the
/// capacity has no slot written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum SlotDto {
    Burst,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct LeaseDto {
    pub(in crate::cli) lease: String,
    pub(in crate::cli) owner: String,
    pub(in crate::cli) class: String,
    pub(in crate::cli) work: WorkKindDto,
    pub(in crate::cli) granted_at_micros: i64,
    pub(in crate::cli) heartbeat_at_micros: i64,
    /// `burst` for a lease granted above the capacity; left out for one
    /// within it, so such a lease is written as it always was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) slot: Option<SlotDto>,
    /// How long a run may hold the slot, from its grant: the daemon writes it
    /// for each run it keeps; left out for a manual lease, and when the store
    /// was read without the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) max_hold: Option<MaxHoldDto>,
}

/// The limit of a run's hold: seconds, or none.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::cli) enum MaxHoldDto {
    Within { secs: f64 },
    Unlimited,
}

impl From<HoldLimit> for MaxHoldDto {
    fn from(limit: HoldLimit) -> Self {
        match limit {
            HoldLimit::Within(span) => Self::Within {
                secs: span.as_micros() as f64 / 1_000_000.0,
            },
            HoldLimit::Unlimited => Self::Unlimited,
        }
    }
}

impl StatusDto {
    /// The status with the limit of each lease that `limit_of` knows.
    pub(in crate::cli) fn with_limits(
        mut self,
        limit_of: impl Fn(&str) -> Option<HoldLimit>,
    ) -> Self {
        let Self::Status { lanes, .. } = &mut self;
        for lease in lanes.iter_mut().flat_map(|lane| lane.leases.iter_mut()) {
            lease.max_hold = limit_of(&lease.lease).map(MaxHoldDto::from);
        }
        self
    }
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
                Slot::Burst => Some(SlotDto::Burst),
            },
            max_hold: None,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum LaneKindDto {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct LaneDto {
    pub(in crate::cli) name: String,
    pub(in crate::cli) kind: LaneKindDto,
    pub(in crate::cli) capacities: BTreeMap<String, u32>,
    /// Left out when no burst is written, so a lane without one is written as
    /// it always was.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(in crate::cli) bursts: BTreeMap<String, u32>,
    pub(in crate::cli) leases: Vec<LeaseDto>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct ExpiringDto {
    pub(in crate::cli) lane: String,
    pub(in crate::cli) reason: LeaseExpiryDto,
    #[serde(flatten)]
    pub(in crate::cli) lease: LeaseDto,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::cli) enum PlacementDto {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct WaitingDto {
    pub(in crate::cli) job: String,
    pub(in crate::cli) owner: String,
    pub(in crate::cli) class: String,
    pub(in crate::cli) priority: i8,
    pub(in crate::cli) work: WorkDto,
    pub(in crate::cli) queued_at_micros: Option<i64>,
    pub(in crate::cli) placement: PlacementDto,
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

/// The JSON of `status`, and the one form its text is drawn from
/// ([`status_text`](crate::cli::text::status_text)). It is read back from the
/// JSON as well as written to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(in crate::cli) enum StatusDto {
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

/// When a reaction or a schedule runs, as the settings name it. `always` is
/// not written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum WhenDto {
    Always,
    Quiet,
}

impl From<When> for WhenDto {
    fn from(when: When) -> Self {
        match when {
            When::Always => Self::Always,
            When::Quiet => Self::Quiet,
        }
    }
}

/// What an alert does, as the settings file writes it. A cleaning has no
/// `argv`, and a command always has at least its program. `when` and
/// `min_interval` (seconds) are there only when the entry has terms, so an
/// entry without any is the document it always was.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct ActionDto {
    #[serde(rename = "do")]
    action: DoKindDto,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    when: Option<WhenDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_interval: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeout: Option<f64>,
}

impl ActionDto {
    fn command(line: &CommandLine, terms: &ReactionTerms, limit: Limit) -> Self {
        Self::with_terms(DoKind::Command, line.words(), terms, limit)
    }

    fn with_terms(action: DoKind, argv: Vec<String>, terms: &ReactionTerms, limit: Limit) -> Self {
        Self {
            action: action.into(),
            argv,
            when: (terms.when != When::Always).then(|| terms.when.into()),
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct ScheduleDto {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    every: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    when: Option<WhenDto>,
    timeout: f64,
    run: Vec<RunDto>,
}

/// One entry of a schedule's `run`: a cleaning has no `argv`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct RunDto {
    #[serde(rename = "do")]
    action: DoKindDto,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    argv: Vec<String>,
    /// The project a removal of worktrees is for; every project when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
            when: (schedule.when() != When::Always).then(|| schedule.when().into()),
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
                        action: step.kind().into(),
                        argv,
                        project,
                    }
                })
                .collect(),
        }
    }
}

/// One output directory of a recipe, as the settings file writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct ArtifactDto {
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

/// Where a tool runs, as the settings name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum ToolScopeDto {
    Workspace,
    Place,
}

impl From<ToolScope> for ToolScopeDto {
    fn from(scope: ToolScope) -> Self {
        match scope {
            ToolScope::Workspace => Self::Workspace,
            ToolScope::Place => Self::Place,
        }
    }
}

/// A tool, as the settings file writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct ToolDto {
    program: String,
    args: Vec<String>,
    scope: ToolScopeDto,
}

impl From<&CleanTool> for ToolDto {
    fn from(tool: &CleanTool) -> Self {
        Self {
            program: tool.program().to_string(),
            args: tool.args().to_vec(),
            scope: tool.scope().into(),
        }
    }
}

/// One entry of `cleanup.targets`, as the settings file writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct TargetDto {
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct SweepDto {
    name: String,
    action: SweepActionDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    program: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    args: Option<Vec<String>>,
    frees: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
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

/// What a holding of the ledger holds, as the settings name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(in crate::cli) enum HoldingKindDto {
    BuildOutput,
    WorkCopy,
    Transcript,
    Cache,
    ContainerStore,
    Log,
}

impl From<HoldingKind> for HoldingKindDto {
    fn from(kind: HoldingKind) -> Self {
        match kind {
            HoldingKind::BuildOutput => Self::BuildOutput,
            HoldingKind::WorkCopy => Self::WorkCopy,
            HoldingKind::Transcript => Self::Transcript,
            HoldingKind::Cache => Self::Cache,
            HoldingKind::ContainerStore => Self::ContainerStore,
            HoldingKind::Log => Self::Log,
        }
    }
}

/// One entry of `holdings`: what holds the space, and where.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct HoldingDto {
    name: String,
    kind: HoldingKindDto,
    root: String,
}

impl From<&Holding> for HoldingDto {
    fn from(holding: &Holding) -> Self {
        Self {
            name: holding.name().to_string(),
            kind: holding.kind().into(),
            root: holding.root().to_string(),
        }
    }
}

/// A value of a setting, in the form `config show --json` writes it. A value
/// is told by its shape alone (`untagged`), so it is read back as the first
/// variant its shape fits; what the text of a value says is carried beside it
/// where that matters ([`ChangeDto`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub(in crate::cli) enum ValueDto {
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

/// One push rule, as the settings file writes it. `kinds` are the names the
/// record gives the kinds of events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct PushDto {
    name: String,
    kinds: Vec<String>,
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
                .map(|kind| kind.log_kind().name().to_owned())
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
            ConfigValue::HoldLimit(HoldLimit::Within(span)) => {
                Self::Seconds(span.as_micros() as f64 / 1_000_000.0)
            }
            ConfigValue::HoldLimit(HoldLimit::Unlimited) => Self::Text("none".to_owned()),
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct PatternDto {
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
/// none), and the same value as `config show` writes it in text
/// (`daemon_text`, `here_text`; left out when that side has none).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct ChangeDto {
    pub(in crate::cli) key: String,
    pub(in crate::cli) daemon: Option<ValueDto>,
    pub(in crate::cli) here: Option<ValueDto>,
    /// The daemon's value as `config show` writes it in text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) daemon_text: Option<String>,
    /// This call's value as `config show` writes it in text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::cli) here_text: Option<String>,
}

impl From<&Change> for ChangeDto {
    fn from(change: &Change) -> Self {
        Self {
            key: change.key.clone(),
            daemon: change.daemon.as_ref().map(ValueDto::from),
            here: change.here.as_ref().map(ValueDto::from),
            daemon_text: change.daemon.as_ref().map(value_text),
            here_text: change.here.as_ref().map(value_text),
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
    use std::sync::Arc;

    use super::super::tests::json_of;
    use super::*;
    use crate::cli::exit::CliOutcome;
    use crate::cli::testkit;
    use crate::cli::text::status_text;
    use lanectl::app::settings::{PartialSettings, Settings, SettingsError};
    use lanectl::app::{
        CensusView, DaemonStatus, Drift, HealthStatus, Layer, ProgramCheck, Record,
        RecordedSettings, ScheduleStatus, ScheduleView, SettingsFrom, Unreadable, WaitingReaction,
        WatchedStatus, Why,
    };
    use lanectl::domain::census::{
        DirPath, Mismatch, Unaccounted, Withheld as CensusWithheld, WithheldWhy,
    };
    use lanectl::domain::cleanup::{DeclaredKeep, Keep, KeepEnd, KeepPath};
    use lanectl::domain::guard::{
        ActiveMode, CommandSummary, GuardMode, LeaseLoad, NoPlace, Origin, Place, Sighting,
        SightingEnd, SightingState, StopKind, Subject as GuardSubject, Whereabouts,
    };
    use lanectl::domain::health::{
        Alarm, Bytes, DiskName, DiskSlot, GaugeId, GaugeView, GroupName, Level, ProbeView,
        ReactionWhat, ScheduleName, SelectionMark, SkipKind, Subject, Waiting,
    };
    use lanectl::domain::ids::{HoldingName, KeepId, OwnerName, RecipeName};
    use lanectl::domain::lease::LeaseExpiry;
    use lanectl::domain::owner::ProcessIdentity;
    use lanectl::domain::queue::WaitReason;
    use lanectl::domain::time::{Span, Timestamp};
    use lanectl::domain::watch::{Caller, DaemonRun, Mark, ProgramMatch, ProgramSeen, Withheld};
    use serde_json::json;

    #[test]
    fn status_lists_each_lane_with_its_leases() {
        let (_, lease) = testkit::granted();
        let status = json_of(CliOutcome::status(&testkit::status_holding(lease.clone())));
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
        let within = json_of(CliOutcome::status(&testkit::status_holding(lease.clone())));
        assert!(within["lanes"][0]["leases"][0].get("slot").is_none());

        let mut report = testkit::status_holding(lease.clone());
        report
            .lanes
            .first_mut()
            .unwrap()
            .burst_leases
            .insert(lease.id());
        let above = json_of(CliOutcome::status(&report));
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
        let status = json_of(CliOutcome::status(&report));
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
            json_of(CliOutcome::status(&report)),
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

    // -- reading the JSON of status back ---------------------------------------

    /// Writes `report` as `status --json` does, reads it back, and checks that
    /// it is written again to the same text and that the text of `status`
    /// drawn from it is the same. Returns the JSON. (What is read back need not
    /// be equal as a value: a setting's `null` is read as no value, which is
    /// written as the same `null`.)
    fn round_trip(report: &StatusReport) -> serde_json::Value {
        let dto = StatusDto::from(report);
        let written = serde_json::to_string(&dto).unwrap();
        assert_eq!(
            crate::cli::dto::to_json(&CliOutcome::status(report))
                .unwrap()
                .unwrap(),
            written,
            "status --json prints the DTO as it is"
        );
        let read: StatusDto = serde_json::from_str(&written).unwrap();
        assert_eq!(serde_json::to_string(&read).unwrap(), written);
        assert_eq!(status_text(&read), status_text(&dto), "{written}");
        serde_json::from_str(&written).unwrap()
    }

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_micros(secs * 1_000_000)
    }

    fn defaults() -> Settings {
        match Settings::layered(
            PartialSettings::default(),
            PartialSettings::default(),
            PartialSettings::default(),
        ) {
            Ok(sourced) => sourced.into_settings(),
            Err(error) => panic!("the defaults are refused: {error:?}"),
        }
    }

    fn running(record: Record) -> DaemonStatus {
        DaemonStatus::Running {
            beat: testkit::beat(100),
            record,
        }
    }

    fn found(matched: ProgramMatch, caller: Caller, settings: RecordedSettings) -> Record {
        let beat = testkit::beat(100);
        Record::Found {
            run: Box::new(DaemonRun::of_beat(
                &beat,
                "0.1.0".to_owned(),
                ProgramSeen {
                    shown: "/abs/path/bin/lanectl".to_owned(),
                    mark: Mark::Read("1:2".to_owned()),
                },
            )),
            program: ProgramCheck { matched, caller },
            settings,
        }
    }

    /// A drift of every shape a value's text and JSON can take that matters
    /// here: a length of time, a list, a flag, a count, a side with no value
    /// and a cleaning tool of `none`, whose JSON is `null` as a side without a
    /// value is.
    fn drift() -> RecordedSettings {
        let change = |key: &str, daemon, here| lanectl::app::Change {
            key: key.to_owned(),
            daemon,
            here,
        };
        RecordedSettings::Read {
            settings: Box::new(defaults()),
            drift: Drift {
                changes: vec![
                    change(
                        "timing.guard_tick",
                        Some(ConfigValue::Span(Span::from_micros(1_500_000))),
                        Some(ConfigValue::Span(Span::from_secs(2))),
                    ),
                    change(
                        "guard.exempt",
                        Some(ConfigValue::Patterns(vec!["a b".to_owned()])),
                        Some(ConfigValue::Patterns(Vec::new())),
                    ),
                    change("x.flag", Some(ConfigValue::Bool(true)), None),
                    change("x.count", None, Some(ConfigValue::Count(7))),
                    change("recipes.x.tool", Some(ConfigValue::Tool(None)), None),
                ],
            },
        }
    }

    fn declared(n: u128, end: KeepEnd) -> Keep {
        Keep::Declared(DeclaredKeep {
            id: KeepId::new(uuid::Uuid::from_u128(n)),
            path: KeepPath::new("/w/a").unwrap(),
            owner: OwnerName::new("alpha").unwrap(),
            at: at(1_000),
            end,
        })
    }

    /// The sighting of `java -jar server.jar` as process `pid`, flagged at
    /// second 115, below the stray that is process `root` started at second
    /// `root_started`.
    fn below(pid: u32, root: u32, root_started: i64) -> Sighting {
        let subject = GuardSubject {
            process: ProcessIdentity::new(pid, at(1)),
            recipe: RecipeName::new("cargo").unwrap(),
            command: CommandSummary {
                program: "java".into(),
                args: vec!["-jar".into(), "server.jar".into()],
            },
            place: Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead)),
            origin: Origin::Below {
                root: ProcessIdentity::new(root, at(root_started)),
                since: at(100),
            },
        };
        Sighting::from_parts(
            subject,
            at(100),
            SightingState::Flagged {
                at: at(115),
                under: ActiveMode::Shadow,
            },
        )
    }

    /// A report with something in every part of `status`.
    fn full() -> StatusReport {
        let (mut queue, lease) = testkit::granted();
        let job = testkit::waiting_behind(&mut queue);
        let mut report = testkit::status_holding(lease.clone());
        let lane = report.lanes.first_mut().unwrap();
        lane.burst_leases.insert(lease.id());
        let class = lane.capacities.keys().next().unwrap().clone();
        lane.bursts
            .insert(class, lanectl::domain::lane::Capacity::new(3).unwrap());
        report.expiring.push(ExpiringLease {
            lease: lease.clone(),
            reason: LeaseExpiry::HeartbeatOverdue,
        });
        report.waiting.push(WaitingEntry {
            job: job.clone(),
            placement: Placement::Waiting {
                ahead: 1,
                reason: WaitReason::NoFreeSlot {
                    holders: vec![lease.holder().name().clone()],
                },
            },
        });
        report.waiting.push(WaitingEntry {
            job: job.clone(),
            placement: Placement::Waiting {
                ahead: 0,
                reason: WaitReason::BurstSettling { until: at(200) },
            },
        });
        report.waiting.push(WaitingEntry {
            job,
            placement: Placement::Burst {
                lane: lanectl::domain::ids::LaneName::new("local").unwrap(),
            },
        });
        report.cleanings.push(testkit::held_workspace());
        report.keeps = vec![
            Keep::Settings {
                path: KeepPath::new("/w").unwrap(),
            },
            declared(1, KeepEnd::Never),
            declared(2, KeepEnd::At(at(9_000))),
            declared(3, KeepEnd::Idle(Span::from_secs(3_600))),
        ];
        report.daemon = running(found(ProgramMatch::Replaced, Caller::Another, drift()));
        report.from = SettingsFrom::Daemon {
            rebuilt_by: Caller::Another,
        };

        let mut guard = testkit::quiet_guard();
        guard.mode = GuardMode::Enforce;
        guard.current = false;
        guard.strays.push(below(124, 123, 1));
        guard.strays.push(testkit::flagged(123, 100, 115));
        guard.strays.push(testkit::sighting_in(
            200,
            100,
            SightingState::StopPending {
                kind: StopKind::Graceful,
            },
        ));
        guard.strays.push(testkit::sighting_in(
            201,
            100,
            SightingState::Killing {
                asked_at: at(130),
                seen_since: true,
            },
        ));
        guard.strays.push(testkit::sighting_in(
            202,
            100,
            SightingState::Refused {
                kind: StopKind::Forced,
                at: at(140),
            },
        ));
        // Below a process that has the pid of a stray and started at another
        // time: not below that stray.
        guard.strays.push(below(125, 123, 2));
        guard.recently_cleared.push(testkit::ended(
            300,
            100,
            150,
            SightingEnd::Stopped {
                by: StopKind::Forced,
            },
        ));
        guard
            .recently_cleared
            .push(testkit::ended(301, 100, 151, SightingEnd::CoveredLater));
        guard.loads.push(testkit::load_of(
            &lease,
            LeaseLoad {
                lease: lease.id(),
                ticks_with_entries: 12,
                ticks_shared: 3,
                max_entries: 4,
            },
        ));
        report.guard = guard;

        let alarm = Alarm {
            gauge: GaugeId::Disk(DiskSlot::Main),
            level: Level::Critical,
        };
        report.health = HealthStatus {
            current: false,
            watched: vec![
                WatchedStatus {
                    subject: Subject::Disk {
                        slot: DiskSlot::Main,
                        path: "/".into(),
                    },
                    gauge: GaugeView::Ok,
                    probe: ProbeView::Readable,
                },
                WatchedStatus {
                    subject: Subject::Disk {
                        slot: DiskSlot::Named(DiskName::new("data").unwrap()),
                        path: "/data".into(),
                    },
                    gauge: GaugeView::Short {
                        level: Level::Critical,
                        since: at(100),
                        reported: true,
                    },
                    probe: ProbeView::Failing { since: at(150) },
                },
                WatchedStatus {
                    subject: Subject::Memory,
                    gauge: GaugeView::Short {
                        level: Level::Warning,
                        since: at(100),
                        reported: false,
                    },
                    probe: ProbeView::Readable,
                },
                WatchedStatus {
                    subject: Subject::Swap,
                    gauge: GaugeView::NotRead,
                    probe: ProbeView::Failing { since: at(10) },
                },
                WatchedStatus {
                    subject: Subject::Processes {
                        name: GroupName::new("java").unwrap(),
                        selection: SelectionMark::from_stored("a mark nobody reads".into()),
                    },
                    gauge: GaugeView::Ok,
                    probe: ProbeView::Failing { since: at(20) },
                },
            ],
            waiting: vec![
                WaitingReaction {
                    alarm: alarm.clone(),
                    what: ReactionWhat::Command(CommandLine::new(
                        "/opt/tools/bin/free disk",
                        vec!["--now".into()],
                    )),
                    why: SkipKind::Leases,
                    since: at(100),
                },
                WaitingReaction {
                    alarm,
                    what: ReactionWhat::Clean,
                    why: SkipKind::BuildsUnknown,
                    since: at(200),
                },
            ],
            schedules: vec![
                ScheduleStatus {
                    name: ScheduleName::new("unseen").unwrap(),
                    view: ScheduleView::NotSeen,
                },
                ScheduleStatus {
                    name: ScheduleName::new("nightly").unwrap(),
                    view: ScheduleView::Next(at(3_600)),
                },
                ScheduleStatus {
                    name: ScheduleName::new("waits").unwrap(),
                    view: ScheduleView::Overdue {
                        since: at(100),
                        waiting: Some(Waiting {
                            kind: SkipKind::TooSoon,
                            since: at(200),
                        }),
                    },
                },
            ],
            census: Some(CensusView {
                at: at(100),
                unaccounted: (0..7)
                    .map(|n| Unaccounted {
                        dir: DirPath::new(format!("/home/me/d{n}")).unwrap(),
                        residual: Bytes::new((3 << 30) + n),
                    })
                    .collect(),
                stale: vec![HoldingName::new("gone").unwrap()],
                incomplete: vec![DirPath::new("/home/me/odd").unwrap()],
                withheld: vec![CensusWithheld {
                    dir: DirPath::new("/home/me/Documents").unwrap(),
                    why: WithheldWhy::Protected,
                }],
                mismatch: vec![Mismatch {
                    dir: DirPath::new("/home/me/m").unwrap(),
                    size: Bytes::new(5 << 20),
                    explained: Bytes::new(1536),
                }],
                warned: vec![(HoldingName::new("claude").unwrap(), at(50))],
            }),
        };
        report
    }

    #[test]
    fn the_json_of_status_reads_back_to_the_same_json_and_the_same_text() {
        let mut reports = vec![testkit::empty_status(), full()];

        let (_, lease) = testkit::granted();
        reports.push(testkit::status_holding(lease));

        for daemon in [
            DaemonStatus::NotRunning {
                beat: testkit::beat(100),
            },
            DaemonStatus::Unknown {
                beat: testkit::beat(100),
            },
        ] {
            let mut report = testkit::empty_status();
            report.daemon = daemon;
            reports.push(report);
        }
        let mut no_record = testkit::empty_status();
        no_record.daemon = running(Record::None);
        no_record.from = SettingsFrom::ThisCall(Why::NoRecord);
        reports.push(no_record);
        let mut withheld = testkit::empty_status();
        withheld.daemon = running(found(
            ProgramMatch::Gone,
            Caller::Unknown,
            RecordedSettings::Withheld(Withheld::CouldNotTighten),
        ));
        withheld.from = SettingsFrom::ThisCall(Why::Withheld(Withheld::CouldNotTighten));
        reports.push(withheld);
        let why = Arc::new(Unreadable::Settings(SettingsError::Invalid {
            key: "guard.mode".to_owned(),
            reason: "not a mode".to_owned(),
        }));
        let mut unreadable = testkit::empty_status();
        unreadable.daemon = running(found(
            ProgramMatch::Unknown,
            Caller::SameFile,
            RecordedSettings::Unreadable(Arc::clone(&why)),
        ));
        unreadable.from = SettingsFrom::ThisCall(Why::Unreadable(why));
        reports.push(unreadable);
        let mut same = testkit::empty_status();
        same.daemon = running(found(
            ProgramMatch::Same,
            Caller::SameFile,
            RecordedSettings::Read {
                settings: Box::new(defaults()),
                drift: Drift::default(),
            },
        ));
        same.from = SettingsFrom::Daemon {
            rebuilt_by: Caller::SameFile,
        };
        reports.push(same);
        let mut off = testkit::empty_status();
        off.guard.mode = GuardMode::Off;
        reports.push(off);

        for report in &reports {
            round_trip(report);
        }
    }

    #[test]
    fn a_process_below_a_stray_says_when_its_stray_started_and_is_listed_under_it_only_if_it_is_that_process()
     {
        let json = round_trip(&full());
        let strays = json["guard"]["strays"].as_array().unwrap();
        assert_eq!(strays[0]["root_pid"], json!(123));
        assert_eq!(strays[0]["root_started_at_micros"], json!(1_000_000));
        assert_eq!(strays[5]["root_started_at_micros"], json!(2_000_000));
        assert!(strays[1].get("root_started_at_micros").is_none());

        let text = status_text(&StatusDto::from(&full()));
        let lines: Vec<&str> = text.lines().collect();
        let first = lines
            .iter()
            .position(|line| line.starts_with("  pid 123 "))
            .unwrap();
        assert!(lines[first + 1].starts_with("    pid 124 "), "{text}");
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("  pid 125 ") && line.contains("below pid 123, ")),
            "a process whose root has the pid of a stray but not its start time is not under it: {text}"
        );
    }

    #[test]
    fn a_setting_that_differs_carries_its_text_on_each_side_that_has_one() {
        let json = round_trip(&full());
        let differs = &json["daemon"]["settings"]["differs"];
        assert_eq!(
            differs[0],
            json!({
                "key": "timing.guard_tick",
                "daemon": 1.5,
                "here": 2.0,
                "daemon_text": "1.5s",
                "here_text": "2s",
            })
        );
        assert_eq!(differs[2]["here"], json!(null));
        assert!(differs[2].get("here_text").is_none());
        assert_eq!(
            differs[4],
            json!({"key": "recipes.x.tool", "daemon": null, "here": null, "daemon_text": "none"})
        );
        let text = status_text(&StatusDto::from(&full()));
        assert!(
            text.contains("    recipes.x.tool = none  (this call: (not set))\n"),
            "{text}"
        );
        assert!(
            text.contains("    timing.guard_tick = 1.5s  (this call: 2s)\n"),
            "{text}"
        );
    }

    #[test]
    fn the_health_part_says_it_is_stale_only_when_it_is() {
        let json = round_trip(&full());
        assert_eq!(json["health"]["stale"], json!(true));
        assert_eq!(json["health"]["current"], json!(false));
        let text = status_text(&StatusDto::from(&full()));
        assert!(
            text.contains("health: as of the daemon's last round (the daemon is not running)\n"),
            "{text}"
        );

        let json = round_trip(&testkit::empty_status());
        assert!(json["health"].get("stale").is_none());
        // Not current, and nothing read: not stale.
        let mut unread = testkit::empty_status();
        unread.health.current = false;
        assert!(round_trip(&unread)["health"].get("stale").is_none());
    }
}
