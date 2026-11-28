---
id: "01a2203f-20ff-7225-8574-e3098d4d9a5a"
key: "REQ-7"
grounds: ["F-6"]
title: "A heavy build that no lease covers is found and recorded"
---
lanectl looks at the processes of the machine at a set interval. A process that is the entry of a heavy build, and that belongs to no lease, is recorded with the time it was first seen. A build that belongs to a lease is not recorded as outside, whichever directory it runs in, and a build of another session is not taken for one of the lease because it runs in the same directory.
