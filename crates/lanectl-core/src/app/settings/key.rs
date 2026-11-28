//! The names of the settings, spelt once.
//!
//! A key is the dotted name a user sees in the settings file, in `config show`
//! and in an error (`timing.poll_interval`, `lanes.local.kind`). Every layer
//! that reads, checks or reports a key takes its name from here, so a rename
//! is one edit and a name cannot differ between the file reader, the
//! environment reader and the error that points at it.
//!
//! ```text
//!   TimingKey / DefaultsKey ──key()──> "timing.poll_interval", "defaults.class"
//!        │                                       │
//!        │                                       └─> the LANECTL_* variable (derived by the environment reader)
//!        └─ of / slot ──> the field of PartialTiming and Timing it names
//!   lane / recipe ... ──format──> "lanes.<name>.capacity.<class>", "recipes.<name>.env.<VAR>"
//! ```
//!
//! # Invariants
//!
//! - A key has no other spelling in the crate: the places that need one call
//!   [`TimingKey::key`], [`DefaultsKey::key`] or a builder of this module.
//! - [`TimingKey::ALL`] lists every field of [`Timing`] once, in field order.

use core::fmt::Display;

use super::timing::{PartialTiming, Timing};
use crate::domain::time::Span;

/// A key under `timing`: one length of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingKey {
    /// See [`Timing::heartbeat_interval`].
    HeartbeatInterval,
    /// See [`Timing::heartbeat_within`].
    HeartbeatWithin,
    /// See [`Timing::poll_interval`].
    PollInterval,
    /// See [`Timing::waiter_stale_after`].
    WaiterStaleAfter,
    /// See [`Timing::wait_timeout`].
    WaitTimeout,
    /// See [`Timing::signal_grace`].
    SignalGrace,
    /// See [`Timing::store_busy_timeout`].
    StoreBusyTimeout,
    /// See [`Timing::daemon_tick`].
    DaemonTick,
}

impl TimingKey {
    /// Every timing key, in the order of the fields of [`Timing`].
    pub const ALL: [Self; 8] = [
        Self::HeartbeatInterval,
        Self::HeartbeatWithin,
        Self::PollInterval,
        Self::WaiterStaleAfter,
        Self::WaitTimeout,
        Self::SignalGrace,
        Self::StoreBusyTimeout,
        Self::DaemonTick,
    ];

    /// The key as the user sees it, such as `timing.heartbeat_interval`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::HeartbeatInterval => "timing.heartbeat_interval",
            Self::HeartbeatWithin => "timing.heartbeat_within",
            Self::PollInterval => "timing.poll_interval",
            Self::WaiterStaleAfter => "timing.waiter_stale_after",
            Self::WaitTimeout => "timing.wait_timeout",
            Self::SignalGrace => "timing.signal_grace",
            Self::StoreBusyTimeout => "timing.store_busy_timeout",
            Self::DaemonTick => "timing.daemon_tick",
        }
    }

    /// What a layer wrote for this key.
    pub const fn of(self, timing: &PartialTiming) -> Option<Span> {
        match self {
            Self::HeartbeatInterval => timing.heartbeat_interval,
            Self::HeartbeatWithin => timing.heartbeat_within,
            Self::PollInterval => timing.poll_interval,
            Self::WaiterStaleAfter => timing.waiter_stale_after,
            Self::WaitTimeout => timing.wait_timeout,
            Self::SignalGrace => timing.signal_grace,
            Self::StoreBusyTimeout => timing.store_busy_timeout,
            Self::DaemonTick => timing.daemon_tick,
        }
    }

    /// The field of a layer that this key writes.
    pub const fn slot(self, timing: &mut PartialTiming) -> &mut Option<Span> {
        match self {
            Self::HeartbeatInterval => &mut timing.heartbeat_interval,
            Self::HeartbeatWithin => &mut timing.heartbeat_within,
            Self::PollInterval => &mut timing.poll_interval,
            Self::WaiterStaleAfter => &mut timing.waiter_stale_after,
            Self::WaitTimeout => &mut timing.wait_timeout,
            Self::SignalGrace => &mut timing.signal_grace,
            Self::StoreBusyTimeout => &mut timing.store_busy_timeout,
            Self::DaemonTick => &mut timing.daemon_tick,
        }
    }

    /// The value of this key in the settings.
    pub(super) const fn value(self, timing: &Timing) -> Span {
        match self {
            Self::HeartbeatInterval => timing.heartbeat_interval,
            Self::HeartbeatWithin => timing.heartbeat_within,
            Self::PollInterval => timing.poll_interval,
            Self::WaiterStaleAfter => timing.waiter_stale_after,
            Self::WaitTimeout => timing.wait_timeout,
            Self::SignalGrace => timing.signal_grace,
            Self::StoreBusyTimeout => timing.store_busy_timeout,
            Self::DaemonTick => timing.daemon_tick,
        }
    }

    /// The field of the settings that holds this key's value.
    pub(super) const fn value_mut(self, timing: &mut Timing) -> &mut Span {
        match self {
            Self::HeartbeatInterval => &mut timing.heartbeat_interval,
            Self::HeartbeatWithin => &mut timing.heartbeat_within,
            Self::PollInterval => &mut timing.poll_interval,
            Self::WaiterStaleAfter => &mut timing.waiter_stale_after,
            Self::WaitTimeout => &mut timing.wait_timeout,
            Self::SignalGrace => &mut timing.signal_grace,
            Self::StoreBusyTimeout => &mut timing.store_busy_timeout,
            Self::DaemonTick => &mut timing.daemon_tick,
        }
    }
}

/// A key under `defaults`: what a job gets when nothing else says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultsKey {
    /// The class of a job that no recipe or argument names.
    Class,
    /// The priority of a job that is given none.
    Priority,
}

impl DefaultsKey {
    /// Every key under `defaults`.
    pub const ALL: [Self; 2] = [Self::Class, Self::Priority];

    /// The key as the user sees it, such as `defaults.class`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Class => "defaults.class",
            Self::Priority => "defaults.priority",
        }
    }
}

/// The key of a lane's table.
pub fn lane(name: impl Display) -> String {
    format!("lanes.{name}")
}

/// The key of a lane's kind.
pub fn lane_kind(name: impl Display) -> String {
    format!("{}.kind", lane(name))
}

/// The key of a lane's capacity for one class.
pub fn lane_capacity(name: impl Display, class: impl Display) -> String {
    format!("{}.capacity.{class}", lane(name))
}

/// The key of a recipe's table.
pub fn recipe(name: impl Display) -> String {
    format!("recipes.{name}")
}

/// The key of a recipe's marker file patterns.
pub fn recipe_detect(name: impl Display) -> String {
    format!("{}.detect", recipe(name))
}

/// The key of a recipe's class.
pub fn recipe_class(name: impl Display) -> String {
    format!("{}.class", recipe(name))
}

/// The key of one environment variable of a recipe.
pub fn recipe_env(name: impl Display, variable: impl Display) -> String {
    format!("{}.env.{variable}", recipe(name))
}
