//! When a workspace lanectl ran work in was last used, as the store says.
//!
//! # Invariants
//!
//! - The time is the newest the store recorded for the workspace (a job
//!   queued, seen waiting, started or ended there, or a lease held there);
//!   what counts as a use is the store's, and nothing here reads a file.

use crate::domain::ids::WorkspaceKey;
use crate::domain::time::Timestamp;

/// When a recorded workspace was last used by a job or a lease, as the store
/// says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceUse {
    /// The workspace.
    pub workspace: WorkspaceKey,
    /// The newest time any job in it was queued, seen waiting, started or
    /// ended (or a lease in it held, granted, beat or ended).
    pub last_used: Timestamp,
}
