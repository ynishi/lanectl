-- Where the guard found a process when it first saw it. `sightings` gets three
-- columns: `cwd`, the working directory as the process table resolved it, and
-- `workspace`, the innermost known workspace around it (both NULL when there
-- is none to say), and `place`, which says how to read them: `at` (a
-- directory was read; `workspace` is NULL when it is in no workspace),
-- `cwd_unreadable`, `not_resolved` or `gone` (the reason it could not be
-- told), or `not_recorded`.
--
-- A row that an earlier migration wrote has no place, and `not_recorded` says
-- so: it is not `cwd_unreadable`, which says it was asked. The default does
-- that for every row that exists now, so no row is rewritten and none is lost.
-- The names are the domain's (`Place::name`); the table has no CHECK on one,
-- and the row parser is the only check, as for the states of a sighting.
--
-- The guard's rows of `watch_events` keep the place in their `detail` document
-- (an event is append-only, so a row written before this migration is never
-- changed): a document without it is read as `not_recorded`.

ALTER TABLE sightings ADD COLUMN cwd TEXT;

ALTER TABLE sightings ADD COLUMN workspace TEXT;

ALTER TABLE sightings ADD COLUMN place TEXT NOT NULL DEFAULT 'not_recorded';
