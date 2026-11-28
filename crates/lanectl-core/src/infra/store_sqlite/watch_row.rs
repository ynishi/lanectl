//! A watch event as a row of `watch_events`.
//!
//! ```text
//!   WatchEvent ──WatchRow::from_event──> (at, kind, detail) ──> INSERT (seq is assigned)
//! ```
//!
//! `kind` names the variant. `detail` is NULL for `daemon_started` and
//! `daemon_stopped`, and otherwise a JSON document of the fields the variant
//! has besides its time:
//!
//! | kind | detail |
//! |---|---|
//! | `stray_seen` | the process (`pid`, `started_at`) and the recipe |
//! | `stray_cleared` | the process and the reason |
//! | `gauge_alert` | the resource, what was read, and whether it repeats an alert |
//! | `gauge_recovered` | the resource and what was read |
//! | `probe_failing`, `probe_back` | the resource |
//! | `reaction_ran` | the resource, the command and how it ended |
//! | `reaction_skipped` | the resource and why |
//!
//! # Invariants
//!
//! - Rows are only inserted; the table's triggers refuse an update or a
//!   delete, and `seq` gives the order they were appended in.
//! - The documents are DTOs of this module; the domain types carry no serde.
//!   A document with a field it does not know is refused when it is read.

use serde::{Deserialize, Serialize};

use super::codes::{RowError, SpawnFailureDto, Tag, time, to_json};
use crate::domain::health::{GaugeKind, Reading, SkipReason};
use crate::domain::job::{ChildExit, RunOutcome, SpawnFailure};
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

/// What was read, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ReadingDto {
    DiskFree { volume: String, free: u64 },
    MemoryAvailable { bytes: u64 },
    SwapUsed { bytes: u64 },
}

impl ReadingDto {
    fn from_domain(reading: &Reading) -> Self {
        match reading {
            Reading::DiskFree { volume, free } => Self::DiskFree {
                volume: volume.as_str().to_owned(),
                free: free.get(),
            },
            Reading::MemoryAvailable(bytes) => Self::MemoryAvailable { bytes: bytes.get() },
            Reading::SwapUsed(bytes) => Self::SwapUsed { bytes: bytes.get() },
        }
    }

    #[cfg(test)]
    fn into_domain(self) -> Result<Reading, RowError> {
        use crate::domain::health::{Bytes, VolumeName};
        Ok(match self {
            Self::DiskFree { volume, free } => Reading::DiskFree {
                volume: super::codes::name(volume, "detail", VolumeName::new)?,
                free: Bytes::new(free),
            },
            Self::MemoryAvailable { bytes } => Reading::MemoryAvailable(Bytes::new(bytes)),
            Self::SwapUsed { bytes } => Reading::SwapUsed(Bytes::new(bytes)),
        })
    }
}

/// What a `gauge_alert` row says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AlertDetail {
    resource: String,
    reading: ReadingDto,
    repeat: bool,
}

/// What a `gauge_recovered` row says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveredDetail {
    resource: String,
    reading: ReadingDto,
}

/// What a `probe_failing` or `probe_back` row says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeDetail {
    resource: String,
}

/// How a command ended, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum OutcomeDto {
    Exited { code: i32 },
    Signaled { signal: u8 },
    NotStarted { failure: SpawnFailureDto },
}

impl OutcomeDto {
    fn from_domain(outcome: &RunOutcome) -> Self {
        match outcome {
            RunOutcome::Completed(ChildExit::Exited(code)) => Self::Exited { code: *code },
            RunOutcome::Completed(ChildExit::Signaled(signal)) => Self::Signaled {
                signal: signal.get(),
            },
            RunOutcome::NotStarted(failure) => Self::NotStarted {
                failure: match failure {
                    SpawnFailure::NotFound => SpawnFailureDto::NotFound,
                    SpawnFailure::NotExecutable => SpawnFailureDto::NotExecutable,
                    SpawnFailure::Other => SpawnFailureDto::Other,
                },
            },
        }
    }

    #[cfg(test)]
    fn into_domain(self) -> Result<RunOutcome, RowError> {
        use crate::domain::job::TerminationSignal;
        Ok(match self {
            Self::Exited { code } => RunOutcome::Completed(ChildExit::Exited(code)),
            Self::Signaled { signal } => {
                let signal = TerminationSignal::new(signal).map_err(|source| RowError::Signal {
                    column: "detail",
                    source,
                })?;
                RunOutcome::Completed(ChildExit::Signaled(signal))
            }
            Self::NotStarted { failure } => RunOutcome::NotStarted(match failure {
                SpawnFailureDto::NotFound => SpawnFailure::NotFound,
                SpawnFailureDto::NotExecutable => SpawnFailure::NotExecutable,
                SpawnFailureDto::Other => SpawnFailure::Other,
            }),
        })
    }
}

/// What a `reaction_ran` row says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RanDetail {
    resource: String,
    program: String,
    args: Vec<String>,
    outcome: OutcomeDto,
}

/// What a `reaction_skipped` row says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkippedDetail {
    resource: String,
    reason: String,
}

tags!(SkipReason {
    SkipReason::Busy => "busy",
    SkipReason::ShuttingDown => "shutting_down",
});

/// The resource of an event, as the name the settings and the output use.
fn resource(kind: GaugeKind) -> String {
    kind.name().to_owned()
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
            WatchEvent::GaugeAlert {
                kind,
                reading,
                repeat,
                ..
            } => {
                let detail = AlertDetail {
                    resource: resource(*kind),
                    reading: ReadingDto::from_domain(reading),
                    repeat: *repeat,
                };
                ("gauge_alert", Some(to_json(&detail, "detail")?))
            }
            WatchEvent::GaugeRecovered { kind, reading, .. } => {
                let detail = RecoveredDetail {
                    resource: resource(*kind),
                    reading: ReadingDto::from_domain(reading),
                };
                ("gauge_recovered", Some(to_json(&detail, "detail")?))
            }
            WatchEvent::ProbeFailing { kind, .. } => {
                let detail = ProbeDetail {
                    resource: resource(*kind),
                };
                ("probe_failing", Some(to_json(&detail, "detail")?))
            }
            WatchEvent::ProbeBack { kind, .. } => {
                let detail = ProbeDetail {
                    resource: resource(*kind),
                };
                ("probe_back", Some(to_json(&detail, "detail")?))
            }
            WatchEvent::ReactionRan {
                kind,
                command,
                outcome,
                ..
            } => {
                let detail = RanDetail {
                    resource: resource(*kind),
                    program: command.program().to_owned(),
                    args: command.args().to_vec(),
                    outcome: OutcomeDto::from_domain(outcome),
                };
                ("reaction_ran", Some(to_json(&detail, "detail")?))
            }
            WatchEvent::ReactionSkipped { kind, reason, .. } => {
                let detail = SkippedDetail {
                    resource: resource(*kind),
                    reason: reason.tag().to_owned(),
                };
                ("reaction_skipped", Some(to_json(&detail, "detail")?))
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
    use super::super::codes::{RowError, Tag, from_json, name, timestamp};
    use super::{
        AlertDetail, ClearedDetail, ProbeDetail, RanDetail, RecoveredDetail, SeenDetail,
        SkippedDetail,
    };
    use crate::domain::guard::SightingEnd;
    use crate::domain::health::{GaugeKind, SkipReason};
    use crate::domain::ids::RecipeName;
    use crate::domain::job::CommandLine;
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

    /// The resource a document names.
    fn resource(text: &str) -> Result<GaugeKind, RowError> {
        GaugeKind::from_tag("detail", text)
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
        let when = timestamp(at);
        match kind {
            "stray_seen" => {
                let seen: SeenDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::StraySeen {
                    at: when,
                    process: ProcessIdentity::new(seen.pid, timestamp(seen.started_at)),
                    recipe: name(seen.recipe, "detail", RecipeName::new)?,
                })
            }
            "stray_cleared" => {
                let cleared: ClearedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::StrayCleared {
                    at: when,
                    process: ProcessIdentity::new(cleared.pid, timestamp(cleared.started_at)),
                    reason: SightingEnd::from_tag("detail", &cleared.reason)?,
                })
            }
            "gauge_alert" => {
                let alert: AlertDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::GaugeAlert {
                    at: when,
                    kind: resource(&alert.resource)?,
                    reading: alert.reading.into_domain()?,
                    repeat: alert.repeat,
                })
            }
            "gauge_recovered" => {
                let recovered: RecoveredDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::GaugeRecovered {
                    at: when,
                    kind: resource(&recovered.resource)?,
                    reading: recovered.reading.into_domain()?,
                })
            }
            "probe_failing" => {
                let probe: ProbeDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ProbeFailing {
                    at: when,
                    kind: resource(&probe.resource)?,
                })
            }
            "probe_back" => {
                let probe: ProbeDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ProbeBack {
                    at: when,
                    kind: resource(&probe.resource)?,
                })
            }
            "reaction_ran" => {
                let ran: RanDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ReactionRan {
                    at: when,
                    kind: resource(&ran.resource)?,
                    command: CommandLine::new(ran.program, ran.args),
                    outcome: ran.outcome.into_domain()?,
                })
            }
            "reaction_skipped" => {
                let skipped: SkippedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ReactionSkipped {
                    at: when,
                    kind: resource(&skipped.resource)?,
                    reason: SkipReason::from_tag("detail", &skipped.reason)?,
                })
            }
            _ => event(at, kind),
        }
    }
}
