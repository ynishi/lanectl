---
id: "01a21af6-73f1-77ca-ae49-fa94548a3bee"
key: "DEC-1"
rejected: ["Judge the owner alive by its process id alone", "Expire every lease after a fixed time", "End a lease whose heartbeat is late although its owner's process is alive"]
serves: ["REQ-1"]
title: "A lease lives while a process of its owner is alive, ends when none is, and falls back to its heartbeat only when that cannot be known"
---
A lease records the processes that stand for its owner, each by its process id together with that process's start time. While one of them is alive, the lease is alive, whatever its heartbeat says. When none of them is alive any more (the id is gone, or it belongs to a process with another start time), the lease ends. Only when that cannot be known (a process cannot be read or has not been observed, or the owner named no process at all) is the lease judged by its heartbeat, and it ends when the last heartbeat is older than the lease allows. Granting and ending leases happen in one store transaction, so two leases never hold one slot.

A waiting job is judged more strictly: it leaves the queue when its owner is gone, and also when it has not polled for longer than the settings allow, even if its owner is alive. Nothing is running for a waiting job, so dropping it loses no work, and a stopped waiter must not block the jobs behind it.

A process id alone was rejected: process ids are reused, and a new process with an old id would keep a dead owner's lease alive. A fixed time limit was rejected: a long build is not a dead owner, and cutting it short would waste the run. Ending a lease on a late heartbeat while its owner's process is alive was rejected: a machine that sleeps or a store that is busy delays a heartbeat, and the slot would be handed on while the build still runs, so the capacity would be exceeded without anyone seeing it.
