---
id: "01a2203f-20ff-7225-8574-e30e5dd5ffaa"
key: "DEC-8"
rejected: ["Stop a process the first time it is seen outside a lease", "Send the stopping signal to the process group", "Keep what the guard has seen in memory only"]
serves: ["REQ-8", "REQ-7"]
title: "A build found outside a lease is followed as a sighting with explicit states; recording is the default and stopping is turned on by the user"
---
Each build found outside a lease is a sighting. It is suspected when first seen, and flagged only after it has been judged outside at every reading for a set time; any other judgement in between starts the time again. The guard has three modes: off, shadow and enforce. Shadow is the default and only records. In enforce mode a flagged process is asked to end, and after a set time it is ended by force. One function decides the next state and whether to stop, and nothing else decides it. The intention to stop is stored in the same transaction as the judgement, the request is sent outside the transaction after the process id and start time have been checked again, and its result is stored afterwards. A sighting flagged under one mode is judged again from the start when the mode changes, so that turning enforce on stops nothing at once. Sightings are kept in the store, so a restarted daemon does not forget them.

Stopping at first sight was rejected: a wrong judgement would be found only by the person whose build died (F-7). The process group was rejected: a build started from a shell is in the group of the shell, and the signal would end the agent. Memory alone was rejected: a daemon that restarts would ask a process to end twice, and nobody could read afterwards what was judged.
