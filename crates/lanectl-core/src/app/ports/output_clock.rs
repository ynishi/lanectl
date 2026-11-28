//! The output clock port: reading when the output directories of a workspace
//! were last written (rule R-U2).
//!
//! ```text
//!   written(workspace, outputs: [(PlaceDir, ArtifactDir)]) ──> OutputSeen
//!        Written(t)    the newest time among the output directories that are there
//!        NoOutput      none of them is there
//!        Unreadable    one is there and could not be read
//! ```
//!
//! # Invariants
//!
//! - It is asked only for the recipes whose time is trusted
//!   ([`OutputClock::for_recipes`](crate::domain::cleanup::OutputClock::for_recipes)
//!   says `Ask`): the use case does not weigh the recipes itself. So it never
//!   answers [`OutputSeen::NotAsked`], which is what the use case says for a
//!   workspace it did not ask about.
//! - It reads only below `<workspace>/<place>/<dir>` for each output it is
//!   given, never follows a link and writes nothing. How deep it reads, and
//!   why, is the adapter's rule and is written in its doc with the measurement
//!   that settled it.
//! - What could not be read is [`OutputSeen::Unreadable`], never "no output"
//!   and never a time of zero: the time that could not be read may be the
//!   newest.
//! - The method is `async` and does not block the polling thread. Dropping its
//!   future loses nothing, since it only reads.

use std::future::Future;

use crate::domain::cleanup::{ArtifactDir, OutputSeen, PlaceDir};
use crate::domain::ids::WorkspaceKey;

/// Reads when the output of a workspace was last written.
pub trait OutputClockReader: Send + Sync {
    /// The newest time any of `outputs` of `workspace` was written, as an
    /// [`OutputSeen`].
    fn written(
        &self,
        workspace: &WorkspaceKey,
        outputs: &[(PlaceDir, ArtifactDir)],
    ) -> impl Future<Output = OutputSeen> + Send;
}
