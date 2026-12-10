---
id: "01a22806-0cee-7789-bb7d-0d56105861b4"
key: "DEC-20"
rejected: ["An option on cleanup to remove the whole workspace", "Conditions written as an expression", "The fixed policy of the earlier tool", "Finding inner work trees with the search cleanup uses", "Asking two places whether a workspace is in use", "A time limit on the removal itself", "One own process that cannot be placed keeps every work tree", "Folding a process that runs with other rights into another user's", "Taking a path that is not found for a directory that is gone, on every system"]
serves: ["REQ-19"]
title: "One function says whether a work tree is a candidate, the hold says whether it is in use, facts that could not be read keep it, and git is run by one adapter that never forces"
---
This was written as a widening of DEC-11 and DEC-12; since DEC-42 replaced them it stands beside the reclaim of space.

A project has a name, a repository, a mode (dry run, on or off; dry run by default) and terms: grace, pushed, merged, idle. The terms are checked where they are made.

One function of the domain says whether a work tree is a candidate or why it is kept, in a fixed order: the shields first, then what could not be read, then the terms. A shield's fact that could not be read always keeps the work tree; a term's fact only when that term was written. A keep is not a shield: it only puts what it covers later in a reclaim of space (DEC-42), so the removal of a work tree does not ask about keeps. Two questions are asked after it, each by its own entry: whether another work tree is inside, and whether it is in use.

Another work tree inside is asked by a walk of its own, without a depth limit and without skipping names, that does not follow links and answers unknown at another device, an unreadable directory, its time limit or a cancel. The search the cleaning of workspaces used was not taken: it stops at a depth and skips build output and says nothing of what it skipped.

In use is asked by taking a hold in the queue, stored when removing and as a preview in a dry run. The group is the work tree and the known workspaces inside it, no ancestors. After the hold the workspaces inside are read again from what the hold's transaction read; a group that no longer covers them is given up. Then the walk again, then the facts and the protection again, then the same function, then the removal at once, and only when enough of the hold is left. Every path releases the hold.

The store is never read as empty when it could not be read: at the first look the work tree is kept, after the hold what the hold read is used.

Git is run by one adapter: the program the settings name, every inherited git variable removed, no optional locks, no prompt, its own process group. Reads have a time limit and a failed read is that fact unread. The removal has none, is waited for on a task of its own so that a caller that gives up does not cut it off, and is never forced. Paths become keys the way workspaces do; one that cannot is kept unread, or as prunable when git says so.

Processes, as measured. An ended process is not listed: the adapter asks the system itself and leaves one out only when the library could not read its command either. A process is placed by where it is, not by whose it is: one whose directory is read and is inside counts, whoever owns it. One of the user's own that cannot be placed is looked at again, and keeps the work tree only when the same process is still there and still not placed. One that began after the first look is not waited for, and is counted in the report. An owner has a fourth value, for a process of the user that runs with another user's rights; each reader decides what it means: the guard does not act on it, and here it is counted when it cannot be placed. A directory that is gone is its own answer, with the nearest directory that still exists, on evidence fixed for each system: not found on macOS; the kernel's mark and the same root on Linux. Only this feature tells it apart; the guard reads it as it reads a path that could not be made.

A scheduled reaction may ask for this, for one project or all; an alert may not.

Rejected. Cleanup's target is a workspace it knows, not a repository, and its reasons are others. An expression needs a language and loses the name of the reason. The fixed policy fits one use. Two entries for in use gave two meanings and let the dry run skip one. A limit on the removal leaves half a work tree. The rule about one unplaced process kept everything on the real machine. A process with other rights read as another user's would no longer be placed by cleanup, which would then clean under a running build. A path not found is not a directory gone inside a container.

Known and accepted. Files git ignores go with the work tree, except another work tree. A change to a file marked skip-worktree is not seen. A process elsewhere with a file open inside is not seen, nor one that began after the look, nor one with other rights whose directory cannot be read; the last two are counted. The hold does not stop a run started in a directory below that was never used, and a removal may outlast it; the job then fails, no work is lost. A process whose start cannot be read is not listed at all. With no schedule written nothing runs.
