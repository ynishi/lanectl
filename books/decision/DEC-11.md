---
id: "01a2203f-20ff-7225-8574-e311c055ca05"
key: "DEC-11"
rejected: ["Rely on the workspace having been idle for a while", "Walk configured directories and remove every output directory found", "Keep the hold for as long as its holder is alive", "Treat a process that the guard leaves alone as absent"]
serves: ["REQ-10"]
title: "Cleanup holds a workspace in the queue before it removes anything, and removes only what a recipe names as output"
---
A recipe names its output directories, each with the marker file it must stand beside and whether it must carry a cache directory tag. Cleanup considers only workspaces lanectl has run jobs in, and only those idle for a set time. Before removing anything it takes a hold on the workspace in the queue. The queue grants the hold only when no lease, no waiting job and no other hold exists for the workspace or for a workspace that contains it or lies inside it. While the hold exists, the function that places jobs (DEC-3) makes a job for those workspaces wait, with the reason, and does not count it ahead of other jobs. The hold ends when its holder's process is gone, and also at a fixed time after it began, whether or not the holder is alive: the holder is often the daemon, which lives for days, and a removal that failed must not keep jobs waiting.

A workspace is left alone when a process that may write there is inside it or inside an overlapping workspace, or when that cannot be told. The check uses the same classification as the guard, and counts the processes the guard leaves alone. What is removed is decided from what the file system adapter reports about each candidate: only a plain directory, with its marker, with a valid tag when one is asked for. A dry run takes the same path and the same decisions, and only skips the hold and the removal. The mode set in configuration is the upper limit: with the default, `lanectl clean` removes nothing and says what it would remove.

Idleness alone was rejected: a build can start during the removal (F-9). Walking configured directories was rejected: a directory lanectl knows nothing about is not safe to remove even with a marker. A hold that lives as long as its holder was rejected, for the reason given above. Treating a process the guard leaves alone as absent was rejected: that it is not stopped says nothing about whether its output may be removed.
