-- The directories the census did not look at, or not at all of, and why.
--
-- `census_withheld` is a part of what the last census found, like
-- `census_unreadable`, and is replaced whole with it by the next census. `why`
-- is `protected` (a place the operating system protects: not entered),
-- `short_of_protected` (a listed directory with such a place in it: its size
-- leaves that place out) or `home_unknown` (a scan root that could not be told
-- apart from a protected place, because the home directory is not known: not
-- walked). None of these is a read that failed, and a directory may have more
-- than one reason.
--
-- A lanectl that does not know this migration cannot open a store that has it
-- (the schema is newer than the program).

CREATE TABLE census_withheld (
    dir  TEXT NOT NULL,
    why  TEXT NOT NULL,
    PRIMARY KEY (dir, why)
) STRICT;
