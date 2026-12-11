---
id: "01a225c4-c3a4-72d2-a9b2-12ce7ff89000"
key: "DEC-17"
rejected: ["A health rule with a threshold that always alerts, to get a tool started on a clock", "Terms and an interval for each reaction of a schedule", "Keeping when a schedule last ran only in the daemon's memory", "Running at a start every interval that was missed while the daemon was down", "Handing every due schedule on in one round", "Keeping an order that arrives while another runs", "Abandoning a cleaning whose limit came", "A limit of time as one of the terms of a reaction"]
serves: ["REQ-16"]
title: "A schedule is a second maker of orders with an owner of its own, falls due from stored times, is handed on one at a time after the alerts, and is started as a whole; a limit of time sits beside the cooldown"
---
This widens DEC-10 and DEC-15; DEC-43 took the condition away and the disk's own reaction loop took the disk's orders out of the ranking described here.

A schedule has a name, an interval, a limit of time that must be written, and one or more reactions: a command, or a cleaning, which runs the reclaim of space at warning pressure (DEC-42), as the first level of a disk rule does. It has no condition: the `when` (always, or quiet) it had is refused as removed (DEC-43).

An order now has an owner: a gauge, or a schedule. The order of a schedule is made by one function of the schedule and its fields cannot be set from outside the health module, so nothing else can make one. The events of reactions carry the owner; a stored event names a resource or a schedule, never both, and one function of the owner writes and reads that. What a reaction does, a command or a cleaning, is one value with one table of names, used by the settings, the store and the output.

Two times are kept for a schedule, each with one writer: when a daemon first saw it in the settings, written once by the round, and when it was last started, written by the reaction loop in the record the terms of a reaction already use. It is due when the later of the two plus the interval has passed. A daemon restarted more often than the interval does not start it early, a clock set back holds it until the real time has passed, and after a long stop it is due once.

One function orders a round: every alert first, and no schedule in a round that has an alert. A disk alert is not among them: its order goes to the disk's own reaction loop before the ranking, so a disk alert and a due schedule both run in one round. With no other alert, one schedule is handed on, the one due longest, and by name when two fell due together. A schedule held back this way is not counted as offered and nothing is said; it is a candidate again in the next round. This last rule was added after review: handing on all due schedules made each one after the first be recorded as skipped for a busy loop that nothing else was using.

A due schedule is a candidate at every round until it is started. One that could not be handed on because the loop was running stays due, is said busy once for that due time, and is tried again at the next round. What the round remembers of this is kept by the loop of rounds and forgotten at a restart.

The reaction loop reads the record of a schedule once before it starts it, writes the start and runs every reaction of the list in order, going on after one that failed. When the record cannot be read or written, nothing runs, the schedule stays due and that is recorded (`Unchecked`), as for an alert's reaction.

A limit of time is not part of the cooldown: a reaction with only a limit reads no fact and keeps no record. When it comes, a command is stopped as at shutdown, and both that the limit came and how the command then ended are recorded. A cleaning is cancelled and waited for, not abandoned, because a removal must not go on after its hold is given up; the event is written when the cleaning has returned, and its time is the time it was written.

`status` works out the due time with the same function as the round, and counts schedules a daemon has seen when it decides whether its lines are from a daemon that no longer runs.

Rejected. A rule that always alerts repeats on the alert's clock, shows a shortage that is none, and cannot wait for quiet without also delaying real alerts. Terms per reaction of a schedule would let half of a schedule run. Memory alone starts every schedule at each restart. Making up missed intervals runs heavy tools in a row after a night off. Handing on all due schedules records skips that are not real. Keeping orders is what DEC-10 rejected, and a kept order would run against facts that have changed. An abandoned cleaning removes files with no hold. A limit among the terms would make a reaction with only a limit keep a record and be refused when written twice.

Known and accepted. A removal that has started cannot be interrupted, so a cleaning can outlast its limit by the time one removal takes. While the reactions of a schedule run, the order of an alert other than the disk's is not started and is made again at each round until the loop is free (DEC-43); a schedule's limit should be shorter than such an alert may wait. A disk alert does not wait for it. A schedule's cleaning and a disk alert's cleaning can run at the same time. A clock set far back holds a schedule for as long. Two schedules that always fall due together take turns, one a round.
