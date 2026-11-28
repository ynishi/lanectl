//! Why a stack of settings layers was refused.
//!
//! # Errors
//!
//! - [`SettingsError::Invalid`] names the setting by its key
//!   (`timing.poll_interval`, `lanes.local.capacity.build`) and says what is
//!   wrong with its value: fix that key in the layer that sets it.
//! - [`SettingsError::UnsupportedLaneKind`] means a lane is not a local lane.
//!   Lanes that leave the machine are not supported yet; remove the lane or
//!   its kind.
//! - [`SettingsError::Name`] and [`SettingsError::Pattern`] mean a name or a
//!   process pattern written into the code was rejected by the domain. It is a
//!   defect in the code, reported instead of hidden.
//!
//! For the guard, [`SettingsError::Invalid`] also covers a
//! `guard.confirm_after` that a layer wrote and that is shorter than twice
//! `timing.guard_tick`: lengthen it or shorten the tick. Left unwritten, it
//! follows the tick and is never refused for that.
//!
//! For the cleanup, [`SettingsError::Invalid`] also covers a
//! `cleanup.work_budget` that with `timing.signal_grace` is not shorter than
//! `cleanup.max_hold`: a tool that is asked to stop when the budget is over is
//! killed that long after, and must be gone before its hold ends. The error
//! names `cleanup.work_budget` and its reason names the other two; shorten the
//! budget or the grace period, or lengthen the hold. A `cleanup.max_hold` that
//! is no longer than `timing.signal_grace` is refused for every budget.
//!
//! For the health check, [`SettingsError::Invalid`] also covers a rule that
//! lacks a key it needs (`health.disk.below`, `health.disk.recover_above`,
//! `health.disk.path`, and the same under `memory` and `swap`), a disk `path`
//! that is not absolute, a leaving limit on the wrong side of the entering one
//! (the error names the leaving key), and a `health.repeat_after` of zero.

use thiserror::Error;

use crate::domain::guard::InvalidPattern;
use crate::domain::ids::{InvalidName, LaneName};
use crate::domain::lane::LaneKind;

/// Why settings could not be put together.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SettingsError {
    /// A value is missing or out of range.
    #[error("setting {key} is invalid: {reason}")]
    Invalid {
        /// The setting's key, such as `timing.poll_interval`.
        key: String,
        /// What is wrong with the value. It may name another key, so it is
        /// built from [`key`](super::key) rather than written out.
        reason: String,
    },
    /// A lane is of a kind that is not supported.
    #[error("lane {lane} is of kind {kind:?}, and only local lanes are supported")]
    UnsupportedLaneKind {
        /// The lane.
        lane: LaneName,
        /// Its kind.
        kind: LaneKind,
    },
    /// A name written into the code was refused by the domain.
    #[error("a built-in name was refused")]
    Name(#[from] InvalidName),
    /// A process pattern written into the code was refused by the domain.
    #[error("a built-in process pattern was refused")]
    Pattern(#[from] InvalidPattern),
}
