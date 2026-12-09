//! How a domain value is spelled in one field of a record: a text tag for a
//! closed set, a JSON document for a value with structure, an integer for a
//! time.
//!
//! ```text
//!   domain value ──encode──> field        tag: "queued"   json: {"kind":"processes",..}   int: µs
//!   field ──decode──> domain value | RowError   (the caller turns RowError into StoreError::Corrupt)
//! ```
//!
//! # Invariants
//!
//! - Every value of a set has a tag, and decoding looks the text up in the
//!   values `Tag::all` lists and the tags `Tag::tag` gives, so encoding and
//!   decoding cannot disagree. A tag is never empty and no two values of a set
//!   share one.
//! - The JSON documents are DTOs of this module; the domain types carry no
//!   serde. A document with a field it does not know is refused, so a record
//!   written by a newer version is reported instead of half read.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::domain::RestoreError;
use crate::domain::event::JobWaiting;
use crate::domain::health::{InvalidScheduleName, Level};
use crate::domain::ids::InvalidName;
use crate::domain::job::{
    CancelReason, ChildExit, CommandLine, InvalidSignalNumber, JobEnd, RunOutcome, Signal,
    SpawnFailure, TerminationSignal, WaiterExpiry, Work, WorkKind,
};
use crate::domain::lease::LeaseExpiry;
use crate::domain::owner::{Evidence, ProcessIdentity};
use crate::domain::queue::WaitKind;
use crate::domain::restore::{JobStatus, LeaseStatus};
use crate::domain::time::{Span, Timestamp};

/// Why a stored record does not map to a domain value.
#[derive(Debug, Error)]
pub(super) enum RowError {
    /// A field holds an id that is not a UUID.
    #[error("column {column} does not hold a UUID")]
    Uuid {
        column: &'static str,
        #[source]
        source: uuid::Error,
    },
    /// A field holds a name the domain refuses.
    #[error("column {column} holds an invalid name")]
    Name {
        column: &'static str,
        #[source]
        source: InvalidName,
    },
    /// A field holds a schedule name the domain refuses.
    #[error("column {column} holds an invalid schedule name")]
    ScheduleName {
        column: &'static str,
        #[source]
        source: InvalidScheduleName,
    },
    /// A field holds a JSON document of the wrong shape.
    #[error("column {column} holds an invalid document")]
    Json {
        column: &'static str,
        #[source]
        source: serde_json::Error,
    },
    /// A field holds a tag no value has.
    #[error("column {column} holds the unknown tag {value:?}")]
    Tag { column: &'static str, value: String },
    /// A field holds a number out of the range of its value.
    #[error("column {column} holds a number out of range")]
    Range { column: &'static str },
    /// A field holds a signal number the domain refuses.
    #[error("column {column} holds an invalid signal number")]
    Signal {
        column: &'static str,
        #[source]
        source: InvalidSignalNumber,
    },
    /// A process list that should have at least one process is empty.
    #[error("column {column} holds an empty process list")]
    NoProcesses { column: &'static str },
    /// A field is set that the record's state does not have, or empty that it
    /// has.
    #[error("column {column} does not fit a record in the state {state:?}")]
    Shape { column: &'static str, state: String },
    /// The fields do not form a record the domain could have produced.
    #[error("the stored fields are not a valid record")]
    Restore(#[source] RestoreError),
    /// A value is one the record never keeps, so it has no spelling in the
    /// field.
    #[error("column {column} cannot hold a value the record does not keep")]
    NotRecorded { column: &'static str },
}

/// A closed set of values written as text. Every value has a tag, and no two
/// values of a set have the same one.
///
/// A type the domain gives names to gets its tags from those names
/// (`named_tags!`); the others have a table in the store (`tags!`). Either
/// way a value without a tag does not compile, and no tag is empty.
pub(super) trait Tag: Sized + 'static {
    /// The tag of this value.
    fn tag(&self) -> &'static str;

    /// The value a stored tag stands for.
    ///
    /// # Errors
    ///
    /// [`RowError::Tag`] when no value has that tag.
    fn from_tag(column: &'static str, text: &str) -> Result<Self, RowError>;

    /// Every value, in a fixed order.
    fn all() -> Vec<Self>;
}

/// The value of `T` that has the tag `text`, from the list of all its values.
pub(super) fn find_tag<T: Tag>(column: &'static str, text: &str) -> Result<T, RowError> {
    T::all()
        .into_iter()
        .find(|value| value.tag() == text)
        .ok_or_else(|| RowError::Tag {
            column,
            value: text.to_owned(),
        })
}

/// Makes a type a [`Tag`] from the names the domain gives its values
/// (`name` and `from_name`, with `ALL`), so the stored text and the shown text
/// cannot differ.
macro_rules! named_tags {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl Tag for $ty {
                fn tag(&self) -> &'static str {
                    self.name()
                }

                fn from_tag(column: &'static str, text: &str) -> Result<Self, RowError> {
                    Self::from_name(text).ok_or_else(|| RowError::Tag {
                        column,
                        value: text.to_owned(),
                    })
                }

                fn all() -> Vec<Self> {
                    Self::ALL.to_vec()
                }
            }
        )+
    };
}

/// Makes a type a [`Tag`] from one table of its values and their tags, for a
/// type whose spelling the domain does not give. Each value is written once,
/// in a form that is both a pattern and an expression. The match that is
/// generated has no wildcard, so a variant added to the type has to be put in
/// the table.
macro_rules! tags {
    ($ty:ty { $( ($($value:tt)+) => $tag:literal ),+ $(,)? }) => {
        impl Tag for $ty {
            fn tag(&self) -> &'static str {
                match self {
                    $( $($value)+ => $tag, )+
                }
            }

            fn from_tag(column: &'static str, text: &str) -> Result<Self, RowError> {
                $crate::infra::store_files::codes::find_tag(column, text)
            }

            fn all() -> Vec<Self> {
                vec![$( $($value)+ ),+]
            }
        }

        const _: () = assert!($crate::domain::names::distinct(&[$($tag),+]));
    };
}

named_tags!(WorkKind, Level, WaitKind, JobStatus, LeaseStatus);

tags!(CancelReason {
    (CancelReason::NoWait) => "no_wait",
    (CancelReason::WaitTimeout) => "wait_timeout",
    (CancelReason::Signal(Signal::Interrupt)) => "signal_interrupt",
    (CancelReason::Signal(Signal::Terminate)) => "signal_terminate",
    (CancelReason::Signal(Signal::Hangup)) => "signal_hangup",
    (CancelReason::Unservable) => "unservable",
});
tags!(WaiterExpiry {
    (WaiterExpiry::OwnerGone) => "owner_gone",
    (WaiterExpiry::OwnerReplaced) => "owner_replaced",
    (WaiterExpiry::SeenStale) => "seen_stale",
});
tags!(LeaseExpiry {
    (LeaseExpiry::OwnerGone) => "owner_gone",
    (LeaseExpiry::OwnerReplaced) => "owner_replaced",
    (LeaseExpiry::HeartbeatOverdue) => "heartbeat_overdue",
});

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

/// A UUID field back as a UUID.
pub(super) fn uuid(text: &str, column: &'static str) -> Result<uuid::Uuid, RowError> {
    uuid::Uuid::parse_str(text).map_err(|source| RowError::Uuid { column, source })
}

/// A name field back as a checked name.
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

/// A field that holds a JSON document, written into the record as the document
/// itself, not as a string of it. A string that is not a JSON object or array
/// stays a string; a document read back is the same document as text.
pub(super) mod doc {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    pub(in crate::infra::store_files) fn serialize<S: Serializer>(
        text: &str,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match serde_json::from_str::<Value>(text) {
            Ok(value @ (Value::Object(_) | Value::Array(_))) => value.serialize(serializer),
            _ => serializer.serialize_str(text),
        }
    }

    pub(in crate::infra::store_files) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<String, D::Error> {
        Ok(match Value::deserialize(deserializer)? {
            Value::String(text) => text,
            other => other.to_string(),
        })
    }
}

/// [`doc`] for a field that may be absent: `null` is `None`.
pub(super) mod doc_opt {
    use serde::{Deserialize, Deserializer, Serializer};
    use serde_json::Value;

    // serde's `with` hands the field by reference.
    #[allow(clippy::ref_option)]
    pub(in crate::infra::store_files) fn serialize<S: Serializer>(
        text: &Option<String>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match text {
            Some(text) => super::doc::serialize(text, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(in crate::infra::store_files) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<String>, D::Error> {
        Ok(match Value::deserialize(deserializer)? {
            Value::Null => None,
            Value::String(text) => Some(text),
            other => Some(other.to_string()),
        })
    }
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

/// Checks the properties every [`Tag`] has: each value reads back from its tag,
/// no tag is empty or shared, and a text that is no tag is refused naming the
/// field.
#[cfg(test)]
pub(super) fn assert_tag_laws<T: Tag + std::fmt::Debug + PartialEq>() {
    let values = T::all();
    assert!(!values.is_empty());
    for value in &values {
        assert!(!value.tag().is_empty(), "{value:?}");
        assert_eq!(T::from_tag("column", value.tag()).unwrap(), *value);
    }
    let mut tags: Vec<&str> = values.iter().map(Tag::tag).collect();
    tags.sort_unstable();
    tags.dedup();
    assert_eq!(tags.len(), values.len(), "two values share a tag");
    match T::from_tag("column", "no such tag") {
        Err(RowError::Tag { column, value }) => {
            assert_eq!((column, value.as_str()), ("column", "no such tag"));
        }
        other => panic!("{other:?}"),
    }
}

#[cfg(test)]
mod tag_tests {
    use super::*;
    use crate::domain::cleanup::SkipReason;
    use crate::domain::queue::InUse;

    #[test]
    fn every_set_with_tags_reads_each_value_back_and_refuses_any_other_text() {
        assert_tag_laws::<WorkKind>();
        assert_tag_laws::<Level>();
        assert_tag_laws::<WaitKind>();
        assert_tag_laws::<JobStatus>();
        assert_tag_laws::<LeaseStatus>();
        assert_tag_laws::<CancelReason>();
        assert_tag_laws::<WaiterExpiry>();
        assert_tag_laws::<LeaseExpiry>();
        assert_tag_laws::<InUse>();
        assert_tag_laws::<SkipReason>();
    }

    #[test]
    fn the_tags_of_a_type_the_domain_names_are_those_names() {
        for kind in WorkKind::ALL {
            assert_eq!(kind.tag(), kind.name());
        }
        for kind in WaitKind::ALL {
            assert_eq!(kind.tag(), kind.name());
        }
        for level in Level::ALL {
            assert_eq!(level.tag(), level.name());
        }
    }
}
