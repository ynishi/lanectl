//! `run`: take a slot, run a command in it, give the slot back, and record each
//! step, in one call.
//!
//! ```text
//!   run ─ locate the workspace, resolve the recipes (class, environment)
//!       ─ read this process, build the job and the lease it will hold
//!       ─ enter the line ──────────────────────── (see `waiting`)
//!             │ Granted                  │ Cancelled / Gone ──> RunReport::Cancelled / WaiterGone
//!             ▼
//!       ─ run the child, record it, watch it ──── (see `run_child`)
//!             ▼
//!       ─ RunReport::Ran(exit)    the child's own result, whatever the record says
//! ```
//!
//! # Invariants
//!
//! - The deadline of the wait is made from the clock's reading at the start of
//!   the call, so the time spent locating the workspace counts.
//! - The holder of the lease is the job's own owner: this process, or a
//!   heartbeat alone when the process cannot be read. The child is added to the
//!   holder's evidence once it exists, so the slot stays held while the child
//!   lives even if this process is killed.
//! - `Err` is only a failure of lanectl before a child exists (see
//!   [`RunError`]); once the child runs, what happens to the record never
//!   changes the report of what happened to the command.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::context::App;
use super::error::RunError;
use super::ports::{
    Clock, IdSource, ProcessTable, Runner, Signals, Store, WorkspaceInspector, WorkspaceLocation,
};
use super::report::RunReport;
use super::waiting::{Entry, Waited};
use crate::domain::ids::{EnvName, OwnerName, RecipeName, ResourceClass};
use crate::domain::job::{CommandLine, JobSpec, Priority, Work};
use crate::domain::lease::LeaseTerms;
use crate::domain::owner::Owner;
use crate::domain::time::Span;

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
    /// How long to wait for a slot; the setting's default when `None`.
    pub wait_timeout: Option<Span>,
}

/// What it takes to start the command once the slot is held.
#[derive(Debug)]
pub(super) struct Launch {
    pub(super) command: CommandLine,
    pub(super) location: WorkspaceLocation,
    pub(super) env: BTreeMap<EnvName, String>,
}

impl<S, C, I, P, R, G, W, H, L, K> App<S, C, I, P, R, G, W, H, L, K>
where
    S: Store,
    C: Clock,
    I: IdSource,
    P: ProcessTable,
    R: Runner,
    G: Signals,
    W: WorkspaceInspector,
{
    /// Takes a slot, runs the command in it and gives the slot back.
    ///
    /// # Errors
    ///
    /// [`RunError`] for a failure of lanectl before the command started, or
    /// when the end of the command could not be learned.
    pub async fn run(&self, request: RunRequest) -> Result<RunReport, RunError> {
        let timing = *self.settings.timing();
        let deadline = self
            .ports
            .clock
            .now()
            .saturating_add(request.wait_timeout.unwrap_or(timing.wait_timeout()));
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
        let owner = Owner::new(request.owner, own.evidence());
        let priority = request.priority.unwrap_or(self.settings.default_priority());
        let entry = Entry {
            spec: JobSpec::new(
                owner.clone(),
                Work::Command(request.command.clone()),
                located.key,
                resolved.class,
                priority,
            ),
            holder: owner,
            terms: LeaseTerms::new(timing.heartbeat_within()),
            job_id: self.ports.ids.job_id(),
            lease_id: self.ports.ids.lease_id(),
        };
        let launch = Launch {
            command: request.command,
            location: located.location,
            env: resolved.env,
        };
        let first = self.enter_line(&entry).await?;
        match self.wait_in_line(&entry, first, deadline).await? {
            Waited::Granted(lease) => self.run_in_slot(lease.id(), &launch, own).await,
            Waited::Cancelled(end) => Ok(RunReport::Cancelled(end)),
            Waited::Gone(gone) => Ok(RunReport::WaiterGone(gone)),
        }
    }
}
