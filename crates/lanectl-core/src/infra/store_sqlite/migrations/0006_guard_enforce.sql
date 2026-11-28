-- What the guard keeps when it can stop what it finds. `sightings` gets the
-- states of a finding that is being asked to stop or that could not be asked
-- (`stop_pending`, `terminating`, `killing`, `refused`) and three columns:
-- `flagged_under`, the mode a flagged sighting was flagged under (set for a
-- flagged row only); `stop_kind`, how a process is to be asked, or was refused
-- (set for a `stop_pending` and a `refused` row only); and `seen_since_kill`,
-- `0` or `1`, whether a round has seen the process since the request that it
-- cannot refuse was recorded (set for a `killing` row only). For
-- `terminating`, `killing` and `refused`, `at` is when the request, or its
-- refusal, was recorded.
--
-- Migration 0003 gave `state` a CHECK that lists the states of that time,
-- which SQLite cannot change in place, so the table is made again and its rows
-- are copied. The new table has no CHECK on a name. The names of the states,
-- of the modes, of the kinds of stop and of the reasons are the domain's, in
-- one table each, and the row parser (`sighting_row.rs`) reads them from it
-- and is the only check: a row that holds another name is reported as corrupt,
-- not accepted and not hidden by a second list kept here.
--
-- A flagged row that migration 0003 wrote was flagged under the only mode there
-- was, `shadow`: it gets that, so a daemon that is then run under `enforce`
-- flags the process again, for the whole confirming time, before it may be
-- asked to stop (rule R-G9). No row of the old table is lost, and no other
-- table is touched.

CREATE TABLE sightings_next (
    pid              INTEGER NOT NULL,
    started_at       INTEGER NOT NULL,
    began_at         INTEGER NOT NULL,
    state            TEXT    NOT NULL,
    at               INTEGER,
    end_reason       TEXT,
    flagged_under    TEXT,
    stop_kind        TEXT,
    seen_since_kill  INTEGER,
    recipe           TEXT    NOT NULL,
    program          TEXT    NOT NULL,
    args             TEXT    NOT NULL,
    PRIMARY KEY (pid, started_at, began_at)
) STRICT;

INSERT INTO sightings_next
    (pid, started_at, began_at, state, at, end_reason, flagged_under, stop_kind,
     seen_since_kill, recipe, program, args)
SELECT pid, started_at, began_at, state, at, end_reason,
       CASE WHEN state = 'flagged' THEN 'shadow' END, NULL, NULL,
       recipe, program, args
FROM sightings;

DROP TABLE sightings;

ALTER TABLE sightings_next RENAME TO sightings;

CREATE INDEX sightings_by_state ON sightings (state, at, began_at);
