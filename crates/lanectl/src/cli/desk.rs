//! What the daemon's server asks the daemon's `App`: one method for each use
//! case an endpoint calls, so the server holds the `App` as a trait object and
//! does not carry its eleven type parameters.
//!
//! ```text
//!   server handler ──> Desk::<method> ──> App::<use case>   (the daemon's App, on its FileStore)
//! ```
//!
//! # Invariants
//!
//! - A method calls one use case and returns its answer; nothing is decided
//!   here.
//! - The signal that stops a wait, a cleaning or a removal of worktrees of a
//!   client is the client's, carried by a [`CallStop`]: `POST /stop` sets it,
//!   and a connection that closes sets it to a hang-up.

use std::future::Future;
use std::pin::Pin;

use lanectl::app::ports::{
    Clock, IdSource, LineAnswer, LineAsk, Probe, ProcessTable, Runner, Signals, Store, StoreError,
    WaitNotices, WorkspaceInspector, Worktrees,
};
use lanectl::app::space::{FoundCache, GitFacts, Remove, SpaceIds, Walker};
use lanectl::app::{
    App, CleanCancel, CleanError, CleanReport, CleanRequest, CleanRun, FreeSpaceError,
    FreeSpaceReport, FreeSpaceRequest, HeartbeatError, HistoryError, HistoryReport, HistoryRequest,
    InboxError, InboxReport, InboxRequest, KeepError, KeepRequest, KeptRun, LogError, LogReport,
    LogRequest, ReleaseError, UnkeepError, UnkeepReport, UnkeepRequest, Untracked, WatchError,
    WatchReport, WatchRequest, WorktreeError, WorktreeReport, WorktreeRequest,
};
use lanectl::domain::cleanup::Declaration;
use lanectl::domain::guard::Nesting;
use lanectl::domain::history::WatchLine;
use lanectl::domain::ids::{LeaseId, OwnerQuery, ResourceClass};
use lanectl::domain::job::{RunOutcome, Signal};
use lanectl::domain::owner::ProcessIdentity;
use lanectl::domain::queue::{HeartbeatDecision, HoldLimit, ReleaseDecision};
use lanectl::domain::space::Pressure;
use lanectl::domain::time::{Span, Timestamp};
use lanectl::domain::watch::Seq;
use tokio::sync::watch;

/// A future a method of the desk returns.
pub(super) type Reply<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The signal of one call of a client: none until `POST /stop` or a closed
/// connection sets one.
#[derive(Debug, Clone)]
pub(super) struct CallStop(watch::Receiver<Option<Signal>>);

impl CallStop {
    /// A stop, and the sender that sets its signal.
    pub(super) fn new() -> (watch::Sender<Option<Signal>>, Self) {
        let (sender, receiver) = watch::channel(None);
        (sender, Self(receiver))
    }
}

impl Signals for CallStop {
    async fn next(&self) -> Signal {
        let mut receiver = self.0.clone();
        match receiver.wait_for(Option::is_some).await {
            Ok(seen) => {
                let signal: Option<Signal> = *seen;
                signal.unwrap_or(Signal::Hangup)
            }
            // The call is over and nobody can set its signal any more: it is
            // taken as the client having hung up.
            Err(_) => Signal::Hangup,
        }
    }
}

/// The use cases the daemon's server calls.
pub(super) trait Desk: Send + Sync {
    /// Whether `own` is inside the slot of a lease of class `wanted`.
    fn nesting<'a>(
        &'a self,
        own: Option<ProcessIdentity>,
        wanted: &'a ResourceClass,
    ) -> Reply<'a, Result<Nesting, StoreError>>;

    /// A place in the line, and the wait there.
    fn line<'a>(
        &'a self,
        ask: LineAsk,
        notices: &'a dyn WaitNotices,
        stop: &'a CallStop,
    ) -> Reply<'a, Result<LineAnswer, StoreError>>;

    /// The child of a run joins the holder of its lease.
    fn attach(&self, lease: LeaseId, child: ProcessIdentity) -> Reply<'_, Option<Untracked>>;

    /// The end of a run.
    fn finish(&self, lease: LeaseId, outcome: RunOutcome) -> Reply<'_, ()>;

    /// The grant of a run's lease on the steady clock; `None` when the lease
    /// is not active.
    fn run_granted(&self, lease: LeaseId) -> Reply<'_, Result<Option<Timestamp>, StoreError>>;

    /// A run that is connected keeps its lease, unless it is past `limit`,
    /// counted on the steady clock from `granted`.
    fn keep_run(
        &self,
        lease: LeaseId,
        limit: HoldLimit,
        granted: Option<Timestamp>,
    ) -> Reply<'_, Result<KeptRun, StoreError>>;

    /// A run whose connection closed loses its lease.
    fn lose_run(&self, lease: LeaseId) -> Reply<'_, Result<bool, StoreError>>;

    /// The active leases of runs.
    fn run_leases(&self) -> Reply<'_, Result<Vec<LeaseId>, StoreError>>;

    /// A manual lease given back.
    fn release(
        &self,
        lease: LeaseId,
        result: Option<String>,
    ) -> Reply<'_, Result<ReleaseDecision, ReleaseError>>;

    /// A heartbeat of a lease.
    fn heartbeat(&self, lease: LeaseId) -> Reply<'_, Result<HeartbeatDecision, HeartbeatError>>;

    /// Following jobs until they end.
    fn wait<'a>(
        &'a self,
        request: WatchRequest,
        notices: &'a dyn WaitNotices,
        stop: &'a CallStop,
    ) -> Reply<'a, Result<WatchReport, WatchError>>;

    /// How many notes `owner` has not read.
    fn unread<'a>(&'a self, owner: &'a OwnerQuery) -> Reply<'a, Result<u64, InboxError>>;

    /// The jobs `history` shows.
    fn history(&self, request: HistoryRequest) -> Reply<'_, Result<HistoryReport, HistoryError>>;

    /// The series of the free space `disk` shows.
    fn free_space(
        &self,
        request: FreeSpaceRequest,
    ) -> Reply<'_, Result<FreeSpaceReport, FreeSpaceError>>;

    /// The events `log` shows.
    fn log(&self, request: LogRequest) -> Reply<'_, Result<LogReport, LogError>>;

    /// The one event of the daemon at `seq`.
    fn log_event(&self, seq: Seq) -> Reply<'_, Result<Option<WatchLine>, LogError>>;

    /// The notes of an owner.
    fn inbox(&self, request: InboxRequest) -> Reply<'_, Result<InboxReport, InboxError>>;

    /// A keep declared.
    fn keep(&self, request: KeepRequest) -> Reply<'_, Result<Declaration, KeepError>>;

    /// A keep taken back.
    fn unkeep(&self, request: UnkeepRequest) -> Reply<'_, Result<UnkeepReport, UnkeepError>>;

    /// A reclaim of space (or its dry run, or a survey) at `pressure`,
    /// cancelled when `cancel` is raised.
    fn clean(
        &self,
        run: CleanRun,
        pressure: Pressure,
        cancel: CleanCancel,
    ) -> Reply<'_, Result<CleanReport, CleanError>>;

    /// The removal of the worktrees no longer used.
    fn worktrees(
        &self,
        request: WorktreeRequest,
    ) -> Reply<'_, Result<WorktreeReport, WorktreeError>>;

    /// How often a connected run's lease is renewed.
    fn heartbeat_interval(&self) -> Span;
}

impl<S, C, I, P, R, G, W, H, L, K, T> Desk for App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    I: IdSource + SpaceIds,
    P: ProcessTable,
    R: Runner,
    G: Signals,
    W: WorkspaceInspector,
    H: Probe,
    L: Walker + FoundCache + GitFacts + Remove,
    T: Worktrees,
    Self: Send + Sync,
{
    fn nesting<'a>(
        &'a self,
        own: Option<ProcessIdentity>,
        wanted: &'a ResourceClass,
    ) -> Reply<'a, Result<Nesting, StoreError>> {
        Box::pin(self.nesting_for(own, wanted))
    }

    fn line<'a>(
        &'a self,
        ask: LineAsk,
        notices: &'a dyn WaitNotices,
        stop: &'a CallStop,
    ) -> Reply<'a, Result<LineAnswer, StoreError>> {
        Box::pin(self.line_for(ask, notices, stop))
    }

    fn attach(&self, lease: LeaseId, child: ProcessIdentity) -> Reply<'_, Option<Untracked>> {
        Box::pin(self.attach_for(lease, child))
    }

    fn finish(&self, lease: LeaseId, outcome: RunOutcome) -> Reply<'_, ()> {
        Box::pin(self.finish_for(lease, outcome))
    }

    fn run_granted(&self, lease: LeaseId) -> Reply<'_, Result<Option<Timestamp>, StoreError>> {
        Box::pin(App::run_granted(self, lease))
    }

    fn keep_run(
        &self,
        lease: LeaseId,
        limit: HoldLimit,
        granted: Option<Timestamp>,
    ) -> Reply<'_, Result<KeptRun, StoreError>> {
        Box::pin(App::keep_run(self, lease, limit, granted))
    }

    fn lose_run(&self, lease: LeaseId) -> Reply<'_, Result<bool, StoreError>> {
        Box::pin(App::lose_run(self, lease))
    }

    fn run_leases(&self) -> Reply<'_, Result<Vec<LeaseId>, StoreError>> {
        Box::pin(App::run_leases(self))
    }

    fn release(
        &self,
        lease: LeaseId,
        result: Option<String>,
    ) -> Reply<'_, Result<ReleaseDecision, ReleaseError>> {
        Box::pin(App::release(self, lease, result))
    }

    fn heartbeat(&self, lease: LeaseId) -> Reply<'_, Result<HeartbeatDecision, HeartbeatError>> {
        Box::pin(App::heartbeat(self, lease))
    }

    fn wait<'a>(
        &'a self,
        request: WatchRequest,
        notices: &'a dyn WaitNotices,
        stop: &'a CallStop,
    ) -> Reply<'a, Result<WatchReport, WatchError>> {
        Box::pin(self.wait_until(request, notices, stop))
    }

    fn unread<'a>(&'a self, owner: &'a OwnerQuery) -> Reply<'a, Result<u64, InboxError>> {
        Box::pin(App::unread(self, owner))
    }

    fn history(&self, request: HistoryRequest) -> Reply<'_, Result<HistoryReport, HistoryError>> {
        Box::pin(App::history(self, request))
    }

    fn free_space(
        &self,
        request: FreeSpaceRequest,
    ) -> Reply<'_, Result<FreeSpaceReport, FreeSpaceError>> {
        Box::pin(App::free_space(self, request))
    }

    fn log(&self, request: LogRequest) -> Reply<'_, Result<LogReport, LogError>> {
        Box::pin(App::log(self, request))
    }

    fn log_event(&self, seq: Seq) -> Reply<'_, Result<Option<WatchLine>, LogError>> {
        Box::pin(self.log_watch_event(seq))
    }

    fn inbox(&self, request: InboxRequest) -> Reply<'_, Result<InboxReport, InboxError>> {
        Box::pin(App::inbox(self, request))
    }

    fn keep(&self, request: KeepRequest) -> Reply<'_, Result<Declaration, KeepError>> {
        Box::pin(App::keep(self, request))
    }

    fn unkeep(&self, request: UnkeepRequest) -> Reply<'_, Result<UnkeepReport, UnkeepError>> {
        Box::pin(App::unkeep(self, request))
    }

    fn clean(
        &self,
        run: CleanRun,
        pressure: Pressure,
        cancel: CleanCancel,
    ) -> Reply<'_, Result<CleanReport, CleanError>> {
        Box::pin(App::clean(
            self,
            CleanRequest {
                run,
                pressure,
                cancel,
            },
        ))
    }

    fn worktrees(
        &self,
        request: WorktreeRequest,
    ) -> Reply<'_, Result<WorktreeReport, WorktreeError>> {
        Box::pin(self.remove_worktrees(request))
    }

    fn heartbeat_interval(&self) -> Span {
        self.settings().timing().heartbeat_interval()
    }
}
