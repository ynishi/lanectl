---
id: "01a22528-702a-7420-8311-336fe4120ee9"
key: "REQ-14"
grounds: ["F-13"]
title: "A reaction can wait for a quiet machine and keep an interval of its own, says so when it is held back, and runs with the environment the settings give"
---
Each reaction of a rule can say that it runs only while the machine is quiet, and can say how long must pass before it is tried again. A reaction that says neither runs as before, and settings that loaded before still load.

Quiet means that no lease is held, no job waits, no cleaning holds a workspace and no build runs anywhere. When it cannot be told whether a build runs, the machine is not taken for quiet.

A reaction that is held back is recorded with the reason, once for as long as the same kind of reason lasts, and `status` shows what waits while the shortage lasts. When the facts needed to decide could not be read, the reaction does not run and that is recorded too.

The settings can name environment variables for the commands of reactions.
