//! How a record reads to a person: whether the resource is short and since
//! when, and whether it can be read. The words and the JSON are the command's;
//! which of these a record is, is decided here once.
//!
//! ```text
//!   GaugeRecord::gauge_view()   NotRead | Ok | Short { level, since, reported }
//!   GaugeRecord::probe_view()   Readable | Failing { since }
//! ```
//!
//! # Invariants
//!
//! - A resource that was never read successfully is [`GaugeView::NotRead`],
//!   whatever the probe state: a gauge state that no reading ever moved says
//!   nothing about the resource, and "ok" would claim that it does.
//! - [`GaugeView::Short`] carries the level it is short at, the time the
//!   shortage began and whether it was reported, so no caller has to ask a
//!   second question to word it. A gauge with two levels is shown as one of
//!   them ([`LadderState::view`](super::LadderState::view)).

use super::gauge_id::Level;
use crate::domain::time::Timestamp;

/// Whether a resource is short, as `status` shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum GaugeView {
    /// No reading of it was ever taken.
    NotRead,
    /// It is not short.
    Ok,
    /// It is short, and has been since `since`.
    Short {
        /// The level the shortage is shown at.
        level: Level,
        /// When the shortage began.
        since: Timestamp,
        /// Whether the shortage was reported (an alert was recorded for it).
        reported: bool,
    },
}

/// Whether a resource can be read, as `status` shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ProbeView {
    /// The last read worked.
    Readable,
    /// Reads have failed since `since`.
    Failing {
        /// When the failing began.
        since: Timestamp,
    },
}
