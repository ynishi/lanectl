---
id: "01a21b0b-f6b4-71f2-aa64-a1f8137e009e"
key: "REQ-2"
grounds: ["F-1"]
title: "One command takes a slot, runs the build or test, and gives the slot back"
---
An agent asks for a build or test with one command. The command waits for a slot, runs the given command line in the workspace, gives the slot back when the command line ends, however it ends, and ends with the same result. The agent has no separate step in which it could forget to give the slot back. Taking and giving back as separate steps stay possible for work that lanectl does not start itself, and such a hold also ends without anyone acting when its holder is gone.
