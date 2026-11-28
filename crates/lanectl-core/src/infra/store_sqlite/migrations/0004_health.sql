-- What the health check follows. `gauge_states` is one row per watched
-- resource, replaced whenever its state changes: `kind` is the resource
-- (`disk`, `memory`, `swap`), `state` says whether it is short (`normal`,
-- `pending`, `alerting`) and `since` is when the shortage began, set unless the
-- state is `normal`. `notified_at` is when an alert was last recorded, set only
-- for `alerting`. `probe` says whether the resource can be read (`readable`,
-- `failing`, `failing_reported`) and `probe_since` is when the reads began to
-- fail, set unless it is `readable`. `read_at` is when the resource was last
-- read successfully, empty until then (a resource with no `read_at` was never
-- read, whatever its `state` says). `subject` is what the row was judged for:
-- the path of the rule for `disk`, empty for the other kinds; a row whose
-- subject is not the rule's now is not the rule's. Times are microseconds since
-- the Unix epoch. The new kinds of `watch_events` need no change here: its
-- `kind` and `detail` columns are free text.

CREATE TABLE gauge_states (
    kind         TEXT    NOT NULL PRIMARY KEY CHECK (kind IN ('disk', 'memory', 'swap')),
    state        TEXT    NOT NULL CHECK (state IN ('normal', 'pending', 'alerting')),
    since        INTEGER,
    notified_at  INTEGER,
    probe        TEXT    NOT NULL CHECK (probe IN ('readable', 'failing', 'failing_reported')),
    probe_since  INTEGER,
    read_at      INTEGER,
    subject      TEXT
) STRICT;
