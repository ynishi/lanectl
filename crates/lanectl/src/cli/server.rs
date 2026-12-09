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
//!     join! ┬─ App::daemon(boot) ── ended ──> stopping = true, then the stop is sent to the server
//!           ├─ end_unclaimed: after the grace, the leases of runs that no connection claimed end
//!             (the grace ends early when there is no run to come back, or the last one came back)
//!           └─ serve(router) ── stop received ──> graceful shutdown: no new connection,
//!                                                 the requests in progress are answered
//!       │
//!     daemon_addr::remove(state dir) ── the instance lock is dropped
//!
//!   router:  GET /status ── StatusSource() ── Ok(StatusReport) ──> 200 StatusDto (StatusDto::from)
//!                                         └─ Err(StatusError) ──> 503 / 500 ErrorDto
//!            GET /schema ──> 200 SchemaDto
//!            POST /line   the request read into its type (axum refuses any other) ──> LineAsk
//!                 ─ wait out the grace after the daemon started (returning runs come first)
//!                 ─ Desk::line(ask, notes as events, the call's stop) ── one event for the answer
//!                 ─ a run's job that is granted: the stream stays open; the lease is renewed every
//!                   heartbeat interval; the connection closes ──> Desk::lose_run
//!            POST /run/back  the lease is a run's and active ──> held, and as above; else gone
//!            POST /stop      the call's stop is set to the signal
//!            POST /hold      Desk::hold ── taken; a hold that was taken is kept until POST /let_go
//!                            or the connection closes ──> Desk::let_go
//!            POST /wait      Desk::wait (notes as events, the call's stop) ── what `wait` shows
//!            POST /nesting, /child, /finish, /release, /heartbeat, /unread, /let_go: one JSON answer
//!            any other path ──> 404, another method ──> 405 (axum's own answers)
//! ```
//!
//! # Invariants
//!
//! - The server binds a loopback address only: the setting `daemon.listen`
//!   cannot name another host, and the server has no access control of its own
//!   (no token, no check of who asks). Anyone who can open a connection on this
//!   machine as any user can read what `lanectl status` shows, and take a slot.
//! - What an endpoint answers is decided by the use case, as for the command:
//!   the router calls it and maps its result, and decides nothing.
//! - A run's slot and a cleaning's hold are kept by the connection that took
//!   them: when it closes, the daemon ends them. When the daemon itself
//!   stops, nothing is ended: every stream ends at once (so the server can
//!   stop), the leases stay in the store, and the next daemon gives their runs
//!   [`RETURN_GRACE`] to come back before it grants anything new.
//! - The server runs beside the loops of the daemon and does not change how
//!   they end: the stop of the daemon is its signal, as before.
//!
//! # Errors
//!
//! [`ServeError::Bind`]: the address of `daemon.listen` could not be bound
//! (another program holds a fixed port, or the system refused). Free the port,
//! or leave `daemon.listen` at its default, `127.0.0.1:0`.
//! [`ServeError::Addr`]: the file that says where the server listens could not
//! be written in the state directory. Fix the state directory.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::stream::Stream;
use lanectl::app::ports::{LineAnswer, StoreError, WaitNote, WaitNotices};
use lanectl::app::{KeptRun, StatusError, StatusReport, WatchRequest};
use lanectl::domain::ids::{LeaseId, OwnerQuery, ResourceClass};
use lanectl::domain::job::Signal;
use lanectl::domain::listen::ListenAddr;
use lanectl::domain::queue::HoldLimit;
use lanectl::domain::time::Timestamp;
use lanectl::infra::daemon_addr::{self, DaemonAddrError};
use serde::Serialize;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch};

use super::api::{Endpoint, ErrorDto, ErrorKindDto, SchemaDto};
use super::desk::{CallStop, Desk};
use super::dto::StatusDto;
use super::error::causes;
use super::exit::CliOutcome;
use super::notices::note_text;
use super::wire::{
    ChildRequest, ChildWire, DoneDto, FinishRequest, HeartbeatRequest, HoldEvent, HoldRequestWire,
    Invalid, KeptEvent, LetGoRequest, LineEvent, LineRequest, NestingRequest, NestingWire,
    ReleaseRequest, RenderedDto, RunBackEvent, RunBackRequest, StopRequest, UnreadDto,
    UnreadRequest, VoiceWire, WaitEvent, WaitRequest, lease_of,
};

/// How long a daemon that has just started grants nothing new: the runs whose
/// connection the restart closed come back within it (they try every second)
/// and keep their slots; a lease that no run claimed by then ends.
pub(super) const RETURN_GRACE: Duration = Duration::from_secs(10);

/// How often an open stream is written to when nothing else is, so a
/// connection that closed is noticed.
pub(super) const PING: Duration = Duration::from_secs(1);

/// How many events wait to be written on one stream.
const EVENTS: usize = 64;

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

/// How the server's streams live: the grace after the start, the ping, and
/// the daemon's stop.
#[derive(Debug, Clone)]
pub(super) struct Life {
    /// How long new grants wait after the start.
    pub(super) grace: Duration,
    /// How often an idle stream is written to.
    pub(super) ping: Duration,
    /// Becomes `true` when the daemon stops: every stream ends, and nothing
    /// is ended for it.
    pub(super) stopping: watch::Receiver<bool>,
}

impl Life {
    /// Resolves when the daemon stops.
    async fn stopped(&self) {
        let mut stopping = self.stopping.clone();
        // A sender that is gone is a daemon that has stopped.
        let _ = stopping.wait_for(|stopping| *stopping).await;
    }
}

/// What the server shares between its requests.
struct Shared {
    life: Life,
    opened: tokio::time::Instant,
    /// Becomes `true` when the grace is over before its time: there was no
    /// run to come back, or the runs that did not come back were ended.
    graced: watch::Sender<bool>,
    /// The leases of runs that were active at the start and are not claimed
    /// yet: when the last is claimed, the grace ends.
    returning: Mutex<HashSet<LeaseId>>,
    /// The stop of each call that waits, by the caller's name for it.
    calls: Mutex<HashMap<String, watch::Sender<Option<Signal>>>>,
    /// The holds that are kept, by call: the sender asks for them to be given
    /// back and is answered when they are.
    holds: Mutex<HashMap<String, oneshot::Sender<oneshot::Sender<()>>>>,
    /// The runs a connection keeps, each with the number of that connection
    /// and the limit of its hold.
    runs: Mutex<HashMap<LeaseId, (u64, HoldLimit)>>,
    next: AtomicU64,
}

/// The state of the router: the use cases and what the requests share.
#[derive(Clone)]
pub(super) struct Served {
    status: StatusSource,
    desk: Arc<dyn Desk>,
    shared: Arc<Shared>,
}

impl Served {
    /// The state of a server that answers with `status` and `desk`.
    pub(super) fn new(status: StatusSource, desk: Arc<dyn Desk>, life: Life) -> Self {
        Self {
            status,
            desk,
            shared: Arc::new(Shared {
                life,
                opened: tokio::time::Instant::now(),
                graced: watch::Sender::new(false),
                returning: Mutex::new(HashSet::new()),
                calls: Mutex::new(HashMap::new()),
                holds: Mutex::new(HashMap::new()),
                runs: Mutex::new(HashMap::new()),
                next: AtomicU64::new(0),
            }),
        }
    }

    fn life(&self) -> &Life {
        &self.shared.life
    }

    /// The stop of a call, kept until the call ends.
    fn open_call(&self, call: &str) -> CallStop {
        let (sender, stop) = CallStop::new();
        if let Ok(mut calls) = self.shared.calls.lock() {
            calls.insert(call.to_owned(), sender);
        }
        stop
    }

    fn close_call(&self, call: &str) {
        if let Ok(mut calls) = self.shared.calls.lock() {
            calls.remove(call);
        }
    }

    /// Sets the signal of a call; `false` when there is no such call.
    fn stop_call(&self, call: &str, signal: Signal) -> bool {
        self.shared
            .calls
            .lock()
            .ok()
            .and_then(|calls| {
                calls
                    .get(call)
                    .map(|sender| sender.send(Some(signal)).is_ok())
            })
            .unwrap_or(false)
    }

    /// Waits until the grace after the start is over, or the daemon stops.
    async fn after_grace(&self) {
        let until = self.shared.opened + self.life().grace;
        let mut graced = self.shared.graced.subscribe();
        tokio::select! {
            () = tokio::time::sleep_until(until) => {}
            _ = graced.wait_for(|graced| *graced) => {}
            () = self.life().stopped() => {}
        }
    }

    /// Ends the grace now.
    fn end_grace(&self) {
        self.shared.graced.send_replace(true);
    }

    /// Takes `lease` as kept by a new connection, held within `limit`; the
    /// number of it.
    fn claim_run(&self, lease: LeaseId, limit: HoldLimit) -> u64 {
        let number = self.shared.next.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut runs) = self.shared.runs.lock() {
            runs.insert(lease, (number, limit));
        }
        let last = self
            .shared
            .returning
            .lock()
            .is_ok_and(|mut returning| returning.remove(&lease) && returning.is_empty());
        if last {
            self.end_grace();
        }
        number
    }

    /// Lets `lease` go when the connection `number` still keeps it; whether it
    /// did.
    fn unclaim_run(&self, lease: LeaseId, number: u64) -> bool {
        let Ok(mut runs) = self.shared.runs.lock() else {
            return false;
        };
        if runs.get(&lease).map(|(kept, _)| *kept) == Some(number) {
            runs.remove(&lease);
            return true;
        }
        false
    }

    /// The limit of the hold of each run a connection keeps.
    fn limits(&self) -> HashMap<String, HoldLimit> {
        self.shared
            .runs
            .lock()
            .map(|runs| {
                runs.iter()
                    .map(|(lease, (_, limit))| (lease.to_string(), *limit))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn claimed(&self, lease: LeaseId) -> bool {
        self.shared
            .runs
            .lock()
            .map(|runs| runs.contains_key(&lease))
            .unwrap_or(false)
    }
}

/// The routes of the server, one for each [`Endpoint`].
pub(super) fn router(served: Served) -> Router {
    let mut router = Router::new();
    for endpoint in Endpoint::ALL {
        let path = endpoint.path();
        router = match endpoint {
            Endpoint::Status => router.route(path, get(status_answer)),
            Endpoint::Schema => router.route(path, get(schema_answer)),
            Endpoint::Line => router.route(path, post(line)),
            Endpoint::RunBack => router.route(path, post(run_back)),
            Endpoint::Stop => router.route(path, post(stop)),
            Endpoint::Nesting => router.route(path, post(nesting)),
            Endpoint::Child => router.route(path, post(child)),
            Endpoint::Finish => router.route(path, post(finish)),
            Endpoint::Release => router.route(path, post(release)),
            Endpoint::Heartbeat => router.route(path, post(heartbeat)),
            Endpoint::Wait => router.route(path, post(wait)),
            Endpoint::Hold => router.route(path, post(hold)),
            Endpoint::LetGo => router.route(path, post(let_go)),
            Endpoint::Unread => router.route(path, post(unread)),
        };
    }
    router.with_state(served)
}

/// After the grace, ends the leases of runs that no connection claimed: their
/// runs did not come back after the daemon restarted. With no lease of a run
/// to come back the grace ends at once; it also ends when the last of them is
/// claimed again, and as soon as the unclaimed ones are ended.
pub(super) async fn end_unclaimed(served: Served) {
    match served.desk.run_leases().await {
        Ok(leases) => {
            // No wait between this read and the claims it leaves out, so a
            // claim is either seen here or removes its lease from the set.
            let unclaimed: HashSet<LeaseId> = leases
                .into_iter()
                .filter(|lease| !served.claimed(*lease))
                .collect();
            if unclaimed.is_empty() {
                served.end_grace();
                return;
            }
            if let Ok(mut returning) = served.shared.returning.lock() {
                *returning = unclaimed;
            }
        }
        Err(error) => {
            tracing::warn!(?error, "the leases of runs could not be read at the start");
        }
    }
    served.after_grace().await;
    if *served.life().stopping.borrow() {
        return;
    }
    match served.desk.run_leases().await {
        Ok(leases) => {
            for lease in leases {
                if served.claimed(lease) {
                    continue;
                }
                if let Err(error) = served.desk.lose_run(lease).await {
                    tracing::warn!(%lease, ?error, "the lease of a run that did not come back could not be ended");
                }
            }
        }
        Err(error) => {
            tracing::warn!(
                ?error,
                "the leases of runs could not be read after the start"
            );
        }
    }
    served.end_grace();
}

/// A failure, as the answer says it.
struct ApiError {
    code: StatusCode,
    body: ErrorDto,
}

impl ApiError {
    /// A failure of a use case whose cause is the store's `store`.
    fn of(error: &(dyn std::error::Error + 'static), store: &StoreError) -> Self {
        let (code, kind) = match store {
            StoreError::Busy(_) => (StatusCode::SERVICE_UNAVAILABLE, ErrorKindDto::StoreBusy),
            _ => (StatusCode::INTERNAL_SERVER_ERROR, ErrorKindDto::Store),
        };
        Self {
            code,
            body: ErrorDto {
                kind,
                error: causes(error),
            },
        }
    }

    fn store(error: &StoreError) -> Self {
        Self::of(error, error)
    }

    fn invalid(error: &Invalid) -> Self {
        Self {
            code: StatusCode::UNPROCESSABLE_ENTITY,
            body: ErrorDto {
                kind: ErrorKindDto::Invalid,
                error: causes(error),
            },
        }
    }

    fn output(error: &serde_json::Error) -> Self {
        Self {
            code: StatusCode::INTERNAL_SERVER_ERROR,
            body: ErrorDto {
                kind: ErrorKindDto::Store,
                error: causes(error),
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.code, Json(self.body)).into_response()
    }
}

/// The stream of the events `receiver` gets, written as server-sent events,
/// with a ping when nothing else is written.
fn events(receiver: mpsc::Receiver<Event>, ping: Duration) -> Response {
    let stream: Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> = Box::pin(
        futures_util::stream::unfold(receiver, |mut receiver| async move {
            receiver.recv().await.map(|event| (Ok(event), receiver))
        }),
    );
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(ping))
        .into_response()
}

/// The event of `value`; none when it cannot be written (a warning).
fn event_of(value: &impl Serialize) -> Option<Event> {
    match Event::default().json_data(value) {
        Ok(event) => Some(event),
        Err(error) => {
            tracing::warn!(%error, "an event could not be written");
            None
        }
    }
}

/// Sends `value` on the stream; whether the stream took it.
async fn send(sender: &mpsc::Sender<Event>, value: &impl Serialize) -> bool {
    match event_of(value) {
        Some(event) => sender.send(event).await.is_ok(),
        None => false,
    }
}

/// The notes of a wait for a slot, as events of its stream.
struct LineNotes(mpsc::Sender<Event>);

impl WaitNotices for LineNotes {
    fn say(&self, note: &WaitNote) {
        let WaitNote::Voice(voice) = note else {
            return;
        };
        let Some(voice) = VoiceWire::of(voice) else {
            return;
        };
        if let Some(event) = event_of(&LineEvent::Note { voice }) {
            // A note the stream has no room for is not said; the wait goes on.
            let _ = self.0.try_send(event);
        }
    }
}

/// The notes of `wait`, in words, as events of its stream.
struct WaitNotes(mpsc::Sender<Event>);

impl WaitNotices for WaitNotes {
    fn say(&self, note: &WaitNote) {
        let text = note_text(note);
        if let Some(event) = event_of(&WaitEvent::Note { text }) {
            let _ = self.0.try_send(event);
        }
    }
}

async fn status_answer(State(served): State<Served>) -> Result<Json<StatusDto>, ApiError> {
    let report = (served.status)().await.map_err(|error| match &error {
        StatusError::Store(store) => ApiError::of(&error, store),
    })?;
    let limits = served.limits();
    Ok(Json(
        StatusDto::from(&report).with_limits(|lease| limits.get(lease).copied()),
    ))
}

async fn schema_answer() -> Json<SchemaDto> {
    Json(SchemaDto::of_server())
}

async fn line(
    State(served): State<Served>,
    Json(request): Json<LineRequest>,
) -> Result<Response, ApiError> {
    let call = request.call.clone();
    let ask = request
        .into_ask()
        .map_err(|error| ApiError::invalid(&error))?;
    let keeps = ask.spec.work().kind().keeps_a_connection();
    let limit = ask.hold;
    let (sender, receiver) = mpsc::channel(EVENTS);
    let stop = served.open_call(&call);
    let ping = served.life().ping;
    tokio::spawn(async move {
        let answer = answer_line(&served, &call, ask, &sender, &stop).await;
        served.close_call(&call);
        let Some(answer) = answer else {
            return;
        };
        let event = match &answer {
            Ok(answer) => LineEvent::from(answer),
            Err(error) => LineEvent::Failed {
                error: causes(error),
            },
        };
        if !send(&sender, &event).await {
            // The client is gone; a run's slot it was granted is not kept.
            if let (true, Ok(LineAnswer::Granted(lease))) = (keeps, &answer) {
                lose(&served, *lease).await;
            }
            return;
        }
        if let (true, Ok(LineAnswer::Granted(lease))) = (keeps, answer) {
            keep_run(&served, lease, limit, &sender).await;
        }
    });
    Ok(events(receiver, ping))
}

/// The wait for a slot of one call; `None` when the daemon stopped.
async fn answer_line(
    served: &Served,
    call: &str,
    ask: lanectl::app::ports::LineAsk,
    sender: &mpsc::Sender<Event>,
    stop: &CallStop,
) -> Option<Result<LineAnswer, StoreError>> {
    served.after_grace().await;
    let notes = LineNotes(sender.clone());
    let line = served.desk.line(ask, &notes, stop);
    tokio::pin!(line);
    let mut hung_up = false;
    loop {
        tokio::select! {
            biased;
            () = served.life().stopped() => return None,
            () = sender.closed(), if !hung_up => {
                hung_up = true;
                served.stop_call(call, Signal::Hangup);
            }
            answer = &mut line => return Some(answer),
        }
    }
}

/// Keeps the lease of a run while its connection is open: renewed every
/// heartbeat interval, ended when the connection closes, left as it is when
/// the daemon stops. At the first round that finds the run past `limit`, the
/// run is told once ([`KeptEvent::OverLimit`]); it stops its command and gives
/// the slot back, and until it does, the lease is kept as before. So the limit
/// is seen at most one heartbeat interval late. The limit is counted on the
/// steady clock from the grant, which is read once here and kept in this
/// memory next to the lease; a read that fails is tried again at each round.
async fn keep_run(served: &Served, lease: LeaseId, limit: HoldLimit, sender: &mpsc::Sender<Event>) {
    let number = served.claim_run(lease, limit);
    let interval = Duration::from_micros(served.desk.heartbeat_interval().as_micros());
    let mut granted = Grant::of(lease, served.desk.run_granted(lease).await);
    let mut told = false;
    loop {
        tokio::select! {
            biased;
            () = served.life().stopped() => return,
            () = sender.closed() => {
                if served.unclaim_run(lease, number) {
                    lose(served, lease).await;
                }
                return;
            }
            () = tokio::time::sleep(interval) => {
                if granted == Grant::Unread {
                    granted = Grant::of(lease, served.desk.run_granted(lease).await);
                }
                match served.desk.keep_run(lease, limit, granted.instant()).await {
                    Ok(KeptRun::Kept) => {}
                    Ok(KeptRun::Over(overrun)) => {
                        if !told {
                            tracing::warn!(%lease, ?overrun, "a run held its slot past its limit; telling it to stop");
                            told = send(sender, &KeptEvent::from(overrun)).await;
                        }
                    }
                    Ok(KeptRun::Gone) => {
                        served.unclaim_run(lease, number);
                        return;
                    }
                    Err(error) => {
                        tracing::warn!(%lease, ?error, "the lease of a connected run was not renewed; trying again");
                    }
                }
            }
        }
    }
}

/// What the daemon knows of the grant of a run it keeps, for its limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Grant {
    /// The steady instant of the grant: the limit is counted from it.
    Read(Timestamp),
    /// The lease is not active: there is no grant to count from, and the
    /// next round finds the run gone.
    NotActive,
    /// The store could not be read (a warning was given with the cause): the
    /// limit is not counted this round, and the read is tried again at the
    /// next one.
    Unread,
}

impl Grant {
    /// What the read of the grant of `lease` came to. A failed read is warned
    /// with its cause, and is not taken for a lease that is not active.
    pub(super) fn of(lease: LeaseId, read: Result<Option<Timestamp>, StoreError>) -> Self {
        match read {
            Ok(Some(granted)) => Self::Read(granted),
            Ok(None) => Self::NotActive,
            Err(error) => {
                tracing::warn!(%lease, ?error, "the grant of a connected run could not be read; its limit is not counted until it is");
                Self::Unread
            }
        }
    }

    /// The instant to count the limit from, when there is one.
    pub(super) fn instant(self) -> Option<Timestamp> {
        match self {
            Self::Read(granted) => Some(granted),
            Self::NotActive | Self::Unread => None,
        }
    }
}

/// Ends the lease of a run whose connection closed.
async fn lose(served: &Served, lease: LeaseId) {
    if let Err(error) = served.desk.lose_run(lease).await {
        tracing::warn!(%lease, ?error, "the lease of a run whose connection closed could not be ended");
    }
}

async fn run_back(
    State(served): State<Served>,
    Json(request): Json<RunBackRequest>,
) -> Result<Response, ApiError> {
    let lease = lease_of(&request.lease).map_err(|error| ApiError::invalid(&error))?;
    let limit = HoldLimit::from(request.hold);
    let (sender, receiver) = mpsc::channel(EVENTS);
    let ping = served.life().ping;
    tokio::spawn(async move {
        let active = match served.desk.run_leases().await {
            Ok(leases) => leases.contains(&lease),
            Err(error) => {
                let _ = send(
                    &sender,
                    &RunBackEvent::Failed {
                        error: causes(&error),
                    },
                )
                .await;
                return;
            }
        };
        if !active {
            let _ = send(&sender, &RunBackEvent::Gone).await;
            return;
        }
        if send(&sender, &RunBackEvent::Held).await {
            keep_run(&served, lease, limit, &sender).await;
        }
    });
    Ok(events(receiver, ping))
}

async fn stop(State(served): State<Served>, Json(request): Json<StopRequest>) -> Json<DoneDto> {
    // A call that has already ended has nothing left to stop.
    served.stop_call(&request.call, request.signal.into());
    Json(DoneDto {})
}

async fn nesting(
    State(served): State<Served>,
    Json(request): Json<NestingRequest>,
) -> Result<Json<NestingWire>, ApiError> {
    let class = ResourceClass::new(request.class)
        .map_err(|error| ApiError::invalid(&Invalid::from(error)))?;
    let own = request.own.map(Into::into);
    let nesting = served
        .desk
        .nesting(own, &class)
        .await
        .map_err(|error| ApiError::store(&error))?;
    Ok(Json(NestingWire::from(&nesting)))
}

async fn child(
    State(served): State<Served>,
    Json(request): Json<ChildRequest>,
) -> Result<Json<ChildWire>, ApiError> {
    let lease = lease_of(&request.lease).map_err(|error| ApiError::invalid(&error))?;
    let untracked = served.desk.attach(lease, request.child.into()).await;
    Ok(Json(ChildWire::of(untracked.as_ref())))
}

async fn finish(
    State(served): State<Served>,
    Json(request): Json<FinishRequest>,
) -> Result<Json<DoneDto>, ApiError> {
    let lease = lease_of(&request.lease).map_err(|error| ApiError::invalid(&error))?;
    let outcome = request
        .outcome
        .try_into()
        .map_err(|error| ApiError::invalid(&error))?;
    served.desk.finish(lease, outcome).await;
    Ok(Json(DoneDto {}))
}

async fn release(
    State(served): State<Served>,
    Json(request): Json<ReleaseRequest>,
) -> Result<Json<RenderedDto>, ApiError> {
    let lease = lease_of(&request.lease).map_err(|error| ApiError::invalid(&error))?;
    let decision =
        served
            .desk
            .release(lease, request.result)
            .await
            .map_err(|error| match &error {
                lanectl::app::ReleaseError::Store(store) => ApiError::of(&error, store),
            })?;
    let shown =
        RenderedDto::of(CliOutcome::Release(decision)).map_err(|error| ApiError::output(&error))?;
    Ok(Json(shown))
}

async fn heartbeat(
    State(served): State<Served>,
    Json(request): Json<HeartbeatRequest>,
) -> Result<Json<RenderedDto>, ApiError> {
    let lease = lease_of(&request.lease).map_err(|error| ApiError::invalid(&error))?;
    let decision = served
        .desk
        .heartbeat(lease)
        .await
        .map_err(|error| match &error {
            lanectl::app::HeartbeatError::Store(store) => ApiError::of(&error, store),
        })?;
    let shown = RenderedDto::of(CliOutcome::Heartbeat(decision))
        .map_err(|error| ApiError::output(&error))?;
    Ok(Json(shown))
}

async fn wait(
    State(served): State<Served>,
    Json(request): Json<WaitRequest>,
) -> Result<Response, ApiError> {
    let call = request.call.clone();
    let watched: lanectl::domain::watched::Watched = request
        .watched
        .try_into()
        .map_err(|error| ApiError::invalid(&error))?;
    let asked = WatchRequest {
        watched: watched.clone(),
        wait_timeout: request.limit.map(Into::into),
    };
    let (sender, receiver) = mpsc::channel(EVENTS);
    let stop = served.open_call(&call);
    let ping = served.life().ping;
    tokio::spawn(async move {
        let notes = WaitNotes(sender.clone());
        let waited = served.desk.wait(asked, &notes, &stop);
        tokio::pin!(waited);
        let mut hung_up = false;
        let report = loop {
            tokio::select! {
                biased;
                () = served.life().stopped() => {
                    served.close_call(&call);
                    return;
                }
                () = sender.closed(), if !hung_up => {
                    hung_up = true;
                    served.stop_call(&call, Signal::Hangup);
                }
                report = &mut waited => break report,
            }
        };
        served.close_call(&call);
        let event = match report {
            Ok(report) => match RenderedDto::of(CliOutcome::Wait { watched, report }) {
                Ok(shown) => WaitEvent::Ended { shown },
                Err(error) => WaitEvent::Failed {
                    error: causes(&error),
                },
            },
            Err(error) => WaitEvent::Failed {
                error: causes(&error),
            },
        };
        let _ = send(&sender, &event).await;
    });
    Ok(events(receiver, ping))
}

async fn hold(
    State(served): State<Served>,
    Json(request): Json<HoldRequestWire>,
) -> Result<Response, ApiError> {
    let call = request.call.clone();
    let asked = request
        .into_request()
        .map_err(|error| ApiError::invalid(&error))?;
    let removes = asked.mode.removes();
    let (sender, receiver) = mpsc::channel(EVENTS);
    let ping = served.life().ping;
    tokio::spawn(async move {
        let taken = match served.desk.hold(asked).await {
            Ok(taken) => taken,
            Err(error) => {
                let _ = send(
                    &sender,
                    &HoldEvent::Failed {
                        error: causes(&error),
                    },
                )
                .await;
                return;
            }
        };
        let held = taken.holds();
        // A dry run stores no hold, and a refusal holds nothing.
        let kept = removes && !held.is_empty();
        let (give_back, asked_back) = oneshot::channel::<oneshot::Sender<()>>();
        if kept && let Ok(mut holds) = served.shared.holds.lock() {
            holds.insert(call.clone(), give_back);
        }
        if !send(&sender, &HoldEvent::from(&taken)).await {
            if kept {
                forget_hold(&served, &call);
                served.desk.let_go(held).await;
            }
            return;
        }
        if !kept {
            return;
        }
        tokio::select! {
            biased;
            () = served.life().stopped() => {}
            () = sender.closed() => {
                forget_hold(&served, &call);
                served.desk.let_go(held).await;
            }
            asked = asked_back => {
                served.desk.let_go(held).await;
                if let Ok(done) = asked {
                    let _ = done.send(());
                }
            }
        }
    });
    Ok(events(receiver, ping))
}

fn forget_hold(served: &Served, call: &str) {
    if let Ok(mut holds) = served.shared.holds.lock() {
        holds.remove(call);
    }
}

async fn let_go(State(served): State<Served>, Json(request): Json<LetGoRequest>) -> Json<DoneDto> {
    let asked = served
        .shared
        .holds
        .lock()
        .ok()
        .and_then(|mut holds| holds.remove(&request.call));
    if let Some(give_back) = asked {
        let (done, given) = oneshot::channel();
        if give_back.send(done).is_ok() {
            // Answered once the holds are given back.
            let _ = given.await;
        }
    }
    Json(DoneDto {})
}

async fn unread(
    State(served): State<Served>,
    Json(request): Json<UnreadRequest>,
) -> Result<Json<UnreadDto>, ApiError> {
    let owner =
        OwnerQuery::new(request.owner).map_err(|error| ApiError::invalid(&Invalid::from(error)))?;
    let count = served
        .desk
        .unread(&owner)
        .await
        .map_err(|error| match &error {
            lanectl::app::InboxError::Store(store) => ApiError::of(&error, store),
        })?;
    Ok(Json(UnreadDto { count }))
}
