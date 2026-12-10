//! The health check's part of `status`: the resources that are watched and
//! where each stands.
//!
//! ```text
//!   settings.health().watches()  ─┐
//!   Store::gauge_states()        ─┤
//!   Store::reaction_runs()       ─┤
//!   Store::schedules()           ─┤
//!   Store::census_state()        ─┴─ HealthStatus::of(..) ──> HealthStatus { watched: [WatchedStatus], schedules: [ScheduleStatus], census: Option<CensusView> }
//!                                                                    (CensusView: the last census's snapshot classified again, classify(snapshot, terms))
//!
//!   per resource   subject  Subject    Disk { slot, path } | Memory | Swap
//!                  gauge    GaugeView  NotRead | Ok | Short { level, since, reported }   ── GaugeRecord::gauge_view
//!                  probe    ProbeView  Readable | Failing { since }                       ── GaugeRecord::probe_view
//!   per schedule   NotSeen | Next(at) | Overdue { since }                                 ── Schedule::due
//! ```
//!
//! # Invariants
//!
//! - The daemon answers `status` itself, so the settings are the daemon's and
//!   what is listed is what it found at its latest round.
//! - Only the resources with a rule in the settings are listed,
//!   in the order of their names ([`GaugeId`](crate::domain::health::GaugeId)): the disks, memory,
//!   swap. A record that the store holds for a resource nobody watches any
//!   more is left out, as a stored stray is left out when the guard is off.
//!   With no rule, the list is empty.
//! - A resource with a rule and no record has not been read yet by a daemon,
//!   which is [`GaugeView::NotRead`] and not "ok": nothing is known. So is a
//!   resource whose record was judged for another rule than the one written
//!   now ([`GaugeRecord::kept_for`]), and one whose reads have all failed. A
//!   record is read only through [`GaugeRecord::kept_for`], so a level the rule
//!   no longer has is not shown.
//! - Nothing waits, so nothing is shown as waiting: a level that alerts orders
//!   at every round, and a reaction runs at the first round its cooldown
//!   allows.
//! - Every schedule written in the settings is listed, in the
//!   order written: a schedule the daemon has not
//!   found yet is [`ScheduleView::NotSeen`], and any other has the next due
//!   moment [`Schedule::due`] says (the same function the round uses), or,
//!   when it is due and was not started, since when. A stored row of a
//!   schedule that is no longer written is not shown.
//! - The census is shown only when `[census]` is written in the settings
//!   and a census has run: it is what the last one kept, classified
//!   again by [`classify`] against the terms of these settings, so a `min_size`
//!   changed since is applied to it. Nothing is measured and no port is asked.
//! - What is shown is what the daemon stored, as the record itself says it
//!   ([`GaugeRecord::gauge_view`], [`GaugeRecord::probe_view`]). Whether a
//!   resource is short is the domain's decision ([`GaugeRecord::assess`]) and
//!   is not made again here.

use super::ports::CensusState;
use super::settings::HealthSettings;
use crate::domain::census::{CensusTerms, DirPath, Mismatch, Unaccounted, Withheld, classify};
use crate::domain::health::{
    Due, GaugeRecord, GaugeView, ProbeView, ReactionKey, ReactionRecord, Schedule, ScheduleName,
    ScheduleRecord, Subject,
};
use crate::domain::time::Timestamp;

/// One watched resource.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct WatchedStatus {
    /// What is watched: the resource, and the disk's path.
    pub subject: Subject,
    /// Whether it is short.
    pub gauge: GaugeView,
    /// Whether it can be read.
    pub probe: ProbeView,
}

/// Where one schedule stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ScheduleView {
    /// No daemon has found the schedule in its settings yet, so it has no
    /// next due moment.
    NotSeen,
    /// Not due before this moment ([`Schedule::due`]).
    Next(Timestamp),
    /// Due since `since` and not started: it is a candidate at every round
    /// until it is.
    Overdue {
        /// When it fell due.
        since: Timestamp,
    },
}

/// One schedule of the settings and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ScheduleStatus {
    /// The schedule.
    pub name: ScheduleName,
    /// Where it stands.
    pub view: ScheduleView,
}

/// What the last census found, as `status` shows it: classified again from the
/// snapshot the census kept, against the terms of the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct CensusView {
    /// When the last census was made.
    pub at: Timestamp,
    /// The large directories with their residuals, in the order the census
    /// listed them (the largest first).
    pub unaccounted: Vec<Unaccounted>,
    /// Directories the census could not tell.
    pub incomplete: Vec<DirPath>,
    /// Directories the census did not look at, or not at all of, because it
    /// must not (a protected place, a directory with one in it, a scan root
    /// that was not walked because the home is not known), each with its
    /// reason: not a read that failed.
    pub withheld: Vec<Withheld>,
    /// Directories whose sizes did not add up.
    pub mismatch: Vec<Mismatch>,
}

impl CensusView {
    /// What the last census says, as of the terms given. `None` when no census
    /// has run yet: there is nothing to show.
    pub(super) fn of(terms: &CensusTerms, state: &CensusState) -> Option<Self> {
        let last = state.last.as_ref()?;
        let findings = classify(last, terms);
        Some(Self {
            at: last.at,
            unaccounted: findings.unaccounted,
            incomplete: findings.incomplete,
            withheld: findings.withheld,
            mismatch: findings.mismatch,
        })
    }
}

/// What `status` reports about the health check.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct HealthStatus {
    /// The watched resources, in the order of their names
    /// ([`GaugeId`](crate::domain::health::GaugeId)): the disks, memory, swap, the memory pressure.
    /// Empty when no rule is written.
    pub watched: Vec<WatchedStatus>,
    /// The schedules written in the settings, in the order written. Empty
    /// when none is written.
    pub schedules: Vec<ScheduleStatus>,
    /// What the last census found. `None` when `[census]` is not written in the
    /// settings, and when no census has run yet.
    pub census: Option<CensusView>,
}

/// What `status` reads of the store for the schedules: when each was first
/// seen, and the record of the reactions (for when each was last started).
pub(super) struct ScheduleFacts<'a> {
    /// When each schedule was first seen by a daemon.
    pub(super) seen: &'a [(ScheduleName, Timestamp)],
    /// Every stored reaction record.
    pub(super) runs: &'a [(ReactionKey, ReactionRecord)],
    /// The time the report is as of.
    pub(super) now: Timestamp,
}

impl HealthStatus {
    /// The health part of the report, and the one place that decides what of
    /// the stored records is shown.
    pub(super) fn of(
        health: &HealthSettings,
        records: &[GaugeRecord],
        schedule_facts: &ScheduleFacts<'_>,
        census: Option<CensusView>,
    ) -> Self {
        // Each watch with the record kept for it, as the rule says it stands
        // now: the one place a stored record is read for a report.
        let watched: Vec<WatchedStatus> = health
            .watches()
            .into_iter()
            .map(|watch| {
                let id = watch.id();
                let record = records
                    .iter()
                    .find(|record| record.id() == id)
                    .and_then(|record| record.clone().kept_for(Some(&watch)));
                WatchedStatus {
                    subject: watch.subject(),
                    gauge: record
                        .as_ref()
                        .map_or(GaugeView::NotRead, GaugeRecord::gauge_view),
                    probe: record
                        .as_ref()
                        .map_or(ProbeView::Readable, GaugeRecord::probe_view),
                }
            })
            .collect();
        let schedules = health
            .schedules()
            .iter()
            .map(|schedule| ScheduleStatus {
                name: schedule.name().clone(),
                view: schedule_view(schedule, schedule_facts),
            })
            .collect();
        Self {
            watched,
            schedules,
            census,
        }
    }
}

/// Where `schedule` stands as of `facts.now`: not seen by a daemon yet, or due
/// as [`Schedule::due`] says.
fn schedule_view(schedule: &Schedule, facts: &ScheduleFacts<'_>) -> ScheduleView {
    let Some(first_seen_at) = facts
        .seen
        .iter()
        .find(|(name, _)| name == schedule.name())
        .map(|(_, at)| *at)
    else {
        return ScheduleView::NotSeen;
    };
    let key = schedule.key();
    let stored = facts
        .runs
        .iter()
        .find(|(known, _)| *known == key)
        .map(|(_, record)| *record)
        .unwrap_or_default();
    let record = ScheduleRecord {
        first_seen_at,
        last_started_at: stored.last_attempt_at,
    };
    match schedule.due(&record, facts.now) {
        Due::At(next) => ScheduleView::Next(next),
        Due::Now { since } => ScheduleView::Overdue { since },
    }
}
