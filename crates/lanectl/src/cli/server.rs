//! The daemon's HTTP server: the adapter that answers the commands from inside
//! the daemon, over plain HTTP on a loopback address.
//!
//! ```text
//!   daemon (commands::run_daemon), holding the instance lock:
//!     bind(daemon.listen) ── refused ──> ServeError::Bind: the daemon does not start
//!       │ the address the system gave (port 0 is any free port)
//!       ▼
//!     daemon_addr::write(state dir, address)   temp file -> rename; a failure: the daemon does not start
//!       │
//!     join! ┬─ App::daemon(boot) ── ended ──> the stop is sent to the server
//!           └─ serve(router) ── stop received ──> graceful shutdown: no new connection,
//!                                                 the requests in progress are answered
//!       │
//!     daemon_addr::remove(state dir) ── the instance lock is dropped
//!
//!   router:  GET /status ── StatusSource() ── Ok(StatusReport) ──> 200 StatusDto (StatusDto::from)
//!                                         └─ Err(StatusError) ──> 503 / 500 ErrorDto
//!            GET /schema ──> 200 SchemaDto
//!            any other path ──> 404, another method ──> 405 (axum's own answers)
//! ```
//!
//! # Invariants
//!
//! - The server binds a loopback address only: the setting `daemon.listen`
//!   cannot name another host, and the server has no access control of its own
//!   (no token, no check of who asks). Anyone who can open a connection on this
//!   machine as any user can read what `lanectl status` shows.
//! - What an endpoint answers is decided by the use case, as for the command:
//!   the router calls it and maps its result, and decides nothing.
//! - The server runs beside the loops of the daemon and does not change how
//!   they end: the stop of the daemon is its signal, as before, and the server
//!   is told to stop once `App::daemon` has returned. A request that arrives
//!   while the daemon stops is still answered from the store.
//! - The server is bound and its address written before `App::daemon` starts,
//!   so a daemon whose server cannot start never starts; a request that comes
//!   before the daemon has recorded its start is answered with what the store
//!   holds at that moment, as a command that read the store would be.
//!
//! # Errors
//!
//! [`ServeError::Bind`]: the address of `daemon.listen` could not be bound
//! (another program holds a fixed port, or the system refused). Free the port,
//! or leave `daemon.listen` at its default, `127.0.0.1:0`.
//! [`ServeError::Addr`]: the file that says where the server listens could not
//! be written in the state directory. Fix the state directory.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use lanectl::app::ports::StoreError;
use lanectl::app::{StatusError, StatusReport};
use lanectl::domain::listen::ListenAddr;
use lanectl::infra::daemon_addr::{self, DaemonAddrError};
use thiserror::Error;
use tokio::net::TcpListener;

use super::api::{Endpoint, ErrorDto, ErrorKindDto, SchemaDto};
use super::dto::StatusDto;
use super::error::causes;

/// What `GET /status` answers with: the `status` use case, called again for
/// each request.
pub(super) type StatusAnswer =
    Pin<Box<dyn Future<Output = Result<StatusReport, StatusError>> + Send>>;

/// How the router reaches the `status` use case of the daemon.
pub(super) type StatusSource = Arc<dyn Fn() -> StatusAnswer + Send + Sync>;

/// Why the daemon's server could not start.
#[derive(Debug, Error)]
pub enum ServeError {
    /// The address could not be bound.
    #[error("the daemon's server could not listen on {addr}")]
    Bind {
        /// The address of `daemon.listen`.
        addr: SocketAddr,
        /// What the system said.
        #[source]
        source: io::Error,
    },
    /// The file that says where the server listens could not be written.
    #[error("the address of the daemon's server could not be written")]
    Addr(#[source] DaemonAddrError),
}

/// A server bound to its address, not serving yet.
#[derive(Debug)]
pub(super) struct Bound {
    listener: TcpListener,
    addr: SocketAddr,
}

impl Bound {
    /// The address the system gave.
    pub(super) const fn addr(&self) -> SocketAddr {
        self.addr
    }
}

/// Binds the address `listen` names; with port 0 the system picks a free one,
/// which [`Bound::addr`] then says.
///
/// # Errors
///
/// [`ServeError::Bind`] when the address cannot be bound.
pub(super) async fn bind(listen: ListenAddr) -> Result<Bound, ServeError> {
    let wanted = daemon_addr::socket_addr(listen);
    let bind_error = |source| ServeError::Bind {
        addr: wanted,
        source,
    };
    let listener = TcpListener::bind(wanted).await.map_err(bind_error)?;
    let addr = listener.local_addr().map_err(bind_error)?;
    Ok(Bound { listener, addr })
}

/// Serves `router` on `bound` until `stop` completes, then stops taking
/// connections and returns once the requests in progress are answered.
///
/// # Errors
///
/// What the server returns when it fails while it runs.
pub(super) async fn serve(
    bound: Bound,
    router: Router,
    stop: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    axum::serve(bound.listener, router)
        .with_graceful_shutdown(stop)
        .await
}

/// The routes of the server, one for each [`Endpoint`].
pub(super) fn router(status: StatusSource) -> Router {
    Router::new()
        .route(Endpoint::Status.path(), get(status_answer))
        .route(Endpoint::Schema.path(), get(schema_answer))
        .with_state(status)
}

/// A failure of the use case, as the answer says it.
struct ApiError(StatusError);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let StatusError::Store(store) = &self.0;
        let (code, kind) = match store {
            StoreError::Busy(_) => (StatusCode::SERVICE_UNAVAILABLE, ErrorKindDto::StoreBusy),
            _ => (StatusCode::INTERNAL_SERVER_ERROR, ErrorKindDto::Store),
        };
        let body = ErrorDto {
            kind,
            error: causes(&self.0),
        };
        (code, Json(body)).into_response()
    }
}

async fn status_answer(State(source): State<StatusSource>) -> Result<Json<StatusDto>, ApiError> {
    let report = source().await.map_err(ApiError)?;
    Ok(Json(StatusDto::from(&report)))
}

async fn schema_answer() -> Json<SchemaDto> {
    Json(SchemaDto::of_server())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::testkit;
    use serde_json::{Value, json};

    /// Serves `source` on a free loopback port for the length of the test.
    async fn serving(source: StatusSource) -> (SocketAddr, tokio::sync::oneshot::Sender<()>) {
        let bound = bind(ListenAddr::DEFAULT).await.unwrap();
        let addr = bound.addr();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(serve(bound, router(source), async move {
            let _ = stopped.await;
        }));
        (addr, stop)
    }

    fn answering(report: fn() -> Result<StatusReport, StatusError>) -> StatusSource {
        Arc::new(move || -> StatusAnswer { Box::pin(async move { report() }) })
    }

    fn holding() -> Result<StatusReport, StatusError> {
        let (_, lease) = testkit::granted();
        Ok(testkit::status_holding(lease))
    }

    fn busy() -> Result<StatusReport, StatusError> {
        Err(StatusError::Store(StoreError::Busy(Box::new(
            io::Error::other("locked"),
        ))))
    }

    fn broken() -> Result<StatusReport, StatusError> {
        Err(StatusError::Store(StoreError::Query(Box::new(
            io::Error::other("disk gone"),
        ))))
    }

    async fn get_json(addr: SocketAddr, path: &str) -> (u16, Value) {
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}{path}"))
            .send()
            .await
            .unwrap();
        let code = response.status().as_u16();
        (code, response.json().await.unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn status_answers_the_json_of_status_json() {
        let (addr, _stop) = serving(answering(holding)).await;
        let (code, body) = get_json(addr, "/status").await;
        assert_eq!(code, 200);
        let expected = serde_json::to_value(StatusDto::from(&holding().unwrap())).unwrap();
        assert_eq!(body, expected);
        assert_eq!(body["outcome"], "status");
    }

    #[tokio::test]
    async fn a_store_that_failed_is_an_error_of_its_kind_with_its_causes() {
        let (addr, _stop) = serving(answering(busy)).await;
        let (code, body) = get_json(addr, "/status").await;
        assert_eq!(code, 503);
        assert_eq!(
            body,
            json!({
                "kind": "store_busy",
                "error": ["the store failed", "the store was busy past its timeout", "locked"],
            })
        );
        let read: ErrorDto = serde_json::from_value(body).unwrap();
        assert_eq!(read.kind, ErrorKindDto::StoreBusy);

        let (addr, _stop) = serving(answering(broken)).await;
        let (code, body) = get_json(addr, "/status").await;
        assert_eq!(code, 500);
        assert_eq!(body["kind"], "store");
        assert_eq!(
            body["error"],
            json!(["the store failed", "a query failed", "disk gone"])
        );
    }

    #[tokio::test]
    async fn schema_lists_every_endpoint_with_the_schema_of_its_answers() {
        let (addr, _stop) = serving(answering(holding)).await;
        let (code, body) = get_json(addr, "/schema").await;
        assert_eq!(code, 200);
        let schema: SchemaDto = serde_json::from_value(body).unwrap();
        let listed: Vec<(&str, &str)> = schema
            .endpoints
            .iter()
            .map(|endpoint| (endpoint.method.as_str(), endpoint.path.as_str()))
            .collect();
        assert_eq!(listed, [("GET", "/status"), ("GET", "/schema")]);
        let status = &schema.endpoints[0];
        assert_eq!(status.response["title"], "StatusDto");
        assert!(status.response.to_string().contains("\"outcome\""));
        assert_eq!(status.error.as_ref().unwrap()["title"], "ErrorDto");
        assert_eq!(schema.endpoints[1].response["title"], "SchemaDto");
        assert_eq!(schema.endpoints[1].error, None);
        // Every listed endpoint is answered at its path.
        for endpoint in &schema.endpoints {
            let (code, _) = get_json(addr, &endpoint.path).await;
            assert_eq!(code, 200, "{}", endpoint.path);
        }
    }

    #[tokio::test]
    async fn a_path_or_a_method_the_server_does_not_have_is_refused() {
        let (addr, _stop) = serving(answering(holding)).await;
        let (code, _) = get_json(addr, "/nothing").await;
        assert_eq!(code, 404);
        let posted = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("http://{addr}/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(posted.status().as_u16(), 405);
    }

    #[tokio::test]
    async fn the_server_ends_when_it_is_told_to_stop() {
        let bound = bind(ListenAddr::DEFAULT).await.unwrap();
        let addr = bound.addr();
        assert_ne!(addr.port(), 0);
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let served = tokio::spawn(serve(bound, router(answering(holding)), async move {
            let _ = stopped.await;
        }));
        stop.send(()).unwrap();
        served.await.unwrap().unwrap();
        let refused = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}/status"))
            .send()
            .await
            .unwrap_err();
        assert!(refused.is_connect(), "{refused:?}");
    }

    #[tokio::test]
    async fn a_port_that_is_taken_is_refused_when_it_is_bound() {
        let taken = bind(ListenAddr::DEFAULT).await.unwrap();
        let fixed = ListenAddr::parse(&taken.addr().to_string()).unwrap();
        let error = bind(fixed).await.unwrap_err();
        assert!(matches!(error, ServeError::Bind { .. }), "{error:?}");
    }
}
