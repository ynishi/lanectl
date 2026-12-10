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
//!   router:  GET /status ── StatusSource() ── Ok(StatusReport) ──> 200 RenderedDto (its JSON)
//!                                         └─ Err(StatusError) ──> 503 / 500 ErrorDto
//!            GET /schema ──> 200 SchemaDto
//!            POST /line   the request read into its type (axum refuses any other) ──> LineAsk
//!                 ─ wait out the grace after the daemon started (returning runs come first)
//!                 ─ Desk::line(ask, notes as events, the call's stop) ── one event for the answer
//!                 ─ a run's job that is granted: the stream stays open; the lease is renewed every
//!                   heartbeat interval; the connection closes ──> Desk::lose_run
//!            POST /run/back  the lease is a run's and active ──> held, and as above; else gone
//!            POST /stop      the call's stop is set to the signal
//!            POST /wait      Desk::wait (notes as events, the call's stop) ── what `wait` shows
//!            POST /clean, /worktrees   Desk::clean / Desk::worktrees, run here while the stream is open;
//!                            the call's stop, a closed connection (a hang-up) or the daemon's stop
//!                            raises the cancel, and the removal closes by itself ── what the command
//!                            shows; when the daemon stopped, a failure that says so
//!            POST /history, /log, /log/event, /inbox, /keep, /unkeep, /disk: the use case ── what the command shows
//!            POST /config    ConfigSource(origin) ── what `config show --daemon` shows
//!            POST /nesting, /child, /finish, /release, /heartbeat, /unread: one JSON answer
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
//! - A run's slot is kept by the connection that took it: when it closes,
//!   the daemon ends it. When the daemon itself
//!   stops, nothing is ended: every stream ends at once (so the server can
//!   stop), the leases stay in the store, and the next daemon gives their runs
//!   [`RETURN_GRACE`] to come back before it grants anything new.
//! - The server runs beside the loops of the daemon and does not change how
//!   they end: the stop of the daemon is its signal, as before.
//! - A cleaning or a removal of worktrees that a client asked for is the
//!   daemon's own work, with the daemon's settings: it is cancelled, never
//!   dropped half way, so the directory being removed is finished and its hold
//!   is given back before the server stops.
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
use lanectl::app::ports::{LineAnswer, Signals as _, StoreError, WaitNote, WaitNotices};
use lanectl::app::{
    CancelSwitch, CleanCancel, CleanEnd, FreeSpaceError, FreeSpaceRequest, HistoryError,
    HistoryRequest, InboxError, InboxRequest, KeepError, KeepRequest, KeptRun, LogError, LogReport,
    LogRequest, StatusError, StatusReport, UnkeepError, UnkeepRequest, WatchRequest,
    WorktreeRequest,
};
use lanectl::domain::history::LogLine;
use lanectl::domain::ids::{LeaseId, OwnerQuery, ResourceClass};
use lanectl::domain::job::Signal;
use lanectl::domain::listen::ListenAddr;
use lanectl::domain::queue::HoldLimit;
use lanectl::domain::time::Timestamp;
use lanectl::domain::watch::Seq;
use lanectl::infra::daemon_addr::{self, DaemonAddrError};
use serde::Serialize;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

use super::api::{Endpoint, ErrorDto, ErrorKindDto, SchemaDto};
use super::desk::{CallStop, Desk};
use super::error::causes;
use super::exit::{CliOutcome, DaemonConfig, StatusShown};
use super::notices::note_text;
use super::wire::{
    ChildRequest, ChildWire, CleanRequestWire, ConfigRequest, DiskRequestWire, DoneDto,
    FinishRequest, HeartbeatRequest, HistoryRequestWire, InboxRequestWire, Invalid,
    KeepRequestWire, KeptEvent, LineEvent, LineRequest, LogEventRequest, LogRequestWire,
    NestingRequest, NestingWire, ReleaseRequest, RemovalEvent, RenderedDto, RunBackEvent,
    RunBackRequest, StopRequest, UnkeepRequestWire, UnreadDto, UnreadRequest, VoiceWire, WaitEvent,
    WaitRequest, WorktreesRequestWire, lease_of,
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

/// What `POST /config` answers with: the settings the daemon runs with.
pub(super) type ConfigAnswer =
    Pin<Box<dyn Future<Output = Result<DaemonConfig, StatusError>> + Send>>;

/// How the router reaches what `config show --daemon` shows, the settings the
/// daemon runs with; the argument is whether to name the layer of each value.
pub(super) type ConfigSource = Arc<dyn Fn(bool) -> ConfigAnswer + Send + Sync>;

/// The daemon stopped while it ran a removal a client asked for.
#[derive(Debug, Error)]
#[error(
    "the daemon stopped before the removal was done; the removal stopped (the directory \
     being removed was finished, and no other was started)"
)]
struct StoppedEarly;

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
    /// The runs a connection keeps, each with the number of that connection
    /// and the limit of its hold.
    runs: Mutex<HashMap<LeaseId, (u64, HoldLimit)>>,
    next: AtomicU64,
    /// How many removals that clients asked for are still running, whether or
    /// not their client is still connected: the daemon waits for none to be
    /// left before it stops ([`Served::removals_closed`]).
    removals: watch::Sender<usize>,
}

/// A removal that a client asked for, counted as running until this is
/// dropped.
struct RemovalRunning(Arc<Shared>);

impl Drop for RemovalRunning {
    fn drop(&mut self) {
        self.0
            .removals
            .send_modify(|running| *running = running.saturating_sub(1));
    }
}

/// The state of the router: the use cases and what the requests share.
#[derive(Clone)]
pub(super) struct Served {
    status: StatusSource,
    config: ConfigSource,
    desk: Arc<dyn Desk>,
    shared: Arc<Shared>,
}

impl Served {
    /// The state of a server that answers with `status`, `config` and `desk`.
    pub(super) fn new(
        status: StatusSource,
        config: ConfigSource,
        desk: Arc<dyn Desk>,
        life: Life,
    ) -> Self {
        Self {
            status,
            config,
            desk,
            shared: Arc::new(Shared {
                life,
                opened: tokio::time::Instant::now(),
                graced: watch::Sender::new(false),
                returning: Mutex::new(HashSet::new()),
                calls: Mutex::new(HashMap::new()),
                runs: Mutex::new(HashMap::new()),
                next: AtomicU64::new(0),
                removals: watch::Sender::new(0),
            }),
        }
    }

    fn life(&self) -> &Life {
        &self.shared.life
    }

    /// Counts a removal as running until the value returned is dropped.
    fn removal_running(&self) -> RemovalRunning {
        self.shared.removals.send_modify(|running| *running += 1);
        RemovalRunning(Arc::clone(&self.shared))
    }

    /// Resolves once no removal that a client asked for is running: one whose
    /// client hung up runs on with no connection to keep the server open, and
    /// is still closed by itself before the daemon stops.
    pub(super) async fn removals_closed(&self) {
        let mut running = self.shared.removals.subscribe();
        let _ = running.wait_for(|running| *running == 0).await;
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
            Endpoint::Unread => router.route(path, post(unread)),
            Endpoint::History => router.route(path, post(history)),
            Endpoint::Log => router.route(path, post(log)),
            Endpoint::LogEvent => router.route(path, post(log_event)),
            Endpoint::Inbox => router.route(path, post(inbox)),
            Endpoint::Keep => router.route(path, post(keep)),
            Endpoint::Unkeep => router.route(path, post(unkeep)),
            Endpoint::Clean => router.route(path, post(clean)),
            Endpoint::Worktrees => router.route(path, post(worktrees)),
            Endpoint::Config => router.route(path, post(config)),
            Endpoint::Disk => router.route(path, post(disk)),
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
    /// A failure of a use case whose cause is the store's.
    fn of(error: &(dyn std::error::Error + 'static)) -> Self {
        Self {
            code: StatusCode::INTERNAL_SERVER_ERROR,
            body: ErrorDto {
                kind: ErrorKindDto::Store,
                error: causes(error),
            },
        }
    }

    fn store(error: &StoreError) -> Self {
        Self::of(error)
    }

    fn invalid(error: &Invalid) -> Self {
        Self::refused(error)
    }

    /// A request the use case refused: a value it cannot use, not a failure
    /// of the store.
    fn refused(error: &(dyn std::error::Error + 'static)) -> Self {
        Self {
            code: StatusCode::UNPROCESSABLE_ENTITY,
            body: ErrorDto {
                kind: ErrorKindDto::Invalid,
                error: causes(error),
            },
        }
    }

    /// A use case that failed: in its store (`store`), or because it refused
    /// the request.
    fn failed(error: &(dyn std::error::Error + 'static), store: Option<&StoreError>) -> Self {
        match store {
            Some(_) => Self::of(error),
            None => Self::refused(error),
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

async fn status_answer(State(served): State<Served>) -> Result<Json<RenderedDto>, ApiError> {
    let report = (served.status)().await.map_err(|error| match &error {
        StatusError::Store(_) => ApiError::of(&error),
    })?;
    let max_holds = served.limits().into_iter().collect();
    rendered(CliOutcome::Status(Box::new(StatusShown {
        report,
        max_holds,
    })))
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
                lanectl::app::ReleaseError::Store(_) => ApiError::of(&error),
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
            lanectl::app::HeartbeatError::Store(_) => ApiError::of(&error),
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
            lanectl::app::InboxError::Store(_) => ApiError::of(&error),
        })?;
    Ok(Json(UnreadDto { count }))
}

/// What the command shows of `outcome`, as the answer.
fn rendered(outcome: CliOutcome) -> Result<Json<RenderedDto>, ApiError> {
    RenderedDto::of(outcome)
        .map(Json)
        .map_err(|error| ApiError::output(&error))
}

async fn history(
    State(served): State<Served>,
    Json(request): Json<HistoryRequestWire>,
) -> Result<Json<RenderedDto>, ApiError> {
    let request = HistoryRequest::try_from(request).map_err(|error| ApiError::invalid(&error))?;
    let report = served
        .desk
        .history(request)
        .await
        .map_err(|error| match &error {
            HistoryError::Store(store) => ApiError::failed(&error, Some(store)),
            _ => ApiError::failed(&error, None),
        })?;
    rendered(CliOutcome::History(report))
}

async fn disk(
    State(served): State<Served>,
    Json(request): Json<DiskRequestWire>,
) -> Result<Json<RenderedDto>, ApiError> {
    let report = served
        .desk
        .free_space(FreeSpaceRequest::from(request))
        .await
        .map_err(|error| match &error {
            FreeSpaceError::Store(store) => ApiError::failed(&error, Some(store)),
        })?;
    rendered(CliOutcome::Disk(report))
}

async fn log(
    State(served): State<Served>,
    Json(request): Json<LogRequestWire>,
) -> Result<Json<RenderedDto>, ApiError> {
    let request = LogRequest::try_from(request).map_err(|error| ApiError::invalid(&error))?;
    let report = served
        .desk
        .log(request)
        .await
        .map_err(|error| match &error {
            LogError::Store(_) => ApiError::of(&error),
        })?;
    rendered(CliOutcome::Log(report))
}

async fn log_event(
    State(served): State<Served>,
    Json(request): Json<LogEventRequest>,
) -> Result<Json<RenderedDto>, ApiError> {
    let seq = Seq::new(request.seq);
    let line = served
        .desk
        .log_event(seq)
        .await
        .map_err(|error| match &error {
            LogError::Store(_) => ApiError::of(&error),
        })?;
    rendered(match line {
        Some(line) => CliOutcome::Log(LogReport {
            lines: vec![LogLine::Watch(line)],
        }),
        None => CliOutcome::NoSuchWatchEvent(seq),
    })
}

async fn inbox(
    State(served): State<Served>,
    Json(request): Json<InboxRequestWire>,
) -> Result<Json<RenderedDto>, ApiError> {
    let request = InboxRequest::try_from(request).map_err(|error| ApiError::invalid(&error))?;
    let report = served
        .desk
        .inbox(request)
        .await
        .map_err(|error| match &error {
            InboxError::Store(_) => ApiError::of(&error),
        })?;
    rendered(CliOutcome::Inbox(report))
}

async fn keep(
    State(served): State<Served>,
    Json(request): Json<KeepRequestWire>,
) -> Result<Json<RenderedDto>, ApiError> {
    let request = KeepRequest::try_from(request).map_err(|error| ApiError::invalid(&error))?;
    let declared = served
        .desk
        .keep(request)
        .await
        .map_err(|error| match &error {
            KeepError::Store(store) => ApiError::failed(&error, Some(store)),
            _ => ApiError::failed(&error, None),
        })?;
    rendered(CliOutcome::Keep(declared))
}

async fn unkeep(
    State(served): State<Served>,
    Json(request): Json<UnkeepRequestWire>,
) -> Result<Json<RenderedDto>, ApiError> {
    let request = UnkeepRequest::try_from(request).map_err(|error| ApiError::invalid(&error))?;
    let report = served
        .desk
        .unkeep(request)
        .await
        .map_err(|error| match &error {
            UnkeepError::Store(store) => ApiError::failed(&error, Some(store)),
            _ => ApiError::failed(&error, None),
        })?;
    rendered(CliOutcome::Unkeep(report))
}

async fn config(
    State(served): State<Served>,
    Json(request): Json<ConfigRequest>,
) -> Result<Json<RenderedDto>, ApiError> {
    let shown = (served.config)(request.origin)
        .await
        .map_err(|error| match &error {
            StatusError::Store(_) => ApiError::of(&error),
        })?;
    rendered(CliOutcome::ConfigShowDaemon(shown))
}

/// What stopped a removal before its own end.
#[derive(Debug, Default)]
struct Stopped {
    /// The client's first signal: `POST /stop`, or a hang-up when its
    /// connection closed.
    signal: Option<Signal>,
    /// The daemon stopped.
    daemon: bool,
}

/// Waits for the removal `work` of `call` to end. On the client's first signal
/// and when the daemon stops it raises `switch`: the removal then closes by
/// itself (what is being removed is finished and nothing after it is started),
/// and this goes on waiting for it.
async fn closed_when_stopped<O>(
    served: &Served,
    call: &str,
    sender: &mpsc::Sender<Event>,
    stop: &CallStop,
    switch: &CancelSwitch,
    work: impl Future<Output = O>,
) -> (O, Stopped) {
    tokio::pin!(work);
    let mut stopped = Stopped::default();
    let mut hung_up = false;
    loop {
        tokio::select! {
            biased;
            done = &mut work => return (done, stopped),
            signal = stop.next(), if stopped.signal.is_none() => {
                switch.raise();
                stopped.signal = Some(signal);
            }
            () = sender.closed(), if !hung_up => {
                hung_up = true;
                served.stop_call(call, Signal::Hangup);
            }
            () = served.life().stopped(), if !stopped.daemon => {
                switch.raise();
                stopped.daemon = true;
            }
        }
    }
}

/// The last event of a removal: what the command shows of `outcome`, or why
/// there is nothing to show. A removal that `finished` before the daemon's
/// stop could cancel it is shown as it ended.
fn removal_event<E: std::error::Error + 'static>(
    outcome: Result<CliOutcome, E>,
    finished: bool,
    stopped: &Stopped,
) -> RemovalEvent {
    if stopped.daemon && !finished {
        return RemovalEvent::Failed {
            error: causes(&StoppedEarly),
        };
    }
    let shown = match outcome {
        Ok(outcome) => RenderedDto::of(outcome).map_err(|error| causes(&error)),
        Err(error) => Err(causes(&error)),
    };
    match shown {
        Ok(shown) => RemovalEvent::Ended { shown },
        Err(error) => RemovalEvent::Failed { error },
    }
}

async fn clean(State(served): State<Served>, Json(request): Json<CleanRequestWire>) -> Response {
    let (run, pressure) = (request.run(), request.pressure());
    let CleanRequestWire { call, .. } = request;
    let (sender, receiver) = mpsc::channel(EVENTS);
    let stop = served.open_call(&call);
    let ping = served.life().ping;
    let running = served.removal_running();
    tokio::spawn(async move {
        let _running = running;
        let (switch, cancel) = CleanCancel::new();
        let work = served.desk.clean(run, pressure, cancel);
        let (done, stopped) =
            closed_when_stopped(&served, &call, &sender, &stop, &switch, work).await;
        served.close_call(&call);
        let finished = matches!(&done, Ok(report) if matches!(report.end, CleanEnd::Finished));
        let outcome = done.map(|report| match (report.end, stopped.signal) {
            (CleanEnd::Cancelled, Some(signal)) => CliOutcome::CleanCancelled { report, signal },
            (CleanEnd::Cancelled | CleanEnd::Finished, _) => CliOutcome::Clean(report),
        });
        let _ = send(&sender, &removal_event(outcome, finished, &stopped)).await;
    });
    events(receiver, ping)
}

async fn worktrees(
    State(served): State<Served>,
    Json(request): Json<WorktreesRequestWire>,
) -> Result<Response, ApiError> {
    let project = request
        .project()
        .map_err(|error| ApiError::invalid(&error))?;
    let WorktreesRequestWire { call, dry_run, .. } = request;
    let (sender, receiver) = mpsc::channel(EVENTS);
    let stop = served.open_call(&call);
    let ping = served.life().ping;
    let running = served.removal_running();
    tokio::spawn(async move {
        let _running = running;
        let (switch, cancel) = CleanCancel::new();
        let work = served.desk.worktrees(WorktreeRequest {
            project,
            dry_run,
            cancel,
        });
        let (done, stopped) =
            closed_when_stopped(&served, &call, &sender, &stop, &switch, work).await;
        served.close_call(&call);
        let finished = matches!(&done, Ok(report) if matches!(report.end, CleanEnd::Finished));
        let outcome = done.map(|report| match (report.end, stopped.signal) {
            (CleanEnd::Cancelled, Some(signal)) => {
                CliOutcome::WorktreesCancelled { report, signal }
            }
            (CleanEnd::Cancelled | CleanEnd::Finished, _) => CliOutcome::Worktrees(report),
        });
        let _ = send(&sender, &removal_event(outcome, finished, &stopped)).await;
    });
    Ok(events(receiver, ping))
}
