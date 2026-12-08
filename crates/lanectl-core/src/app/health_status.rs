//! The health check's part of `status`: the resources that are watched and
//! where each stands.
//!
//! ```text
//!   settings.health().watches()  ─┐
//!   Store::gauge_states()        ─┤
//!   Store::reaction_runs()       ─┤
//!   Store::schedules()           ─┤
//!   Store::census_state()        ─┴─ HealthStatus::of(.., daemon) ──> HealthStatus { current, watched: [WatchedStatus], waiting: [WaitingReaction], schedules: [ScheduleStatus], census: Option<CensusView> }
//!                                                                    (CensusView: the last census's snapshot classified again, classify(ledger, snapshot, terms))
//!
//!   per resource   subject  Subject    Disk { slot, path } | Memory | Swap
//!                  gauge    GaugeView  NotRead | Ok | Short { level, since, reported }   ── GaugeRecord::gauge_view
//!                  probe    ProbeView  Readable | Failing { since }                       ── GaugeRecord::probe_view
//!   per reaction   alarm (resource and level), what it does (ReactionWhat), why (SkipKind), since   ── only the ones that wait
//! ```
//!
//! # Invariants
//!
//! - Only the resources with a rule in the settings of this call are listed,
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
//! - A reaction is listed as waiting only when the settings of this call still
//!   write it: it is looked up by its name ([`ReactionKey::of`], through
//!   [`Watched::named_reactions`]), so a reaction that was removed or
//!   rewritten leaves a stored row that is not shown (the row stays), and so
//!   does one that no longer has terms. A waiting is shown only while its own
//!   level is short ([`LadderState::short_since`](crate::domain::health::LadderState::short_since)),
//!   not by the one state a line of `status` shows, and only when it was said
//!   in that shortage: one left from a shortage that is over is not waiting
//!   for anything. Whether one waits is what its stored record says, as the
//!   loop that runs the reactions wrote it; nothing is decided again here.
//! - Every schedule written in the settings of this call is listed, in the
//!   order written, whether or not a daemon runs: a schedule no daemon has
//!   found yet is [`ScheduleView::NotSeen`], and any other has the next due
//!   moment [`Schedule::due`] says (the same function the round uses), or, when
//!   it is due and was not started, since when and what its record says it
//!   waits for. A waiting said for an earlier due moment is not shown. A stored
//!   row of a schedule that is no longer written is not shown.
//! - [`HealthStatus::current`] is true only while the daemon runs. Otherwise
//!   the states are those of its last round and may no longer be true, which
//!   [`HealthStatus::is_stale`] says (not when nothing was read yet and no
//!   schedule was seen: there is no round to be as of). These two decide it; the command only words it.
//! - The census is shown only when `[census]` is written in the settings of
//!   this call and a census has run: it is what the last one kept, classified
//!   again by [`classify`] against the ledger and the terms of these settings, so
//!   a holding removed since shows its directory as stale. Where a directory
//!   lies was placed by that census and is kept as it was: a holding added since
//!   does not change it until the next census places it. Nothing is measured and
//!   no port is asked.
//! - What is shown is what the daemon stored, as the record itself says it
//!   ([`GaugeRecord::gauge_view`], [`GaugeRecord::probe_view`]). Whether a
//!   resource is short is the domain's decision ([`GaugeRecord::assess`]) and
//!   is not made again here.

use super::ports::CensusState;
use super::settings::HealthSettings;
use super::status::DaemonStatus;
use crate::domain::census::{CensusTerms, DirPath, Mismatch, Unaccounted, Withheld, classify};
use crate::domain::health::{
    Alarm, Due, GaugeRecord, GaugeView, ProbeView, ReactionKey, ReactionRecord, ReactionWhat,
    Schedule, ScheduleName, ScheduleRecord, SkipKind, Subject, Waiting, Watched,
};
use crate::domain::holding::Ledger;
use crate::domain::ids::HoldingName;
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
    /// The resource and the level whose alert asked for it.
    pub alarm: Alarm,
    /// What it does: a command, or the cleaning.
    pub what: ReactionWhat,
    /// What sort of reason keeps it waiting.
    pub why: SkipKind,
    /// When that was first said.
    pub since: Timestamp,
}

/// Where one schedule stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleView {
    /// No daemon has found the schedule in its settings yet, so it has no
    /// next due moment.
    NotSeen,
    /// Not due before this moment ([`Schedule::due`]).
    Next(Timestamp),
    /// Due since `since` and not started: `waiting` is what its record says
    /// keeps it, when that was said.
    Overdue {
        /// When it fell due.
        since: Timestamp,
        /// What it waits for, if its record says so.
        waiting: Option<Waiting>,
    },
}

/// One schedule of the settings and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleStatus {
    /// The schedule.
    pub name: ScheduleName,
    /// Where it stands.
    pub view: ScheduleView,
}

/// What the last census found, as `status` shows it: classified again from the
/// snapshot the census kept, against the ledger and the terms of this call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CensusView {
    /// When the last census was made.
    pub at: Timestamp,
    /// The directories under no root of the ledger with their residuals, in the
    /// order the census listed them (the largest first).
    pub unaccounted: Vec<Unaccounted>,
    /// Holdings that a listed directory is placed in and the ledger does not
    /// have.
    pub stale: Vec<HoldingName>,
    /// Directories the census could not tell.
    pub incomplete: Vec<DirPath>,
    /// Directories the census did not look at, or not at all of, because it
    /// must not (a protected place, a directory with one in it, a scan root
    /// that was not walked because the home is not known), each with its
    /// reason: not a read that failed.
    pub withheld: Vec<Withheld>,
    /// Directories whose sizes did not add up.
    pub mismatch: Vec<Mismatch>,
    /// The holdings warned about now, and since when.
    pub warned: Vec<(HoldingName, Timestamp)>,
}

impl CensusView {
    /// What the last census says, as of the ledger and the terms given. `None`
    /// when no census has run yet: there is nothing to show.
    pub(super) fn of(ledger: &Ledger, terms: &CensusTerms, state: &CensusState) -> Option<Self> {
        let last = state.last.as_ref()?;
        let findings = classify(ledger, last, terms);
        Some(Self {
            at: last.at,
            unaccounted: findings.unaccounted,
            stale: findings.stale,
            incomplete: findings.incomplete,
            withheld: findings.withheld,
            mismatch: findings.mismatch,
            warned: state
                .warnings
                .entries()
                .map(|(name, since)| (name.clone(), since))
                .collect(),
        })
    }
}

/// What `status` reports about the health check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthStatus {
    /// Whether the states are what a running daemon found at its latest round.
    /// When the daemon is not running (or not known to be) they are from its
    /// last round, and may no longer be true.
    pub current: bool,
    /// The watched resources, in the order of their names
    /// ([`GaugeId`](crate::domain::health::GaugeId)): the disks, memory, swap.
    /// Empty when no rule is written.
    pub watched: Vec<WatchedStatus>,
    /// The reactions that wait, in the order of the resources and of each
    /// `on_alert` list. Only reactions written in the settings of this call
    /// are listed.
    pub waiting: Vec<WaitingReaction>,
    /// The schedules written in the settings of this call, in the order
    /// written. Empty when none is written.
    pub schedules: Vec<ScheduleStatus>,
    /// What the last census found. `None` when `[census]` is not written in the
    /// settings of this call, and when no census has run yet.
    pub census: Option<CensusView>,
}

/// What `status` reads of the store for the schedules: when each was first
/// seen, and the record of the reactions (for when each was last started and
/// what each waits for).
pub(super) struct ScheduleFacts<'a> {
    /// When each schedule was first seen by a daemon.
    pub(super) seen: &'a [(ScheduleName, Timestamp)],
    /// Every stored reaction record.
    pub(super) runs: &'a [(ReactionKey, ReactionRecord)],
    /// The time the report is as of.
    pub(super) now: Timestamp,
}

impl HealthStatus {
    /// Whether what is listed is from the last round of a daemon that is not
    /// running, and so may no longer be true. It is not when the daemon runs,
    /// and not when nothing was read yet: there is no round to be as of. A
    /// schedule a daemon has seen counts as read: with no daemon running,
    /// nothing will start it.
    pub fn is_stale(&self) -> bool {
        let read = self
            .watched
            .iter()
            .any(|watched| watched.gauge != GaugeView::NotRead)
            || self
                .schedules
                .iter()
                .any(|schedule| schedule.view != ScheduleView::NotSeen);
        !self.current && read
    }

    /// The health part of the report, and the one place that decides what of
    /// the stored records is shown, and whether it is current.
    pub(super) fn of(
        health: &HealthSettings,
        daemon: &DaemonStatus,
        records: &[GaugeRecord],
        runs: &[(ReactionKey, ReactionRecord)],
        schedule_facts: &ScheduleFacts<'_>,
        census: Option<CensusView>,
    ) -> Self {
        // Each watch with the record kept for it, as the rule says it stands
        // now: the one place a stored record is read for a report.
        let kept: Vec<(Watched, Option<GaugeRecord>)> = health
            .watches()
            .into_iter()
            .map(|watch| {
                let id = watch.id();
                let record = records
                    .iter()
                    .find(|record| record.id() == id)
                    .and_then(|record| record.clone().kept_for(Some(&watch)));
                (watch, record)
            })
            .collect();
        let watched: Vec<WatchedStatus> = kept
            .iter()
            .map(|(watch, record)| WatchedStatus {
                subject: watch.subject(),
                gauge: record
                    .as_ref()
                    .map_or(GaugeView::NotRead, GaugeRecord::gauge_view),
                probe: record
                    .as_ref()
                    .map_or(ProbeView::Readable, GaugeRecord::probe_view),
            })
            .collect();
        let waiting = kept
            .iter()
            .flat_map(|(watch, record)| {
                watch
                    .named_reactions()
                    .into_iter()
                    .filter_map(|(alarm, key, what)| {
                        // A waiting is of a shortage that goes on: one said
                        // before the shortage of its own level that is short
                        // now began, or while that level is not short, is over.
                        let short_since = record
                            .as_ref()
                            .filter(|record| record.read_at.is_some())?
                            .ladder
                            .short_since(alarm.level)?;
                        let waiting = runs
                            .iter()
                            .find(|(stored, _)| *stored == key)
                            .and_then(|(_, record)| record.waiting)
                            .filter(|waiting| waiting.since >= short_since)?;
                        Some(WaitingReaction {
                            alarm,
                            what,
                            why: waiting.kind,
                            since: waiting.since,
                        })
                    })
                    .collect::<Vec<_>>()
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
            current: matches!(daemon, DaemonStatus::Running { .. }),
            watched,
            waiting,
            schedules,
            census,
        }
    }
}

/// Where `schedule` stands as of `facts.now`: not seen by a daemon yet, or due
/// as [`Schedule::due`] says, with what its record says it waits for.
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
        Due::Now { since } => ScheduleView::Overdue {
            since,
            // A waiting said before this due moment is of an earlier one.
            waiting: stored.waiting.filter(|waiting| waiting.since >= since),
        },
    }
}
