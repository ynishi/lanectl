//! What the reclaim of space shares with the queue and the removal of
//! worktrees: the keeps, the group of workspaces a hold covers, how far a
//! removal goes, how pressing it is, and when its work is told to stop.
//!
//! Which places are taken back, and in which order, is the space model's
//! ([`crate::domain::space`]); this module keeps the values around it.
//!
//! ```text
//!   keep     cleanup.keep, `lanectl keep`, `lanectl unkeep`, the idle keeps of the slow round
//!            ──> Keeps::in_force(now)   the keeps that count now; in the space model a keep only
//!                                       puts an occupant later in the order (Band::Kept)
//!   group    WorkspaceGroup             the workspaces one hold covers
//!   mode     CleanMode { Off | DryRun | On }, CleanScope { All | Volume }
//!   urgency  Urgency { Routine | Critical } ──pressure()──> Pressure { Warning | Critical }
//!   budget   CancelState, WorkBudget::standing ──> Standing { Go | Stop(cause) }
//!   workspace_use  WorkspaceUse         when the store last saw work in a workspace
//! ```
//!
//! # Invariants
//!
//! - Nothing here touches the file system. How a keep stands to a place is an
//!   adapter's answer ([`KeepRelation`]).
//! - Each decision has one entry point: [`Keeps::in_force`] for which keeps
//!   count, [`Keeps::lapsed`] for which idle keeps have lapsed,
//!   [`CleanMode::effective`] for the mode, [`Urgency::pressure`] for how far
//!   a reclaim may reach, [`WorkBudget::standing`] for whether work goes on.

mod budget;
mod group;
mod keep;
mod mode;
mod urgency;
mod workspace_use;

pub use budget::{CancelState, Standing, StopCause, WorkBudget};
pub use group::WorkspaceGroup;
pub use keep::{
    Declaration, DeclaredKeep, Keep, KeepAnswer, KeepEnd, KeepLookup, KeepPath, KeepRef, KeepRefs,
    KeepRelation, KeepUse, Keeps, KeptWhole, NotDeclared, Unkept,
};
pub use mode::{CleanMode, CleanScope, DiskScope};
pub use urgency::Urgency;
pub use workspace_use::WorkspaceUse;
