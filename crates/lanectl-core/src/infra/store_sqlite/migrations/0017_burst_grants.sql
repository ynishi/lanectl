-- The index that finds the last slot granted above a lane's capacity. Such a
-- grant is a `lease_granted` event whose detail is `burst`; a grant within the
-- capacity keeps the NULL detail every grant had before, so no row changes.
-- The queue asks for the time of the last one on every poll while some lane
-- has a burst, and the events only grow, so the index holds those rows alone.
-- Nothing else changes: no column, no row, and the triggers that keep the
-- events append-only are as they were.

CREATE INDEX events_burst_grants ON events (at)
    WHERE kind = 'lease_granted' AND detail = 'burst';
