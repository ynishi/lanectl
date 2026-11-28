-- The keeps that `lanectl keep` declared: places whose build output must not
-- be removed. `keeps` has one row per declaration, keyed by `id`, a surrogate
-- key (the text of a version 7 UUID) that lets a report and the store point at
-- one declaration; what a declaration says is its `path` and its `owner`, and
-- there is one for each pair, so an owner declaring a path again replaces
-- their own row (its `until` and `declared_at`, with the same `id`) and
-- another owner's row stands beside it. `path` is the absolute path as the
-- entry wrote it; `declared_at` is when it was declared, last; `until` is when
-- it ends, empty when it does not. Times are microseconds since the Unix
-- epoch. The keeps that the settings name (`cleanup.keep`) are not stored:
-- they are made each time the settings are read. The new kinds of
-- `watch_events` need no change here: its `kind` and `detail` columns are free
-- text.

CREATE TABLE keeps (
    id           TEXT    NOT NULL PRIMARY KEY,
    path         TEXT    NOT NULL,
    owner        TEXT    NOT NULL,
    declared_at  INTEGER NOT NULL,
    until        INTEGER,
    UNIQUE (path, owner)
) STRICT;
