//! The health check's part of `status`: the resources that are watched and
//! where each stands.
//!
//! ```text
//!   settings.health().watches()  ─┐
//!   Store::gauge_states()        ─┴─ HealthStatus::of(.., daemon) ──> HealthStatus { current, watched: [WatchedStatus] }
//!
//!   per resource   subject  Subject    Disk { path } | Memory | Swap
//!                  gauge    GaugeView  NotRead | Ok | Short { since, reported }   ── GaugeRecord::gauge_view
//!                  probe    ProbeView  Readable | Failing { since }              ── GaugeRecord::probe_view
//! ```
//!
//! # Invariants
//!
//! - Only the resources with a rule in the settings of this call are listed,
//!   in the order of [`GaugeKind::ALL`]. A record that the store holds for a
//!   resource nobody watches any more is left out, as a stored stray is left
//!   out when the guard is off. With no rule, the list is empty.
//! - A resource with a rule and no record has not been read yet by a daemon,
//!   which is [`GaugeView::NotRead`] and not "ok": nothing is known. So is a
//!   resource whose record was judged for another rule than the one written
//!   now ([`GaugeRecord::kept_for`]), and one whose reads have all failed.
//! - [`HealthStatus::current`] is true only while the daemon runs. Otherwise
//!   the states are those of its last round and may no longer be true, which
//!   [`HealthStatus::is_stale`] says (not when nothing was read yet: there is
//!   no round to be as of). These two decide it; the command only words it.
//! - What is shown is what the daemon stored, as the record itself says it
//!   ([`GaugeRecord::gauge_view`], [`GaugeRecord::probe_view`]). Whether a
//!   resource is short is the domain's decision ([`GaugeRecord::assess`]) and
//!   is not made again here.

use super::settings::HealthSettings;
use super::status::DaemonStatus;
use crate::domain::health::{GaugeRecord, GaugeView, ProbeView, Subject};

/// One watched resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedStatus {
    /// What is watched: the resource, and the disk's path.
    pub subject: Subject,
    /// Whether it is short.
    pub gauge: GaugeView,
    /// Whether it can be read.
    pub probe: ProbeView,
}

/// What `status` reports about the health check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthStatus {
    /// Whether the states are what a running daemon found at its latest round.
    /// When the daemon is not running (or not known to be) they are from its
    /// last round, and may no longer be true.
    pub current: bool,
    /// The watched resources, in the order of [`GaugeKind::ALL`]. Empty when
    /// no rule is written.
    ///
    /// [`GaugeKind::ALL`]: crate::domain::health::GaugeKind::ALL
    pub watched: Vec<WatchedStatus>,
}

impl HealthStatus {
    /// Whether what is listed is from the last round of a daemon that is not
    /// running, and so may no longer be true. It is not when the daemon runs,
    /// and not when nothing was read yet: there is no round to be as of.
    pub fn is_stale(&self) -> bool {
        let read = self
            .watched
            .iter()
            .any(|watched| watched.gauge != GaugeView::NotRead);
        !self.current && read
    }

    /// The health part of the report, and the one place that decides what of
    /// the stored records is shown, and whether it is current.
    pub(super) fn of(
        health: &HealthSettings,
        daemon: &DaemonStatus,
        records: &[GaugeRecord],
    ) -> Self {
        let watched = health
            .watches()
            .into_iter()
            .map(|watch| {
                let subject = watch.subject();
                let record = records
                    .iter()
                    .find(|record| record.kind() == subject.kind())
                    .and_then(|record| record.clone().kept_for(Some(&subject)));
                WatchedStatus {
                    gauge: record
                        .as_ref()
                        .map_or(GaugeView::NotRead, GaugeRecord::gauge_view),
                    probe: record
                        .as_ref()
                        .map_or(ProbeView::Readable, GaugeRecord::probe_view),
                    subject,
                }
            })
            .collect();
        Self {
            current: matches!(daemon, DaemonStatus::Running { .. }),
            watched,
        }
    }
}
