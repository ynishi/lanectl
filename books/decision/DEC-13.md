---
id: "01a2248d-6e64-7568-8ae0-f81149ae4963"
key: "DEC-13"
rejected: ["Write the waiting notices to the log only", "Tell a nested run by an environment variable given to the child", "Keep the wait silent unless a flag asks for the notices", "Wake a waiting command the moment a slot is given back, by a signal file or a connection to the daemon"]
serves: ["REQ-12"]
title: "The position in the line is carried to the caller, one narration decides what is said and recorded, and the walk the guard uses decides what a run is inside of"
---
The position a job has in the line (how many are ahead, and why it waits) is a value that every poll carries to the waiting command; a poll that found the store busy carries none and changes nothing. Whether a wait can end is asked of the reason in one place, after every placing, for calls that wait and calls that do not: a class no lane runs and lanes that are all off cannot end, the job is cancelled in the same write with a reason of its own, and the command exits 3. A busy answer keeps meaning only that no slot is free now.

One narration, kept by the waiting loop, decides what is said: the beginning, a new kind of reason, new holders for the same kind, a repeat after `timing.wait_notice_every` (60 seconds by default) with the time waited, and the slot that came after a wait. The beginning and a new kind of reason are also written to the job's events as `job_waiting`, so their number is bounded by the changes of kind and not by time. The notices leave the use case through a port that the caller passes; the command line writes them to stderr and makes only the sentences, with the same wording of a reason that `status` uses. The existing calls without that port say nothing, as before.

What a process is below is told by the one walk the guard already uses, along the process and its parents to the nearest holder of a lease or of a cleaning. For a run it is asked about the leases of the class wanted: the nearest such lease, with no holder of a cleaning nearer, makes the run nested, and it runs in that slot without a job or a lease of its own; leases of other classes in between are passed over. When the processes or lanectl's own process cannot be read, the answer is that it cannot be told, which is said and is never taken for being outside. A lease whose holder has no process is never above a run. An `acquire` inside a lease still joins the line.

Rejected. The log alone is not seen at the default level and leaves nothing in the record. An environment variable can be copied to a process that is not below the lease and can be dropped by one that is, and would be a second answer beside the guard's. Silence by default leaves the agent with the hang it cannot tell from a wait. Waking a waiter at once needs a second channel between processes for a delay that is at most the poll interval of two seconds; it can be added when that delay is shown to matter.

Limits. Between the reading that finds a run nested and the start of its command the lease above can end, when its holder dies; the command then runs outside a lease and is the guard's to find, as a child is when the `run` above it is killed.
