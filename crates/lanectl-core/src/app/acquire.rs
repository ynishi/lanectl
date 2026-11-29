//! `acquire`: take a slot for work the caller runs itself, and give back the id
//! of the lease that holds it.
//!
//! The path is `run`'s: reclaim, queue the job, ask for the slot. Only the
//! waiting differs.
//!
//! ```text
//!   acquire ─ locate the workspace, resolve the class
//!           ─ decide who holds the slot:  --pid  ─ identify(pid) ──> that process
//!                                         --ttl  ─ heartbeats alone, due within the ttl
//!           ─ no waiting:  one write: reclaim ─> enqueue ─> try_grant
//!                              Granted ──> AcquireReport::Granted
//!                              Waiting, outlook Never ──> cancel(Unservable) in the same write ──> AcquireReport::Unservable
//!                              Waiting, outlook MayEnd ─> cancel(NoWait) in the same write ──> AcquireReport::Busy
//!           ─ waiting:     as `run` (see `waiting`; says why it waits) ──> Granted | Cancelled | Unservable | WaiterGone
//! ```
//!
//! # Invariants
//!
//! - A call whose wait cannot end by waiting is [`AcquireReport::Unservable`]
//!   whether it waits or not; [`AcquireReport::Busy`] is only a slot that is
//!   not free now.
//! - `acquire(request)` is `acquire_with(request, &Silent)`.
//! - Whether the call waits is `Patience`, not an `Option` of a deadline: a
//!   call that does not wait and a wait that has no deadline are two different
//!   things, and an unlimited wait is `Until(Deadline::Never)`.
//! - Every call queues a new job and, when it is granted, makes a new lease.
//!   Two calls with one owner name hold two leases; the lease id, not the name,
//!   is how the slot is given back.
//! - The process that holds a granted slot is the one `--pid` names, and a
//!   process that cannot be identified is refused before anything is written.
//!   While the call waits, the job's owner is lanectl's own process, so a wait
//!   goes on when the named process dies; the lease it then gets expires at the
//!   next reclaim.
//! - A slot that is given with `--ttl` is held under exactly that heartbeat
//!   limit, not the default one.
//! - A call that does not wait leaves the record of its job being queued and
//!   cancelled, so a refusal is visible in the events.

use std::path::PathBuf;

use super::context::App;
use super::error::AcquireError;
use super::ports::{
    Clock, IdSource, ProcessTable, Signals, Silent, Store, WaitNotices, WorkspaceInspector,
};
use super::report::AcquireReport;
use super::waiting::{Entered, Entry, Waited, wait_limit};
use crate::domain::ids::{OwnerName, RecipeName, ResourceClass};
use crate::domain::job::{JobSpec, Priority, Work};
use crate::domain::lease::LeaseTerms;
use crate::domain::owner::{Evidence, Owner};
use crate::domain::queue::{Deadline, WaitLimit};
use crate::domain::time::Span;

/// What shows that the holder of the slot is alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquireHolder {
    /// This process; the slot is held while it exists.
    Process {
        /// The process id.
        pid: u32,
    },
    /// Nothing to look at: the holder calls `heartbeat` within `ttl`.
    Heartbeat {
        /// How long the heartbeat may stay silent.
        ttl: Span,
    },
}

/// Whether `acquire` waits for a slot that is not free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitMode {
    /// Refuse at once.
    No,
    /// Wait until a slot is free or the time is up.
    Wait {
        /// How long to wait, or [`WaitLimit::Unlimited`] to never give up
        /// because of time; the setting's default when `None`.
        timeout: Option<WaitLimit>,
    },
}

/// What a call does when no slot is free: it does not wait, or it waits until
/// a deadline (which may be none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Patience {
    NoWait,
    Until(Deadline),
}

/// What `acquire` is asked to do.
#[derive(Debug, Clone)]
pub struct AcquireRequest {
    /// The name the slot is asked for under.
    pub owner: OwnerName,
    /// A short description of the work, for people reading the status.
    pub what: String,
    /// The workspace directory; the current one when `None`.
    pub workspace: Option<PathBuf>,
    /// Recipes named by the caller; when none, the detected ones apply.
    pub recipes: Vec<RecipeName>,
    /// The class of slot, overriding the recipes'.
    pub class: Option<ResourceClass>,
    /// The priority; the setting's default when `None`.
    pub priority: Option<Priority>,
    /// What keeps the slot held.
    pub holder: AcquireHolder,
    /// Whether to wait.
    pub wait: WaitMode,
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    I: IdSource,
    P: ProcessTable,
    G: Signals,
    W: WorkspaceInspector,
{
    /// Takes a slot for work the caller runs itself, saying nothing while it
    /// waits. [`acquire_with`](Self::acquire_with) with [`Silent`].
    ///
    /// # Errors
    ///
    /// As [`acquire_with`](Self::acquire_with).
    pub async fn acquire(&self, request: AcquireRequest) -> Result<AcquireReport, AcquireError> {
        self.acquire_with(request, &Silent).await
    }

    /// Takes a slot for work the caller runs itself; says to `notices` why it
    /// waits.
    ///
    /// # Errors
    ///
    /// [`AcquireError`] when the workspace or recipes are wrong, when the
    /// process named by `--pid` cannot be identified, or when the store fails.
    pub async fn acquire_with(
        &self,
        request: AcquireRequest,
        notices: &dyn WaitNotices,
    ) -> Result<AcquireReport, AcquireError> {
        let patience = self.patience(request.wait);
        let (holder, terms) = self.holder_of(&request.owner, request.holder).await?;
        let located = self
            .ports
            .workspaces
            .locate(request.workspace.as_deref(), self.settings.recipes())
            .await?;
        let resolved = self.settings.recipes().resolve(
            &request.recipes,
            &located.detected,
            request.class,
            self.settings.default_class(),
        )?;
        let own = self.own_process().await;
        let waiting_owner = Owner::new(request.owner, own.evidence());
        let work = Work::Manual { what: request.what };
        let priority = request.priority.unwrap_or(self.settings.default_priority());
        let entry = Entry {
            spec: JobSpec::new(waiting_owner, work, located.key, resolved.class, priority),
            holder,
            terms,
            job_id: self.ports.ids.job_id(),
            lease_id: self.ports.ids.lease_id(),
        };
        match patience {
            Patience::NoWait => self.acquire_without_waiting(&entry).await,
            Patience::Until(deadline) => {
                let first = self.enter_line(&entry, notices).await?;
                let waited = self.wait_in_line(&entry, first, deadline, notices).await?;
                Ok(match waited {
                    Waited::Granted(lease) => AcquireReport::Granted { lease: lease.id() },
                    Waited::Cancelled { end, last } => AcquireReport::Cancelled { end, last },
                    Waited::Unservable(position) => AcquireReport::Unservable(position),
                    Waited::Gone(gone) => AcquireReport::WaiterGone(gone),
                })
            }
        }
    }

    /// What the call does when no slot is free, with the deadline of a wait made
    /// from the clock now.
    fn patience(&self, wait: WaitMode) -> Patience {
        let setting = self.settings.timing().wait_timeout();
        let WaitMode::Wait { timeout } = wait else {
            return Patience::NoWait;
        };
        Patience::Until(wait_limit(timeout, setting).deadline(self.ports.clock.now()))
    }

    async fn acquire_without_waiting(&self, entry: &Entry) -> Result<AcquireReport, AcquireError> {
        Ok(match self.enter_or_refuse(entry).await? {
            Entered::Granted(lease) => AcquireReport::Granted { lease: lease.id() },
            Entered::Refused { ahead, reason } => AcquireReport::Busy { ahead, reason },
            Entered::Unservable(position) => AcquireReport::Unservable(position),
        })
    }

    /// Who holds the slot, and under what terms.
    async fn holder_of(
        &self,
        name: &OwnerName,
        holder: AcquireHolder,
    ) -> Result<(Owner, LeaseTerms), AcquireError> {
        match holder {
            AcquireHolder::Process { pid } => {
                let identity = self.ports.processes.identify(pid).await?;
                let terms = LeaseTerms::new(self.settings.timing().heartbeat_within());
                Ok((Owner::new(name.clone(), Evidence::process(identity)), terms))
            }
            AcquireHolder::Heartbeat { ttl } => Ok((
                Owner::new(name.clone(), Evidence::HeartbeatOnly),
                LeaseTerms::new(ttl),
            )),
        }
    }
}
