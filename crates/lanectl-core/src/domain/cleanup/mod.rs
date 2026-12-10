//! What the reclaim of space shares with the queue: the group of workspaces a
//! hold covers, how far a removal goes, how pressing it is, and when its work
//! is told to stop.
//!
//! Which places are taken back, and in which order, is the space model's
//! ([`crate::domain::space`]); this module keeps the values around it.
//!
//! ```text
//!   group    WorkspaceGroup             the workspaces one hold covers
//!   mode     CleanMode { Off | DryRun | On }, CleanScope { All | Volume }
//!   urgency  Urgency { Routine | Critical } ──pressure()──> Pressure { Warning | Critical }
//!   budget   CancelState, WorkBudget::standing ──> Standing { Go | Stop(cause) }
//! ```
//!
//! # Invariants
//!
//! - Nothing here touches the file system.
//! - Each decision has one entry point: [`CleanMode::effective`] for the mode,
//!   [`Urgency::pressure`] for how far a reclaim may reach,
//!   [`WorkBudget::standing`] for whether work goes on.

mod budget;
mod group;
mod mode;
mod urgency;

pub use budget::{CancelState, Standing, StopCause, WorkBudget};
pub use group::WorkspaceGroup;
pub use mode::{CleanMode, CleanScope, DiskScope};
pub use urgency::Urgency;
