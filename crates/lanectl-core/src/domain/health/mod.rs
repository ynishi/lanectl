//! The health check's rules: when a resource is short, when that is worth
//! saying, and what to ask for when it is (rules R-H1 to R-H3, decision
//! DEC-10).
//!
//! A resource is read now and then. Each reading is judged against a rule with
//! two limits and a holding time, and the judgement is the resource's state:
//!
//! ```text
//!   Probe::Read(Reading) ─┐                    ┌─> next GaugeState ─┐
//!                         ├─ GaugeRecord ──────┤                    ├─> stored
//!   Probe::Failed ────────┘   ::assess(rule)   ├─> next ProbeState ─┘
//!                                              ├─> events  GaugeAlert · GaugeRecovered · ProbeFailing · ProbeBack
//!                                              └─> order   ReactionOrder   (an alert, when the rule says to do something)
//! ```
//!
//! Submodules, one per concept:
//!
//! - `kind`: the resources, and which way is short ([`GaugeKind`]).
//! - `bytes`: an amount of data ([`Bytes`]).
//! - `reading`: what a probe gave ([`Reading`], [`Probe`], [`VolumeName`]).
//! - `rule`: the limits and times of a resource, and what to do ([`GaugeRule`]).
//! - `order`: the reactions a rule carries and the order one alert makes
//!   ([`DiskReaction`], [`Reaction`], [`ReactionOrder`], [`SkipReason`]).
//! - `state`: where a resource stands, and the one function that moves it
//!   ([`GaugeState::assess`]).
//! - `probe_state`: whether it can be read ([`ProbeState::assess`]).
//! - `subject`: what a record was judged for ([`Subject`]).
//! - `record`: all of it, kept together between rounds ([`GaugeRecord::assess`],
//!   [`GaugeRecord::kept_for`], [`GaugeRecord::gauge_view`]).
//! - `view`: how a record reads to a person ([`GaugeView`], [`ProbeView`]).
//!
//! # Invariants
//!
//! - Nothing here reads a resource, a clock or the file system. A reading, the
//!   time and the rule come in as arguments.
//! - A shortage is reported only after it has lasted the holding time, once,
//!   and again at the repeat interval while it lasts; its end is reported once,
//!   when the reading is past the leaving limit. Between the limits nothing
//!   changes.
//! - A reading that could not be taken changes no gauge state, and a resource
//!   no reading was ever taken of is not "ok": it is not read.
//! - A state is kept only for the rule it was judged under ([`Subject`]).
//! - What to do about a shortage is decided by [`GaugeState::assess`] and
//!   returned with the alert. What may be done depends on the resource, and the
//!   types say so ([`DiskReaction`]).

mod bytes;
mod kind;
mod order;
mod probe_state;
mod reading;
mod record;
mod rule;
mod state;
mod subject;
mod view;

pub use bytes::Bytes;
pub use kind::{Direction, GaugeKind};
pub use order::{DiskReaction, Reaction, ReactionOrder, SkipReason};
pub use probe_state::ProbeState;
pub use reading::{Probe, Reading, VolumeName};
pub use record::{Checked, GaugeRecord};
pub use rule::{GaugeRule, InvalidLimits, Limits, Terms};
pub use state::{Assessed, GaugeState};
pub use subject::Subject;
pub use view::{GaugeView, ProbeView};
