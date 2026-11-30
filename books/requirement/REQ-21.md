---
id: "01a22a85-0461-73cf-a1d8-75c03c6b6ae5"
key: "REQ-21"
grounds: ["F-20"]
title: "An owner that used a removed worktree gets a note it reads with its next command, and the daemon can run a command of the user's for each event"
---
When a worktree is removed, every owner that named itself and had a job in it not longer ago than a time in the settings gets a note. The note is written in the write that records the removal, so there is no removal with notes missing and no note without its event.

`lanectl inbox --owner NAME` prints the unread notes and marks them read; it can also print without marking, and print the newest notes read or not. A command that names an owner ends with one line that says how many notes that owner has not read, and marks none. That line never changes the exit code or the result of the command, and is left out when the count cannot be read.

The settings can name commands that the daemon runs once for each event of the kinds a rule lists. The command is told which event, and reads it from lanectl. A command that fails or runs out of time is recorded and not run again for that event; one cut short by the stop of the daemon is run again by the next daemon. Events from before a rule existed are not sent when the rule is added.

The name lanectl gives a run that names no owner cannot be claimed, and is never told.
