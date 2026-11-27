-- The current state of every job and lease, and the append-only record of
-- what happened. Times are microseconds since the Unix epoch, lengths of time
-- are microseconds, ids are UUIDs in their hyphenated text form. A column a
-- state does not own is NULL. Columns holding a JSON document are named in
-- the module doc of `store_sqlite`.

CREATE TABLE jobs (
    id              TEXT    NOT NULL PRIMARY KEY,
    owner_name      TEXT    NOT NULL,
    owner_evidence  TEXT    NOT NULL,
    work            TEXT    NOT NULL,
    workspace       TEXT    NOT NULL,
    class           TEXT    NOT NULL,
    priority        INTEGER NOT NULL,
    status          TEXT    NOT NULL,
    queued_at       INTEGER NOT NULL,
    seen_at         INTEGER,
    started_at      INTEGER,
    ended_at        INTEGER,
    lease_id        TEXT,
    job_end         TEXT,
    cancel_reason   TEXT,
    waiter_expiry   TEXT,
    lease_expiry    TEXT
) STRICT;

CREATE INDEX jobs_by_status ON jobs (status, queued_at, id);

CREATE TABLE leases (
    id               TEXT    NOT NULL PRIMARY KEY,
    job_id           TEXT    NOT NULL,
    lane             TEXT    NOT NULL,
    class            TEXT    NOT NULL,
    holder_name      TEXT    NOT NULL,
    holder_evidence  TEXT    NOT NULL,
    work_kind        TEXT    NOT NULL,
    granted_at       INTEGER NOT NULL,
    status           TEXT    NOT NULL,
    heartbeat_at     INTEGER,
    heartbeat_within INTEGER,
    ended_at         INTEGER,
    expiry           TEXT
) STRICT;

CREATE INDEX leases_by_status ON leases (status, granted_at, id);

CREATE TABLE events (
    seq     INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    job_id  TEXT    NOT NULL,
    at      INTEGER NOT NULL,
    kind    TEXT    NOT NULL,
    detail  TEXT
) STRICT;

CREATE INDEX events_by_job ON events (job_id, seq);

CREATE TRIGGER events_no_update BEFORE UPDATE ON events
BEGIN
    SELECT RAISE(ABORT, 'events are append-only');
END;

CREATE TRIGGER events_no_delete BEFORE DELETE ON events
BEGIN
    SELECT RAISE(ABORT, 'events are append-only');
END;
