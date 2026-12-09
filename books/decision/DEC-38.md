---
id: "01a25946-9298-7a03-8b03-4f1e0c9d2a03"
key: "DEC-38"
rejected: ["One fixed limit for every lease", "The run's client decides the limit by its own clock", "End the lease at the limit and leave the command running", "No default limit: only a run that asks for one has one"]
serves: ["REQ-40", "REQ-1"]
title: "The daemon ends a run's hold at `max_hold` of its class, and the run stops its command and gives the slot back"
---
This narrows DEC-1 for runs: a run's lease still lives while its owner's process is alive, but no longer than its limit. Every other lease is as DEC-1 says.

The limit is `max_hold.<class>` in the settings file, in seconds or `"none"`: 3600 for `build` and `rust` and none for `server` and for every class the settings do not name, given in the code so that a machine with no settings file has them. `run --max-hold SECS|none` sets it for one run. The run resolves its limit (its own, else the setting of its class) and sends it with its place in the line, and again when it comes back to a daemon that restarted.

The daemon holds the lease and is the only one that decides: each time it renews a connected run's lease, `HoldLimit::overrun` compares the time since the grant with the limit, and the first time it is past, the daemon tells the run once on the run's stream (`over_limit`). The run sends SIGTERM to its command's process group, SIGKILL after `timing.signal_grace`, records the end through the daemon as at any end, so the slot is free, prints one `lanectl:` line with the limit and the time held, and exits with 123 (124 is the wait's timeout). The limit is seen at most one heartbeat interval late. `status` shows each kept run's limit after the time of its grant.

Rejected: one fixed limit for every lease is what DEC-1 rejected, since a long build is not a dead owner; a limit per class lets builds have one and servers none. A limit decided by the client's own clock is a second place that decides, and a client that hangs would never decide. Ending the lease and leaving the command running would hand the slot on while the build still runs, so the capacity would be exceeded. No default would have left the hang of F-31 as it was.
