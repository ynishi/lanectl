-- What is kept of each reaction of an alert that runs under terms (`when`,
-- `min_interval`). `reaction_runs` is one row per reaction, replaced whenever
-- its record changes: `key` names the reaction (the resource and what it does,
-- `ReactionKey`), `last_attempt_at` is when it was last started or tried to be
-- (also when its program could not start), empty until it ran once.
-- `waiting_reason` is the name of the sort of reason it waits for now and
-- `waiting_since` is when that was first said; both are set together or both
-- empty. The names are the domain's (`SkipKind`) and are checked when a row is
-- read back, not here. Times are microseconds since the Unix epoch. A row is
-- never deleted: one whose reaction is no longer written is simply not read.

CREATE TABLE reaction_runs (
    key              TEXT    NOT NULL PRIMARY KEY,
    last_attempt_at  INTEGER,
    waiting_reason   TEXT,
    waiting_since    INTEGER,
    CHECK ((waiting_reason IS NULL) = (waiting_since IS NULL))
) STRICT;
