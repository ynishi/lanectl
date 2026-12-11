---
id: "01a22a85-0461-73cf-a1d8-75c03c6b6ae5"
key: "REQ-21"
grounds: ["F-20"]
title: "The daemon can run a command of the user's for each event"
---
The settings can name commands that the daemon runs once for each event of the kinds a rule lists. The command is told which event, and reads it from lanectl. A command that fails or runs out of time is recorded and not run again for that event; one cut short by the stop of the daemon is run again by the next daemon. Events from before a rule existed are not sent when the rule is added.

The name lanectl gives a run that names no owner cannot be claimed.

lanectl writes no notes for owners and has no inbox: it removes no worktree, so there is nothing to tell an owner about (the notes, `lanectl inbox` and the last line of a command about unread notes were removed with the removal of worktrees).
