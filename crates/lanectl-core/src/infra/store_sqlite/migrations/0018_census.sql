-- What the census keeps between runs, and the path a sweep ran by.
--
-- `census_runs` holds at most one row, the time of the last census, and the
-- tables `census_dirs`, `census_held` and `census_unreadable` hold what that
-- census found: the largest directories with their placement against the
-- ledger and the listed directory each lies in, the size of the root of each
-- holding (empty when it could not be read) with the listed directory it lies
-- in, and the directories that could not be read. They are replaced together,
-- whole, by the next census. `census_reported` holds the directories already
-- reported with the residual each was last reported at, and `holding_warnings`
-- the holdings warned about now with when the warning entered; both are
-- replaced whole by every census.
--
-- `watch_events` gets two columns for the events of a sweep: `sweep_path` is
-- `free` or `holding`, and `sweep_holding` names the holding in the second
-- case. A row written before this migration has neither, which reads as a
-- sweep that no holding names. The append-only triggers are as they were.
--
-- A lanectl that does not know this migration cannot open a store that has it
-- (the schema is newer than the program).

CREATE TABLE census_runs (
    id  INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    at  INTEGER NOT NULL
) STRICT;

CREATE TABLE census_dirs (
    dir        TEXT    NOT NULL PRIMARY KEY,
    size       INTEGER NOT NULL,
    placement  TEXT    NOT NULL,
    holding    TEXT,
    parent     TEXT
) STRICT;

CREATE TABLE census_held (
    holding  TEXT    NOT NULL PRIMARY KEY,
    size     INTEGER,
    within   TEXT
) STRICT;

CREATE TABLE census_unreadable (
    dir  TEXT NOT NULL PRIMARY KEY
) STRICT;

CREATE TABLE census_reported (
    dir       TEXT    NOT NULL PRIMARY KEY,
    residual  INTEGER NOT NULL
) STRICT;

CREATE TABLE holding_warnings (
    holding  TEXT    NOT NULL PRIMARY KEY,
    since    INTEGER NOT NULL
) STRICT;

ALTER TABLE watch_events ADD COLUMN sweep_path TEXT;
ALTER TABLE watch_events ADD COLUMN sweep_holding TEXT;
