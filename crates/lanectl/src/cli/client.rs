//! A command as a client of the daemon's server: where the server listens, and
//! asking it.
//!
//! ```text
//!   status(state dir)
//!     daemon_addr::read ──┬─ no file ───────────────────────────────> Asked::NoDaemon
//!                         ├─ a file that cannot be read (a warning) ──> Asked::NoDaemon
//!                         └─ an address ── GET /status ──┬─ no connection ──────> Asked::NoDaemon
//!                                                        ├─ 2xx: RenderedDto ──> Asked::Answered
//!                                                        ├─ an error answer ───> ClientError::Refused
//!                                                        ├─ 404 (an older daemon has no such path) ──> ClientError::Outdated
//!                                                        └─ anything else ─────> ClientError::Request / Unreadable
//!
//!   reach(state dir)      the same address, and GET /schema ── no daemon ──> None (the command says how to start one)
//!   Daemon::post          one JSON request, one JSON answer (nesting, child, finish, release, heartbeat, unread, stop,
//!                         history, log, log/event, inbox, keep, unkeep, config, disk)
//!   Daemon::open          one JSON request, an answer of server-sent events read one at a time (Events::next)
//!   HttpLanes             the daemon as the Lanes port of `run` and `acquire`:
//!       line     POST /line: notes to the notices; the command's signal ──> POST /stop; the end event
//!                a run that is granted: the stream is kept by a task, which passes on `over_limit`;
//!                when it drops (the daemon restarted), the address file is read again and
//!                POST /run/back every second until held (the stream is kept again) or gone
//!       over_limit  resolves once the stream of the run said `over_limit`
//!       finish   POST /finish, and the run's stream is closed
//!       child, finish: nothing takes the connection (the daemon restarted) ──> the address file is
//!                read again and the request is sent once more to the daemon it names
//!   wait(daemon, request, signals)   POST /wait: notes to stderr; the signal ──> POST /stop; what `wait` shows
//!   clean, worktrees(daemon, .., signals)   POST /clean, /worktrees: the daemon removes; the signal ──>
//!                                    POST /stop (the removal closes by itself); what the command shows
//!   history, log, log_event, inbox, keep, unkeep, config, disk   one POST each: what the command shows
//! ```
//!
//! `Asked::NoDaemon`, like `reach` finding none, stops the command and says
//! how to start a daemon: no command reads the store in its place.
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
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use lanectl::app::ports::{
    Answer, Lanes, LanesError, LineAnswer, LineAsk, Signals, WaitNote, WaitNotices,
};
use lanectl::app::{
    FreeSpaceRequest, HistoryRequest, InboxMode, InboxRequest, KeepRequest, LogRequest,
    UnkeepRequest, Untracked, WatchRequest,
};
use lanectl::domain::guard::Nesting;
use lanectl::domain::ids::{LeaseId, OwnerQuery, ResourceClass};
use lanectl::domain::job::{RunOutcome, Signal};
use lanectl::domain::owner::ProcessIdentity;
use lanectl::domain::queue::{HoldLimit, LinePosition, Overrun};
use lanectl::domain::watch::Seq;
use lanectl::domain::worktree::ProjectName;
use lanectl::infra::daemon_addr;
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::api::{Endpoint, ErrorDto};
use super::args::CleanArgs;
use super::wire::{
    ChildRequest, ChildWire, CleanRequestWire, ConfigRequest, DiskRequestWire, FinishRequest,
    HeartbeatRequest, HistoryRequestWire, InboxRequestWire, Invalid, KeepRequestWire, KeptEvent,
    LineEvent, LineRequest, LogEventRequest, LogRequestWire, NestingRequest, NestingWire,
    ReleaseRequest, RemovalEvent, RenderedDto, RunBackEvent, RunBackRequest, StopRequest,
    UnkeepRequestWire, UnreadDto, UnreadRequest, WaitEvent, WaitRequest, WorktreesRequestWire,
    lease_of, lease_text,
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
    /// The daemon has no such endpoint: it runs a lanectl older than this one.
    #[error(
        "the daemon at {addr} does not know this request: it runs an older lanectl; \
         start it again with `lanectl service install`"
    )]
    Outdated {
        /// Where the daemon listens.
        addr: SocketAddr,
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
pub(super) async fn status(state_dir: &Path) -> Result<Asked<RenderedDto>, ClientError> {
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
    // No endpoint of the server answers 404 itself: only a path the router
    // does not have does, as in a daemon started from an older lanectl.
    if code == reqwest::StatusCode::NOT_FOUND {
        return Err(ClientError::Outdated { addr });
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
        self.post_with(&self.quick, endpoint, body).await
    }

    /// [`Self::post`] with no time limit on the answer, for a request whose
    /// effect the daemon keeps once it has made it: the answer is waited for
    /// however long the store takes, as a stream is.
    async fn post_unhurried<Q: Serialize, A: DeserializeOwned>(
        &self,
        endpoint: Endpoint,
        body: &Q,
    ) -> Result<A, ClientError> {
        self.post_with(&self.streams, endpoint, body).await
    }

    async fn post_with<Q: Serialize, A: DeserializeOwned>(
        &self,
        client: &reqwest::Client,
        endpoint: Endpoint,
        body: &Q,
    ) -> Result<A, ClientError> {
        let addr = self.addr;
        let response = client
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
}

impl HttpLanes {
    /// The port for the daemon `daemon`.
    pub(super) fn new(daemon: Daemon) -> Self {
        Self {
            daemon,
            kept: Mutex::new(Vec::new()),
            overruns: Mutex::new(HashMap::new()),
        }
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

/// `history`, asked of the daemon: what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn history(
    daemon: &Daemon,
    request: &HistoryRequest,
) -> Result<RenderedDto, ClientError> {
    let asked = HistoryRequestWire::from(request);
    daemon.post(Endpoint::History, &asked).await
}

/// `disk`, asked of the daemon: what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn disk(
    daemon: &Daemon,
    request: &FreeSpaceRequest,
) -> Result<RenderedDto, ClientError> {
    let asked = DiskRequestWire::from(request);
    daemon.post(Endpoint::Disk, &asked).await
}

/// `log`, asked of the daemon: what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn log(daemon: &Daemon, request: &LogRequest) -> Result<RenderedDto, ClientError> {
    let asked = LogRequestWire::from(request);
    daemon.post(Endpoint::Log, &asked).await
}

/// `log --watch-seq`, asked of the daemon: what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn log_event(daemon: &Daemon, seq: Seq) -> Result<RenderedDto, ClientError> {
    let asked = LogEventRequest { seq: seq.get() };
    daemon.post(Endpoint::LogEvent, &asked).await
}

/// `inbox`, asked of the daemon: what the command shows. A call that takes
/// the notes waits for the answer with no time limit: the daemon marks them
/// read when it takes them, so a call that gave up after that would lose them.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn inbox(
    daemon: &Daemon,
    request: &InboxRequest,
) -> Result<RenderedDto, ClientError> {
    let asked = InboxRequestWire::from(request);
    if takes_notes(request) {
        daemon.post_unhurried(Endpoint::Inbox, &asked).await
    } else {
        daemon.post(Endpoint::Inbox, &asked).await
    }
}

/// Whether `request` marks the notes it lists read.
fn takes_notes(request: &InboxRequest) -> bool {
    matches!(request.mode, InboxMode::Take)
}

/// `keep`, asked of the daemon: what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn keep(
    daemon: &Daemon,
    request: &KeepRequest,
) -> Result<RenderedDto, ClientError> {
    let asked = KeepRequestWire::from(request);
    daemon.post(Endpoint::Keep, &asked).await
}

/// `unkeep`, asked of the daemon: what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn unkeep(
    daemon: &Daemon,
    request: &UnkeepRequest,
) -> Result<RenderedDto, ClientError> {
    let asked = UnkeepRequestWire::from(request);
    daemon.post(Endpoint::Unkeep, &asked).await
}

/// `config show --daemon`, asked of the daemon: what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails or answers with an error.
pub(super) async fn config(daemon: &Daemon, origin: bool) -> Result<RenderedDto, ClientError> {
    daemon
        .post(Endpoint::Config, &ConfigRequest { origin })
        .await
}

/// `clean`, run by the daemon: the first signal of `signals` passed to it
/// (the cleaning closes by itself), and what the command shows.
///
/// # Errors
///
/// [`ClientError`] when the daemon fails, answers with an error, or stopped
/// before the cleaning was done.
pub(super) async fn clean(
    daemon: &Daemon,
    args: &CleanArgs,
    signals: &impl Signals,
) -> Result<RenderedDto, ClientError> {
    let call = new_call();
    let asked = CleanRequestWire {
        call: call.clone(),
        dry_run: args.dry_run,
        survey: args.survey,
        sizes: args.sizes,
        critical: args.critical,
    };
    removal(daemon, Endpoint::Clean, &call, &asked, signals).await
}

/// `worktrees`, run by the daemon, as [`clean`] is.
///
/// # Errors
///
/// [`ClientError`] as for [`clean`].
pub(super) async fn worktrees(
    daemon: &Daemon,
    project: Option<&ProjectName>,
    dry_run: bool,
    signals: &impl Signals,
) -> Result<RenderedDto, ClientError> {
    let call = new_call();
    let asked = WorktreesRequestWire::of(call.clone(), project, dry_run);
    removal(daemon, Endpoint::Worktrees, &call, &asked, signals).await
}

/// Reads the stream of a removal of `call` until its end; the first signal is
/// told to the daemon.
async fn removal<Q: Serialize>(
    daemon: &Daemon,
    endpoint: Endpoint,
    call: &str,
    request: &Q,
    signals: &impl Signals,
) -> Result<RenderedDto, ClientError> {
    let addr = daemon.addr;
    let mut events = daemon.open(endpoint, request).await?;
    let mut stopped = false;
    loop {
        let event = tokio::select! {
            biased;
            signal = signals.next(), if !stopped => {
                stopped = true;
                daemon.stop(call, signal).await;
                continue;
            }
            event = events.must::<RemovalEvent>() => event?,
        };
        return match event {
            RemovalEvent::Ended { shown } => Ok(shown),
            RemovalEvent::Failed { error } => Err(ClientError::Failed { addr, error }),
        };
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use lanectl::app::ports::StoreError;
    use lanectl::app::{StatusError, StatusReport};

    use super::super::api::ErrorKindDto;
    use super::super::exit::CliOutcome;
    use super::super::server_tests::{answering, daemon_in, refused_listen};
    use super::*;
    use crate::cli::testkit;

    fn holding() -> Result<StatusReport, StatusError> {
        let (_, lease) = testkit::granted();
        Ok(testkit::status_holding(lease))
    }

    fn failing() -> Result<StatusReport, StatusError> {
        Err(StatusError::Store(StoreError::Write(Box::new(
            io::Error::other("disk full"),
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
    async fn the_answer_of_a_daemon_is_what_it_rendered() {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = daemon_in(dir.path(), answering(holding)).await;
        let Asked::Answered(answer) = status(dir.path()).await.unwrap() else {
            panic!("the daemon was not reached");
        };
        let sent = RenderedDto::of(CliOutcome::status(holding().unwrap())).unwrap();
        assert_eq!(answer, sent);
        assert!(reach(dir.path()).await.unwrap().is_some());
    }

    /// A daemon that answers every request with the same rendered answer, but
    /// only after `after`.
    async fn slow_daemon(after: Duration) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().fallback(move || async move {
            tokio::time::sleep(after).await;
            axum::Json(serde_json::json!({
                "json": "taken", "code": 0
            }))
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
        addr
    }

    #[tokio::test]
    async fn an_inbox_that_takes_its_notes_waits_for_the_answer_past_the_quick_limit() {
        let addr = slow_daemon(Duration::from_millis(400)).await;
        // The quick client gives up long before the daemon answers.
        let daemon = Daemon {
            state_dir: PathBuf::from("/nowhere"),
            addr,
            quick: http(addr, Some(Duration::from_millis(100))).unwrap(),
            streams: http(addr, None).unwrap(),
        };
        let owner = OwnerQuery::new("a").unwrap();
        let ask = |mode| InboxRequest {
            owner: owner.clone(),
            mode,
        };

        let taken = inbox(&daemon, &ask(InboxMode::Take)).await.unwrap();
        assert_eq!(taken.json.as_deref(), Some("taken"));

        // A peek marks nothing, so it keeps the quick limit.
        let peeked = inbox(&daemon, &ask(InboxMode::Peek)).await;
        assert!(
            matches!(&peeked, Err(ClientError::Request { source, .. }) if source.is_timeout()),
            "{peeked:?}"
        );
    }

    #[tokio::test]
    async fn an_error_of_a_daemon_that_was_reached_is_an_error_and_not_no_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = daemon_in(dir.path(), answering(failing)).await;
        let error = status(dir.path()).await.unwrap_err();
        let ClientError::Refused { code, error, .. } = &error else {
            panic!("{error:?}");
        };
        assert_eq!(*code, 500);
        assert_eq!(error.kind, ErrorKindDto::Store);
        assert_eq!(
            error.error,
            [
                "the store failed",
                "the store could not write its files",
                "disk full"
            ]
        );
    }
}
