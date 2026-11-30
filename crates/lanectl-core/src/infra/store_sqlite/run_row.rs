//! What the daemon started with, as the one row of `daemon_run`, and back.
//!
//! ```text
//!   write: DaemonRun ──RunRow::from_run──> RunRow ──params──> INSERT OR REPLACE (id = 1)
//!   read:  SELECT ──RunRow::from_row──> RunRow ──into_run──> DaemonRun
//! ```
//!
//! # Invariants
//!
//! - The table holds at most one row, whose `id` is 1, so a write replaces the
//!   record of the daemon before it.
//! - The holder is the same document as the holder of a beat (`EvidenceDto`),
//!   and the row names the daemon by it and by the start time, so
//!   `DaemonRun::belongs_to` can compare it with a beat.
//! - The mark of the program is a tag and, for a mark that was read, its text;
//!   the text is set exactly for `read`. The input is a tag; what was recorded
//!   (the file and the variables) is set exactly for `recorded`, and the reason
//!   exactly for `withheld`. A row that does not fit this is refused as corrupt,
//!   never read as something near it.
//! - The text of the settings file is stored byte for byte, so the settings
//!   built from a stored record are the ones built from the file the daemon
//!   read. Domain values have no serde: the variables are written as a JSON
//!   array of pairs from here.

use rusqlite::Row;

use super::codes::{self, EvidenceDto, RowError, Tag, from_json, time, timestamp, to_json};
use crate::app::{FileInput, Input, RunInput, RunRecord};
use crate::domain::ids::OwnerName;
use crate::domain::owner::Owner;
use crate::domain::watch::{DaemonRun, Mark, ProgramSeen, RunOf, Withheld};

/// The columns of `daemon_run` that [`RunRow`] holds, in order (not `id`).
pub(super) const COLUMNS: &str = "holder_name, holder_evidence, started_at, version, \
    program_shown, program_mark, program_mark_text, input, withheld, file_shown, file_text, env";

const READ: &str = "read";
const MISSING: &str = "missing";
const UNREAD: &str = "unread";
const RECORDED: &str = "recorded";
const WITHHELD: &str = "withheld";

tags!(Withheld {
    (Withheld::NotOwner) => "not_owner",
    (Withheld::CouldNotTighten) => "could_not_tighten",
});

/// The row of `daemon_run`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct RunRow {
    pub(super) holder_name: String,
    pub(super) holder_evidence: String,
    pub(super) started_at: i64,
    pub(super) version: String,
    pub(super) program_shown: String,
    pub(super) program_mark: &'static str,
    pub(super) program_mark_text: Option<String>,
    pub(super) input: &'static str,
    pub(super) withheld: Option<&'static str>,
    pub(super) file_shown: Option<String>,
    pub(super) file_text: Option<String>,
    pub(super) env: Option<String>,
}

/// The row as read, before its tags are checked.
#[derive(Debug)]
pub(super) struct StoredRunRow {
    holder_name: String,
    holder_evidence: String,
    started_at: i64,
    version: String,
    program_shown: String,
    program_mark: String,
    program_mark_text: Option<String>,
    input: String,
    withheld: Option<String>,
    file_shown: Option<String>,
    file_text: Option<String>,
    env: Option<String>,
}

impl RunRow {
    /// The row a record is stored as.
    pub(super) fn from_run(record: &RunRecord) -> Result<Self, RowError> {
        let run = &record.run;
        let (program_mark, program_mark_text) = match &run.program.mark {
            Mark::Read(text) => (READ, Some(text.clone())),
            Mark::Missing => (MISSING, None),
            Mark::Unread => (UNREAD, None),
        };
        let mut row = Self {
            holder_name: run.of.holder.name().as_str().to_owned(),
            holder_evidence: to_json(
                &EvidenceDto::from_domain(run.of.holder.evidence()),
                "holder_evidence",
            )?,
            started_at: time(run.of.started_at),
            version: run.version.clone(),
            program_shown: run.program.shown.clone(),
            program_mark,
            program_mark_text,
            input: RECORDED,
            withheld: None,
            file_shown: None,
            file_text: None,
            env: None,
        };
        match &record.input {
            Input::Recorded(RunInput { file, env }) => {
                if let Some(file) = file {
                    row.file_shown = Some(file.shown.clone());
                    row.file_text = Some(file.text.clone());
                }
                row.env = Some(to_json(env, "env")?);
            }
            Input::Withheld(reason) => {
                row.input = WITHHELD;
                row.withheld = Some(reason.tag());
            }
        }
        Ok(row)
    }
}

impl StoredRunRow {
    /// Reads the row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            holder_name: row.get(0)?,
            holder_evidence: row.get(1)?,
            started_at: row.get(2)?,
            version: row.get(3)?,
            program_shown: row.get(4)?,
            program_mark: row.get(5)?,
            program_mark_text: row.get(6)?,
            input: row.get(7)?,
            withheld: row.get(8)?,
            file_shown: row.get(9)?,
            file_text: row.get(10)?,
            env: row.get(11)?,
        })
    }

    /// The record this row holds.
    pub(super) fn into_run(self) -> Result<RunRecord, RowError> {
        let evidence = from_json::<EvidenceDto>(&self.holder_evidence, "holder_evidence")?
            .into_domain("holder_evidence")?;
        let holder = Owner::new(
            codes::name(self.holder_name, "holder_name", OwnerName::restore)?,
            evidence,
        );
        let mark = match (self.program_mark.as_str(), self.program_mark_text) {
            (READ, Some(text)) => Mark::Read(text),
            (MISSING, None) => Mark::Missing,
            (UNREAD, None) => Mark::Unread,
            (READ | MISSING | UNREAD, _) => {
                return Err(RowError::Shape {
                    column: "program_mark_text",
                    state: self.program_mark.clone(),
                });
            }
            (other, _) => {
                return Err(RowError::Tag {
                    column: "program_mark",
                    value: other.to_owned(),
                });
            }
        };
        let input = match self.input.as_str() {
            RECORDED => {
                let file = match (self.file_shown, self.file_text) {
                    (Some(shown), Some(text)) => Some(FileInput { shown, text }),
                    (None, None) => None,
                    _ => {
                        return Err(RowError::Shape {
                            column: "file_text",
                            state: self.input.clone(),
                        });
                    }
                };
                let env = match (self.env, self.withheld) {
                    (Some(env), None) => from_json::<Vec<(String, String)>>(&env, "env")?,
                    _ => {
                        return Err(RowError::Shape {
                            column: "env",
                            state: self.input.clone(),
                        });
                    }
                };
                Input::Recorded(RunInput { file, env })
            }
            WITHHELD => match (self.withheld, self.file_shown, self.file_text, self.env) {
                (Some(reason), None, None, None) => {
                    Input::Withheld(Withheld::from_tag("withheld", &reason)?)
                }
                _ => {
                    return Err(RowError::Shape {
                        column: "withheld",
                        state: self.input.clone(),
                    });
                }
            },
            other => {
                return Err(RowError::Tag {
                    column: "input",
                    value: other.to_owned(),
                });
            }
        };
        Ok(RunRecord {
            run: DaemonRun {
                of: RunOf {
                    holder,
                    started_at: timestamp(self.started_at),
                },
                version: self.version,
                program: ProgramSeen {
                    shown: self.program_shown,
                    mark,
                },
            },
            input,
        })
    }
}
