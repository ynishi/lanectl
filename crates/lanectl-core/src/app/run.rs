//! `run`: take a slot, run a command in it, give the slot back, and record each
//! step, in one call.
//!
//! ```text
//!   run ─ locate the workspace, resolve the recipes (class, environment)
//!       ─ read this process, and whether it is inside the slot of another ── (see `nested`)
//!             │ Inside ──> run the command there, no job, no record ──> RunReport::Ran(exit)
//!             │ Unknown ─> say so, go on as Outside
//!             ▼ Outside
//!       ─ build the job and the lease it will hold
//!       ─ enter the line ──────────────────────── (see `waiting`; says why it waits to the notices)
//!             │ Granted     │ Cancelled / Unservable / Gone ──> RunReport::Cancelled / Unservable / WaiterGone
//!             ▼
//!       ─ run the child, record it, watch it ──── (see `run_child`)
//!             ▼
//!       ─ RunReport::Ran(exit)    the child's own result, whatever the record says
//!       ─ RunReport::OverLimit    the daemon said the slot was held past its limit; the child was stopped
//! ```
//!
//! When the `App` is a client of the daemon ([`App::through`]), whether the
//! call is nested, the place in the line and the record of the child are asked
//! of the daemon ([`Lanes`](super::ports::Lanes)); the child is started and
//! watched here all the same. The slot is kept by the call staying connected
//! to the daemon, so the call renews nothing.
//!
//! # Invariants
//!
//! - The deadline of the wait is made when the line is entered (by the daemon
//!   for a client), from the limit the call was given. A call that is asked to
//!   wait without a limit has no deadline: it waits until it has a slot, a
//!   signal comes, no slot can come by waiting, or its place in the line is
//!   removed.
//! - Whether the call is inside the slot of another is read once, before the
//!   job is made, and only through [`Nesting::of`]; `run` matches on the
//!   answer and decides nothing from the process table or the queue itself.
//! - `run(request)` is `run_with(request, &Silent)`: the same call that says
//!   nothing, so what it returns and records is what it always was.
//! - The holder of the lease is the job's own owner: this process, or a
//!   heartbeat alone when the process cannot be read. The child is added to the
//!   holder's evidence once it exists, so the slot stays held while the child
//!   lives even if this process is killed.
//! - The limit of how long the slot is held is the call's own
//!   (`max_hold`), else the setting of its class, and goes with the place in
//!   the line; whether it has passed is the daemon's to say.
//! - `Err` is only a failure of lanectl before a child exists (see
//!   [`RunError`]); once the child runs, what happens to the record never
//!   changes the report of what happened to the command.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::context::App;
use super::error::RunError;
use super::ports::{
    Clock, IdSource, LineAnswer, LineAsk, LineWait, ProcessTable, Runner, Signals, Silent, Store,
    WaitNote, WaitNotices, WorkspaceInspector, WorkspaceLocation,
};
use super::report::{RunReport, WaitEnd};
use super::waiting::wait_limit;
use crate::domain::guard::Nesting;
use crate::domain::ids::{EnvName, OwnerName, RecipeName, ResourceClass};
use crate::domain::job::{CommandLine, JobSpec, Priority, Work};
use crate::domain::lease::LeaseTerms;
use crate::domain::owner::Owner;
use crate::domain::queue::{HoldLimit, LinePosition, WaitLimit};

/// What `run` is asked to do.
#[derive(Debug, Clone)]
pub struct RunRequest {
    /// The command and its arguments.
    pub command: CommandLine,
    /// The name the job is asked for under.
    pub owner: OwnerName,
    /// The workspace directory; the current one when `None`.
    pub workspace: Option<PathBuf>,
    /// Recipes named by the caller; when none, the detected ones apply.
    pub recipes: Vec<RecipeName>,
    /// The class of slot, overriding the recipes'.
    pub class: Option<ResourceClass>,
    /// The priority; the setting's default when `None`.
    pub priority: Option<Priority>,
    /// How long to wait for a slot, or [`WaitLimit::Unlimited`] to never give
    /// up because of time; the setting's default when `None`.
    pub wait_timeout: Option<WaitLimit>,
    /// How long the slot may be held, or [`HoldLimit::Unlimited`] for as long
    /// as the command runs; `max_hold.<class>` when `None`.
    pub max_hold: Option<HoldLimit>,
}

/// What it takes to start the command once the slot is held.
#[derive(Debug)]
pub(super) struct Launch {
    pub(super) command: CommandLine,
    pub(super) location: WorkspaceLocation,
    pub(super) env: BTreeMap<EnvName, String>,
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    I: IdSource,
    P: ProcessTable,
    R: Runner,
    G: Signals,
    W: WorkspaceInspector,
{
    /// Takes a slot, runs the command in it and gives the slot back, saying
    /// nothing while it waits. [`run_with`](Self::run_with) with
    /// [`Silent`].
    ///
    /// # Errors
    ///
    /// As [`run_with`](Self::run_with).
    pub async fn run(&self, request: RunRequest) -> Result<RunReport, RunError> {
        self.run_with(request, &Silent).await
    }

    /// Takes a slot, runs the command in it and gives the slot back; says to
    /// `notices` why it waits, and when it runs inside the slot of another
    /// instead of taking one.
    ///
    /// # Errors
    ///
    /// [`RunError`] for a failure of lanectl before the command started, or
    /// when the end of the command could not be learned.
    pub async fn run_with(
        &self,
        request: RunRequest,
        notices: &dyn WaitNotices,
    ) -> Result<RunReport, RunError> {
        let timing = *self.settings.timing();
        let limit = wait_limit(request.wait_timeout, timing.wait_timeout());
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
        let nesting = match &self.lanes {
            Some(lanes) => lanes.nesting(own.identity(), &resolved.class).await?,
            None => self.nesting(own, &resolved.class).await?,
        };
        match nesting {
            Nesting::Inside { lease, holder } => {
                notices.say(&WaitNote::Nested { lease, holder });
                let launch = Launch {
                    command: request.command,
                    location: located.location,
                    env: resolved.env,
                };
                return self.run_nested(&launch).await;
            }
            Nesting::Unknown(why) => {
                tracing::warn!(
                    ?why,
                    "it is not known whether this run is inside a slot; it takes a place in the line"
                );
                notices.say(&WaitNote::NestingUnknown(why));
            }
            Nesting::Outside => {}
        }
        let owner = Owner::new(request.owner, own.evidence());
        let priority = request.priority.unwrap_or(self.settings.default_priority());
        let hold = request
            .max_hold
            .unwrap_or_else(|| self.settings.max_hold(&resolved.class));
        let ask = LineAsk {
            spec: JobSpec::new(
                owner.clone(),
                Work::Command(request.command.clone()),
                located.key,
                resolved.class,
                priority,
            ),
            holder: owner,
            terms: LeaseTerms::new(timing.heartbeat_within()),
            job: self.ports.ids.job_id(),
            lease: self.ports.ids.lease_id(),
            wait: LineWait::Until(limit),
            hold,
        };
        let launch = Launch {
            command: request.command,
            location: located.location,
            env: resolved.env,
        };
        match self.take_line(ask, notices).await? {
            LineAnswer::Granted(lease) => self.run_in_slot(lease, &launch, own).await,
            LineAnswer::Cancelled { end, last } => Ok(RunReport::Cancelled { end, last }),
            LineAnswer::Unservable(position) => Ok(RunReport::Unservable(position)),
            LineAnswer::Gone(gone) => Ok(RunReport::WaiterGone(gone)),
            // Only a call that does not wait is refused, and a run waits; a
            // refusal is taken as a wait whose time was over at once.
            LineAnswer::Refused { ahead, reason } => Ok(RunReport::Cancelled {
                end: WaitEnd::Timeout,
                last: LinePosition::new(ahead, reason),
            }),
        }
    }
}
