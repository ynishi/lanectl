//! A sighting as a row of `sightings`, and back.
//!
//! ```text
//!   write: Sighting ──SightingRow::from_sighting──> SightingRow ──params──> INSERT OR REPLACE
//!   read:  SELECT ──SightingRow::from_row──> SightingRow ──into_sighting──> Sighting::from_parts
//!
//!   state       at            end_reason
//!   suspected   NULL          NULL           its time is `began_at`
//!   flagged     flagged at    NULL
//!   ended       ended at      the reason
//! ```
//!
//! # Invariants
//!
//! - The key is `(pid, started_at, began_at)`. A process that was a stray,
//!   was cleared and is a stray again has a second `began_at`, so the second
//!   sighting is another row and the first stays as the record of what was
//!   cleared.
//! - A column that the state does not own is NULL, and one it owns is not: a
//!   row that breaks this is [`RowError::Shape`], never read as a guess.
//! - The state tags are written once, as constants here. Every condition on
//!   `state` is built from them by [`live_condition`] and
//!   [`standing_condition`], which ask the domain ([`Standing`]) which states
//!   they stand for, so no query types a tag. The `CHECK` of the migration is
//!   SQL and cannot share the constants; a test writes a sighting of every
//!   state to keep the two from drifting apart.
//! - The arguments are one JSON array of strings, written whole and read
//!   whole; no query looks inside them.

use rusqlite::Row;

use super::codes::{RowError, Tag, from_json, name, time, timestamp, to_json};
use crate::domain::guard::{
    CommandSummary, Sighting, SightingEnd, SightingState, Standing, Subject,
};
use crate::domain::ids::RecipeName;
use crate::domain::owner::ProcessIdentity;

/// The columns of `sightings` that [`SightingRow`] holds, in order.
pub(super) const COLUMNS: &str =
    "pid, started_at, began_at, state, at, end_reason, recipe, program, args";

const SUSPECTED: &str = "suspected";
const FLAGGED: &str = "flagged";
const ENDED: &str = "ended";

/// The tag a state is stored under: the one place the mapping is written, for
/// the row writer and for every condition on `state`.
fn tag(state: SightingState) -> &'static str {
    match state {
        SightingState::Suspected { .. } => SUSPECTED,
        SightingState::Flagged { .. } => FLAGGED,
        SightingState::Ended { .. } => ENDED,
    }
}

/// One state of each kind, to ask the domain what each tag stands for.
fn each_state() -> [SightingState; 3] {
    let now = timestamp(0);
    [
        SightingState::Suspected { since: now },
        SightingState::Flagged { at: now },
        SightingState::Ended {
            at: now,
            end: SightingEnd::GuardOff,
        },
    ]
}

/// `state IN (..)` over the tags of the states whose standing `keep` accepts.
fn state_in(keep: impl Fn(Standing) -> bool) -> String {
    let tags: Vec<String> = each_state()
        .into_iter()
        .filter(|state| keep(state.standing()))
        .map(|state| format!("'{}'", tag(state)))
        .collect();
    format!("state IN ({})", tags.join(", "))
}

/// The condition that selects the sightings that are still followed.
pub(super) fn live_condition() -> String {
    state_in(Standing::is_live)
}

/// The condition that selects the sightings of this standing.
pub(super) fn standing_condition(standing: Standing) -> String {
    state_in(|other| other == standing)
}

/// Every tag the row writer can produce.
#[cfg(test)]
pub(super) fn written_tags() -> Vec<&'static str> {
    each_state().into_iter().map(tag).collect()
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
    pub(super) recipe: String,
    pub(super) program: String,
    pub(super) args: String,
}

impl SightingRow {
    /// The row a sighting is stored as.
    pub(super) fn from_sighting(sighting: &Sighting) -> Result<Self, RowError> {
        let (at, end_reason) = match sighting.state() {
            SightingState::Suspected { .. } => (None, None),
            SightingState::Flagged { at } => (Some(time(at)), None),
            SightingState::Ended { at, end } => (Some(time(at)), Some(end.tag().to_owned())),
        };
        let state = tag(sighting.state());
        let process = sighting.process();
        Ok(Self {
            pid: i64::from(process.pid()),
            started_at: time(process.started_at()),
            began_at: time(sighting.began_at()),
            state: state.to_owned(),
            at,
            end_reason,
            recipe: sighting.recipe().as_str().to_owned(),
            program: sighting.command().program.clone(),
            args: to_json(&sighting.command().args, "args")?,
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
            recipe: row.get(6)?,
            program: row.get(7)?,
            args: row.get(8)?,
        })
    }

    /// The sighting this row holds.
    pub(super) fn into_sighting(self) -> Result<Sighting, RowError> {
        let pid = u32::try_from(self.pid).map_err(|_| RowError::Range { column: "pid" })?;
        let began_at = timestamp(self.began_at);
        let shape = |column: &'static str| RowError::Shape {
            column,
            state: self.state.clone(),
        };
        let state = match self.state.as_str() {
            SUSPECTED => {
                if self.at.is_some() {
                    return Err(shape("at"));
                }
                if self.end_reason.is_some() {
                    return Err(shape("end_reason"));
                }
                SightingState::Suspected { since: began_at }
            }
            FLAGGED => {
                let at = self.at.ok_or_else(|| shape("at"))?;
                if self.end_reason.is_some() {
                    return Err(shape("end_reason"));
                }
                SightingState::Flagged { at: timestamp(at) }
            }
            ENDED => {
                let at = self.at.ok_or_else(|| shape("at"))?;
                let reason = self.end_reason.as_deref();
                let reason = reason.ok_or_else(|| shape("end_reason"))?;
                SightingState::Ended {
                    at: timestamp(at),
                    end: SightingEnd::from_tag("end_reason", reason)?,
                }
            }
            other => {
                return Err(RowError::Tag {
                    column: "state",
                    value: other.to_owned(),
                });
            }
        };
        let subject = Subject {
            process: ProcessIdentity::new(pid, timestamp(self.started_at)),
            recipe: name(self.recipe, "recipe", RecipeName::new)?,
            command: CommandSummary {
                program: self.program,
                args: from_json::<Vec<String>>(&self.args, "args")?,
            },
        };
        Ok(Sighting::from_parts(subject, began_at, state))
    }
}
