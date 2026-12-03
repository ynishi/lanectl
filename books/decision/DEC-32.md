---
id: "01a23a81-0640-7680-a4fb-94a82b266d32"
key: "DEC-32"
rejected: ["A reaction of its own that names build daemons and a database and restarts them", "Stopping build daemons from the guard"]
serves: ["REQ-31"]
title: "A restart is documented as a pattern of `on_alert` commands, and lanectl gets no restart reaction of its own"
---
A restart is a command of an `on_alert` entry, and nothing else. The README has a section that shows it: memory runs a script that restarts build daemons with `min_interval = 600` and no `when`, because a memory shortage is urgent; swap and a group of java processes run it, and a script that restarts the database, with `when = "quiet"` and `min_interval = 3600`; every entry has a `timeout`. The script is told why it runs by an argument written in its `argv`, since lanectl passes nothing else. The help of `config show` has one such entry on swap and one sentence on `when`, `min_interval` and `timeout`.

The section says what the script must do, because lanectl cannot: stop only idle daemons, or the whole set with the build tool's own stop command; wait until the database accepts connections; exit with a status other than 0 on a failure; end within its `timeout`, since while it runs every other alert is skipped as `busy`. It says that each entry keeps its own interval, so the script must be safe to run twice in a row.

A reaction of its own for restarts was rejected. lanectl does not count an idle build daemon as a build, so it cannot tell an idle daemon from a busy one, and stopping a busy one fails a build. How a database is restarted, and how its readiness is told, differ for each install. A script already has the terms, the interval, the time limit and the record. Stopping build daemons from the guard was rejected for the same reason: the guard judges builds outside a lease, and a daemon is neither.
