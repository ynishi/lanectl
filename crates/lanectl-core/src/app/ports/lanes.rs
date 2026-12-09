//! The lanes port: the daemon, as a command that is its client asks it for a
//! slot or a hold.
//!
//! The daemon holds the line of waiting jobs, the leases and the holds for a
//! cleaning in its memory, and is the one that decides on them. A command that
//! runs work (`run`, `acquire`) or removes it (`clean`, `worktrees`) does the
//! rest of its work itself (it locates the workspace, starts the child, removes
//! the directories) and asks the daemon through this port for what the daemon
//! holds. An [`App`](crate::app::App) that is given a value of this port
//! ([`App::through`](crate::app::App::through)) asks it; one that is not, the
//! daemon's own, decides on what its store holds.
//!
//! ```text
//!   run      nesting(own, class)            inside the slot of another?   ──> Nesting
//!            line(ask, notices, stop)       enter the line, wait in it     ──> LineAnswer
//!            attach_child(lease, child)     the child joins the holder      ──> None | Untracked
//!            finish_run(lease, outcome)     the run's end                    (a warning when it fails)
//!            over_limit(lease)              the daemon says the slot was held past its limit ──> Overrun
//!   acquire  line(ask, notices, stop)
//!   clean,   hold(request)                  hold a group, or the known workspaces ──> HoldTaken
//!   worktrees let_go(holds)                 give the holds back             (a warning when it fails)
//! ```
//!
//! # Invariants
//!
//! - Every decision is the daemon's, made by the domain there; an adapter
//!   carries the question and the answer and decides nothing.
//! - A `run` keeps its slot by staying connected to the daemon, and a hold is
//!   kept the same way: the daemon takes the lease or the hold away when the
//!   connection closes. So the slot of a run needs no heartbeat from the
//!   command.
//! - Whether a run has held its slot past its limit is the daemon's decision
//!   alone; the command stops its child when it is told, and gives the slot
//!   back as at any other end.
//! - `stop` is the command's own signal: when it comes while the call waits for
//!   a slot, the adapter tells the daemon, and the wait ends with that signal
//!   as it would have in the command.
//! - The methods return boxed futures so that an `App` holds the port as a
//!   trait object and its type does not change with the adapter.
//!
//! # Errors
//!
//! [`LanesError`]: the daemon could not be asked, or answered with an error;
//! its message and causes are kept.

use std::future::Future;
use std::pin::Pin;

use thiserror::Error;

use super::SourceError;
use crate::app::report::{Untracked, WaitEnd, WaiterGone};
use crate::domain::cleanup::{CleanMode, HoldScope, WorkspaceGroup};
use crate::domain::guard::Nesting;
use crate::domain::ids::{JobId, LeaseId, OwnerName, ResourceClass, WorkspaceKey};
use crate::domain::job::{JobSpec, RunOutcome, Signal};
use crate::domain::lease::LeaseTerms;
use crate::domain::owner::{Owner, ProcessIdentity};
use crate::domain::queue::{
    AllHold, Cleaning, HoldDecision, HoldLimit, LinePosition, Overrun, WaitLimit, WaitReason,
};
use crate::domain::time::Timestamp;

/// A future a method of the port returns.
pub type Answer<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The daemon did not do what it was asked.
#[derive(Debug, Error)]
#[error("the daemon did not do what it was asked")]
pub struct LanesError(#[source] pub SourceError);

/// Whether a call waits for a slot that is not free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineWait {
    /// Refuse at once.
    NoWait,
    /// Wait until a slot is free or the limit is over; the deadline is made
    /// when the line is entered.
    Until(WaitLimit),
}

/// A job that is to get into the line, with the lease it will hold.
#[derive(Debug, Clone)]
pub struct LineAsk {
    /// The job.
    pub spec: JobSpec,
    /// Who holds the lease once it is granted.
    pub holder: Owner,
    /// What the lease is held under.
    pub terms: LeaseTerms,
    /// The id the job is made with.
    pub job: JobId,
    /// The id the lease is made with.
    pub lease: LeaseId,
    /// Whether to wait.
    pub wait: LineWait,
    /// How long the slot of a run may be held; the daemon takes it back at
    /// this limit. A manual lease (`acquire`) has its own expiry and is
    /// [`HoldLimit::Unlimited`] here.
    pub hold: HoldLimit,
}

/// How a call for a slot ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineAnswer {
    /// The slot is held under this lease.
    Granted(LeaseId),
    /// No slot was free and the call did not wait.
    Refused {
        /// How many jobs it competes with were ahead of it.
        ahead: usize,
        /// Why it has no slot.
        reason: WaitReason,
    },
    /// The call stopped waiting before a slot was free.
    Cancelled {
        /// Why it stopped.
        end: WaitEnd,
        /// Where it stood at its last poll.
        last: LinePosition,
    },
    /// No slot can come by waiting; this is where it stood.
    Unservable(LinePosition),
    /// The call's place in the line was gone.
    Gone(WaiterGone),
}

/// What to hold for a cleaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldAsk {
    /// One group of workspaces
    /// ([`Queue::hold_for_cleaning`](crate::domain::queue::Queue::hold_for_cleaning)).
    Group(WorkspaceGroup),
    /// The workspaces the store knows together with the ones a run found under
    /// its roots: all of them
    /// ([`Queue::hold_all`](crate::domain::queue::Queue::hold_all)) or the ones
    /// nothing uses ([`Queue::hold_idle`](crate::domain::queue::Queue::hold_idle)).
    Known {
        /// The work trees the run found.
        found: Vec<WorkspaceKey>,
        /// All of them, or the idle ones.
        scope: HoldScope,
    },
}

/// A hold to take: what, in which mode, and for whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldRequest {
    /// The mode of the cleaning: a mode that removes takes the hold, a dry run
    /// only asks.
    pub mode: CleanMode,
    /// What to hold.
    pub ask: HoldAsk,
    /// The name the hold is held under.
    pub name: OwnerName,
    /// The process that holds it.
    pub process: ProcessIdentity,
}

/// What the domain answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    /// The answer for one group.
    Group(HoldDecision),
    /// The answer for the known workspaces.
    Known(AllHold),
}

/// A hold taken, or asked about in a dry run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldTaken {
    /// What the domain answered.
    pub held: Held,
    /// When it was asked.
    pub taken: Timestamp,
    /// When the hold ends, whether or not its holder is alive.
    pub until: Timestamp,
}

impl HoldTaken {
    /// The holds of the answer: none when it was refused.
    pub fn holds(&self) -> Vec<Cleaning> {
        match &self.held {
            Held::Group(HoldDecision::Held(cleaning)) => vec![cleaning.clone()],
            Held::Group(HoldDecision::InUse(_)) => Vec::new(),
            Held::Known(all) => all.holds().to_vec(),
        }
    }
}

/// The daemon, as a command that is its client asks it.
pub trait Lanes: Send + Sync + std::fmt::Debug {
    /// Whether the process `own` (`None`: it could not be read) is inside the
    /// slot of a lease of class `wanted`.
    fn nesting<'a>(
        &'a self,
        own: Option<ProcessIdentity>,
        wanted: &'a ResourceClass,
    ) -> Answer<'a, Result<Nesting, LanesError>>;

    /// Enters the line with `ask` and, when it waits, waits there, saying to
    /// `notices` what the wait says. `stop` resolves with the command's signal.
    fn line<'a>(
        &'a self,
        ask: LineAsk,
        notices: &'a dyn super::WaitNotices,
        stop: Answer<'a, Signal>,
    ) -> Answer<'a, Result<LineAnswer, LanesError>>;

    /// Adds the child of a run to the holder of its lease. `None` when it was
    /// added; otherwise why the child cannot be recorded.
    fn attach_child(&self, lease: LeaseId, child: ProcessIdentity)
    -> Answer<'_, Option<Untracked>>;

    /// Ends the run's lease and job with `outcome`. A failure is a warning:
    /// the outcome of the command stands whatever the record says.
    fn finish_run(&self, lease: LeaseId, outcome: RunOutcome) -> Answer<'_, ()>;

    /// Resolves when the daemon says that the run of `lease` has held its slot
    /// past its limit; never, while it has not.
    fn over_limit(&self, lease: LeaseId) -> Answer<'_, Overrun>;

    /// Takes the hold `request` asks for, or, in a dry run, asks whether it
    /// would be taken.
    fn hold(&self, request: HoldRequest) -> Answer<'_, Result<HoldTaken, LanesError>>;

    /// Gives back the holds `held`, taken by [`hold`](Self::hold). A failure is
    /// a warning: the daemon ends a hold whose holder is gone, and at its time
    /// limit.
    fn let_go(&self, held: Vec<Cleaning>) -> Answer<'_, ()>;
}
