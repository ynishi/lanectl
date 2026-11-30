//! A sighting as a row of `sightings`, and back.
//!
//! ```text
//!   write: Sighting ──SightingRow::from_sighting──> SightingRow ──params──> INSERT OR REPLACE
//!   read:  SELECT ──SightingRow::from_row──> SightingRow ──into_sighting──> Sighting::from_parts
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
//! # Invariants
//!
//! - The key is `(pid, started_at, began_at)`. A process that was a stray,
//!   was cleared and is a stray again has a second `began_at`, so the second
//!   sighting is another row and the first stays as the record of what was
//!   cleared.
//! - A column that the state does not own is NULL, and one it owns is not: a
//!   row that breaks this is [`RowError::Shape`], never read as a guess.
//! - The names of the states, of the modes, of the kinds of stop and of the
//!   reasons are the domain's ([`SightingState::name`], [`ActiveMode::name`],
//!   [`StopKind::name`], [`SightingEnd::name`]); no name is typed here, and
//!   none in the schema: the table has no `CHECK` on a name, so this parser is
//!   the one check of them, and a row that holds a name the domain does not
//!   have is [`RowError::Tag`]. Every condition on `state` is built from the
//!   domain's names by [`live_condition`], [`finding_condition`] and
//!   [`standing_condition`], which ask the domain ([`Standing`]) which states
//!   they stand for, so no query types a name.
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
    ActiveMode, CommandSummary, MisfitColumn, Origin, OriginKind, Place, PlaceKind, Sighting,
    SightingEnd, SightingState, Standing, StopKind, Subject,
};
use crate::domain::ids::{RecipeName, WorkspaceKey};
use crate::domain::owner::ProcessIdentity;

/// The columns of `sightings` that [`SightingRow`] holds, in order.
pub(super) const COLUMNS: &str = "pid, started_at, began_at, state, at, end_reason, \
     flagged_under, stop_kind, seen_since_kill, recipe, program, args, cwd, workspace, place, \
     origin, root_pid, root_started_at, root_since";

/// One state of each kind, to ask the domain what each tag stands for and to
/// build a state of the kind a row names.
fn each_state() -> [SightingState; 7] {
    let now = timestamp(0);
    [
        SightingState::Suspected { since: now },
        SightingState::Flagged {
            at: now,
            under: ActiveMode::Shadow,
        },
        SightingState::StopPending {
            kind: StopKind::Graceful,
        },
        SightingState::Terminating { asked_at: now },
        SightingState::Killing {
            asked_at: now,
            seen_since: false,
        },
        SightingState::Refused {
            kind: StopKind::Graceful,
            at: now,
        },
        SightingState::Ended {
            at: now,
            end: SightingEnd::GuardOff,
        },
    ]
}

/// `state IN (..)` over the names of the states whose standing `keep` accepts.
fn state_in(keep: impl Fn(Standing) -> bool) -> String {
    let tags: Vec<String> = each_state()
        .into_iter()
        .filter(|state| keep(state.standing()))
        .map(|state| format!("'{}'", state.name()))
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
    each_state().into_iter().map(SightingState::name).collect()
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
        let state = sighting.state();
        let (at, end_reason, flagged_under, stop_kind, seen_since_kill) = match state {
            SightingState::Suspected { .. } => (None, None, None, None, None),
            SightingState::Flagged { at, under } => (
                Some(time(at)),
                None,
                Some(under.name().to_owned()),
                None,
                None,
            ),
            SightingState::StopPending { kind } => {
                (None, None, None, Some(kind.name().to_owned()), None)
            }
            SightingState::Terminating { asked_at } => {
                (Some(time(asked_at)), None, None, None, None)
            }
            SightingState::Killing {
                asked_at,
                seen_since,
            } => (
                Some(time(asked_at)),
                None,
                None,
                None,
                Some(i64::from(seen_since)),
            ),
            SightingState::Refused { kind, at } => (
                Some(time(at)),
                None,
                None,
                Some(kind.name().to_owned()),
                None,
            ),
            SightingState::Ended { at, end } => {
                (Some(time(at)), Some(end.name()), None, None, None)
            }
        };
        let process = sighting.process();
        Ok(Self {
            pid: i64::from(process.pid()),
            started_at: time(process.started_at()),
            began_at: time(sighting.began_at()),
            state: state.name().to_owned(),
            at,
            end_reason,
            flagged_under,
            stop_kind,
            seen_since_kill,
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

    /// The columns that hold a value must be those the state of this row owns,
    /// and each of those must hold one.
    fn owns(&self, owned: &[&'static str]) -> Result<(), RowError> {
        let held = [
            ("at", self.at.is_some()),
            ("end_reason", self.end_reason.is_some()),
            ("flagged_under", self.flagged_under.is_some()),
            ("stop_kind", self.stop_kind.is_some()),
            ("seen_since_kill", self.seen_since_kill.is_some()),
        ];
        for (column, is_set) in held {
            if is_set != owned.contains(&column) {
                return Err(self.shape(column));
            }
        }
        Ok(())
    }

    fn shape(&self, column: &'static str) -> RowError {
        RowError::Shape {
            column,
            state: self.state.clone(),
        }
    }

    /// The state this row holds.
    fn state(&self, began_at: crate::domain::time::Timestamp) -> Result<SightingState, RowError> {
        let kind = each_state()
            .into_iter()
            .find(|state| state.name() == self.state)
            .ok_or_else(|| unknown("state", &self.state))?;
        match kind {
            SightingState::Suspected { .. } => {
                self.owns(&[])?;
                Ok(SightingState::Suspected { since: began_at })
            }
            SightingState::Flagged { .. } => {
                self.owns(&["at", "flagged_under"])?;
                let under = self.flagged_under()?;
                Ok(SightingState::Flagged {
                    at: self.time()?,
                    under,
                })
            }
            SightingState::StopPending { .. } => {
                self.owns(&["stop_kind"])?;
                Ok(SightingState::StopPending {
                    kind: self.stop_kind()?,
                })
            }
            SightingState::Terminating { .. } => {
                self.owns(&["at"])?;
                Ok(SightingState::Terminating {
                    asked_at: self.time()?,
                })
            }
            SightingState::Killing { .. } => {
                self.owns(&["at", "seen_since_kill"])?;
                let seen_since = match self.seen_since_kill {
                    Some(0) => false,
                    Some(1) => true,
                    _ => {
                        return Err(RowError::Range {
                            column: "seen_since_kill",
                        });
                    }
                };
                Ok(SightingState::Killing {
                    asked_at: self.time()?,
                    seen_since,
                })
            }
            SightingState::Refused { .. } => {
                self.owns(&["at", "stop_kind"])?;
                Ok(SightingState::Refused {
                    kind: self.stop_kind()?,
                    at: self.time()?,
                })
            }
            SightingState::Ended { .. } => {
                self.owns(&["at", "end_reason"])?;
                let reason = self
                    .end_reason
                    .as_deref()
                    .ok_or_else(|| self.shape("end_reason"))?;
                let end = SightingEnd::from_name(reason).ok_or_else(|| RowError::Tag {
                    column: "end_reason",
                    value: reason.to_owned(),
                })?;
                Ok(SightingState::Ended {
                    at: self.time()?,
                    end,
                })
            }
        }
    }

    /// The time column of a row that owns it.
    fn time(&self) -> Result<crate::domain::time::Timestamp, RowError> {
        self.at.map(timestamp).ok_or_else(|| self.shape("at"))
    }

    /// The mode a flagged row was flagged under.
    fn flagged_under(&self) -> Result<ActiveMode, RowError> {
        let text = self
            .flagged_under
            .as_deref()
            .ok_or_else(|| self.shape("flagged_under"))?;
        ActiveMode::from_name(text).ok_or_else(|| unknown("flagged_under", text))
    }

    /// The kind of stop a row that owns the column names.
    fn stop_kind(&self) -> Result<StopKind, RowError> {
        let text = self
            .stop_kind
            .as_deref()
            .ok_or_else(|| self.shape("stop_kind"))?;
        StopKind::from_name(text).ok_or_else(|| unknown("stop_kind", text))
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
        let state = self.state(began_at)?;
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
        Ok(Sighting::from_parts(subject, began_at, state))
    }
}
