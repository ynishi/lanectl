---
id: "01a250cb-5e46-7310-8e8f-9490784e7a39"
key: "REQ-35"
title: "A work copy is removed whole only when its owner has ended and nobody keeps it"
---
As the one exception to REQ-10, a directory of a WorkCopy holding may be removed whole only when all of these hold: it lies under a root registered in the ledger, its owner (a job or a session) has ended, a session being taken to have ended when no job of its name is open, the grace period since that end has passed, it is not kept, and it can be read. If any of them fails, it stays.
