//! `disk`: the series of the free space of the watched disks read back, and
//! where it fell most.
//!
//! ```text
//!   free_space(back) ─ back ──(Clock)──> since
//!                    ─ one read: free_points_since(since) ──> the points, oldest first
//!                    ─ free_falls(points) ──> the largest falls within an hour each
//!                    ──> FreeSpaceReport { since, points, falls }
//! ```
//!
//! The points are written by the health round (`health_tick`): one for each
//! reading of a watched disk that [`FreePoint::follows`] keeps, in the write
//! that judges the round.
//!
//! # Invariants
//!
//! - Nothing is written.
//! - The length of time to look back is turned into a time here, by the app's
//!   own [`Clock`], and only here: the command passes the length.
//! - Which falls are listed is [`free_falls`]'s, from the points of the same
//!   read: this module compares no size.

use super::context::App;
use super::error::FreeSpaceError;
use super::ports::{Clock, Store};
use crate::domain::health::{FreeFall, FreePoint, free_falls};
use crate::domain::time::{Span, Timestamp};

/// What `disk` is asked for.
#[derive(Debug, Clone, Copy)]
pub struct FreeSpaceRequest {
    /// How far back to look, from now.
    pub back: Span,
}

/// What `disk` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct FreeSpaceReport {
    /// The time the points are from: `back` before now.
    pub since: Timestamp,
    /// The points kept since then, of every watched disk, oldest first.
    pub points: Vec<FreePoint>,
    /// The largest falls of the free space among them, largest first.
    pub falls: Vec<FreeFall>,
}

impl<S: Store, C: Clock, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T> {
    /// The points of the free space kept within `back` of now, and the
    /// largest falls among them. Writes nothing.
    ///
    /// # Errors
    ///
    /// [`FreeSpaceError`] when the store fails.
    pub async fn free_space(
        &self,
        request: FreeSpaceRequest,
    ) -> Result<FreeSpaceReport, FreeSpaceError> {
        let since = self.ports.clock.now().saturating_sub(request.back);
        let points = self
            .ports
            .store
            .read(move |tx| tx.free_points_since(since))
            .await?;
        let falls = free_falls(&points);
        Ok(FreeSpaceReport {
            since,
            points,
            falls,
        })
    }
}
