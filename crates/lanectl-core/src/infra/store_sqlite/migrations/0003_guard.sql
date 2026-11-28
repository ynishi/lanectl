-- What the guard follows. `sightings` is one row per sighting of a process
-- that no lease covered: the process is told apart from a later one that
-- reuses its id by `started_at`, and a later sighting of the same process, after
-- an earlier one ended, is another row because `began_at` (when the process
-- was first judged outside a lease in that run of readings) is part of the key.
-- A row is never replaced by a later sighting; an ended row stays as the record
-- `status` shows as recently cleared. `at` is the time of the state: when it was
-- flagged, or when it ended; it is NULL for a suspected one, whose time is
-- `began_at`. `end_reason` is set only for an ended row. `args` is a JSON array
-- of strings. `lease_loads` holds, per lease, how many rounds had build entries
-- below it, how many had two or more at once, and the most at once. Times are
-- microseconds since the Unix epoch.

CREATE TABLE sightings (
    pid         INTEGER NOT NULL,
    started_at  INTEGER NOT NULL,
    began_at    INTEGER NOT NULL,
    state       TEXT    NOT NULL CHECK (state IN ('suspected', 'flagged', 'ended')),
    at          INTEGER,
    end_reason  TEXT,
    recipe      TEXT    NOT NULL,
    program     TEXT    NOT NULL,
    args        TEXT    NOT NULL,
    PRIMARY KEY (pid, started_at, began_at)
) STRICT;

CREATE INDEX sightings_by_state ON sightings (state, at, began_at);

CREATE TABLE lease_loads (
    lease_id            TEXT    NOT NULL PRIMARY KEY,
    ticks_with_entries  INTEGER NOT NULL,
    ticks_shared        INTEGER NOT NULL,
    max_entries         INTEGER NOT NULL
) STRICT;
