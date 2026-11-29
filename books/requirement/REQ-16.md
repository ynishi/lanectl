---
id: "01a225c4-c3a4-72d2-a9b2-12cd53bbebd3"
key: "REQ-16"
grounds: ["F-15"]
title: "Reactions can run on a schedule of their own, every reaction of a schedule has a limit of time, and an alert's reaction can have one"
---
The settings can name schedules. A schedule has a name, an interval, the reactions it runs, a limit of time for each of them, and optionally the condition that the machine is quiet. It runs whether or not any resource is watched. Settings that loaded before still load.

A schedule does not run while the daemon is down, and the time it missed is not made up: after a start it runs once when it is due. A clock set back never makes it run sooner. A schedule that could not run stays due and says why, once for as long as the reason is of one kind.

An alert comes first. A schedule never causes the reaction of an alert to be skipped in the round they fall in together.

A reaction of an alert may be given a limit of time; without one it runs as before. When a limit comes, a command is stopped the way it is stopped at shutdown, a cleaning is cancelled and waited for, the log says that the limit came, and the next reaction of the list runs.

`status` shows each schedule with when it is next due or since when it has been due, and says when no daemon is running to start it. `log` names the schedule a reaction belonged to.
