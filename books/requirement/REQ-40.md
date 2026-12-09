---
id: "01a25946-9298-7a02-8b02-4f1e0c9d2a02"
key: "REQ-40"
grounds: ["F-31"]
title: "A run gives its slot back at a time limit, so a command that hangs cannot hold a slot for ever"
---
A slot that a `run` holds is given back at a time limit, counted from its grant, even when the command's process is still alive: the command is stopped and the next job gets the slot. The limit is set per class, has a default for the classes of builds and none for servers, and one run may set its own or none. When a run is stopped at its limit, it says so, with the limit and how long the slot was held, and ends with an exit code of its own; `status` shows the limit of each run while it holds its slot. A manual lease (`acquire`) keeps its own expiry and is not limited by this.
