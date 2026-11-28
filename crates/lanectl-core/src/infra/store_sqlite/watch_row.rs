//! A watch event as a row of `watch_events`.
//!
//! ```text
//!   WatchEvent ──WatchRow::from_event──> (at, kind, detail) ──> INSERT (seq is assigned)
//! ```
//!
//! `kind` names the variant (`daemon_started`, `daemon_stopped`). `detail` is
//! NULL for both and is kept for a kind that needs more than its time.
//!
//! # Invariants
//!
//! - Rows are only inserted; the table's triggers refuse an update or a
//!   delete, and `seq` gives the order they were appended in.

use super::codes::time;
use crate::domain::watch::WatchEvent;

/// One row of `watch_events` without its sequence number.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct WatchRow {
    pub(super) at: i64,
    pub(super) kind: &'static str,
    pub(super) detail: Option<String>,
}

impl WatchRow {
    /// The row an event is appended as.
    pub(super) fn from_event(event: &WatchEvent) -> Self {
        let kind = match event {
            WatchEvent::DaemonStarted { .. } => "daemon_started",
            WatchEvent::DaemonStopped { .. } => "daemon_stopped",
        };
        Self {
            at: time(event.at()),
            kind,
            detail: None,
        }
    }
}

/// Reading events back, which only the tests do: no port reads them.
#[cfg(test)]
pub(super) mod read {
    use super::super::codes::{RowError, timestamp};
    use crate::domain::watch::WatchEvent;

    /// The event a stored row holds.
    pub(in crate::infra::store_sqlite) fn event(
        at: i64,
        kind: &str,
    ) -> Result<WatchEvent, RowError> {
        let at = timestamp(at);
        match kind {
            "daemon_started" => Ok(WatchEvent::DaemonStarted { at }),
            "daemon_stopped" => Ok(WatchEvent::DaemonStopped { at }),
            other => Err(RowError::Tag {
                column: "kind",
                value: other.to_owned(),
            }),
        }
    }
}
