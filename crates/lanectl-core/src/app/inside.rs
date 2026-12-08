//! Which processes work inside a directory: read once, for the removal of a
//! worktree and for the removal of a work copy.
//!
//! ```text
//!   processes_inside(key)
//!       ProcessTable::list ─ locate(identities, [key]) ─ Inside::unplaced_own ─ Inside::of
//!           looked at again while a process of the user's own cannot be placed (settle)
//!       ──> Inside::{ Clear { unplaced } | Some { count } | Unknown(InsideDoubt) }
//! ```
//!
//! # Invariants
//!
//! - What the processes are, and what a process that cannot be placed means, is
//!   [`Inside::of`] alone; this module lists the table, asks where the
//!   processes work, and asks again while the answer is that a process of the
//!   user's own could not be placed ([`App::settle`]).
//! - The first listing of a call gives the processes to watch (those of the
//!   user's own that could not be placed); only one of them that is still there
//!   and still not placed at the last look is "not known".
//! - A table that could not be listed is [`Inside::unlisted`], and keeps what is
//!   being removed: not knowing is not "no process".
//!
//! # Errors
//!
//! None: what could not be read is a value.

use std::collections::HashMap;

use super::context::App;
use super::ports::{Clock, ProcessTable, Store};
use crate::domain::guard::{Inside, ProcessSeen, Whereabouts};
use crate::domain::ids::WorkspaceKey;
use crate::domain::owner::ProcessIdentity;

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// Which processes work inside `key`, looked at again while one of the
    /// user's own could not be placed.
    ///
    /// The first listing of the call gives the processes to watch (those of
    /// the user's own that could not be placed); only one of them that is
    /// still there and still not placed at the last look is "not known".
    pub(super) async fn processes_inside(&self, key: &WorkspaceKey) -> Inside {
        let Some((listing, found)) = self.place_look(key).await else {
            return Inside::unlisted();
        };
        let watched = Inside::unplaced_own(&listing, &found);
        let first = Inside::of(&listing, &found, key, &watched);
        let watched = &watched;
        self.settle(first, Inside::is_unplaced, || async move {
            match self.place_look(key).await {
                Some((listing, found)) => Inside::of(&listing, &found, key, watched),
                None => Inside::unlisted(),
            }
        })
        .await
    }

    /// One look: the whole process table, placed against `key` alone; `None`
    /// when it could not be listed.
    async fn place_look(
        &self,
        key: &WorkspaceKey,
    ) -> Option<(Vec<ProcessSeen>, HashMap<ProcessIdentity, Whereabouts>)> {
        let listing: Vec<ProcessSeen> = match self.ports.processes.list().await {
            Ok(listing) => listing,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "the process table could not be listed; nothing is removed for now that needs to know what runs inside it"
                );
                return None;
            }
        };
        let identities: Vec<ProcessIdentity> = listing.iter().map(|p| p.identity).collect();
        let found: HashMap<_, _> = self
            .ports
            .processes
            .locate(&identities, std::slice::from_ref(key))
            .await;
        Some((listing, found))
    }
}
