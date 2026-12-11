---
id: "01a21b0c-8249-7766-9d0a-87cdb17b056f"
key: "DEC-3"
rejected: ["Let each command count the leases and decide for itself", "Answer with a yes or no and a position in the line"]
serves: ["REQ-3"]
title: "One function of the domain places a job, and its result says why a job waits"
---
Whether a job gets a slot is decided in one place: a pure function of the domain that takes the job, the waiting jobs of its resource class, the lanes and the leases in force, and returns a placement. A placement is either granted, with the lane, or waiting, with how many are ahead and the reason: no free slot (with the holders), others ahead, no lane able to run the job, or the lane turned off. The commands and the status display only read this value; none of them compares counts or looks at the line itself.

The function grants only while the lane has room for the class, takes the higher priority first and the earlier arrival among equals, and considers only lanes that are on and meet the job's requirements. It is called inside the store transaction that then writes the lease, so two commands never both see the same free slot.

A job also waits while its workspace is held for a removal (of what its run claims in a reclaim of space, DEC-42; the removal of worktrees that also held workspaces was removed): the same function answers waiting, with the reason that the workspace is being cleaned, before it looks at any slot, and such a job is not counted ahead of the jobs of other workspaces. The hold lives in the queue beside the leases, so the function still decides from one value, inside the same transaction. A hold ends when the removal releases it, when its holder is gone, or when its time limit passes, so a job never waits for it without end.

Deciding in each command was rejected: the same judgement written in several places drifts apart, and the reason a job waits is lost between them. A yes or no with a position was rejected: the caller cannot tell a busy slot from a request no lane can ever meet.
