---
id: "01a2632d-f55b-77d5-b9fc-832ac4fd558a"
key: "DEC-46"
rejected: ["Keeping the keeps as a band between recent and claimed", "Keeping the removal of worktrees as a command a schedule may run", "Keeping the inbox for other kinds of events", "Turning a keep or a [worktrees] table of the settings into something else without a word", "Removing the push of events with the inbox"]
replaces: ["DEC-20"]
serves: ["REQ-43", "REQ-21"]
title: "lanectl removes only regenerable resources: the removal of worktrees, the keeps and the inbox are removed; a live lease's claim is the only hold, and the push of events stays without notes"
---
This replaces DEC-20 and ends the notes of DEC-22; the push of events of DEC-22 stays.

lanectl removes only regenerable resources (DEC-42). The removal of git worktrees is removed: `lanectl worktrees`, the table `[worktrees]`, a schedule's `do = "worktrees"` and its `project`, and the event `worktree_removed`. A worktree no longer used is for its owner to remove. The keeps are removed: `lanectl keep`, `lanectl unkeep`, `cleanup.keep`, the band `kept`, `keeps` in `status`, and the events `workspace_kept` and `workspace_unkept`. The bands are stale < idle < recent < claimed, and the claim of a live lease on its workspace and on the resources `[space.claims]` names for its class is the only thing that holds a place back: it puts the place last and never forbids its removal, and a critical reclaim takes it only while the run is held in the queue (DEC-42). The inbox is removed: `lanectl inbox`, the notes for owners, the line about unread notes at the end of a command that names its owner, `notify.lookback`, and `to` in an event of `log`.

The push of events stays as it was, without notes: a rule of `notify.push` names kinds, a command and a time limit; the push loop of the daemon runs the command once for each event of those kinds past a stored cursor that exists only while rules do; a push that failed or ran out of time is recorded and not run again, and one cut by the stop is run again by the next daemon.

A settings file that still writes `cleanup.keep`, a `[worktrees]` table, `notify.lookback`, `LANECTL_CLEANUP_KEEP`, or a schedule step `do = "worktrees"` or with a `project` is refused naming the key; nothing replaced them. `keep`, `unkeep`, `inbox` and `worktrees` are commands clap does not know (exit 125). A `state.json` with keeps, notes or the record of a removed worktree still loads, with them dropped, and their old events are read as retired.

Why. A keep that only lowered the priority still needed a store, commands, a band and a line of `status`, and a forgotten keep put a place last for ever; the claim of a live lease already says which places are in use, and ends with its run. The removal of worktrees judged unpushed commits, stashes, ignored local files and nested worktrees, each a way to lose work, to free space that the resources inside a worktree hold anyway, and the reclaim removes those. The notes existed only to tell owners about that removal.

Rejected. A band for keeps keeps every part of the keeps for a difference of order that a claim already makes. A removal of worktrees a schedule may run keeps the judgement that can lose work. Notes for other kinds of events have no addressee to derive. Reading an old key as something else gives the daemon terms nobody wrote. The push is how a user's command learns of events, and it never needed the notes.
