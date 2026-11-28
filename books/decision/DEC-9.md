---
id: "01a2203f-20ff-7225-8574-e30f5c8893e3"
key: "DEC-9"
rejected: ["A daemon that the command talks to over a socket", "Separate programs for the guard and for the health check", "Writing what the guard and the health check see into the events of jobs"]
serves: ["REQ-7", "REQ-9"]
title: "One daemon per state directory runs the guard, the health check and the reactions as loops of one process, on the same store as the command"
---
`lanectl daemon` runs in the foreground and is started by the service manager of the platform. A file lock in the state directory makes it the only one; a second daemon ends with a message. It reads and writes the same store as the command, through the same transactions, and collects dead leases with the same use case (DEC-2). Its work is three loops inside one process: a short one for the guard, a long one for collecting and for the health check, and one that runs reactions, so that a long removal or an outside command never delays the guard. A loop is interrupted only while it sleeps between two rounds. On a signal the loops end, a running reaction is given a set time, and the daemon records that it stopped.

What the guard and the health check see has no job, so it is recorded as events of its own kind, apart from the events of jobs, whose rule is that each belongs to one change of one job (DEC-4).

A socket was rejected: the store already serialises the writers, and a command must work when no daemon runs. Separate programs were rejected: they would read the process table twice and need two registrations. The events of jobs were rejected as the place for these records: an event without a job would break the rule that the record of a job is the list of its changes.
