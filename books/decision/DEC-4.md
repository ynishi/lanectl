---
id: "01a21b0c-82da-770c-9dd6-23c889f3fd6b"
key: "DEC-4"
rejected: ["Keep only the events and rebuild the state from them", "Keep a readable text file as the record"]
serves: ["REQ-4"]
title: "A job's state carries its times, and each change is written with its event in one transaction"
---
A job's state is one of queued, running, finished, cancelled or expired, and each state holds the times that belong to it: a running job has when it was queued and when it started, a finished one also when it ended and how. A change of state is a function of the domain that takes the time as a value and returns the new job together with the event of the change, or an error when the change is not allowed from the current state.

The store keeps the current state of jobs and leases in tables, and the events in a table that is only appended to. The new state and its event are written in the same transaction. The waiting time of a job is the time between its queued event and its lease, and its running time the time between its lease and its end.

Keeping only the events was rejected: every placement would rebuild the queue and the leases from the whole history, a mechanism the first version has no need for. A text file as the record was rejected: the tool before lanectl had one, without a year in its times and without limit to its growth; a readable record is made from the events when someone asks for it.
