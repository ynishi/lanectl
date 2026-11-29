---
id: "01a225bb-7210-7179-9e5e-43c91866bfe1"
key: "REQ-15"
grounds: ["F-14"]
title: "The guard can stop what runs below a stray build, one process at a time, and never what holds a lease or what the settings exempt"
---
A setting says how far a stop reaches: the stray build alone, as before and by default, or the build and what runs below it.

With the wider reach, a process below a stray build is recorded, shown and stopped like the build itself: its own record, its own events, one signal to one process whose identity is read again just before. `status` and `log` say which build it runs below.

Some things are never taken as running below a stray build: a process of another user or one that cannot be read, a build daemon, an exempt program and what runs below it, a light command, a process that holds a lease, cleans or waits in the queue and what runs below it, and a build that is covered on its own account. Nothing above the stray build is touched, and no signal goes to a group.

In shadow mode the same processes are recorded and shown and nothing is stopped, so the effect can be looked at before it is turned on. Narrowing the reach again ends the records of the processes below.
