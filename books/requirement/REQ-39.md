---
id: "01a25583-3e50-72b4-8560-f72cb9743e1a"
key: "REQ-39"
title: "A disk alert's cleanup never waits for anything else the daemon runs, and a critical one comes before a warning one"
---
Freeing space comes first. The order of a disk alert never waits for the order of another alert or for a schedule that runs: it starts in the round that makes it, beside whatever else runs, and cuts nothing short there. Of the disk's own orders, a critical one cuts short a warning one that is running. An order that could not start is made again at the next round while its level is short (REQ-14), and is not made once its alert has cleared. A critical cleanup runs even while builds run, and may take what a running job claims, but only while that job is held in the queue for the removal (User 2026-12-08: the disk comes before a build that a removed cache may break; REQ-43). Seen on 2026-12-08: a critical disk alert was skipped as busy three times while a schedule held the daemon, and the disk ran out.
