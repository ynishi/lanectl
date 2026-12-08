//! What the daemon's server and the commands agree on: the endpoints, and the
//! types of what each answers.
//!
//! ```text
//!   Endpoint::ALL ──> server::router (one route each)
//!                ──> GET /schema (the method, the path and the JSON Schema of each answer)
//!                ──> client (the path it asks)
//!
//!   GET /status  200 StatusDto   (the JSON of `lanectl status --json`)
//!                503 ErrorDto    { "kind": "store_busy", "error": [..] }   the store was busy past its timeout
//!                500 ErrorDto    { "kind": "store", "error": [..] }        any other failure of the store
//!   GET /schema  200 SchemaDto   { "endpoints": [{ "method", "path", "response", "error"? }] }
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

use super::dto::StatusDto;

/// One endpoint of the daemon's server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Endpoint {
    /// `GET /status`: what `lanectl status` shows.
    Status,
    /// `GET /schema`: the endpoints and the schemas of their answers.
    Schema,
}

impl Endpoint {
    /// Every endpoint, in the order `GET /schema` lists them.
    pub(super) const ALL: [Self; 2] = [Self::Status, Self::Schema];

    /// The method it answers.
    pub(super) const fn method(self) -> &'static str {
        match self {
            Self::Status | Self::Schema => "GET",
        }
    }

    /// The path it answers at.
    pub(super) const fn path(self) -> &'static str {
        match self {
            Self::Status => "/status",
            Self::Schema => "/schema",
        }
    }

    /// The method, the path and the schemas of the answers of this endpoint.
    fn described(self) -> EndpointDto {
        let (response, error) = match self {
            Self::Status => (
                schemars::schema_for!(StatusDto).to_value(),
                Some(schemars::schema_for!(ErrorDto).to_value()),
            ),
            Self::Schema => (schemars::schema_for!(SchemaDto).to_value(), None),
        };
        EndpointDto {
            method: self.method().to_owned(),
            path: self.path().to_owned(),
            response,
            error,
        }
    }
}

/// What kind of failure an [`ErrorDto`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ErrorKindDto {
    /// Another process held the store past its timeout; asking again later may
    /// work.
    StoreBusy,
    /// The store failed otherwise.
    Store,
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
    /// The JSON Schema of a successful answer.
    pub(super) response: serde_json::Value,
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
