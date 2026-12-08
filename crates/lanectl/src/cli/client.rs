//! A command as a client of the daemon's server: where the server listens, and
//! asking it.
//!
//! ```text
//!   status(state dir)
//!     daemon_addr::read ──┬─ no file ───────────────────────────────> Asked::NoDaemon
//!                         ├─ a file that cannot be read (a warning) ──> Asked::NoDaemon
//!                         └─ an address ── GET /status ──┬─ no connection ──────> Asked::NoDaemon
//!                                                        ├─ 2xx: StatusDto ────> Asked::Answered
//!                                                        ├─ an error answer ───> ClientError::Refused
//!                                                        └─ anything else ─────> ClientError::Request / Unreadable
//! ```
//!
//! `Asked::NoDaemon` sends the command to the path that reads the store
//! itself. That path is temporary: it stays while some commands still read and
//! write the store directly, and goes once every command asks the daemon; a
//! command with no daemon to ask then says so instead.
//!
//! # Invariants
//!
//! - Only a daemon that cannot be reached is the same as no daemon: no file, a
//!   file that cannot be read, or an address where nothing takes a connection
//!   (a daemon that was killed leaves its file behind). A daemon that was
//!   reached and answered with an error, or did not answer in time, is an
//!   error, and the command does not read the store in its place.
//! - The address is a loopback address and is asked directly, never through a
//!   proxy that the environment names.
//! - The answer is read into its type; an answer that is not one is an error.
//!
//! # Errors
//!
//! [`ClientError::Refused`]: the daemon answered with an error; the message is
//! the daemon's (the store was busy, or failed). [`ClientError::Request`]: the
//! daemon took the connection and the request failed or timed out; a daemon
//! that does not answer is stuck, see its log. [`ClientError::Unreadable`]: what
//! answered at the address is not a daemon of this version of lanectl.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use lanectl::infra::daemon_addr;
use thiserror::Error;

use super::api::{Endpoint, ErrorDto};
use super::dto::StatusDto;

/// How long a connection to the daemon may take; on this machine it is taken
/// at once or refused.
const CONNECT_WAIT: Duration = Duration::from_secs(1);

/// How long the daemon may take to answer: longer than a store that is busy
/// makes a read wait by default, so a busy store is answered as such.
const ANSWER_WAIT: Duration = Duration::from_secs(30);

/// What asking the daemon came to.
#[derive(Debug)]
pub(super) enum Asked<T> {
    /// The daemon answered.
    Answered(T),
    /// No daemon could be reached.
    NoDaemon,
}

/// Why a daemon that was reached did not give an answer.
#[derive(Debug, Error)]
pub enum ClientError {
    /// The client could not be made, or the request failed after the
    /// connection was taken.
    #[error("the daemon at {addr} could not be asked")]
    Request {
        /// Where the daemon listens.
        addr: SocketAddr,
        /// What failed.
        #[source]
        source: reqwest::Error,
    },
    /// The daemon answered with an error.
    #[error("the daemon at {addr} answered {code}: {}", .error.error.join(": "))]
    Refused {
        /// Where the daemon listens.
        addr: SocketAddr,
        /// The status code of the answer.
        code: u16,
        /// The error it answered with.
        error: ErrorDto,
    },
    /// The answer is not of the type the endpoint answers with.
    #[error("the answer of the daemon at {addr} could not be read")]
    Unreadable {
        /// Where the daemon listens.
        addr: SocketAddr,
        /// What failed.
        #[source]
        source: reqwest::Error,
    },
}

/// Asks the daemon of the state directory `state_dir` for what `status`
/// shows.
///
/// # Errors
///
/// [`ClientError`] when a daemon was reached and gave no answer.
pub(super) async fn status(state_dir: &Path) -> Result<Asked<StatusDto>, ClientError> {
    let addr = match daemon_addr::read(state_dir).await {
        Ok(Some(addr)) => addr,
        Ok(None) => return Ok(Asked::NoDaemon),
        Err(error) => {
            tracing::warn!(%error, "the address of the daemon could not be read; the store is read instead");
            return Ok(Asked::NoDaemon);
        }
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(CONNECT_WAIT)
        .timeout(ANSWER_WAIT)
        .build()
        .map_err(|source| ClientError::Request { addr, source })?;
    let url = format!("http://{addr}{}", Endpoint::Status.path());
    let response = match client.get(url).send().await {
        Ok(response) => response,
        Err(error) if error.is_connect() => return Ok(Asked::NoDaemon),
        Err(source) => return Err(ClientError::Request { addr, source }),
    };
    let code = response.status();
    if code.is_success() {
        let answer = response
            .json::<StatusDto>()
            .await
            .map_err(|source| ClientError::Unreadable { addr, source })?;
        return Ok(Asked::Answered(answer));
    }
    let error = response
        .json::<ErrorDto>()
        .await
        .map_err(|source| ClientError::Unreadable { addr, source })?;
    Err(ClientError::Refused {
        addr,
        code: code.as_u16(),
        error,
    })
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::Arc;

    use lanectl::app::ports::StoreError;
    use lanectl::app::{StatusError, StatusReport};
    use lanectl::domain::listen::ListenAddr;

    use super::super::api::ErrorKindDto;
    use super::super::server::{StatusAnswer, StatusSource, bind, router, serve};
    use super::*;
    use crate::cli::testkit;

    fn answering(report: fn() -> Result<StatusReport, StatusError>) -> StatusSource {
        Arc::new(move || -> StatusAnswer { Box::pin(async move { report() }) })
    }

    /// Serves `source` and writes its address into `state_dir`, as the daemon
    /// does.
    async fn daemon_in(state_dir: &Path, source: StatusSource) -> tokio::sync::oneshot::Sender<()> {
        let bound = bind(ListenAddr::DEFAULT).await.unwrap();
        daemon_addr::write(state_dir, bound.addr()).await.unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(serve(bound, router(source), async move {
            let _ = stopped.await;
        }));
        stop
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

    #[tokio::test]
    async fn a_state_dir_without_an_address_has_no_daemon() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(status(dir.path()).await.unwrap(), Asked::NoDaemon));
    }

    #[tokio::test]
    async fn an_address_where_nothing_listens_has_no_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let gone = bind(ListenAddr::DEFAULT).await.unwrap().addr();
        daemon_addr::write(dir.path(), gone).await.unwrap();
        assert!(matches!(status(dir.path()).await.unwrap(), Asked::NoDaemon));
    }

    #[tokio::test]
    async fn the_answer_of_a_daemon_is_the_dto_it_sent() {
        let dir = tempfile::tempdir().unwrap();
        let _stop = daemon_in(dir.path(), answering(holding)).await;
        let Asked::Answered(answer) = status(dir.path()).await.unwrap() else {
            panic!("the daemon was not reached");
        };
        let sent = StatusDto::from(&holding().unwrap());
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            serde_json::to_value(&sent).unwrap()
        );
    }

    #[tokio::test]
    async fn an_error_of_a_daemon_that_was_reached_is_an_error_and_not_no_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let _stop = daemon_in(dir.path(), answering(busy)).await;
        let error = status(dir.path()).await.unwrap_err();
        let ClientError::Refused { code, error, .. } = &error else {
            panic!("{error:?}");
        };
        assert_eq!(*code, 503);
        assert_eq!(error.kind, ErrorKindDto::StoreBusy);
        assert_eq!(
            error.error,
            [
                "the store failed",
                "the store was busy past its timeout",
                "locked"
            ]
        );
    }
}
