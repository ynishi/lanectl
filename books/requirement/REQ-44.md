---
id: "01a26114-288a-702e-a907-84435daad510"
key: "REQ-44"
replaces: ["REQ-33"]
title: "When and by how much the free space of a watched disk fell can be seen afterwards, and nothing is walked or removed for it"
---
The daemon already reads the free space of each watched disk at every round of its health check. What a person needs after a disk filled is when the space went and how fast, to put it beside the jobs and the events of that time (`history`, `log`): a series of those readings over the last days, and the largest falls in it. It must cost no walk of the disk and remove nothing. This replaces REQ-33: the report of the largest directories (the census) is no longer wanted, since a walk of the home costs minutes and names directories, not the moment they grew.
