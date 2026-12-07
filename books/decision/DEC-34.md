---
id: "01a250ce-df78-762e-93ac-98981f6d1e50"
key: "DEC-34"
rejected: ["Let lanectl remove transcripts as well as Claude Code", "Keep diskfree.sh as the reaction to a disk alert beside the ledger", "Prune every unused container volume"]
serves: ["REQ-36"]
title: "Each holder of disk space is reclaimed by exactly one path, and diskfree.sh is folded into the ledger and retired"
---
Transcripts are removed by Claude Code's cleanupPeriodDays; lanectl only measures them and warns. Container volumes are removed by a sweep only when the ledger names them. Caches go through the sweep of DEC-12. The paths diskfree.sh removes become holdings; once they are, the disk alert and the schedule stop calling diskfree.sh and it is retired, so every removal passes lanectl's hold, busy and keep checks.
