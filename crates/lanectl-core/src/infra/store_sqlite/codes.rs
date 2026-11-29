//! How a domain value is spelled in one column: a text tag for a closed set,
//! a JSON document for a value with structure, an integer for a time.
//!
//! ```text
//!   domain value ──encode──> column        tag: "queued"   json: {"kind":"processes",..}   int: µs
//!   column ──decode──> domain value | RowError   (the caller turns RowError into StoreError::Corrupt)
//! ```
//!
//! # Invariants
//!
//! - Every tag of a set is listed once in that set's `Tag::ALL`, so encoding
//!   and decoding cannot disagree: decoding looks the text up in the same
//!   list encoding draws from.
//! - The JSON documents are DTOs of this module; the domain types carry no
//!   serde. A document with a field it does not know is refused, so a row
//!   written by a newer schema is reported instead of half read.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::domain::RestoreError;
use crate::domain::event::JobWaiting;
use crate::domain::guard::SightingEnd;
use crate::domain::health::InvalidScheduleName;
use crate::domain::ids::InvalidName;
use crate::domain::job::{
    CancelReason, ChildExit, CommandLine, InvalidSignalNumber, JobEnd, RunOutcome, Signal,
    SpawnFailure, TerminationSignal, WaiterExpiry, Work, WorkKind,
};
use crate::domain::lease::LeaseExpiry;
use crate::domain::owner::{Evidence, ProcessIdentity};
use crate::domain::queue::WaitKind;
use crate::domain::time::{Span, Timestamp};

/// Why a stored row does not map to a domain value.
#[derive(Debug, Error)]
pub(super) enum RowError {
    /// A column holds an id that is not a UUID.
    #[error("column {column} does not hold a UUID")]
    Uuid {
        column: &'static str,
        #[source]
        source: uuid::Error,
    },
    /// A column holds a name the domain refuses.
    #[error("column {column} holds an invalid name")]
    Name {
        column: &'static str,
        #[source]
        source: InvalidName,
    },
    /// A column holds a schedule name the domain refuses.
    #[error("column {column} holds an invalid schedule name")]
    ScheduleName {
        column: &'static str,
        #[source]
        source: InvalidScheduleName,
    },
    /// A column holds a JSON document of the wrong shape.
    #[error("column {column} holds an invalid document")]
    Json {
        column: &'static str,
        #[source]
        source: serde_json::Error,
    },
    /// A column holds a tag no value has.
    #[error("column {column} holds the unknown tag {value:?}")]
    Tag { column: &'static str, value: String },
    /// A column holds a number out of the range of its value.
    #[error("column {column} holds a number out of range")]
    Range { column: &'static str },
    /// A column holds a signal number the domain refuses.
    #[error("column {column} holds an invalid signal number")]
    Signal {
        column: &'static str,
        #[source]
        source: InvalidSignalNumber,
    },
    /// A process list that should have at least one process is empty.
    #[error("column {column} holds an empty process list")]
    NoProcesses { column: &'static str },
    /// A column is set that the row's state does not have, or empty that it
    /// has.
    #[error("column {column} does not fit a row in the state {state:?}")]
    Shape { column: &'static str, state: String },
    /// The fields do not form a record the domain could have produced.
    #[error("the row is not a valid record")]
    Restore(#[source] RestoreError),
    /// A value is one the record never keeps, so it has no spelling in the
    /// column.
    #[error("column {column} cannot hold a value the record does not keep")]
    NotRecorded { column: &'static str },
}

/// A closed set of values written as text. The values with a tag are the ones
/// of [`ALL`](Self::ALL); a type with values that carry data (and so have no
/// tag) lists only the ones without.
pub(super) trait Tag: Sized + Clone + 'static {
    /// Every value with its tag.
    const ALL: &'static [(Self, &'static str)];

    /// Whether two values are the same; the domain types compare by `==`.
    fn same(&self, other: &Self) -> bool;

    /// The tag of this value, or `None` when it has none.
    fn try_tag(&self) -> Option<&'static str> {
        Self::ALL
            .iter()
            .find(|(value, _)| value.same(self))
            .map(|(_, tag)| *tag)
    }

    fn tag(&self) -> &'static str {
        self.try_tag().unwrap_or("")
    }

    fn from_tag(column: &'static str, text: &str) -> Result<Self, RowError> {
        Self::ALL
            .iter()
            .find(|(_, tag)| *tag == text)
            .map(|(value, _)| value.clone())
            .ok_or_else(|| RowError::Tag {
                column,
                value: text.to_owned(),
            })
    }
}

macro_rules! tags {
    ($ty:ty { $($value:expr => $tag:expr),+ $(,)? }) => {
        impl Tag for $ty {
            const ALL: &'static [(Self, &'static str)] = &[$(($value, $tag)),+];
            fn same(&self, other: &Self) -> bool {
                self == other
            }
        }
    };
}

tags!(WorkKind {
    WorkKind::Command => WorkKind::Command.name(),
    WorkKind::Manual => WorkKind::Manual.name(),
});
tags!(CancelReason {
    CancelReason::NoWait => "no_wait",
    CancelReason::WaitTimeout => "wait_timeout",
    CancelReason::Signal(Signal::Interrupt) => "signal_interrupt",
    CancelReason::Signal(Signal::Terminate) => "signal_terminate",
    CancelReason::Signal(Signal::Hangup) => "signal_hangup",
    CancelReason::Unservable => "unservable",
});
// The names of the kinds of a wait are the domain's own table, which the
// output reads too, so the stored text and the shown text cannot differ.
impl Tag for WaitKind {
    const ALL: &'static [(Self, &'static str)] = WaitKind::NAMES;

    fn same(&self, other: &Self) -> bool {
        self == other
    }
}
tags!(WaiterExpiry {
    WaiterExpiry::OwnerGone => "owner_gone",
    WaiterExpiry::OwnerReplaced => "owner_replaced",
    WaiterExpiry::SeenStale => "seen_stale",
});
tags!(LeaseExpiry {
    LeaseExpiry::OwnerGone => "owner_gone",
    LeaseExpiry::OwnerReplaced => "owner_replaced",
    LeaseExpiry::HeartbeatOverdue => "heartbeat_overdue",
});
// The names of the reasons a sighting ended are the domain's own table, which
// the output reads too, so the stored text and the shown text cannot differ.
impl Tag for SightingEnd {
    const ALL: &'static [(Self, &'static str)] = SightingEnd::NAMES;

    fn same(&self, other: &Self) -> bool {
        self == other
    }
}

/// A time as stored: microseconds since the Unix epoch.
pub(super) fn time(at: Timestamp) -> i64 {
    at.as_micros()
}

/// A stored time back as a value.
pub(super) fn timestamp(micros: i64) -> Timestamp {
    Timestamp::from_micros(micros)
}

/// A length of time as stored; one past `i64::MAX` microseconds (about
/// 292 000 years) is refused rather than wrapped.
pub(super) fn span_column(span: Span, column: &'static str) -> Result<i64, RowError> {
    i64::try_from(span.as_micros()).map_err(|_| RowError::Range { column })
}

/// A stored length of time back as a value.
pub(super) fn span(micros: i64, column: &'static str) -> Result<Span, RowError> {
    u64::try_from(micros)
        .map(Span::from_micros)
        .map_err(|_| RowError::Range { column })
}

/// A UUID column back as a UUID.
pub(super) fn uuid(text: &str, column: &'static str) -> Result<uuid::Uuid, RowError> {
    uuid::Uuid::parse_str(text).map_err(|source| RowError::Uuid { column, source })
}

/// A name column back as a checked name.
pub(super) fn name<T>(
    text: String,
    column: &'static str,
    make: impl FnOnce(String) -> Result<T, InvalidName>,
) -> Result<T, RowError> {
    make(text).map_err(|source| RowError::Name { column, source })
}

/// Writes a DTO as a JSON document.
pub(super) fn to_json<T: Serialize>(value: &T, column: &'static str) -> Result<String, RowError> {
    serde_json::to_string(value).map_err(|source| RowError::Json { column, source })
}

/// Reads a JSON document into a DTO.
pub(super) fn from_json<T: for<'de> Deserialize<'de>>(
    text: &str,
    column: &'static str,
) -> Result<T, RowError> {
    serde_json::from_str(text).map_err(|source| RowError::Json { column, source })
}

/// A process as stored inside an evidence document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProcessDto {
    pid: u32,
    started_at: i64,
}

/// How an owner shows it is alive, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum EvidenceDto {
    HeartbeatOnly,
    Processes { processes: Vec<ProcessDto> },
}

impl EvidenceDto {
    pub(super) fn from_domain(evidence: &Evidence) -> Self {
        match evidence {
            Evidence::HeartbeatOnly => Self::HeartbeatOnly,
            Evidence::Processes { .. } => Self::Processes {
                processes: evidence
                    .identities()
                    .map(|identity| ProcessDto {
                        pid: identity.pid(),
                        started_at: time(identity.started_at()),
                    })
                    .collect(),
            },
        }
    }

    pub(super) fn into_domain(self, column: &'static str) -> Result<Evidence, RowError> {
        match self {
            Self::HeartbeatOnly => Ok(Evidence::HeartbeatOnly),
            Self::Processes { processes } => Evidence::processes(
                processes
                    .into_iter()
                    .map(|p| ProcessIdentity::new(p.pid, timestamp(p.started_at)))
                    .collect(),
            )
            .ok_or(RowError::NoProcesses { column }),
        }
    }
}

/// A job's work, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum WorkDto {
    Command { program: String, args: Vec<String> },
    Manual { what: String },
}

impl WorkDto {
    pub(super) fn from_domain(work: &Work) -> Self {
        match work {
            Work::Command(line) => Self::Command {
                program: line.program().to_owned(),
                args: line.args().to_vec(),
            },
            Work::Manual { what } => Self::Manual { what: what.clone() },
        }
    }

    pub(super) fn into_domain(self) -> Work {
        match self {
            Self::Command { program, args } => Work::Command(CommandLine::new(program, args)),
            Self::Manual { what } => Work::Manual { what },
        }
    }
}

/// How a child failed to start, as a tag inside a document.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SpawnFailureDto {
    NotFound,
    NotExecutable,
    Other,
}

/// How a job ended, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum JobEndDto {
    Exited { code: i32 },
    Signaled { signal: u8 },
    NotStarted { failure: SpawnFailureDto },
    Released { result: Option<String> },
}

impl JobEndDto {
    pub(super) fn from_domain(end: &JobEnd) -> Self {
        match end {
            JobEnd::Ran(RunOutcome::Completed(ChildExit::Exited(code))) => {
                Self::Exited { code: *code }
            }
            JobEnd::Ran(RunOutcome::Completed(ChildExit::Signaled(signal))) => Self::Signaled {
                signal: signal.get(),
            },
            JobEnd::Ran(RunOutcome::NotStarted(failure)) => Self::NotStarted {
                failure: match failure {
                    SpawnFailure::NotFound => SpawnFailureDto::NotFound,
                    SpawnFailure::NotExecutable => SpawnFailureDto::NotExecutable,
                    SpawnFailure::Other => SpawnFailureDto::Other,
                },
            },
            JobEnd::Released { result } => Self::Released {
                result: result.clone(),
            },
        }
    }

    pub(super) fn into_domain(self, column: &'static str) -> Result<JobEnd, RowError> {
        Ok(match self {
            Self::Exited { code } => JobEnd::Ran(RunOutcome::Completed(ChildExit::Exited(code))),
            Self::Signaled { signal } => {
                let signal = TerminationSignal::new(signal)
                    .map_err(|source| RowError::Signal { column, source })?;
                JobEnd::Ran(RunOutcome::Completed(ChildExit::Signaled(signal)))
            }
            Self::NotStarted { failure } => JobEnd::Ran(RunOutcome::NotStarted(match failure {
                SpawnFailureDto::NotFound => SpawnFailure::NotFound,
                SpawnFailureDto::NotExecutable => SpawnFailure::NotExecutable,
                SpawnFailureDto::Other => SpawnFailure::Other,
            })),
            Self::Released { result } => JobEnd::Released { result },
        })
    }
}

/// Why a job waited, as a document: the kind's tag and how many were ahead.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JobWaitingDto {
    reason: String,
    ahead: u64,
}

impl JobWaitingDto {
    pub(super) fn from_domain(waiting: &JobWaiting) -> Self {
        Self {
            reason: waiting.kind.tag().to_owned(),
            ahead: u64::try_from(waiting.ahead).unwrap_or(u64::MAX),
        }
    }

    /// The value a stored document holds.
    pub(super) fn into_domain(self, column: &'static str) -> Result<JobWaiting, RowError> {
        Ok(JobWaiting {
            kind: WaitKind::from_tag(column, &self.reason)?,
            ahead: usize::try_from(self.ahead).map_err(|_| RowError::Range { column })?,
        })
    }
}
