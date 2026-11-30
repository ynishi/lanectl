---
id: "01a22bc4-20d1-7566-988b-389c932e1367"
key: "REQ-23"
grounds: ["F-22"]
title: "A sweep that could not tell whether a build runs names the processes that were the cause, in its output and in the record, and decides as before"
---
When a sweep does not run because it could not be told whether a build runs, the output names what stood in the way: each process whose command could not be read, by its process id and the name the process table gives it, or that the processes could not be listed. For a build of which it could not be told whether the guard leaves it alone, the process named is the ancestor whose command could not be read.

At most eight processes are named and the rest are counted. The same is written into the record of the daemon, and `log` shows the reason with the name of the sweep.

What is decided does not change: the sweep runs and does not run in exactly the cases it did. The name is shown and is not used to decide anything.

A record written by an earlier version, which has no cause, is still read, and is told apart from a record with a cause.
