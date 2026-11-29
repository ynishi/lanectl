//! The health check's part of `status`: the resources that are watched and
//! where each stands.
//!
//! ```text
//!   settings.health().watches()  ─┐
//!   Store::gauge_states()        ─┤
//!   Store::reaction_runs()       ─┴─ HealthStatus::of(.., daemon) ──> HealthStatus { current, watched: [WatchedStatus], waiting: [WaitingReaction] }
//!
//!   per resource   subject  Subject    Disk { path } | Memory | Swap
//!                  gauge    GaugeView  NotRead | Ok | Short { since, reported }   ── GaugeRecord::gauge_view
//!                  probe    ProbeView  Readable | Failing { since }              ── GaugeRecord::probe_view
//!   per reaction   resource, command (none for the cleaning), why (SkipKind), since   ── only the ones that wait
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
//! - A reaction is listed as waiting only when the settings of this call still
//!   write it: it is looked up by its name ([`ReactionKey::of`], through
//!   [`GaugeRule::named_reactions`]), so a reaction that was removed or
//!   rewritten leaves a stored row that is not shown (the row stays), and so
//!   does one that no longer has terms. A waiting is shown only while its
//!   resource is short and only when it was said in that shortage: one left
//!   from a shortage that is over is not waiting for anything. Whether
//!   one waits is what its stored record says, as the loop that runs the
//!   reactions wrote it; nothing is decided again here.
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
use crate::domain::health::{
    GaugeKind, GaugeRecord, GaugeView, ProbeView, ReactionKey, ReactionRecord, SkipKind, Subject,
};
use crate::domain::job::CommandLine;
use crate::domain::time::Timestamp;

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

/// A reaction of an alert that is waiting: it was left out of an alert for a
/// reason that has not changed since it was said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingReaction {
    /// The resource whose alert asked for it.
    pub resource: GaugeKind,
    /// The command it runs; `None` for the cleaning.
    pub command: Option<CommandLine>,
    /// What sort of reason keeps it waiting.
    pub why: SkipKind,
    /// When that was first said.
    pub since: Timestamp,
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
    /// The reactions that wait, in the order of the resources and of each
    /// `on_alert` list. Only reactions written in the settings of this call
    /// are listed.
    pub waiting: Vec<WaitingReaction>,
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
        runs: &[(ReactionKey, ReactionRecord)],
    ) -> Self {
        let watched: Vec<WatchedStatus> = health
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
        let waiting = health
            .watches()
            .into_iter()
            .flat_map(|watch| {
                let resource = watch.kind();
                // A waiting is of a shortage that goes on: one said before the
                // shortage that is short now began, or while none is, is over.
                let short_since = watched.iter().find_map(|status| match status.gauge {
                    GaugeView::Short { since, .. } if status.subject.kind() == resource => {
                        Some(since)
                    }
                    GaugeView::NotRead | GaugeView::Ok | GaugeView::Short { .. } => None,
                });
                watch
                    .rule()
                    .named_reactions()
                    .into_iter()
                    .filter_map(|(key, command)| {
                        let short_since = short_since?;
                        let waiting = runs
                            .iter()
                            .find(|(stored, _)| *stored == key)
                            .and_then(|(_, record)| record.waiting)
                            .filter(|waiting| waiting.since >= short_since)?;
                        Some(WaitingReaction {
                            resource,
                            command: command.cloned(),
                            why: waiting.kind,
                            since: waiting.since,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        Self {
            current: matches!(daemon, DaemonStatus::Running { .. }),
            watched,
            waiting,
        }
    }
}
