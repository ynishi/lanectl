---
id: "01a25583-3e50-72b4-8560-f72cb9743e1a"
key: "REQ-39"
title: "A disk alert's cleanup is never dropped because the daemon is busy, and a critical one runs first"
---
The order of a health alert is never dropped because the daemon is running something else: it waits and runs when the daemon is free, before any schedule, and it is dropped only when its alert has cleared. A critical alert's order cuts short a schedule or a warning's order that is running, and runs at once. A critical cleanup runs even while builds run, and may take what a running job claims, but only while that job is held in the queue for the removal (User 2026-12-08: the disk comes before a build that a removed cache may break; REQ-43). Seen on 2026-12-08: a critical disk alert was skipped as busy three times while a schedule held the daemon, and the disk ran out.
