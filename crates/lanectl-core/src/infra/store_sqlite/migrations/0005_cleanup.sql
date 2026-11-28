-- The workspaces held for a cleaning. `cleanings` has one row per hold, keyed
-- by the workspace being cleaned (`target`): `workspaces` is the JSON array of
-- every key the hold covers, the target and the known workspaces that overlap
-- it, in key order; `holder_name` and `holder_evidence` are the owner that holds
-- it and the process that proves it is alive (the document `store_sqlite`
-- names, always with at least one process); `began_at` and `until` are when the
-- hold began and when it ends at the latest. Times are microseconds since the
-- Unix epoch. A row is removed when its cleaning ends and when a reap finds
-- its holder gone or its time up.

CREATE TABLE cleanings (
    target           TEXT    NOT NULL PRIMARY KEY,
    workspaces       TEXT    NOT NULL,
    holder_name      TEXT    NOT NULL,
    holder_evidence  TEXT    NOT NULL,
    began_at         INTEGER NOT NULL,
    until            INTEGER NOT NULL
) STRICT;
