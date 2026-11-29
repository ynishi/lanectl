-- How the guard came to follow a process. `sightings` gets four columns:
-- `origin`, `itself` (a heavy build that no lease covers, which is every
-- sighting there was) or `below` (a process below such a build, which the guard
-- follows with it when it is set to stop a whole tree); and `root_pid`,
-- `root_started_at` and `root_since`, which name the build it is below (the
-- process, told apart from a later one that reuses its id by its start time)
-- and the time that build was first suspected, which the confirming of a
-- process below it counts from. The three are set for a `below` row and for no
-- other.
--
-- A row that an earlier migration wrote has no origin, and `itself` says what it
-- was: the default does that for every row that exists now, so no row is
-- rewritten and none is lost. The names are the domain's (`Origin::name`); the
-- table has no CHECK on one, and the row parser is the only check, as for the
-- states and the places of a sighting.
--
-- The place of a process below a stray is `not_read`, a name of `place` that
-- needs no change here: the column has no CHECK either.

ALTER TABLE sightings ADD COLUMN origin TEXT NOT NULL DEFAULT 'itself';

ALTER TABLE sightings ADD COLUMN root_pid INTEGER;

ALTER TABLE sightings ADD COLUMN root_started_at INTEGER;

ALTER TABLE sightings ADD COLUMN root_since INTEGER;
