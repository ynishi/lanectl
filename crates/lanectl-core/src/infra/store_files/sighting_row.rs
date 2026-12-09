//! A sighting as a record of the store, and back.
//!
//! ```text
//!   write: Sighting ──SightingRow::from_sighting──> SightingRow ──serde──> JSON
//!   read:  JSON ──serde──> SightingRow ──into_sighting──> Sighting::from_stored
//!
//!   state          at            end_reason   flagged_under   stop_kind        seen_since_kill
//!   suspected      absent        absent       absent          absent           absent          its time is `began_at`
//!   flagged        flagged at    absent       shadow|enforce  absent           absent
//!   stop_pending   absent        absent       absent          graceful|forced  absent
//!   terminating    asked at      absent       absent          absent           absent
//!   killing        asked at      absent       absent          absent           0|1
//!   refused        refused at    absent       absent          graceful|forced  absent
//!   ended          ended at      the reason   absent          absent           absent
//! ```
//!
//! The table explains the fields; it is not the source of which parts a kind
//! of state has. That is [`Sighting::state_parts`] and [`Sighting::from_stored`],
//! and this module only spells each part as a field.
//!
//! # Invariants
//!
//! - The key is `(pid, started_at, began_at)`. A process that was a stray,
//!   was cleared and is a stray again has a second `began_at`, so the second
//!   sighting is another record and the first stays as the record of what was
//!   cleared.
//! - A field that the state does not own is absent, and one it owns is not: a
//!   record that breaks this is [`RowError::Shape`], never read as a guess. A
//!   record is read in this order: the name of the state, the values of the
//!   state's fields, the subject (the place, the origin, the recipe and the
//!   arguments), and last the shape of the state, which
//!   [`Sighting::from_stored`] checks. A record with one fault is reported the
//!   same whatever the order. A record with several is reported by the first of
//!   them in that order, so a value no reader has (a field that holds one is
//!   read whether or not the state owns it) or a fault of the subject is
//!   reported before the shape of the state.
//! - The names of the states, of the modes, of the kinds of stop and of the
//!   reasons are the domain's ([`SightingStateKind`], [`ActiveMode::name`],
//!   [`StopKind::name`], [`SightingEnd::name`]); no name is typed here, and
//!   none is listed in the store: this parser is the one check of them, and a
//!   record that holds a name the domain does not have is [`RowError::Tag`].
//! - A flagged record holds the mode it was flagged under, which is `shadow`
//!   or `enforce`.
//! - A killing record holds whether a round has seen the process since the
//!   request was recorded, as `0` or `1`; any other number is
//!   [`RowError::Range`].
//! - The arguments are one JSON array of strings, written whole and read
//!   whole.
//! - The place is three fields that are the domain's [`Place`] and nothing
//!   else: `place` is its name (`at`, `cwd_unreadable`, `not_resolved`,
//!   `gone`, `not_recorded`), `cwd` is set for `at` and no other, and
//!   `workspace` may be set for `at` only. A record that breaks this is
//!   [`RowError::Shape`]. It is written when the sighting is first stored and
//!   carried unchanged after that, since a sighting is replaced whole with its
//!   subject.
//! - The origin is four fields that are the domain's [`Origin`] and nothing
//!   else: `origin` is its name (`itself` or `below`, the latter for a process
//!   below a stray), and `root_pid`, `root_started_at` and `root_since` are set
//!   for `below` and for no other kind. A record that breaks this is
//!   [`RowError::Shape`]. Like the place, it is carried unchanged.

use serde::{Deserialize, Serialize};

use super::codes::{RowError, from_json, name, time, timestamp, to_json};
use crate::domain::guard::{
    ActiveMode, CommandSummary, MisfitColumn, MisfitPart, Origin, OriginKind, Place, PlaceKind,
    Sighting, SightingEnd, SightingStateKind, StatePart, StateParts, StopKind, Subject,
};
use crate::domain::ids::{RecipeName, WorkspaceKey};
use crate::domain::owner::ProcessIdentity;

/// The field a part of a state is spelt as.
fn part_column(part: StatePart) -> &'static str {
    match part {
        StatePart::At => "at",
        StatePart::End => "end_reason",
        StatePart::Under => "flagged_under",
        StatePart::Stop => "stop_kind",
        StatePart::SeenSince => "seen_since_kill",
    }
}

/// One sighting record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SightingRow {
    pub(super) pid: i64,
    pub(super) started_at: i64,
    pub(super) began_at: i64,
    pub(super) state: String,
    #[serde(default)]
    pub(super) at: Option<i64>,
    #[serde(default)]
    pub(super) end_reason: Option<String>,
    #[serde(default)]
    pub(super) flagged_under: Option<String>,
    #[serde(default)]
    pub(super) stop_kind: Option<String>,
    #[serde(default)]
    pub(super) seen_since_kill: Option<i64>,
    pub(super) recipe: String,
    pub(super) program: String,
    #[serde(with = "super::codes::doc")]
    pub(super) args: String,
    #[serde(default)]
    pub(super) cwd: Option<String>,
    #[serde(default)]
    pub(super) workspace: Option<String>,
    pub(super) place: String,
    pub(super) origin: String,
    #[serde(default)]
    pub(super) root_pid: Option<i64>,
    #[serde(default)]
    pub(super) root_started_at: Option<i64>,
    #[serde(default)]
    pub(super) root_since: Option<i64>,
}

/// A tag that names no value of its set.
fn unknown(column: &'static str, text: &str) -> RowError {
    RowError::Tag {
        column,
        value: text.to_owned(),
    }
}

impl SightingRow {
    /// The record a sighting is stored as.
    pub(super) fn from_sighting(sighting: &Sighting) -> Result<Self, RowError> {
        let parts = sighting.state_parts();
        let process = sighting.process();
        Ok(Self {
            pid: i64::from(process.pid()),
            started_at: time(process.started_at()),
            began_at: time(sighting.began_at()),
            state: sighting.state().name().to_owned(),
            at: parts.at.map(time),
            end_reason: parts.end.map(SightingEnd::name),
            flagged_under: parts.under.map(|under| under.name().to_owned()),
            stop_kind: parts.stop.map(|kind| kind.name().to_owned()),
            seen_since_kill: parts.seen_since.map(i64::from),
            recipe: sighting.recipe().as_str().to_owned(),
            program: sighting.command().program.clone(),
            args: to_json(&sighting.command().args, "args")?,
            cwd: sighting.place().cwd().map(|cwd| cwd.as_str().to_owned()),
            workspace: sighting
                .place()
                .workspace()
                .map(|key| key.as_str().to_owned()),
            place: sighting.place().name().to_owned(),
            origin: sighting.origin().name().to_owned(),
            root_pid: sighting.origin().root().map(|root| i64::from(root.pid())),
            root_started_at: sighting.origin().root().map(|root| time(root.started_at())),
            root_since: sighting.origin().root_since().map(time),
        })
    }

    /// The kind of state this record names and the parts of it that the fields
    /// hold. Which parts the kind has is not asked here: a field that holds a
    /// value is read whatever the kind, and an empty one is no part.
    ///
    /// # Errors
    ///
    /// [`RowError::Tag`] for a state that is no kind, or a field that holds a
    /// text no value has, and [`RowError::Range`] for a number that is no
    /// value, the first in the order of the parts.
    fn state(&self) -> Result<(SightingStateKind, StateParts), RowError> {
        let kind = SightingStateKind::from_name(&self.state)
            .ok_or_else(|| unknown("state", &self.state))?;
        let parts = StateParts {
            at: self.at.map(timestamp),
            end: self.end()?,
            under: self.under()?,
            stop: self.stop()?,
            seen_since: self.seen_since()?,
        };
        Ok((kind, parts))
    }

    /// The reason a record that holds one says the sighting ended for.
    fn end(&self) -> Result<Option<SightingEnd>, RowError> {
        self.end_reason
            .as_deref()
            .map(|text| {
                SightingEnd::from_name(text)
                    .ok_or_else(|| unknown(part_column(StatePart::End), text))
            })
            .transpose()
    }

    /// The mode a record that holds one was flagged under.
    fn under(&self) -> Result<Option<ActiveMode>, RowError> {
        self.flagged_under
            .as_deref()
            .map(|text| {
                ActiveMode::from_name(text)
                    .ok_or_else(|| unknown(part_column(StatePart::Under), text))
            })
            .transpose()
    }

    /// The kind of stop a record that holds one names.
    fn stop(&self) -> Result<Option<StopKind>, RowError> {
        self.stop_kind
            .as_deref()
            .map(|text| {
                StopKind::from_name(text).ok_or_else(|| unknown(part_column(StatePart::Stop), text))
            })
            .transpose()
    }

    /// Whether a round has seen the process since the request, for a record
    /// that holds a number: `0` or `1`.
    fn seen_since(&self) -> Result<Option<bool>, RowError> {
        self.seen_since_kill
            .map(|number| match number {
                0 => Ok(false),
                1 => Ok(true),
                _ => Err(RowError::Range {
                    column: part_column(StatePart::SeenSince),
                }),
            })
            .transpose()
    }

    /// The place this record holds. `cwd` and `workspace` belong to `at`
    /// alone: a record of another place that holds either, or an `at` record
    /// with no `cwd`, is [`RowError::Shape`].
    fn place(&self) -> Result<Place, RowError> {
        let kind =
            PlaceKind::from_name(&self.place).ok_or_else(|| unknown("place", &self.place))?;
        let workspace = self
            .workspace
            .clone()
            .map(|text| name(text, "workspace", WorkspaceKey::new))
            .transpose()?;
        Place::from_parts(kind, self.cwd.clone(), workspace).map_err(|MisfitColumn(column)| {
            RowError::Shape {
                column,
                state: self.place.clone(),
            }
        })
    }

    /// The origin this record holds. The root fields belong to `below` alone,
    /// and a `below` record needs all three: a record that breaks this is
    /// [`RowError::Shape`].
    fn origin(&self) -> Result<Origin, RowError> {
        let kind =
            OriginKind::from_name(&self.origin).ok_or_else(|| unknown("origin", &self.origin))?;
        let root_pid = self
            .root_pid
            .map(|pid| u32::try_from(pid).map_err(|_| RowError::Range { column: "root_pid" }))
            .transpose()?;
        Origin::from_parts(
            kind,
            root_pid,
            self.root_started_at.map(timestamp),
            self.root_since.map(timestamp),
        )
        .map_err(|MisfitColumn(column)| RowError::Shape {
            column,
            state: self.origin.clone(),
        })
    }

    /// The sighting this record holds.
    pub(super) fn into_sighting(self) -> Result<Sighting, RowError> {
        let pid = u32::try_from(self.pid).map_err(|_| RowError::Range { column: "pid" })?;
        let began_at = timestamp(self.began_at);
        let (kind, parts) = self.state()?;
        let place = self.place()?;
        let origin = self.origin()?;
        let subject = Subject {
            process: ProcessIdentity::new(pid, timestamp(self.started_at)),
            recipe: name(self.recipe, "recipe", RecipeName::new)?,
            command: CommandSummary {
                program: self.program,
                args: from_json::<Vec<String>>(&self.args, "args")?,
            },
            place,
            origin,
        };
        Sighting::from_stored(subject, began_at, kind, parts).map_err(|MisfitPart(part)| {
            RowError::Shape {
                column: part_column(part),
                state: self.state,
            }
        })
    }
}
