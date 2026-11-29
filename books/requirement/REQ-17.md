---
id: "01a2271b-8063-77fe-a0b2-453b7e17888d"
key: "REQ-17"
grounds: ["F-16"]
title: "A resource can have a critical threshold with reactions of its own, more than one disk can be watched, and settings written before behave as before"
---
A rule may have a second, critical threshold beyond its first, with its own limits, its own time to hold and its own reactions. While the critical threshold is alerting, the first is not reported and its reactions are not started. When the reading leaves the critical threshold and is still short of the first, the first is reported without a new wait.

More disks can be watched, each under a name, each with the same fields as the one disk before, and each may have a critical threshold. Two rules may not name the same path.

Settings that loaded before still load and behave the same, and what they store, the events and the keys of the records of reactions, is the same text as before.

A critical threshold that is not beyond the first is refused when the settings are read, naming its key and the values.

`status` shows one line for each thing watched, with its level when it is critical. `log` names the thing and the level. The JSON of both gains fields only for a named disk and for the critical level.
