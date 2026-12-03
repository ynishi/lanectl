-- A keep that lapses once its place has gone unused for a while. `keeps` gets
-- a column `idle`: the length of time (microseconds) the place of the keep may
-- go unused before the daemon removes the keep, empty for a keep that does not
-- lapse that way. A keep ends in one way at most, so a row may have `until` or
-- `idle`, or neither, and never both; a CHECK refuses a row with both.
--
-- SQLite cannot add a CHECK that names two columns to a table that exists, so
-- `keeps` is built again: the old rows are copied as they are, each with no
-- `idle`, which is what they meant.
--
-- A lanectl that does not know this migration cannot open a store that has it
-- (the schema is newer than the program).

CREATE TABLE keeps_new (
    id           TEXT    NOT NULL PRIMARY KEY,
    path         TEXT    NOT NULL,
    owner        TEXT    NOT NULL,
    declared_at  INTEGER NOT NULL,
    until        INTEGER,
    idle         INTEGER,
    UNIQUE (path, owner),
    CHECK (until IS NULL OR idle IS NULL)
) STRICT;

INSERT INTO keeps_new (id, path, owner, declared_at, until, idle)
    SELECT id, path, owner, declared_at, until, NULL FROM keeps;

DROP TABLE keeps;

ALTER TABLE keeps_new RENAME TO keeps;
