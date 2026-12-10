//! What the daemon's server and the commands agree on: the endpoints, and the
//! types of what each answers.
//!
//! ```text
//!   Endpoint::ALL ──> server::router (one route each)
//!                ──> GET /schema (the method, the path and the JSON Schema of each answer)
//!                ──> client (the path it asks)
//!
//!   GET /status  200 RenderedDto (the JSON of `lanectl status` and its exit code)
//!                500 ErrorDto    { "kind": "store", "error": [..] }        a failure of the store
//!   GET /schema  200 SchemaDto   { "endpoints": [{ "method", "path", "request"?, "response", "stream", "error"? }] }
//!
//!   the clients' endpoints (request body -> answer; the types are in `wire`):
//!   POST /line       LineRequest       -> events LineEvent: notes, then the end; a run's stream stays open
//!   POST /run/back   RunBackRequest    -> events RunBackEvent: held (the stream stays open) or gone
//!   POST /stop       StopRequest       -> DoneDto
//!   POST /nesting    NestingRequest    -> NestingWire
//!   POST /child      ChildRequest      -> ChildWire
//!   POST /finish     FinishRequest     -> DoneDto
//!   POST /release    ReleaseRequest    -> RenderedDto (what `release` shows)
//!   POST /heartbeat  HeartbeatRequest  -> RenderedDto (what `heartbeat` shows)
//!   POST /wait       WaitRequest       -> events WaitEvent: notes, then what `wait` shows
//!   POST /unread     UnreadRequest     -> UnreadDto
//!   POST /history    HistoryRequestWire   -> RenderedDto (what `history` shows)
//!   POST /log        LogRequestWire       -> RenderedDto (what `log` shows)
//!   POST /log/event  LogEventRequest      -> RenderedDto (what `log --watch-seq` shows)
//!   POST /inbox      InboxRequestWire     -> RenderedDto (what `inbox` shows)
//!   POST /keep       KeepRequestWire      -> RenderedDto (what `keep` shows)
//!   POST /unkeep     UnkeepRequestWire    -> RenderedDto (what `unkeep` shows)
//!   POST /clean      CleanRequestWire     -> events RemovalEvent: what `clean` shows (the daemon reclaims
//!                                            space while the stream is open; POST /stop cancels it)
//!   POST /worktrees  WorktreesRequestWire -> events RemovalEvent: what `worktrees` shows (likewise)
//!   POST /config     ConfigRequest        -> RenderedDto (what `config show --daemon` shows)
//!   POST /disk       DiskRequestWire      -> RenderedDto (what `disk` shows)
//!   a body that is not of the request's type: axum's own 4xx; a value the domain refuses, or a
//!   request the use case refuses (a keep already over): 422 ErrorDto "invalid"
//! ```
//!
//! # Invariants
//!
//! - The types are the schema. A request or an answer is checked by being read
//!   into its type (axum on the server, serde in the client); there is no other
//!   description of them to keep in step, and `GET /schema` is generated from the
//!   types (`schemars`), never written by hand.
//! - [`Endpoint::ALL`] is the one list of endpoints: the router, `GET /schema`
//!   and the client take their paths from it.
//! - `error` of an [`ErrorDto`] is the message of the failure followed by the
//!   message of each of its causes, as `lanectl` prints them on stderr.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::wire;

/// One endpoint of the daemon's server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Endpoint {
    /// `GET /status`: what `lanectl status` shows.
    Status,
    /// `GET /schema`: the endpoints and the schemas of their requests and
    /// answers.
    Schema,
    /// `POST /line`: a place in the line for a slot, the wait there, and, for
    /// `run`, the slot for as long as the stream is open.
    Line,
    /// `POST /run/back`: a run offers its lease again after the daemon
    /// restarted.
    RunBack,
    /// `POST /stop`: the signal of the command of a call that waits.
    Stop,
    /// `POST /nesting`: whether a process is inside the slot of another.
    Nesting,
    /// `POST /child`: the child of a run joins the holder of its lease.
    Child,
    /// `POST /finish`: the end of a run.
    Finish,
    /// `POST /release`: `lanectl release`.
    Release,
    /// `POST /heartbeat`: `lanectl heartbeat`.
    Heartbeat,
    /// `POST /wait`: `lanectl wait`.
    Wait,
    /// `POST /unread`: how many notes an owner has not read.
    Unread,
    /// `POST /history`: `lanectl history`.
    History,
    /// `POST /log`: `lanectl log`.
    Log,
    /// `POST /log/event`: `lanectl log --watch-seq`.
    LogEvent,
    /// `POST /inbox`: `lanectl inbox`.
    Inbox,
    /// `POST /keep`: `lanectl keep`.
    Keep,
    /// `POST /unkeep`: `lanectl unkeep`.
    Unkeep,
    /// `POST /clean`: `lanectl clean`, run by the daemon while the stream is
    /// open.
    Clean,
    /// `POST /worktrees`: `lanectl worktrees`, run by the daemon while the
    /// stream is open.
    Worktrees,
    /// `POST /config`: `lanectl config show --daemon`.
    Config,
    /// `POST /disk`: `lanectl disk`.
    Disk,
}

impl Endpoint {
    /// Every endpoint, in the order `GET /schema` lists them.
    pub(super) const ALL: [Self; 22] = [
        Self::Status,
        Self::Schema,
        Self::Line,
        Self::RunBack,
        Self::Stop,
        Self::Nesting,
        Self::Child,
        Self::Finish,
        Self::Release,
        Self::Heartbeat,
        Self::Wait,
        Self::Unread,
        Self::History,
        Self::Log,
        Self::LogEvent,
        Self::Inbox,
        Self::Keep,
        Self::Unkeep,
        Self::Clean,
        Self::Worktrees,
        Self::Config,
        Self::Disk,
    ];

    /// The method it answers.
    pub(super) const fn method(self) -> &'static str {
        match self {
            Self::Status | Self::Schema => "GET",
            Self::Line
            | Self::RunBack
            | Self::Stop
            | Self::Nesting
            | Self::Child
            | Self::Finish
            | Self::Release
            | Self::Heartbeat
            | Self::Wait
            | Self::Unread
            | Self::History
            | Self::Log
            | Self::LogEvent
            | Self::Inbox
            | Self::Keep
            | Self::Unkeep
            | Self::Clean
            | Self::Worktrees
            | Self::Config
            | Self::Disk => "POST",
        }
    }

    /// The path it answers at.
    pub(super) const fn path(self) -> &'static str {
        match self {
            Self::Status => "/status",
            Self::Schema => "/schema",
            Self::Line => "/line",
            Self::RunBack => "/run/back",
            Self::Stop => "/stop",
            Self::Nesting => "/nesting",
            Self::Child => "/child",
            Self::Finish => "/finish",
            Self::Release => "/release",
            Self::Heartbeat => "/heartbeat",
            Self::Wait => "/wait",
            Self::Unread => "/unread",
            Self::History => "/history",
            Self::Log => "/log",
            Self::LogEvent => "/log/event",
            Self::Inbox => "/inbox",
            Self::Keep => "/keep",
            Self::Unkeep => "/unkeep",
            Self::Clean => "/clean",
            Self::Worktrees => "/worktrees",
            Self::Config => "/config",
            Self::Disk => "/disk",
        }
    }

    /// Whether the answer is a stream of server-sent events, each the JSON of
    /// the answer's type.
    const fn streams(self) -> bool {
        matches!(
            self,
            Self::Line | Self::RunBack | Self::Wait | Self::Clean | Self::Worktrees
        )
    }

    /// The method, the path and the schemas of the request and the answers of
    /// this endpoint.
    fn described(self) -> EndpointDto {
        let error = Some(schemars::schema_for!(ErrorDto).to_value());
        let (request, response, error) = match self {
            Self::Status => (None, rendered(), error),
            Self::Schema => (None, schemars::schema_for!(SchemaDto).to_value(), None),
            Self::Line => (
                Some(schemars::schema_for!(wire::LineRequest).to_value()),
                schemars::schema_for!(wire::LineEvent).to_value(),
                error,
            ),
            Self::RunBack => (
                Some(schemars::schema_for!(wire::RunBackRequest).to_value()),
                schemars::schema_for!(wire::RunBackEvent).to_value(),
                error,
            ),
            Self::Stop => (
                Some(schemars::schema_for!(wire::StopRequest).to_value()),
                schemars::schema_for!(wire::DoneDto).to_value(),
                error,
            ),
            Self::Nesting => (
                Some(schemars::schema_for!(wire::NestingRequest).to_value()),
                schemars::schema_for!(wire::NestingWire).to_value(),
                error,
            ),
            Self::Child => (
                Some(schemars::schema_for!(wire::ChildRequest).to_value()),
                schemars::schema_for!(wire::ChildWire).to_value(),
                error,
            ),
            Self::Finish => (
                Some(schemars::schema_for!(wire::FinishRequest).to_value()),
                schemars::schema_for!(wire::DoneDto).to_value(),
                error,
            ),
            Self::Release => (
                Some(schemars::schema_for!(wire::ReleaseRequest).to_value()),
                schemars::schema_for!(wire::RenderedDto).to_value(),
                error,
            ),
            Self::Heartbeat => (
                Some(schemars::schema_for!(wire::HeartbeatRequest).to_value()),
                schemars::schema_for!(wire::RenderedDto).to_value(),
                error,
            ),
            Self::Wait => (
                Some(schemars::schema_for!(wire::WaitRequest).to_value()),
                schemars::schema_for!(wire::WaitEvent).to_value(),
                error,
            ),
            Self::Unread => (
                Some(schemars::schema_for!(wire::UnreadRequest).to_value()),
                schemars::schema_for!(wire::UnreadDto).to_value(),
                error,
            ),
            Self::History => (
                Some(schemars::schema_for!(wire::HistoryRequestWire).to_value()),
                rendered(),
                error,
            ),
            Self::Log => (
                Some(schemars::schema_for!(wire::LogRequestWire).to_value()),
                rendered(),
                error,
            ),
            Self::LogEvent => (
                Some(schemars::schema_for!(wire::LogEventRequest).to_value()),
                rendered(),
                error,
            ),
            Self::Inbox => (
                Some(schemars::schema_for!(wire::InboxRequestWire).to_value()),
                rendered(),
                error,
            ),
            Self::Keep => (
                Some(schemars::schema_for!(wire::KeepRequestWire).to_value()),
                rendered(),
                error,
            ),
            Self::Unkeep => (
                Some(schemars::schema_for!(wire::UnkeepRequestWire).to_value()),
                rendered(),
                error,
            ),
            Self::Clean => (
                Some(schemars::schema_for!(wire::CleanRequestWire).to_value()),
                schemars::schema_for!(wire::RemovalEvent).to_value(),
                error,
            ),
            Self::Worktrees => (
                Some(schemars::schema_for!(wire::WorktreesRequestWire).to_value()),
                schemars::schema_for!(wire::RemovalEvent).to_value(),
                error,
            ),
            Self::Config => (
                Some(schemars::schema_for!(wire::ConfigRequest).to_value()),
                rendered(),
                error,
            ),
            Self::Disk => (
                Some(schemars::schema_for!(wire::DiskRequestWire).to_value()),
                rendered(),
                error,
            ),
        };
        EndpointDto {
            method: self.method().to_owned(),
            path: self.path().to_owned(),
            request,
            response,
            stream: self.streams(),
            error,
        }
    }
}

/// The schema of what a command shows, made by the daemon.
fn rendered() -> serde_json::Value {
    schemars::schema_for!(wire::RenderedDto).to_value()
}

/// What kind of failure an [`ErrorDto`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ErrorKindDto {
    /// The store failed.
    Store,
    /// The request was read, and a value in it is not valid (a name the
    /// domain refuses, an id that is not a UUID), or the use case refused it
    /// (a keep whose end is already over, a place that cannot be read).
    Invalid,
}

/// The answer of an endpoint whose use case failed. It is carried by
/// [`ClientError::Refused`](super::client::ClientError::Refused), which is part
/// of the command's error, hence the wider visibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct ErrorDto {
    /// What kind of failure it is.
    pub(super) kind: ErrorKindDto,
    /// The message of the failure, then the message of each of its causes.
    pub(super) error: Vec<String>,
}

/// One endpoint, as `GET /schema` lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(super) struct EndpointDto {
    /// The method, such as `GET`.
    pub(super) method: String,
    /// The path, such as `/status`.
    pub(super) path: String,
    /// The JSON Schema of the body of the request; left out for an endpoint
    /// that takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) request: Option<serde_json::Value>,
    /// The JSON Schema of a successful answer: of each event when the answer
    /// is a stream.
    pub(super) response: serde_json::Value,
    /// Whether the answer is a stream of server-sent events (`text/event-stream`),
    /// each event's data the JSON of `response`.
    #[serde(default)]
    pub(super) stream: bool,
    /// The JSON Schema of the answer of a failure; left out for an endpoint
    /// that does not fail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) error: Option<serde_json::Value>,
}

/// The answer of `GET /schema`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(super) struct SchemaDto {
    /// Every endpoint, in the order of [`Endpoint::ALL`].
    pub(super) endpoints: Vec<EndpointDto>,
}

impl SchemaDto {
    /// The endpoints of this server, with the schemas of their answers.
    pub(super) fn of_server() -> Self {
        Self {
            endpoints: Endpoint::ALL.into_iter().map(Endpoint::described).collect(),
        }
    }
}
