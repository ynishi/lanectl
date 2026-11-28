//! A watch event as a row of `watch_events`.
//!
//! ```text
//!   WatchEvent ──WatchRow::from_event──> (at, kind, detail) ──> INSERT (seq is assigned)
//! ```
//!
//! `kind` names the variant (`daemon_started`, `daemon_stopped`, `stray_seen`,
//! `stray_cleared`). `detail` is NULL for the first two. For `stray_seen` it is
//! a JSON document of the process (`pid`, `started_at`) and the recipe, and
//! for `stray_cleared` of the process and the reason.
//!
//! # Invariants
//!
//! - Rows are only inserted; the table's triggers refuse an update or a
//!   delete, and `seq` gives the order they were appended in.
//! - The documents are DTOs of this module; the domain types carry no serde.

use serde::{Deserialize, Serialize};

use super::codes::{RowError, Tag, time, to_json};
use crate::domain::watch::WatchEvent;

/// What a `stray_seen` row says: which process, and the recipe it matched.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeenDetail {
    pid: u32,
    started_at: i64,
    recipe: String,
}

/// What a `stray_cleared` row says: which process, and why its sighting ended.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClearedDetail {
    pid: u32,
    started_at: i64,
    reason: String,
}

/// One row of `watch_events` without its sequence number.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct WatchRow {
    pub(super) at: i64,
    pub(super) kind: &'static str,
    pub(super) detail: Option<String>,
}

impl WatchRow {
    /// The row an event is appended as.
    pub(super) fn from_event(event: &WatchEvent) -> Result<Self, RowError> {
        let (kind, detail) = match event {
            WatchEvent::DaemonStarted { .. } => ("daemon_started", None),
            WatchEvent::DaemonStopped { .. } => ("daemon_stopped", None),
            WatchEvent::StraySeen {
                process, recipe, ..
            } => {
                let detail = SeenDetail {
                    pid: process.pid(),
                    started_at: time(process.started_at()),
                    recipe: recipe.as_str().to_owned(),
                };
                ("stray_seen", Some(to_json(&detail, "detail")?))
            }
            WatchEvent::StrayCleared {
                process, reason, ..
            } => {
                let detail = ClearedDetail {
                    pid: process.pid(),
                    started_at: time(process.started_at()),
                    reason: reason.tag().to_owned(),
                };
                ("stray_cleared", Some(to_json(&detail, "detail")?))
            }
        };
        Ok(Self {
            at: time(event.at()),
            kind,
            detail,
        })
    }
}

/// Reading events back, which only the tests do: no port reads them.
#[cfg(test)]
pub(super) mod read {
    use super::super::codes::{RowError, Tag, from_json, timestamp};
    use super::{ClearedDetail, SeenDetail};
    use crate::domain::guard::SightingEnd;
    use crate::domain::ids::RecipeName;
    use crate::domain::owner::ProcessIdentity;
    use crate::domain::watch::WatchEvent;

    /// The event a stored row of one of the daemon's own kinds holds.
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

    /// The event a stored row of any kind holds, with its `detail`.
    pub(in crate::infra::store_sqlite) fn event_with_detail(
        at: i64,
        kind: &str,
        detail: Option<&str>,
    ) -> Result<WatchEvent, RowError> {
        let document = || {
            detail.ok_or(RowError::Shape {
                column: "detail",
                state: kind.to_owned(),
            })
        };
        match kind {
            "stray_seen" => {
                let seen: SeenDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::StraySeen {
                    at: timestamp(at),
                    process: ProcessIdentity::new(seen.pid, timestamp(seen.started_at)),
                    recipe: super::super::codes::name(seen.recipe, "detail", RecipeName::new)?,
                })
            }
            "stray_cleared" => {
                let cleared: ClearedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::StrayCleared {
                    at: timestamp(at),
                    process: ProcessIdentity::new(cleared.pid, timestamp(cleared.started_at)),
                    reason: SightingEnd::from_tag("detail", &cleared.reason)?,
                })
            }
            _ => event(at, kind),
        }
    }
}
