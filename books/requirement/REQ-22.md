---
id: "01a22b6e-f8c4-70ed-8e00-4361ef1d08ec"
key: "REQ-22"
grounds: ["F-21"]
title: "A process that ended before its place was read does not keep a work tree, and a process is taken for ended only when that is known"
---
A process that ended, or whose id another process has, before its working directory was read is nowhere: it is not inside a work tree and not a doubt about one. A process whose directory could not be read, or of which the table said nothing, stays a doubt, as before.

Whether a reason for not knowing a place means "ended" or "not known" is decided in one place, and the judgment of a worktree reads that decision. (The cleaning of workspaces read it too until it was replaced by the reclaim of space, REQ-43.)

A process is answered as gone only when the operating system says no process has the id, when the process is a zombie, or when another process has the id. A process that is merely missing from a read of the table is "could not be read".

The verdicts of the guard do not change.
