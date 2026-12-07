---
id: "01a250ce-ded0-7779-9c66-c5574a30b701"
key: "DEC-33"
rejected: ["Keep a list of paths to clean in a script outside lanectl", "Split disk management into a separate tool that does not know who uses a place", "Let the census remove what it finds outside the ledger"]
serves: ["REQ-32", "REQ-33", "REQ-34", "REQ-35"]
title: "Disk holdings are a second pillar beside the build lane: a ledger of values, measured and reclaimed by adapters"
---
A holding is a domain value whose kind fixes what may be combined with it: BuildOutput, WorkCopy, Transcript, Cache, ContainerStore and Log. The decision to reclaim is one pure function of the holding, its facts and the current time, and the census is one pure function of the ledger and two snapshots. Measuring, probing owners and removing are ports with adapters; the domain touches no file system, process or clock. A work copy is removed whole only through this decision, after its owner has ended and its grace has passed, and an unknown owner keeps it.
