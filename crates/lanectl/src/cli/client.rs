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
//!
//!   reach(state dir)      the same address, and GET /schema ── no daemon ──> None (the command says how to start one)
//!   Daemon::post          one JSON request, one JSON answer (nesting, child, finish, release, heartbeat, unread, stop, let_go)
//!   Daemon::open          one JSON request, an answer of server-sent events read one at a time (Events::next)
//!   HttpLanes             the daemon as the Lanes port of `run`, `acquire`, `clean` and `worktrees`:
//!       line     POST /line: notes to the notices; the command's signal ──> POST /stop; the end event
//!                a run that is granted: the stream is kept by a task, which passes on `over_limit`;
//!                when it drops (the daemon restarted), the address file is read again and
//!                POST /run/back every second until held (the stream is kept again) or gone
//!       over_limit  resolves once the stream of the run said `over_limit`
//!       hold     POST /hold: the taken event; a hold that was taken is kept by a task on the stream
//!       let_go   POST /let_go for the call of each hold given back, and the stream is closed
//!       finish   POST /finish, and the run's stream is closed
//!       child, finish: nothing takes the connection (the daemon restarted) ──> the address file is
//!                read again and the request is sent once more to the daemon it names
//!   wait(daemon, request, signals)   POST /wait: notes to stderr; the signal ──> POST /stop; what `wait` shows
//! ```
//!
//! `Asked::NoDaemon` sends `status` to the path that reads the store itself.
//! The commands that are clients of the daemon have no such path: with no
//! daemon they stop and say how to start one.
//!
//! # Invariants
//!
//! - Only a daemon that cannot be reached is the same as no daemon: no file, a
//!   file that cannot be read, or an address where nothing takes a connection
//!   (a daemon that was killed leaves its file behind). A daemon that was
//!   reached and answered with an error, or did not answer in time, is an
//!   error.
//! - The address is a loopback address and is asked directly, never through a
//!   proxy that the environment names.
//! - Every answer is read into its type; an answer that is not one is an error.
//! - A run's command is never stopped because its connection to the daemon
//!   dropped: the client offers the lease again every second and the command
//!   goes on whatever the answer.
//!
//! # Errors
//!
//! [`ClientError::Refused`]: the daemon answered with an error; the message is
//! the daemon's (the store was busy, or failed). [`ClientError::Request`]: the
//! daemon took the connection and the request failed or timed out; a daemon
//! that does not answer is stuck, see its log. [`ClientError::Unreadable`] and
//! [`ClientError::Event`]: what answered at the address is not a daemon of this
//! version of lanectl. [`ClientError::Failed`]: the daemon failed while it
//! answered a stream.

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lanectl::app::ports::{
    Answer, HoldRequest, HoldTaken, Lanes, LanesError, LineAnswer, LineAsk, Signals, WaitNote,
    WaitNotices,
};
use lanectl::app::{Untracked, WatchRequest};
use lanectl::domain::guard::Nesting;
use lanectl::domain::ids::{LeaseId, OwnerQuery, ResourceClass, WorkspaceKey};
use lanectl::domain::job::{RunOutcome, Signal};
use lanectl::domain::owner::ProcessIdentity;
use lanectl::domain::queue::{Cleaning, HoldLimit, LinePosition, Overrun};
use lanectl::infra::daemon_addr;
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::api::{Endpoint, ErrorDto};
use super::dto::StatusDto;
use super::wire::{
    ChildRequest, ChildWire, FinishRequest, HeartbeatRequest, HoldEvent, HoldRequestWire, Invalid,
    KeptEvent, LetGoRequest, LineEvent, LineRequest, NestingRequest, NestingWire, ReleaseRequest,
    RenderedDto, RunBackEvent, RunBackRequest, StopRequest, UnreadDto, UnreadRequest, WaitEvent,
    WaitRequest, hold_taken, lease_of, lease_text,
};

/// How long a connection to the daemon may take; on this machine it is taken
/// at once or refused.
const CONNECT_WAIT: Duration = Duration::from_secs(1);

/// How long the daemon may take to answer a request that is not a stream:
/// longer than a store that is busy makes a read wait by default, so a busy
/// store is answered as such.
const ANSWER_WAIT: Duration = Duration::from_secs(30);

/// How often a run whose connection dropped offers its lease again.
const RECONNECT_EVERY: Duration = Duration::from_secs(1);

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
    /// An event of a stream is not of the type the endpoint sends.
    #[error("an event from the daemon at {addr} could not be read")]
    Event {
        /// Where the daemon listens.
        addr: SocketAddr,
        /// What failed.
        #[source]
        source: serde_json::Error,
    },
    /// An answer was read, and a value in it is not valid.
    #[error("the daemon at {addr} answered with a value that is not valid")]
    Answer {
        /// Where the daemon listens.
        addr: SocketAddr,
        /// What is not valid.
        #[source]
        source: Invalid,
    },
    /// A stream ended before its last event.
    #[error("the daemon at {addr} closed the connection before it answered")]
    Ended {
        /// Where the daemon listens.
        addr: SocketAddr,
    },
    /// The daemon failed while it answered a stream.
    #[error("the daemon at {addr} failed: {}", .error.join(": "))]
    Failed {
        /// Where the daemon listens.
        addr: SocketAddr,
        /// The message of the failure, then of each of its causes.
        error: Vec<String>,
    },
}

/// The client error, as the lanes port carries it.
fn lanes_error(error: ClientError) -> LanesError {
    LanesError(Box::new(error))
}

/// The client that asks the daemon, with no proxy and the waits above.
fn http(addr: SocketAddr, total: Option<Duration>) -> Result<reqwest::Client, ClientError> {
    let builder = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(CONNECT_WAIT);
    let builder = match total {
        Some(wait) => builder.timeout(wait),
        None => builder,
    };
    builder
        .build()
        .map_err(|source| ClientError::Request { addr, source })
}

/// The address of the daemon of `state_dir`, when there is one to read.
async fn address(state_dir: &Path) -> Option<SocketAddr> {
    match daemon_addr::read(state_dir).await {
        Ok(addr) => addr,
        Err(error) => {
            tracing::warn!(%error, "the address of the daemon could not be read");
            None
        }
    }
}

/// Asks the daemon of the state directory `state_dir` for what `status`
/// shows.
///
/// # Errors
///
/// [`ClientError`] when a daemon was reached and gave no answer.
pub(super) async fn status(state_dir: &Path) -> Result<Asked<StatusDto>, ClientError> {
    let Some(addr) = address(state_dir).await else {
        return Ok(Asked::NoDaemon);
    };
    let client = http(addr, Some(ANSWER_WAIT))?;
    let url = format!("http://{addr}{}", Endpoint::Status.path());
    let response = match client.get(url).send().await {
        Ok(response) => response,
        Err(error) if error.is_connect() => return Ok(Asked::NoDaemon),
        Err(source) => return Err(ClientError::Request { addr, source }),
    };
    Ok(Asked::Answered(read_answer(addr, response).await?))
}

/// The answer of `response`, read into its type, or the error the daemon
/// answered with.
async fn read_answer<A: DeserializeOwned>(
    addr: SocketAddr,
    response: reqwest::Response,
) -> Result<A, ClientError> {
    let code = response.status();
    if code.is_success() {
        return response
            .json::<A>()
            .await
            .map_err(|source| ClientError::Unreadable { addr, source });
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

/// A daemon that was reached.
#[derive(Debug, Clone)]
pub(super) struct Daemon {
    /// The state directory whose address file named it: a daemon that
    /// restarts may listen elsewhere, and is found there again.
    state_dir: PathBuf,
    addr: SocketAddr,
    /// For the requests that are answered at once.
    quick: reqwest::Client,
    /// For the streams, which last as long as their call.
    streams: reqwest::Client,
}

/// Reaches the daemon of `state_dir`: `None` when there is none to reach.
///
/// # Errors
///
/// [`ClientError`] when a daemon was reached and did not answer.
pub(super) async fn reach(state_dir: &Path) -> Result<Option<Daemon>, ClientError> {
    let Some(addr) = address(state_dir).await else {
        return Ok(None);
    };
    let daemon = Daemon {
        state_dir: state_dir.to_path_buf(),
        addr,
        quick: http(addr, Some(ANSWER_WAIT))?,
        streams: http(addr, None)?,
    };
    let url = daemon.url(Endpoint::Schema);
    match daemon.quick.get(url).send().await {
        Ok(response) => {
            let _: serde_json::Value = read_answer(addr, response).await?;
            Ok(Some(daemon))
        }
        Err(error) if error.is_connect() => Ok(None),
        Err(source) => Err(ClientError::Request { addr, source }),
    }
}

impl Daemon {
    fn url(&self, endpoint: Endpoint) -> String {
        format!("http://{}{}", self.addr, endpoint.path())
    }

    /// One request with a JSON body, and its JSON answer.
    async fn post<Q: Serialize, A: DeserializeOwned>(
        &self,
        endpoint: Endpoint,
        body: &Q,
    ) -> Result<A, ClientError> {
        let addr = self.addr;
        let response = self
            .quick
            .post(self.url(endpoint))
            .json(body)
            .send()
            .await
            .map_err(|source| ClientError::Request { addr, source })?;
        read_answer(addr, response).await
    }

    /// One request with a JSON body, answered with a stream of events.
    async fn open<Q: Serialize>(
        &self,
        endpoint: Endpoint,
        body: &Q,
    ) -> Result<Events, ClientError> {
        let addr = self.addr;
        let response = self
            .streams
            .post(self.url(endpoint))
            .json(body)
            .send()
            .await
            .map_err(|source| ClientError::Request { addr, source })?;
        if !response.status().is_success() {
            let error: Result<(), ClientError> = read_answer(addr, response).await;
            return Err(error.err().unwrap_or(ClientError::Ended { addr }));
        }
        Ok(Events {
            addr,
            response,
            buffer: Vec::new(),
        })
    }

    /// Tells the daemon the signal of a call; a failure is a warning.
    async fn stop(&self, call: &str, signal: Signal) {
        let request = StopRequest {
            call: call.to_owned(),
            signal: signal.into(),
        };
        if let Err(error) = self
            .post::<_, super::wire::DoneDto>(Endpoint::Stop, &request)
            .await
        {
            tracing::warn!(%error, "the daemon could not be told the signal");
        }
    }
}

/// The events of one stream, read as they come.
struct Events {
    addr: SocketAddr,
    response: reqwest::Response,
    buffer: Vec<u8>,
}

impl fmt::Debug for Events {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Events").field("addr", &self.addr).finish()
    }
}

impl Events {
    /// The next event, read into its type; `None` when the stream has ended.
    async fn next<T: DeserializeOwned>(&mut self) -> Result<Option<T>, ClientError> {
        let addr = self.addr;
        loop {
            if let Some(end) = self.buffer.windows(2).position(|pair| pair == b"\n\n") {
                let block: Vec<u8> = self.buffer.drain(..end.saturating_add(2)).collect();
                let text = String::from_utf8_lossy(&block);
                let data: Vec<&str> = text
                    .lines()
                    .filter_map(|line| line.strip_prefix("data:"))
                    .map(|data| data.strip_prefix(' ').unwrap_or(data))
                    .collect();
                // A block without data is the ping of a stream that is idle.
                if data.is_empty() {
                    continue;
                }
                return serde_json::from_str(&data.join("\n"))
                    .map(Some)
                    .map_err(|source| ClientError::Event { addr, source });
            }
            match self.response.chunk().await {
                Ok(Some(chunk)) => {
                    self.buffer
                        .extend(chunk.iter().copied().filter(|byte| *byte != b'\r'));
                }
                Ok(None) => return Ok(None),
                Err(source) => return Err(ClientError::Request { addr, source }),
            }
        }
    }

    /// The next event; a stream that ended is an error.
    async fn must<T: DeserializeOwned>(&mut self) -> Result<T, ClientError> {
        self.next()
            .await?
            .ok_or(ClientError::Ended { addr: self.addr })
    }

    /// Reads the stream until it ends: what keeps a connection open.
    async fn drain(&mut self) {
        while let Ok(Some(_)) = self.next::<serde_json::Value>().await {}
    }
}

/// A name for a call that no other call of this daemon has: the process, the
/// time and a count.
fn new_call() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let micros = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_micros());
    format!("{}-{micros}-{count}", std::process::id())
}

/// The daemon failed and said why.
#[derive(Debug, Error)]
#[error("the daemon failed: {}", .0.join(": "))]
struct DaemonFailed(Vec<String>);

/// What a connection is kept open for.
#[derive(Debug)]
enum KeptFor {
    /// The slot of a run.
    Run(LeaseId),
    /// The holds of a call. `released` is set when this command gives them
    /// back, so the end of their stream is not taken for a loss.
    Hold {
        call: String,
        targets: Vec<WorkspaceKey>,
        released: Arc<AtomicBool>,
    },
}

/// What the daemon said of a run's hold: `Some` once the slot was held past
/// its limit.
type OverrunSender = watch::Sender<Option<Overrun>>;

/// The daemon, as the [`Lanes`] port of a command that is its client.
#[derive(Debug)]
pub(super) struct HttpLanes {
    daemon: Daemon,
    kept: Mutex<Vec<(KeptFor, JoinHandle<()>)>>,
    /// For each run that holds its slot, what the daemon said of its limit.
    overruns: Mutex<HashMap<LeaseId, OverrunSender>>,
    /// The places of the holds whose stream ended before this command gave
    /// them back: the daemon no longer holds them (it stopped).
    lost: Arc<watch::Sender<Vec<WorkspaceKey>>>,
}

impl HttpLanes {
    /// The port for the daemon `daemon`.
    pub(super) fn new(daemon: Daemon) -> Self {
        Self {
            daemon,
            kept: Mutex::new(Vec::new()),
            overruns: Mutex::new(HashMap::new()),
            lost: Arc::new(watch::channel(Vec::new()).0),
        }
    }

    /// The places whose hold was lost: empty until a hold's stream ends before
    /// the command gave it back, and then the places of every such hold.
    pub(super) fn lost_holds(&self) -> watch::Receiver<Vec<WorkspaceKey>> {
        self.lost.subscribe()
    }

    /// Starts keeping the stream of a run that was granted `lease` under
    /// `limit`.
    fn keep_granted(&self, lease: LeaseId, limit: HoldLimit, events: Events) {
        let (told, _) = watch::channel(None);
        if let Ok(mut overruns) = self.overruns.lock() {
            overruns.insert(lease, told.clone());
        }
        let task = tokio::spawn(keep_run(self.daemon.clone(), lease, limit, events, told));
        self.keep(KeptFor::Run(lease), task);
    }

    /// One request with a JSON body, and its JSON answer. When nothing takes
    /// the connection at the address this port was made with (the daemon
    /// restarted, and listens elsewhere), the daemon the state directory names
    /// now is asked once more: the request never reached the old one.
    async fn post_current<Q: Serialize, A: DeserializeOwned>(
        &self,
        endpoint: Endpoint,
        body: &Q,
    ) -> Result<A, ClientError> {
        let error = match self.daemon.post(endpoint, body).await {
            Err(ClientError::Request { addr, source }) if source.is_connect() => {
                ClientError::Request { addr, source }
            }
            answered => return answered,
        };
        match reach(&self.daemon.state_dir).await {
            Ok(Some(now)) if now.addr != self.daemon.addr => now.post(endpoint, body).await,
            _ => Err(error),
        }
    }

    fn keep(&self, what: KeptFor, task: JoinHandle<()>) {
        if let Ok(mut kept) = self.kept.lock() {
            kept.push((what, task));
        }
    }

    /// Takes out what is kept for which `chosen` says.
    fn take(&self, chosen: impl Fn(&KeptFor) -> bool) -> Vec<(KeptFor, JoinHandle<()>)> {
        let Ok(mut kept) = self.kept.lock() else {
            return Vec::new();
        };
        let (taken, rest) = kept.drain(..).partition(|(what, _)| chosen(what));
        *kept = rest;
        taken
    }

    async fn line_with<'a>(
        &'a self,
        ask: LineAsk,
        notices: &'a dyn WaitNotices,
        mut stop: Answer<'a, Signal>,
    ) -> Result<LineAnswer, ClientError> {
        let addr = self.daemon.addr;
        let call = new_call();
        let runs = ask.spec.work().kind().keeps_a_connection();
        let limit = ask.hold;
        let request = LineRequest::of(call.clone(), &ask);
        let mut events = self.daemon.open(Endpoint::Line, &request).await?;
        let mut stopped = false;
        let invalid = |source| ClientError::Answer { addr, source };
        loop {
            let event = tokio::select! {
                biased;
                signal = &mut stop, if !stopped => {
                    stopped = true;
                    self.daemon.stop(&call, signal).await;
                    continue;
                }
                event = events.must::<LineEvent>() => event?,
            };
            return Ok(match event {
                LineEvent::Note { voice } => {
                    notices.say(&WaitNote::Voice(voice.try_into().map_err(invalid)?));
                    continue;
                }
                LineEvent::Granted { lease } => {
                    let lease = lease_of(&lease).map_err(invalid)?;
                    if runs {
                        self.keep_granted(lease, limit, events);
                    }
                    LineAnswer::Granted(lease)
                }
                LineEvent::Refused { position } => {
                    let position: LinePosition = position.try_into().map_err(invalid)?;
                    LineAnswer::Refused {
                        ahead: position.ahead,
                        reason: position.reason,
                    }
                }
                LineEvent::Cancelled { end, last } => LineAnswer::Cancelled {
                    end: end.into(),
                    last: last.try_into().map_err(invalid)?,
                },
                LineEvent::Unservable { position } => {
                    LineAnswer::Unservable(position.try_into().map_err(invalid)?)
                }
                LineEvent::Gone { gone } => LineAnswer::Gone(gone.into()),
                LineEvent::Failed { error } => return Err(ClientError::Failed { addr, error }),
            });
        }
    }

    async fn hold_with(&self, request: HoldRequest) -> Result<HoldTaken, ClientError> {
        let addr = self.daemon.addr;
        let call = new_call();
        let wire = HoldRequestWire::of(call.clone(), &request);
        let mut events = self.daemon.open(Endpoint::Hold, &wire).await?;
        let taken = match events.must::<HoldEvent>().await? {
            HoldEvent::Taken {
                held,
                taken_micros,
                until_micros,
            } => hold_taken(held, taken_micros, until_micros)
                .map_err(|source| ClientError::Answer { addr, source })?,
            HoldEvent::Failed { error } => return Err(ClientError::Failed { addr, error }),
        };
        let holds = taken.holds();
        // A dry run stores no hold: there is nothing to keep or give back.
        if request.mode.removes() && !holds.is_empty() {
            let targets: Vec<WorkspaceKey> =
                holds.iter().map(|hold| hold.target().clone()).collect();
            let released = Arc::new(AtomicBool::new(false));
            let task = tokio::spawn(keep_hold(
                events,
                targets.clone(),
                Arc::clone(&released),
                Arc::clone(&self.lost),
            ));
            self.keep(
                KeptFor::Hold {
                    call,
                    targets,
                    released,
                },
                task,
            );
        }
        Ok(taken)
    }
}

/// Keeps the stream of a hold open. The daemon holds the hold while it is
/// open; when it ends before this command gave the hold back (`released`), the
/// daemon has stopped and holds it no more: its `targets` are told as lost.
async fn keep_hold(
    mut events: Events,
    targets: Vec<WorkspaceKey>,
    released: Arc<AtomicBool>,
    lost: Arc<watch::Sender<Vec<WorkspaceKey>>>,
) {
    events.drain().await;
    if !released.load(Ordering::SeqCst) {
        tracing::warn!(?targets, "the daemon's hold ended before it was given back");
        lost.send_modify(|lost| lost.extend(targets));
    }
}

/// Reads what the daemon says on the stream of a run until the stream ends:
/// an overrun is passed to `told`.
async fn read_kept(events: &mut Events, told: &OverrunSender) {
    while let Ok(Some(event)) = events.next::<KeptEvent>().await {
        told.send_replace(Some(event.into()));
    }
}

/// Keeps the connection of a run open while its command runs, and passes on
/// what the daemon says on it. When it drops (the daemon restarted), the lease
/// is offered again every second, to the daemon the state directory names
/// then, until the daemon holds it again or says it is gone; the command goes
/// on either way.
async fn keep_run(
    daemon: Daemon,
    lease: LeaseId,
    limit: HoldLimit,
    mut events: Events,
    told: OverrunSender,
) {
    loop {
        read_kept(&mut events, &told).await;
        events = loop {
            tokio::time::sleep(RECONNECT_EVERY).await;
            let Ok(Some(now)) = reach(&daemon.state_dir).await else {
                continue;
            };
            let request = RunBackRequest {
                lease: lease_text(lease),
                hold: limit.into(),
            };
            let Ok(mut back) = now.open(Endpoint::RunBack, &request).await else {
                continue;
            };
            match back.next::<RunBackEvent>().await {
                Ok(Some(RunBackEvent::Held)) => break back,
                Ok(Some(RunBackEvent::Gone)) => {
                    tracing::warn!(%lease, "the daemon holds the lease of this run no more; the command goes on");
                    return;
                }
                Ok(Some(RunBackEvent::Failed { error })) => {
                    tracing::warn!(%lease, ?error, "the daemon could not take the lease back; trying again");
                }
                Ok(None) | Err(_) => {}
            }
        };
    }
}

impl Lanes for HttpLanes {
    fn nesting<'a>(
        &'a self,
        own: Option<ProcessIdentity>,
        wanted: &'a ResourceClass,
    ) -> Answer<'a, Result<Nesting, LanesError>> {
        Box::pin(async move {
            let request = NestingRequest {
                own: own.map(Into::into),
                class: wanted.as_str().to_owned(),
            };
            let answer: NestingWire = self
                .daemon
                .post(Endpoint::Nesting, &request)
                .await
                .map_err(lanes_error)?;
            answer.try_into().map_err(|source| {
                lanes_error(ClientError::Answer {
                    addr: self.daemon.addr,
                    source,
                })
            })
        })
    }

    fn line<'a>(
        &'a self,
        ask: LineAsk,
        notices: &'a dyn WaitNotices,
        stop: Answer<'a, Signal>,
    ) -> Answer<'a, Result<LineAnswer, LanesError>> {
        Box::pin(async move {
            self.line_with(ask, notices, stop)
                .await
                .map_err(lanes_error)
        })
    }

    fn attach_child(
        &self,
        lease: LeaseId,
        child: ProcessIdentity,
    ) -> Answer<'_, Option<Untracked>> {
        Box::pin(async move {
            let request = ChildRequest {
                lease: lease_text(lease),
                child: child.into(),
            };
            match self
                .post_current::<_, ChildWire>(Endpoint::Child, &request)
                .await
            {
                Ok(ChildWire::Attached) => None,
                Ok(ChildWire::LeaseEnded { end }) => Some(Untracked::LeaseEnded(end.into())),
                Ok(ChildWire::LeaseNotFound) => Some(Untracked::LeaseNotFound),
                Ok(ChildWire::NotWritten { error }) => Some(Untracked::NotRecorded(LanesError(
                    Box::new(DaemonFailed(error)),
                ))),
                Err(error) => Some(Untracked::NotRecorded(lanes_error(error))),
            }
        })
    }

    fn finish_run(&self, lease: LeaseId, outcome: RunOutcome) -> Answer<'_, ()> {
        Box::pin(async move {
            let request = FinishRequest {
                lease: lease_text(lease),
                outcome: outcome.into(),
            };
            if let Err(error) = self
                .post_current::<_, super::wire::DoneDto>(Endpoint::Finish, &request)
                .await
            {
                tracing::warn!(%lease, %error, "the end of the run was not recorded");
            }
            // The run's connection closes only now: the lease has ended first.
            for (_, task) in self.take(|what| matches!(what, KeptFor::Run(kept) if *kept == lease))
            {
                task.abort();
            }
            if let Ok(mut overruns) = self.overruns.lock() {
                overruns.remove(&lease);
            }
        })
    }

    fn over_limit(&self, lease: LeaseId) -> Answer<'_, Overrun> {
        let told = self
            .overruns
            .lock()
            .ok()
            .and_then(|overruns| overruns.get(&lease).map(watch::Sender::subscribe));
        Box::pin(async move {
            if let Some(mut told) = told
                && let Ok(said) = told.wait_for(Option::is_some).await
                && let Some(overrun) = *said
            {
                return overrun;
            }
            // Nothing will be said of this run: it is never over its limit here.
            std::future::pending().await
        })
    }

    fn hold(&self, request: HoldRequest) -> Answer<'_, Result<HoldTaken, LanesError>> {
        Box::pin(async move { self.hold_with(request).await.map_err(lanes_error) })
    }

    fn let_go(&self, held: Vec<Cleaning>) -> Answer<'_, ()> {
        Box::pin(async move {
            let targets: Vec<&WorkspaceKey> = held.iter().map(Cleaning::target).collect();
            let given = self.take(|what| match what {
                KeptFor::Hold { targets: kept, .. } => {
                    kept.iter().any(|target| targets.contains(&target))
                }
                KeptFor::Run(_) => false,
            });
            for (what, task) in given {
                if let KeptFor::Hold { call, released, .. } = what {
                    // Given back by this command: the end of the stream is no loss.
                    released.store(true, Ordering::SeqCst);
                    let request = LetGoRequest { call };
                    if let Err(error) = self
                        .daemon
                        .post::<_, super::wire::DoneDto>(Endpoint::LetGo, &request)
                        .await
                    {
                        tracing::warn!(%error, "the daemon could not be asked to give a hold back; it ends when this connection closes");
                    }
                }
                task.abort();
            }
        })
    }
}

/// `release`, asked of the daemon: what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn release(
    daemon: &Daemon,
    lease: LeaseId,
    result: Option<String>,
) -> Result<RenderedDto, ClientError> {
    let request = ReleaseRequest {
        lease: lease_text(lease),
        result,
    };
    daemon.post(Endpoint::Release, &request).await
}

/// `heartbeat`, asked of the daemon: what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn heartbeat(daemon: &Daemon, lease: LeaseId) -> Result<RenderedDto, ClientError> {
    let request = HeartbeatRequest {
        lease: lease_text(lease),
    };
    daemon.post(Endpoint::Heartbeat, &request).await
}

/// How many notes `owner` has not read, asked of the daemon.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn unread(daemon: &Daemon, owner: &OwnerQuery) -> Result<u64, ClientError> {
    let request = UnreadRequest {
        owner: owner.as_str().to_owned(),
    };
    let answer: UnreadDto = daemon.post(Endpoint::Unread, &request).await?;
    Ok(answer.count)
}

/// `wait`, asked of the daemon: its notes said to `notices`, the first signal
/// of `signals` passed to the daemon, and what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn wait(
    daemon: &Daemon,
    request: &WatchRequest,
    notices: impl Fn(&str),
    signals: &impl Signals,
) -> Result<RenderedDto, ClientError> {
    let addr = daemon.addr;
    let call = new_call();
    let asked = WaitRequest {
        call: call.clone(),
        watched: (&request.watched).into(),
        limit: request.wait_timeout.map(Into::into),
    };
    let mut events = daemon.open(Endpoint::Wait, &asked).await?;
    let mut stopped = false;
    loop {
        let event = tokio::select! {
            biased;
            signal = signals.next(), if !stopped => {
                stopped = true;
                daemon.stop(&call, signal).await;
                continue;
            }
            event = events.must::<WaitEvent>() => event?,
        };
        match event {
            WaitEvent::Note { text } => notices(&text),
            WaitEvent::Ended { shown } => return Ok(shown),
            WaitEvent::Failed { error } => return Err(ClientError::Failed { addr, error }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use lanectl::app::ports::StoreError;
    use lanectl::app::{StatusError, StatusReport};
    use tokio::sync::oneshot;

    use super::super::api::ErrorKindDto;
    use super::super::server_tests::{answering, daemon_in, refused_listen};
    use super::*;
    use crate::cli::testkit;

    fn holding() -> Result<StatusReport, StatusError> {
        let (_, lease) = testkit::granted();
        Ok(testkit::status_holding(lease))
    }

    /// A stream of events like the daemon's for a hold: one connection is
    /// taken, answered with a stream and one event, and kept open until
    /// `close` is sent; then it ends, as when the daemon stops.
    async fn hold_stream() -> (Events, oneshot::Sender<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (close, closed) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|four| four == b"\r\n\r\n") {
                stream.readable().await.unwrap();
                let mut chunk = [0_u8; 1024];
                match stream.try_read(&mut chunk) {
                    Ok(read) => request.extend_from_slice(&chunk[..read]),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => panic!("{error}"),
                }
            }
            let mut answer: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                connection: close\r\n\r\ndata: {}\n\n";
            while !answer.is_empty() {
                stream.writable().await.unwrap();
                match stream.try_write(answer) {
                    Ok(written) => answer = &answer[written..],
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => panic!("{error}"),
                }
            }
            let _ = closed.await;
        });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = http
            .post(format!("http://{addr}/hold"))
            .send()
            .await
            .unwrap();
        let events = Events {
            addr,
            response,
            buffer: Vec::new(),
        };
        (events, close)
    }

    fn places() -> Vec<WorkspaceKey> {
        vec![
            WorkspaceKey::new("/work/a").unwrap(),
            WorkspaceKey::new("/work/b").unwrap(),
        ]
    }

    #[tokio::test]
    async fn a_hold_whose_stream_ends_before_it_is_given_back_is_told_as_lost() {
        let (events, close) = hold_stream().await;
        let (lost, mut told) = watch::channel(Vec::new());
        let released = Arc::new(AtomicBool::new(false));
        let kept = tokio::spawn(keep_hold(
            events,
            places(),
            Arc::clone(&released),
            Arc::new(lost),
        ));

        // The daemon stops: the stream ends.
        close.send(()).unwrap();
        kept.await.unwrap();

        assert_eq!(*told.borrow_and_update(), places());
    }

    #[tokio::test]
    async fn a_hold_given_back_by_the_command_is_not_lost_when_its_stream_ends() {
        let (events, close) = hold_stream().await;
        let (lost, told) = watch::channel(Vec::new());
        let released = Arc::new(AtomicBool::new(false));
        let kept = tokio::spawn(keep_hold(
            events,
            places(),
            Arc::clone(&released),
            Arc::new(lost),
        ));

        released.store(true, Ordering::SeqCst);
        close.send(()).unwrap();
        kept.await.unwrap();

        assert!(told.borrow().is_empty());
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
        assert!(reach(dir.path()).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn an_address_where_nothing_listens_has_no_daemon() {
        let dir = tempfile::tempdir().unwrap();
        refused_listen(dir.path()).await;
        assert!(matches!(status(dir.path()).await.unwrap(), Asked::NoDaemon));
        assert!(reach(dir.path()).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn the_answer_of_a_daemon_is_the_dto_it_sent() {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = daemon_in(dir.path(), answering(holding)).await;
        let Asked::Answered(answer) = status(dir.path()).await.unwrap() else {
            panic!("the daemon was not reached");
        };
        let sent = StatusDto::from(&holding().unwrap());
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            serde_json::to_value(&sent).unwrap()
        );
        assert!(reach(dir.path()).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn an_error_of_a_daemon_that_was_reached_is_an_error_and_not_no_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = daemon_in(dir.path(), answering(busy)).await;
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
