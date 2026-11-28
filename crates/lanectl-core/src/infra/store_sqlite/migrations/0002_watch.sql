-- What the daemon does and whether it runs. `watch_events` is the daemon's own
-- append-only record: it is about no job, so it is not in `events`. `daemon_beat`
-- holds at most one row, the daemon that last started, replaced at every round.
-- Times are microseconds since the Unix epoch. `holder_evidence` is the JSON
-- document the module doc of `store_sqlite` names.

CREATE TABLE watch_events (
    seq     INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    at      INTEGER NOT NULL,
    kind    TEXT    NOT NULL,
    detail  TEXT
) STRICT;

CREATE TRIGGER watch_events_no_update BEFORE UPDATE ON watch_events
BEGIN
    SELECT RAISE(ABORT, 'watch events are append-only');
END;

CREATE TRIGGER watch_events_no_delete BEFORE DELETE ON watch_events
BEGIN
    SELECT RAISE(ABORT, 'watch events are append-only');
END;

CREATE TABLE daemon_beat (
    id               INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    holder_name      TEXT    NOT NULL,
    holder_evidence  TEXT    NOT NULL,
    started_at       INTEGER NOT NULL,
    beat_at          INTEGER NOT NULL
) STRICT;
