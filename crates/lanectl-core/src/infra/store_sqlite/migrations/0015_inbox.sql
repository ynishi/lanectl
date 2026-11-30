-- What is written down for the owners who worked in a place that was removed,
-- and how far the push loop of the daemon has got.
--
-- `inbox` holds one note for each owner and each event of the daemon, written in
-- the same transaction as the event. A note holds no words: it points at its
-- event by `event_seq` (`watch_events.seq`), and what it says is made from the
-- event when it is read. `owner` is the name of the owner the note is for.
-- `at` is when the note was written and `read_at` when it was read (microseconds
-- since the Unix epoch), NULL while it is not. Rows are not removed.
--
-- `push_cursor` holds at most one row: the `seq` of the last event of the daemon
-- that the push loop has dealt with. The loop reads the events after it. A
-- daemon that finds no row starts one at the newest event, so an event from
-- before there was a loop is not delivered.
--
-- A lanectl that does not know this migration cannot open a store that has it
-- (the schema is newer than the program), so an older lanectl and a newer one
-- cannot share a state directory once the newer one has opened it.

CREATE TABLE inbox (
    id         INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    owner      TEXT    NOT NULL,
    event_seq  INTEGER NOT NULL REFERENCES watch_events (seq),
    at         INTEGER NOT NULL,
    read_at    INTEGER,
    UNIQUE (owner, event_seq)
) STRICT;

CREATE INDEX inbox_by_owner ON inbox (owner, read_at, id);
CREATE INDEX inbox_by_event ON inbox (event_seq);

CREATE TABLE push_cursor (
    id   INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    seq  INTEGER NOT NULL
) STRICT;
