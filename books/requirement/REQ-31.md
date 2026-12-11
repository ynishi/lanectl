---
id: "01a23a81-057e-73f1-84c0-5a2a8b454c24"
key: "REQ-31"
grounds: ["F-30"]
title: "A restart of build daemons or a database is an `on_alert` command that lanectl runs and records, and the command decides what to restart and how"
---
A rule of memory, of swap or of a group of processes can name in its `on_alert` list a command that restarts build daemons or a database. lanectl runs it as it runs any command of an alert: under the cooldown and the record of REQ-14, and with the time limit of REQ-16. It records how the command ended: that it ran and with what exit status, that it could not start, or that its time limit came.

lanectl does not restart, stop or signal a build daemon or a database itself, and no setting names one. Which processes to stop, whether a daemon is idle, how a database is restarted and when it is ready are decided by the command. The settings gain no key for restarts, and settings that loaded before still load.

The documentation shows this as a supported pattern: an entry for memory with a short cooldown, and entries for swap and the java total with a longer one, each with a cooldown (`min_interval`) and a time limit; no entry waits for a quiet machine (REQ-14). It also says what the command must do itself: choose what to stop, wait until the database accepts connections, exit with a status other than 0 on a failure, and end within its time limit.
