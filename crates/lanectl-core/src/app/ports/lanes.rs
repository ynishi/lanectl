//! The lanes port: the daemon, as a command that is its client asks it for a
//! slot.
//!
//! The daemon holds the line of waiting jobs, the leases and the holds for a
//! cleaning in its memory, and is the one that decides on them. A command that
//! runs work (`run`, `acquire`) does the rest of its work itself (it locates
//! the workspace, starts the child) and asks the daemon through this port for
//! a slot. `clean` and `worktrees` run in the daemon and need no port. An
//! [`App`](crate::app::App) that is given a value of this port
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
//! ```
//!
//! # Invariants
//!
//! - Every decision is the daemon's, made by the domain there; an adapter
//!   carries the question and the answer and decides nothing.
//! - A `run` keeps its slot by staying connected to the daemon: the daemon
//!   takes the lease away when the connection closes. So the slot of a run needs no heartbeat from the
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
use crate::domain::guard::Nesting;
use crate::domain::ids::{JobId, LeaseId, ResourceClass};
use crate::domain::job::{JobSpec, RunOutcome, Signal};
use crate::domain::lease::LeaseTerms;
use crate::domain::owner::{Owner, ProcessIdentity};
use crate::domain::queue::{HoldLimit, LinePosition, Overrun, WaitLimit, WaitReason};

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
}
