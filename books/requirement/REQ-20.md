---
id: "01a22a13-a8d0-766e-b133-3c80758176d6"
key: "REQ-20"
grounds: ["F-19"]
title: "Status says what the running daemon was started with, and how that differs from what the call reads; a definition that differs says in what"
---
While a daemon runs, `status` says which program file it was started from and whether that file has since been replaced, is gone, or cannot be told; and it says whether the daemon's settings are the ones this call reads, and which keys differ. The parts of `status` that show what the daemon wrote, the guard and the health, are built with the daemon's settings. When the daemon's settings are not known, `status` says why and uses the settings of the call; it never does so silently.

`config show --daemon` prints the settings the running daemon started with.

What is recorded for this may hold a secret, so it is written only where the owner alone can read. A daemon still starts where that cannot be had, and records no settings there.

`service status` and `service install` say how the registered definition differs from what would be written now. The PATH the service was installed with is not a difference.

Neither the daemon nor `status` fails because a program file cannot be named.
