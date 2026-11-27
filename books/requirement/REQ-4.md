---
id: "01a21b0b-f798-7461-852b-14af561c21fe"
key: "REQ-4"
grounds: ["F-3"]
title: "Every change of a job's state is recorded with its time"
---
When a job is queued, gets a slot, ends, is cancelled or loses its slot because its holder is gone, lanectl records the change with the time it happened and, where there is one, the reason. From the record alone, the time each job waited and the time it ran can be told apart.
