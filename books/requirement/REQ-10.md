---
id: "01a2203f-20ff-7225-8574-e30cdf6c811d"
key: "REQ-10"
grounds: ["F-9"]
title: "Only output that a build can make again is removed, and only from a workspace nobody is using"
---
lanectl removes build output only from workspaces it has run jobs in, only directories that a recipe names as output and that stand beside the marker file of that recipe, and only while no lease, no waiting job and no process that may write there uses the workspace or a workspace that contains it or lies inside it. While a removal runs, a job for that workspace waits. The workspace itself and its sources are never removed. By default lanectl only says what it would remove.
