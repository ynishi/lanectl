-- What the daemon started with. `daemon_run` holds at most one row, written in
-- the same transaction as `daemon_beat` when a daemon starts and replaced at the
-- next start: the program the daemon runs (the path it is shown by, a mark of
-- what the file looked like, which says only whether two files are the same), and
-- what its settings were built from.
--
-- `holder_name`, `holder_evidence` and `started_at` name the daemon that wrote
-- the row, the same values its beat starts with; a row that no beat names was
-- left by a daemon of an earlier lanectl and is not read as the running daemon's.
-- `program_mark` is `read`, `missing` (no such file) or `unread` (it could not be
-- looked at); `program_mark_text` is the mark, set only for `read`.
--
-- `input` is `recorded` or `withheld`. A `recorded` row holds `env` (a JSON array
-- of [name, value] pairs: the variables that start with `LANECTL_`, in name
-- order) and, when there was a settings file, `file_shown` (its path) and
-- `file_text` (what it held, byte for byte); a `withheld` row holds `withheld`,
-- why nothing was recorded (`not_owner`, `could_not_tighten`), and none of
-- those. The row carries the text of a settings file and the values of
-- variables that may hold a token, so the daemon writes it only into a state
-- directory that only its owner can read.

CREATE TABLE daemon_run (
    id                INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    holder_name       TEXT    NOT NULL,
    holder_evidence   TEXT    NOT NULL,
    started_at        INTEGER NOT NULL,
    version           TEXT    NOT NULL,
    program_shown     TEXT    NOT NULL,
    program_mark      TEXT    NOT NULL CHECK (program_mark IN ('read', 'missing', 'unread')),
    program_mark_text TEXT,
    input             TEXT    NOT NULL CHECK (input IN ('recorded', 'withheld')),
    withheld          TEXT    CHECK (withheld IN ('not_owner', 'could_not_tighten')),
    file_shown        TEXT,
    file_text         TEXT,
    env               TEXT
) STRICT;
