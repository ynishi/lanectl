//! The daemon's server over HTTP, with a desk whose use cases fail as a store
//! that is closed does, and a `status` that answers what each test gives it.
//! What the use cases decide is tested with them; here, the routes, the
//! schema, and how a request and a failure are answered.

use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use lanectl::app::ports::{LineAnswer, LineAsk, StoreError, WaitNotices};
use lanectl::app::{
    CleanCancel, CleanError, CleanReport, HeartbeatError, HistoryError, HistoryReport,
    HistoryRequest, InboxError, InboxReport, InboxRequest, KeepError, KeepRequest, KeptRun,
    LogError, LogReport, LogRequest, ReleaseError, StatusError, StatusReport, UnkeepError,
    UnkeepReport, UnkeepRequest, Untracked, WatchError, WatchReport, WatchRequest, WorktreeError,
    WorktreeReport, WorktreeRequest,
};
use lanectl::domain::cleanup::Declaration;
use lanectl::domain::guard::Nesting;
use lanectl::domain::history::WatchLine;
use lanectl::domain::ids::{LeaseId, OwnerQuery, ResourceClass};
use lanectl::domain::job::RunOutcome;
use lanectl::domain::listen::ListenAddr;
use lanectl::domain::owner::ProcessIdentity;
use lanectl::domain::queue::{HeartbeatDecision, HoldLimit, ReleaseDecision};
use lanectl::domain::time::{Span, Timestamp};
use lanectl::domain::watch::Seq;
use lanectl::infra::daemon_addr;
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};

use super::api::{ErrorDto, ErrorKindDto, SchemaDto};
use super::desk::{CallStop, Desk, Reply};
use super::dto::StatusDto;
use super::exit::DaemonConfig;
use super::server::{
    ConfigAnswer, ConfigSource, Grant, Life, PING, ServeError, Served, StatusAnswer, StatusSource,
    bind, router, serve,
};
use super::testkit;

/// A desk whose use cases fail as a closed store does; `unread` counts 3.
struct Closed;

impl Desk for Closed {
    fn nesting<'a>(
        &'a self,
        _own: Option<ProcessIdentity>,
        _wanted: &'a ResourceClass,
    ) -> Reply<'a, Result<Nesting, StoreError>> {
        Box::pin(async { Err(StoreError::Closed) })
    }

    fn line<'a>(
        &'a self,
        _ask: LineAsk,
        _notices: &'a dyn WaitNotices,
        _stop: &'a CallStop,
    ) -> Reply<'a, Result<LineAnswer, StoreError>> {
        Box::pin(async { Err(StoreError::Closed) })
    }

    fn attach(&self, _lease: LeaseId, _child: ProcessIdentity) -> Reply<'_, Option<Untracked>> {
        Box::pin(async { None })
    }

    fn finish(&self, _lease: LeaseId, _outcome: RunOutcome) -> Reply<'_, ()> {
        Box::pin(async {})
    }

    fn run_granted(&self, _lease: LeaseId) -> Reply<'_, Result<Option<Timestamp>, StoreError>> {
        Box::pin(async { Err(StoreError::Closed) })
    }

    fn keep_run(
        &self,
        _lease: LeaseId,
        _limit: HoldLimit,
        _granted: Option<Timestamp>,
    ) -> Reply<'_, Result<KeptRun, StoreError>> {
        Box::pin(async { Err(StoreError::Closed) })
    }

    fn lose_run(&self, _lease: LeaseId) -> Reply<'_, Result<bool, StoreError>> {
        Box::pin(async { Ok(false) })
    }

    fn run_leases(&self) -> Reply<'_, Result<Vec<LeaseId>, StoreError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn release(
        &self,
        _lease: LeaseId,
        _result: Option<String>,
    ) -> Reply<'_, Result<ReleaseDecision, ReleaseError>> {
        Box::pin(async { Err(ReleaseError::Store(StoreError::Closed)) })
    }

    fn heartbeat(&self, _lease: LeaseId) -> Reply<'_, Result<HeartbeatDecision, HeartbeatError>> {
        Box::pin(async { Err(HeartbeatError::Store(StoreError::Closed)) })
    }

    fn wait<'a>(
        &'a self,
        _request: WatchRequest,
        _notices: &'a dyn WaitNotices,
        _stop: &'a CallStop,
    ) -> Reply<'a, Result<WatchReport, WatchError>> {
        Box::pin(async { Err(WatchError::Store(StoreError::Closed)) })
    }

    fn unread<'a>(&'a self, _owner: &'a OwnerQuery) -> Reply<'a, Result<u64, InboxError>> {
        Box::pin(async { Ok(3) })
    }

    fn history(&self, _request: HistoryRequest) -> Reply<'_, Result<HistoryReport, HistoryError>> {
        Box::pin(async { Err(HistoryError::Store(StoreError::Closed)) })
    }

    fn log(&self, _request: LogRequest) -> Reply<'_, Result<LogReport, LogError>> {
        Box::pin(async { Err(LogError::Store(StoreError::Closed)) })
    }

    fn log_event(&self, _seq: Seq) -> Reply<'_, Result<Option<WatchLine>, LogError>> {
        Box::pin(async { Err(LogError::Store(StoreError::Closed)) })
    }

    fn inbox(&self, _request: InboxRequest) -> Reply<'_, Result<InboxReport, InboxError>> {
        Box::pin(async { Err(InboxError::Store(StoreError::Closed)) })
    }

    fn keep(&self, _request: KeepRequest) -> Reply<'_, Result<Declaration, KeepError>> {
        Box::pin(async { Err(KeepError::Store(StoreError::Closed)) })
    }

    fn unkeep(&self, _request: UnkeepRequest) -> Reply<'_, Result<UnkeepReport, UnkeepError>> {
        Box::pin(async { Err(UnkeepError::Store(StoreError::Closed)) })
    }

    fn clean(
        &self,
        _dry_run: bool,
        _cancel: CleanCancel,
    ) -> Reply<'_, Result<CleanReport, CleanError>> {
        Box::pin(async { Err(CleanError::Store(StoreError::Closed)) })
    }

    fn worktrees(
        &self,
        _request: WorktreeRequest,
    ) -> Reply<'_, Result<WorktreeReport, WorktreeError>> {
        Box::pin(async { Err(WorktreeError::Store(StoreError::Closed)) })
    }

    fn heartbeat_interval(&self) -> Span {
        Span::from_secs(1)
    }
}

/// What `config show --daemon` of a daemon that recorded nothing shows.
fn no_record() -> ConfigSource {
    Arc::new(|_origin| -> ConfigAnswer { Box::pin(async { Ok(DaemonConfig::NoRecord) }) })
}

pub(super) fn answering(report: fn() -> Result<StatusReport, StatusError>) -> StatusSource {
    Arc::new(move || -> StatusAnswer { Box::pin(async move { report() }) })
}

/// The state of a server that answers `status` from `source`, with no grace
/// after its start, and a daemon that does not stop.
fn served(source: StatusSource) -> Served {
    let (running, stopping) = watch::channel(false);
    // The daemon of a test never stops: its stop is never sent.
    std::mem::forget(running);
    Served::new(
        source,
        no_record(),
        Arc::new(Closed),
        Life {
            grace: Duration::ZERO,
            ping: PING,
            stopping,
        },
    )
}

/// Serves `source` on a free loopback port for the length of the test.
async fn serving(source: StatusSource) -> (SocketAddr, oneshot::Sender<()>) {
    let bound = bind(ListenAddr::DEFAULT).await.unwrap();
    let addr = bound.addr();
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(serve(bound, router(served(source)), async move {
        let _ = stopped.await;
    }));
    (addr, stop)
}

/// Serves `source` and writes its address into `state_dir`, as the daemon
/// does.
pub(super) async fn daemon_in(state_dir: &Path, source: StatusSource) -> oneshot::Sender<()> {
    let bound = bind(ListenAddr::DEFAULT).await.unwrap();
    daemon_addr::write(state_dir, bound.addr()).await.unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(serve(bound, router(served(source)), async move {
        let _ = stopped.await;
    }));
    stop
}

/// Writes into `state_dir` the address of a port where nothing listens any
/// more, as a daemon that was killed leaves it.
pub(super) async fn refused_listen(state_dir: &Path) {
    let gone = bind(ListenAddr::DEFAULT).await.unwrap().addr();
    daemon_addr::write(state_dir, gone).await.unwrap();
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

fn http() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

async fn get_json(addr: SocketAddr, path: &str) -> (u16, Value) {
    let response = http()
        .get(format!("http://{addr}{path}"))
        .send()
        .await
        .unwrap();
    let code = response.status().as_u16();
    (code, response.json().await.unwrap_or(Value::Null))
}

async fn post_json(addr: SocketAddr, path: &str, body: &Value) -> (u16, Value) {
    let response = http()
        .post(format!("http://{addr}{path}"))
        .json(body)
        .send()
        .await
        .unwrap();
    let code = response.status().as_u16();
    (code, response.json().await.unwrap_or(Value::Null))
}

const LEASE: &str = "0192f3a0-0000-7000-8000-000000000000";

#[test]
fn a_grant_that_could_not_be_read_is_read_again_and_is_not_taken_for_a_lease_that_is_gone() {
    let lease = super::wire::lease_of(LEASE).unwrap();
    let granted = Timestamp::from_micros(10_000_000);

    let read = Grant::of(lease, Ok(Some(granted)));
    assert_eq!(read, Grant::Read(granted));
    assert_eq!(read.instant(), Some(granted));

    // The lease is not active: nothing to count from, nothing to read again.
    let gone = Grant::of(lease, Ok(None));
    assert_eq!(gone, Grant::NotActive);
    assert_eq!(gone.instant(), None);

    // The store failed: kept apart from a lease that is gone, so the read is
    // tried again at the next round.
    let failed = Grant::of(lease, Err(StoreError::Closed));
    assert_eq!(failed, Grant::Unread);
    assert_eq!(failed.instant(), None);
    assert_ne!(failed, gone);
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
async fn schema_lists_every_endpoint_with_the_schemas_of_its_request_and_answers() {
    let (addr, _stop) = serving(answering(holding)).await;
    let (code, body) = get_json(addr, "/schema").await;
    assert_eq!(code, 200);
    let schema: SchemaDto = serde_json::from_value(body).unwrap();
    let listed: Vec<(&str, &str, bool)> = schema
        .endpoints
        .iter()
        .map(|endpoint| {
            (
                endpoint.method.as_str(),
                endpoint.path.as_str(),
                endpoint.stream,
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("GET", "/status", false),
            ("GET", "/schema", false),
            ("POST", "/line", true),
            ("POST", "/run/back", true),
            ("POST", "/stop", false),
            ("POST", "/nesting", false),
            ("POST", "/child", false),
            ("POST", "/finish", false),
            ("POST", "/release", false),
            ("POST", "/heartbeat", false),
            ("POST", "/wait", true),
            ("POST", "/unread", false),
            ("POST", "/history", false),
            ("POST", "/log", false),
            ("POST", "/log/event", false),
            ("POST", "/inbox", false),
            ("POST", "/keep", false),
            ("POST", "/unkeep", false),
            ("POST", "/clean", true),
            ("POST", "/worktrees", true),
            ("POST", "/config", false),
        ]
    );
    let status = &schema.endpoints[0];
    assert_eq!(status.response["title"], "StatusDto");
    assert_eq!(status.request, None);
    assert_eq!(status.error.as_ref().unwrap()["title"], "ErrorDto");
    assert_eq!(schema.endpoints[1].response["title"], "SchemaDto");
    assert_eq!(schema.endpoints[1].error, None);
    let line = &schema.endpoints[2];
    assert_eq!(line.request.as_ref().unwrap()["title"], "LineRequest");
    assert_eq!(line.response["title"], "LineEvent");
    let release = &schema.endpoints[8];
    assert_eq!(release.request.as_ref().unwrap()["title"], "ReleaseRequest");
    assert_eq!(release.response["title"], "RenderedDto");
    // Every endpoint but the two that are read has a request, and answers at
    // its path to its method.
    for endpoint in &schema.endpoints[2..] {
        assert!(endpoint.request.is_some(), "{}", endpoint.path);
        let (code, _) = get_json(addr, &endpoint.path).await;
        assert_eq!(code, 405, "{}", endpoint.path);
    }
    for endpoint in &schema.endpoints[..2] {
        let (code, _) = get_json(addr, &endpoint.path).await;
        assert_eq!(code, 200, "{}", endpoint.path);
    }
}

#[tokio::test]
async fn a_path_or_a_method_the_server_does_not_have_is_refused() {
    let (addr, _stop) = serving(answering(holding)).await;
    let (code, _) = get_json(addr, "/nothing").await;
    assert_eq!(code, 404);
    let (code, _) = post_json(addr, "/status", &json!({})).await;
    assert_eq!(code, 405);
}

#[tokio::test]
async fn a_body_that_is_not_of_the_request_type_is_refused_and_a_value_the_domain_refuses_is_invalid()
 {
    let (addr, _stop) = serving(answering(holding)).await;
    let (code, _) = post_json(addr, "/release", &json!({})).await;
    assert!((400..500).contains(&code), "{code}");
    let (code, body) = post_json(addr, "/release", &json!({"lease": "not-a-uuid"})).await;
    assert_eq!(code, 422);
    assert_eq!(body["kind"], "invalid");
    let (code, body) = post_json(addr, "/unread", &json!({"owner": ""})).await;
    assert_eq!(code, 422);
    assert_eq!(body["kind"], "invalid");
}

#[tokio::test]
async fn a_use_case_that_fails_is_answered_with_the_error_of_its_store() {
    let (addr, _stop) = serving(answering(holding)).await;
    let (code, body) = post_json(addr, "/release", &json!({"lease": LEASE})).await;
    assert_eq!(code, 500);
    assert_eq!(body["kind"], "store");
    assert_eq!(body["error"][0], "the store failed");
    let (code, body) = post_json(addr, "/heartbeat", &json!({"lease": LEASE})).await;
    assert_eq!(code, 500);
    assert_eq!(body["kind"], "store");
}

#[tokio::test]
async fn unread_answers_the_count_and_a_stop_of_a_call_that_is_over_is_done() {
    let (addr, _stop) = serving(answering(holding)).await;
    let (code, body) = post_json(addr, "/unread", &json!({"owner": "agent-a"})).await;
    assert_eq!(code, 200);
    assert_eq!(body, json!({"count": 3}));
    let (code, body) = post_json(
        addr,
        "/stop",
        &json!({"call": "no-such-call", "signal": "interrupt"}),
    )
    .await;
    assert_eq!(code, 200, "{body}");
}

#[tokio::test]
async fn the_server_ends_when_it_is_told_to_stop() {
    let bound = bind(ListenAddr::DEFAULT).await.unwrap();
    let addr = bound.addr();
    assert_ne!(addr.port(), 0);
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn(serve(
        bound,
        router(served(answering(holding))),
        async move {
            let _ = stopped.await;
        },
    ));
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    let refused = http()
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
