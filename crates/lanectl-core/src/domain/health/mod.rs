//! The health check's rules: when a resource is short, when that is worth
//! saying, and what to ask for when it is (rules R-H1 to R-H3 and R-L0 to
//! R-L13, decision DEC-10).
//!
//! A resource is read now and then. Each reading is judged against a rule of
//! one or two levels, each with two limits and a holding time, and the
//! judgement is the state of each level:
//!
//! ```text
//!   Probe::Read(Reading) ─┐                       ┌─> next LadderState ─┐   (one GaugeState per level)
//!                         ├─ GaugeRecord ─────────┤                     ├─> stored
//!   Probe::Failed ────────┘   ::assess(&Watched)  ├─> next ProbeState ──┘
//!                                                 ├─> events  GaugeAlert · GaugeRecovered · ProbeFailing · ProbeBack
//!                                                 └─> order   ReactionOrder   (at most one; an alert, when the level says to do something)
//! ```
//!
//! Submodules, one per concept:
//!
//! - `kind`: the resources, and which way is short ([`GaugeKind`]).
//! - `gauge_id`: what a watched thing is called, which level of its rule an
//!   alert is about ([`GaugeId`], [`DiskSlot`], [`DiskName`], [`Level`],
//!   [`Alarm`]).
//! - `bytes`: an amount of data ([`Bytes`]).
//! - `amount`: what a limit is written as, a size or a share of the total, and
//!   what a reading says in that unit ([`Amount`], [`Percent`], [`Unit`],
//!   [`Measured`]).
//! - `reading`: what a probe gave, and what an event writes down of it
//!   ([`Reading`], [`ReadingNote`], [`Probe`], [`VolumeName`]).
//! - `process_group`: which processes a group of processes counts, and the
//!   one function that sums them ([`ProcessGroup`], [`Selection`],
//!   [`SelectionMark`], [`ProcessGroup::measure`]).
//! - `pressure`: the stage of memory pressure the system reports, the measure
//!   of load ([`PressureLevel`]).
//! - `rule`: a watched thing with the bounds and times of its levels, and what
//!   to do ([`Watched`], [`StepSpec`], [`StageSpec`], [`StepRef`], [`Bounds`],
//!   [`Standing`]).
//! - `order`: the reactions a rule carries and the order one alert makes
//!   ([`DiskReaction`], [`Reaction`], [`ReactionOrder`], [`SkipReason`]).
//! - `terms`: how often a reaction may run, how long it may run, and the one
//!   function that decides whether its cooldown is over ([`Conditioned`],
//!   [`Cooldown`], [`Limit`], [`Conditioned::cooldown`], [`ReactionKey`],
//!   [`ReactionRecord`]).
//! - `owner`: who a reaction answers, a level of a resource or a schedule
//!   ([`ReactionOwner`]).
//! - `schedule`: reactions that run every so often, when one is due and in
//!   which order a round hands orders on ([`Schedule`], [`Schedule::due`],
//!   [`Schedule::order`], [`RoundOrders::of`], [`ScheduleRounds`]).
//! - `rank`: which order goes first, and how pressing a cleaning of it is
//!   ([`OrderRank`], [`Tier`]).
//! - `preempt`: whether a waiting order cuts the running one short, and how an
//!   order is stopped ([`Preemption::decide`], [`OrderCut`], [`OrderSeq`]).
//! - `time_of_day`: a time of day with its offset from UTC, for a schedule that
//!   runs once a day ([`TimeOfDay`], [`Cadence`]).
//! - `state`: where one level stands, and the one function that moves it
//!   ([`GaugeState::assess`], [`GaugeState::covered`]).
//! - `ladder`: where the levels of one thing stand, and the one function that
//!   moves them together ([`LadderState`], [`LadderState::assess`]).
//! - `probe_state`: whether it can be read ([`ProbeState::assess`]).
//! - `subject`: what a record was judged for ([`Subject`]).
//! - `record`: all of it, kept together between rounds ([`GaugeRecord::assess`],
//!   [`GaugeRecord::kept_for`], [`GaugeRecord::gauge_view`]).
//! - `view`: how a record reads to a person ([`GaugeView`], [`ProbeView`]).
//! - `free`: the free space of a watched disk over time, which readings of it
//!   are kept and where it fell most ([`FreePoint`], [`FreePoint::follows`],
//!   [`FreeFall`], [`free_falls`]).
//!
//! # Invariants
//!
//! - Nothing here reads a resource, a clock or the file system. A reading, the
//!   time and the rule come in as arguments.
//! - A shortage is reported only after it has lasted the holding time, once,
//!   and again at the repeat interval while it lasts; its end is reported once,
//!   when the reading is past the leaving limit. Between the limits the level
//!   does not change.
//! - Monitoring is only a trigger: every reading that leaves a level alerting
//!   makes its order again, whether or not the alert is said again. Whether a
//!   reaction of the order runs is its cooldown's alone
//!   ([`Conditioned::cooldown`]).
//! - A reading that could not be taken changes no gauge state, and a resource
//!   no reading was ever taken of is not "ok": it is not read.
//! - A state is kept only for the rule it was judged for ([`Subject`], and
//!   [`GaugeRecord::kept_for`] for the levels).
//! - A reading meets a level in [`StepRef::judge`] and nowhere else, whether
//!   the level is bounded by limits (an amount) or by a stage of memory
//!   pressure ([`Bounds`]); which process belongs to a group is
//!   [`ProcessGroup::measure`]'s alone.
//! - What a thing is called, and which resource that is, is [`GaugeId`]'s: its
//!   name is [`GaugeId::name`] and its kind is [`GaugeId::kind`], and a level's
//!   name is [`Level::name`]. Nothing else says them.
//! - What to do about a shortage is decided by [`GaugeState::assess`] and
//!   returned with the alert. What may be done depends on the resource, and the
//!   types say so ([`DiskReaction`]).
//! - Which of the levels of a thing alerts in a round, and which is covered by
//!   a more serious one, is [`LadderState::assess`]'s alone; a thing alerts at
//!   one level at most in a round.
//! - A [`Watched`] is made by the constructor of its kind with the limits of
//!   its levels as [`StepSpec`]s, which carry no direction (the levels of the
//!   memory pressure as [`StageSpec`]s, which carry no stage: the stage of each
//!   level is fixed by [`Watched::pressure`]); the limits, the levels and the
//!   ladder cannot be made outside this module.
//! - Whether a reaction of an order may run now is decided by
//!   [`Conditioned::cooldown`] (for a whole order, [`ReactionOrder::due`]), and
//!   what a reaction is called by [`ReactionKey::of`] (a schedule's record by
//!   [`ReactionKey::of_schedule`]); a caller takes their answers and does not
//!   decide again.
//! - An order is made in one of two places: [`GaugeState::assess`] for an
//!   alert and [`Schedule::order`] for a schedule that is due. Which questions
//!   an order asks is [`ReactionOrder::plan`]'s, when a schedule is due
//!   [`Schedule::due`]'s, and in which order a round hands orders on
//!   [`RoundOrders::of`]'s.
//! - How pressing an order is, is [`OrderRank::of`]'s: the one place a level is
//!   read for it. What goes first, what cuts another short
//!   ([`Preemption::decide`]) and what a cleaning is asked at
//!   ([`OrderRank::urgency`]) go by the rank.
//! - Nothing waits for the reaction loop: an order that is not handed on in a
//!   round is made again at the next round while its level still alerts or its
//!   schedule is still due. A schedule that was not handed on is said
//!   ([`SkipReason::Busy`]) once per due moment.

mod amount;
mod bytes;
mod free;
mod gauge_id;
mod kind;
mod ladder;
mod order;
mod owner;
mod preempt;
mod pressure;
mod probe_state;
mod process_group;
mod rank;
mod reading;
mod record;
mod rule;
mod schedule;
mod state;
mod subject;
mod terms;
mod time_of_day;
mod view;

pub use amount::{Amount, InvalidPercent, Measured, Percent, Unit};
pub use bytes::Bytes;
pub use free::{
    FALL_WITHIN, FALLS_LISTED, FREE_EVERY, FREE_STEP, FREE_WINDOW, FreeFall, FreePoint, free_falls,
};
pub use gauge_id::{
    Alarm, AlarmFields, DiskName, DiskSlot, GaugeId, GroupName, InvalidAlarmFields,
    InvalidDiskName, InvalidGaugeName, InvalidGroupName, Level,
};
pub(in crate::domain) use gauge_id::{NameFault, check_name};
pub use kind::{Direction, GaugeKind};
pub use ladder::{LadderAssessed, LadderState};
pub use order::{
    DiskReaction, DoKind, InvalidDo, Plan, Reaction, ReactionOrder, ReactionWhat, SkipLabel,
    SkipReason, Step,
};
pub(crate) use order::{DoPlace, NotHere, ProjectWithoutWorktrees, alert_here};
pub use owner::{InvalidOwnerFields, OwnerFields, ReactionOwner};
pub use preempt::{OrderCut, OrderSeq, Preempt, Preemption};
pub use pressure::PressureLevel;
pub use probe_state::ProbeState;
pub use process_group::{InvalidSelection, ProcessGroup, Selection, SelectionMark};
pub use rank::{OrderRank, Tier};
pub use reading::{Probe, Reading, ReadingNote, VolumeName};
pub use record::{Checked, GaugeRecord};
pub use rule::{
    Bounds, InvalidLadder, InvalidLimits, Ladder, LimitSide, Limits, Reactions, StageSpec,
    Standing, StepRef, StepSpec, Watched,
};
pub(crate) use schedule::RefusedStep;
pub use schedule::{
    Cadence, Due, Handed, InvalidSchedule, InvalidScheduleName, RoundOrders, Schedule,
    ScheduleName, ScheduleRecord, ScheduleRounds, ScheduledOrder, ScheduledReaction,
};
pub use state::{Assessed, GaugeState};
pub use subject::{InvalidSubject, Subject};
pub use terms::{Conditioned, Cooldown, Doing, Limit, ReactionKey, ReactionRecord};
pub use time_of_day::{InvalidTimeOfDay, TimeOfDay};
pub use view::{GaugeView, ProbeView};
