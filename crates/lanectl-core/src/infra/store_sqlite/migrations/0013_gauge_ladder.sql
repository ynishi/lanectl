-- Two levels for a watched resource, and more than one disk. What the health
-- check follows is now two tables: `gauge_states` is one row per watched thing,
-- and `gauge_levels` is one row per level of it that is not normal.
--
-- `gauge_states.gauge` is the thing's name (`disk`, `disk:data`, `memory`,
-- `swap`): the name is an open set, so no CHECK holds it, and a name that no
-- thing has is refused when the row is read. `probe` says whether the thing
-- can be read (`readable`, `failing`, `failing_reported`) and `probe_since` is
-- when the reads began to fail, set unless it is `readable`. `read_at` is when
-- it was last read successfully, empty until then (a thing with no `read_at`
-- was never read, whatever its levels say). `subject` is what the row was
-- judged for: the path of the rule for a disk, empty for the others; a row whose
-- subject is not the rule's now is not the rule's.
--
-- `gauge_levels` has a row for each level that is `pending` or `alerting`; a
-- level with no row is normal. `level` is the level's name (`warning`,
-- `critical`), `since` is when the shortage began and `notified_at` is when an
-- alert was last recorded, set only for `alerting`. Times are microseconds
-- since the Unix epoch. A level row belongs to its `gauge` row and is written
-- and deleted with it, in one transaction; no foreign key joins them, as none
-- joins any other table here.
--
-- SQLite cannot change a primary key or a CHECK, so `gauge_states` is built
-- again: the old rows are copied, the `kind` of a row becoming its `gauge`, and
-- a row whose `state` was not `normal` becomes a `warning` row of
-- `gauge_levels`. The old table allowed a row that was not normal and had no
-- `since`, though such a row could not be read before. It is carried over as
-- normal (it gets no level row), so that the copy cannot fail and stop the
-- store from opening; the gauge starts again from its next reading.

CREATE TABLE gauge_states_new (
    gauge        TEXT    NOT NULL PRIMARY KEY,
    probe        TEXT    NOT NULL CHECK (probe IN ('readable', 'failing', 'failing_reported')),
    probe_since  INTEGER,
    read_at      INTEGER,
    subject      TEXT
) STRICT;

CREATE TABLE gauge_levels (
    gauge        TEXT    NOT NULL,
    level        TEXT    NOT NULL CHECK (level IN ('warning', 'critical')),
    state        TEXT    NOT NULL CHECK (state IN ('pending', 'alerting')),
    since        INTEGER NOT NULL,
    notified_at  INTEGER,
    PRIMARY KEY (gauge, level)
) STRICT;

INSERT INTO gauge_states_new (gauge, probe, probe_since, read_at, subject)
    SELECT kind, probe, probe_since, read_at, subject FROM gauge_states;

INSERT INTO gauge_levels (gauge, level, state, since, notified_at)
    SELECT kind, 'warning', state, since, notified_at FROM gauge_states
    WHERE state <> 'normal' AND since IS NOT NULL;

DROP TABLE gauge_states;

ALTER TABLE gauge_states_new RENAME TO gauge_states;
