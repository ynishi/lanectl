---
id: "01a21b0c-1d4d-7538-8e45-0f0be6abcf17"
key: "DEC-2"
rejected: ["Leave collecting dead leases to the daemon alone", "End the child process when the lease is found expired", "Report lanectl's own failures with small exit codes such as 1 and 2"]
serves: ["REQ-2", "REQ-1"]
title: "The run command is its own lease holder, and every writing command first collects dead leases"
---
`lanectl run` queues a job, waits for a slot, starts the command line in a process group of its own, and records the end. While the command line runs, the lease's holder is stood for by two processes, each by its process id and start time: the `lanectl run` process itself, and the command line it started, added as soon as it is running. `lanectl run` also renews the lease's heartbeat. If `lanectl run` is killed, the lease lives on while the command line runs, and ends by DEC-1 when that is gone too, so the slot is not handed on under a build that is still running. A command line that cannot be added to the lease is stopped at once, while it has done little.

Collecting is one use case: it ends the leases, and drops the waiting jobs, whose owners are gone. Every command that writes calls it first, inside the same store transaction as its own work, with the owners' processes observed beforehand. So a dead holder's slot is free for the next command even when no daemon runs, and the daemon, when there is one, calls the same use case on its cadence.

`lanectl run` ends with the command line's exit code, or 128 plus the signal number. Its own results use the codes of timeout(1): 124 when the wait for a slot timed out, 125 when lanectl itself failed, 126 and 127 when the command line could not be started. An interrupt or a termination signal sent to `lanectl run` is passed to the command line's process group.

A hold taken with `lanectl acquire` names the process that holds it, or lives by its heartbeat alone and ends when the heartbeat is not renewed in time. It is given back, and renewed, by the id of its lease; the lease of a command line that `lanectl run` started cannot be given back from outside.

Leaving collection to the daemon was rejected: the first version has no daemon, and REQ-1 must hold without one. Ending the child when its lease is found expired was rejected: the build is still doing useful work, and the fault is in the record, which is reported instead. Small exit codes for lanectl's own failures were rejected: they could not be told from the command line's.
