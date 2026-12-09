---
id: "01a25b10-4a22-7c02-9d02-6e2f3a4b5c02"
key: "REQ-42"
grounds: ["F-32"]
title: "The daemon keeps its state in plain files that it alone writes, and the history it keeps is bounded"
---
The daemon keeps what must outlive its restart in files of the state directory that a person can read, and it is the one process that writes them. A write is whole or not at all: a crash or a full disk leaves the state as it was before or as it was after a write, never between. The history (the events of jobs and of the daemon, the jobs and leases that ended) is kept up to a bound, and the oldest is dropped by a simple rule; when a workspace was last used is kept apart from it, so a workspace whose jobs have left the history is still known as used. No database is needed to build or run lanectl. A daemon that finds the database of an earlier lanectl and no files of its own brings the history over once and sets the database aside; without the program to read it, it starts with no history and says so.
