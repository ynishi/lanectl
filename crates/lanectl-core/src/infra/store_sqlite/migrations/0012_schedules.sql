-- When a daemon first found each schedule (`[[health.schedule]]`) in its
-- settings. `schedules` is one row per schedule: `name` is the schedule's name
-- (`ScheduleName`), `first_seen_at` is when it was first seen, in microseconds
-- since the Unix epoch. The row is written once, by the round of the health
-- check, and never changed: the time a schedule was last started is kept with
-- the other reactions, in `reaction_runs`. A row is never deleted: one whose
-- schedule is no longer written is simply not read.

CREATE TABLE schedules (
    name           TEXT    NOT NULL PRIMARY KEY,
    first_seen_at  INTEGER NOT NULL
) STRICT;
