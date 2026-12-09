---
id: "01a25a3c-a13e-72d3-83d8-4e1060611f14"
key: "REQ-41"
grounds: ["F-19"]
title: "Only the daemon opens the store: every command that reads or writes it asks the daemon, and clean and worktrees run in the daemon with its settings"
---
The commands status, keep, unkeep, log, history and inbox, and the removals of clean and worktrees, read and write the store. Each is answered by the daemon that serves the lanes, so that one process opens the store and no command needs a writer or busy retries of its own. With no daemon, each of these commands exits 125 and says how to start one, and makes no store. What a command prints, in text and with --json, does not change. clean and worktrees remove in the daemon, with the daemon's settings, and the first signal to the command stops the removal as before. config show --daemon opens no store either. The daemon is the one process that opens it.
