-- The indexes that reading the record back (`history`, `log`) asks for. Both
-- read the newest rows from a time on, so each index is the order the read
-- wants: `events` and `watch_events` by time and then by the order they were
-- appended in, and the jobs that ended by when they ended and then by id.
-- Nothing else changes: no column, no row, and the triggers that keep the
-- events append-only are as they were.

CREATE INDEX events_by_at ON events (at, seq);

CREATE INDEX watch_events_by_at ON watch_events (at, seq);

CREATE INDEX jobs_by_ended ON jobs (ended_at, id);
