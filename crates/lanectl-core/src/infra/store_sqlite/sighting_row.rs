//! A sighting as a row of `sightings`, and back.
//!
//! ```text
//!   write: Sighting ──SightingRow::from_sighting──> SightingRow ──params──> INSERT OR REPLACE
//!   read:  SELECT ──SightingRow::from_row──> SightingRow ──into_sighting──> Sighting::from_stored
//!
//!   state          at            end_reason   flagged_under   stop_kind        seen_since_kill
//!   suspected      NULL          NULL         NULL            NULL             NULL            its time is `began_at`
//!   flagged        flagged at    NULL         shadow|enforce  NULL             NULL
//!   stop_pending   NULL          NULL         NULL            graceful|forced  NULL
//!   terminating    asked at      NULL         NULL            NULL             NULL
//!   killing        asked at      NULL         NULL            NULL             0|1
//!   refused        refused at    NULL         NULL            graceful|forced  NULL
//!   ended          ended at      the reason   NULL            NULL             NULL
//! ```
//!
//! The table explains the columns; it is not the source of which parts a kind
//! of state has. That is [`Sighting::state_parts`] and [`Sighting::from_stored`],
//! and this module only spells each part as a column.
//!
//! # Invariants
//!
//! - The key is `(pid, started_at, began_at)`. A process that was a stray,
//!   was cleared and is a stray again has a second `began_at`, so the second
//!   sighting is another row and the first stays as the record of what was
//!   cleared.
//! - A column that the state does not own is NULL, and one it owns is not: a
//!   row that breaks this is [`RowError::Shape`], never read as a guess. A row
//!   is read in this order: the name of the state, the values of the state's
//!   columns, the subject (the place, the origin, the recipe and the
//!   arguments), and last the shape of the state, which
//!   [`Sighting::from_stored`] checks. A row with one fault is reported the
//!   same whatever the order. A row with several is reported by the first of
//!   them in that order, so a value no reader has (a column that holds one is
//!   read whether or not the state owns it) or a fault of the subject is
//!   reported before the shape of the state.
//! - The names of the states, of the modes, of the kinds of stop and of the
//!   reasons are the domain's ([`SightingStateKind`], [`ActiveMode::name`],
//!   [`StopKind::name`], [`SightingEnd::name`]); no name is typed here, and
//!   none in the schema: the table has no `CHECK` on a name, so this parser is
//!   the one check of them, and a row that holds a name the domain does not
//!   have is [`RowError::Tag`]. Every condition on `state` is built from the
//!   domain's names by [`live_condition`], [`finding_condition`] and
//!   [`standing_condition`], which ask the domain ([`Standing`]) which kinds of
//!   state they stand for, so no query types a name.
//! - In this module the name of a column that a part of a state is spelt as is
//!   written once, in `part_column_name!`, which the list of columns and the
//!   name a fault of a part is reported under are both made from. The order
//!   of the cleared sightings in `tx.rs` (`NEWEST_CLEARED_FIRST`) still spells
//!   `at` itself.
//! - A flagged row records the mode it was flagged under, which is `shadow` or
//!   `enforce`. A row that migration `0003` wrote, before the column was,
//!   was flagged under `shadow`, the only mode there was, and migration
//!   `0006` says so.
//! - A killing row records whether a round has seen the process since the
//!   request was recorded, as `0` or `1`; any other number is
//!   [`RowError::Range`].
//! - The arguments are one JSON array of strings, written whole and read
//!   whole; no query looks inside them.
//! - The place is three columns that are the domain's [`Place`] and nothing
//!   else: `place` is its name (`at`, `cwd_unreadable`, `not_resolved`,
//!   `gone`, `not_recorded`, the last for a row that migration `0009` found
//!   and gave a default), `cwd` is set for `at` and no other, and `workspace`
//!   may be set for `at` only. A row that breaks this is [`RowError::Shape`].
//!   It is written when the sighting is first stored and carried unchanged
//!   after that, since a sighting is replaced whole with its subject.
//! - The origin is four columns that are the domain's [`Origin`] and nothing
//!   else: `origin` is its name (`itself` or `below`, the latter for a process
//!   below a stray; `itself` is also what every row written before the
//!   column has), and `root_pid`, `root_started_at` and `root_since` are set
//!   for `below` and for no other kind. A row that breaks this is
//!   [`RowError::Shape`]. Like the place, it is carried unchanged.

use rusqlite::Row;

use super::codes::{RowError, from_json, name, time, timestamp, to_json};
use crate::domain::guard::{
    ActiveMode, CommandSummary, MisfitColumn, MisfitPart, Origin, OriginKind, Place, PlaceKind,
    Sighting, SightingEnd, SightingStateKind, Standing, StatePart, StateParts, StopKind, Subject,
};
use crate::domain::ids::{RecipeName, WorkspaceKey};
use crate::domain::owner::ProcessIdentity;

/// The name of the column that a part of a state is spelt as: the one place
/// that spells it. [`COLUMNS`] and [`part_column`] are both made from it, so
/// the list of columns and the column a fault of a part is reported under
/// cannot differ. A macro, and above [`COLUMNS`], because `concat!` needs a
/// literal and a macro is only seen below its definition.
macro_rules! part_column_name {
    (At) => {
        "at"
    };
    (End) => {
        "end_reason"
    };
    (Under) => {
        "flagged_under"
    };
    (Stop) => {
        "stop_kind"
    };
    (SeenSince) => {
        "seen_since_kill"
    };
}

/// The columns of `sightings` that [`SightingRow`] holds, in order.
pub(super) const COLUMNS: &str = concat!(
    "pid, started_at, began_at, state, ",
    part_column_name!(At),
    ", ",
    part_column_name!(End),
    ", ",
    part_column_name!(Under),
    ", ",
    part_column_name!(Stop),
    ", ",
    part_column_name!(SeenSince),
    ", recipe, program, args, cwd, workspace, place, origin, root_pid, root_started_at, \
     root_since"
);

/// The column a part of a state is spelt as.
fn part_column(part: StatePart) -> &'static str {
    match part {
        StatePart::At => part_column_name!(At),
        StatePart::End => part_column_name!(End),
        StatePart::Under => part_column_name!(Under),
        StatePart::Stop => part_column_name!(Stop),
        StatePart::SeenSince => part_column_name!(SeenSince),
    }
}

/// `state IN (..)` over the names of the kinds of state whose standing `keep`
/// accepts.
fn state_in(keep: impl Fn(Standing) -> bool) -> String {
    let tags: Vec<String> = SightingStateKind::ALL
        .into_iter()
        .filter(|kind| keep(kind.standing()))
        .map(|kind| format!("'{}'", kind.name()))
        .collect();
    format!("state IN ({})", tags.join(", "))
}

/// The condition that selects the sightings that are still followed.
pub(super) fn live_condition() -> String {
    state_in(Standing::is_live)
}

/// The condition that selects the findings that are not over: the flagged
/// ones and those being asked to stop.
pub(super) fn finding_condition() -> String {
    state_in(Standing::is_finding)
}

/// The condition that selects the sightings of this standing.
pub(super) fn standing_condition(standing: Standing) -> String {
    state_in(|other| other == standing)
}

/// Every tag the row writer can produce.
#[cfg(test)]
pub(super) fn written_tags() -> Vec<&'static str> {
    SightingStateKind::ALL
        .into_iter()
        .map(SightingStateKind::name)
        .collect()
}

/// One row of `sightings`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SightingRow {
    pub(super) pid: i64,
    pub(super) started_at: i64,
    pub(super) began_at: i64,
    pub(super) state: String,
    pub(super) at: Option<i64>,
    pub(super) end_reason: Option<String>,
    pub(super) flagged_under: Option<String>,
    pub(super) stop_kind: Option<String>,
    pub(super) seen_since_kill: Option<i64>,
    pub(super) recipe: String,
    pub(super) program: String,
    pub(super) args: String,
    pub(super) cwd: Option<String>,
    pub(super) workspace: Option<String>,
    pub(super) place: String,
    pub(super) origin: String,
    pub(super) root_pid: Option<i64>,
    pub(super) root_started_at: Option<i64>,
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
    /// The row a sighting is stored as.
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

    /// Reads the row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            pid: row.get(0)?,
            started_at: row.get(1)?,
            began_at: row.get(2)?,
            state: row.get(3)?,
            at: row.get(4)?,
            end_reason: row.get(5)?,
            flagged_under: row.get(6)?,
            stop_kind: row.get(7)?,
            seen_since_kill: row.get(8)?,
            recipe: row.get(9)?,
            program: row.get(10)?,
            args: row.get(11)?,
            cwd: row.get(12)?,
            workspace: row.get(13)?,
            place: row.get(14)?,
            origin: row.get(15)?,
            root_pid: row.get(16)?,
            root_started_at: row.get(17)?,
            root_since: row.get(18)?,
        })
    }

    /// The kind of state this row names and the parts of it that the columns
    /// hold. Which parts the kind has is not asked here: a column that holds a
    /// value is read whatever the kind, and an empty one is no part.
    ///
    /// # Errors
    ///
    /// [`RowError::Tag`] for a state that is no kind, or a column that holds a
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

    /// The reason a row that holds one says the sighting ended for.
    fn end(&self) -> Result<Option<SightingEnd>, RowError> {
        self.end_reason
            .as_deref()
            .map(|text| {
                SightingEnd::from_name(text)
                    .ok_or_else(|| unknown(part_column(StatePart::End), text))
            })
            .transpose()
    }

    /// The mode a row that holds one was flagged under.
    fn under(&self) -> Result<Option<ActiveMode>, RowError> {
        self.flagged_under
            .as_deref()
            .map(|text| {
                ActiveMode::from_name(text)
                    .ok_or_else(|| unknown(part_column(StatePart::Under), text))
            })
            .transpose()
    }

    /// The kind of stop a row that holds one names.
    fn stop(&self) -> Result<Option<StopKind>, RowError> {
        self.stop_kind
            .as_deref()
            .map(|text| {
                StopKind::from_name(text).ok_or_else(|| unknown(part_column(StatePart::Stop), text))
            })
            .transpose()
    }

    /// Whether a round has seen the process since the request, for a row that
    /// holds a number: `0` or `1`.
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

    /// The place this row holds. `cwd` and `workspace` belong to `at` alone: a
    /// row of another place that holds either, or an `at` row with no `cwd`,
    /// is [`RowError::Shape`].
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

    /// The origin this row holds. The root columns belong to `below` alone,
    /// and a `below` row needs all three: a row that breaks this is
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

    /// The sighting this row holds.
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
