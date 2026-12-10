---
id: "01a25f37-94f3-74f4-8f1a-89d0f8e29fc6"
key: "REQ-43"
grounds: ["F-8", "F-9", "F-10"]
replaces: ["REQ-11"]
title: "Disk space is reclaimed from the whole machine as far as the user allows, in an order of priority, only as much as is needed, and never what cannot be had again"
---
lanectl reclaims disk space from everything below one root, the home unless `[space] root` names another, as far as the rules `space.allow` and `space.deny` of the user allow. A rule is a path and what lies below it, a directory name anywhere (`name:<dir>`) or a pattern (`glob:`). What no Allow rule names is not touched, a Deny rule wins over an Allow rule, what lies outside the root is not touched, and a place the operating system protects is never touched whatever the rules say. A walk never enters a denied place and never follows a link.

Inside what is allowed, everything whose loss can be undone may be removed: output and caches that a build or a tool writes again, and a git work tree whose every commit and file git has elsewhere. What cannot be had again is never removed, at any pressure: uncommitted or unpushed work, a stash, ignored local files that git does not have, something whose origin is not known and that no Allow rule names, something that holds a denied place, and anything about which a fact that is needed could not be read.

A reclaim removes as much as is needed and no more. The need is the free space to recover above (`space.recover_above`, by default the leaving limit of the first level of `[health.disk]`) less the free space now; with no need nothing is walked or removed. What is removed goes in an order of priority, in bands: stale (untouched for long) first, then idle, then recent, then what a keep covers, then what a run of a lane claims; inside a band the oldest first, then the largest. The ages are set per kind of occupant. A build cache that lives in several places is one resource, and its copies beyond the number the user wants are stale. A warning takes only what is stale or idle. A critical shortage may take every band, and what a run claims only while that run is held in the queue for the removal; what cannot be held is skipped.

A keep (`lanectl keep`, `cleanup.keep`) and the claim of a running job on its workspace and on the caches its lane class uses only put what they cover later in the order. They never make it impossible to remove, and a keep no longer stops the removal of a worktree. A claim lasts only as long as its lease, so a run that ended, failed, was cancelled or expired leaves none behind.

When the need is still not met after everything that may be removed was removed, the reclaim says so (NeedUnmet), in its output and in the record. `lanectl clean` can show what it would remove, each with its band and the reason, and every candidate and every occupant that is never removed, without removing anything. A disk alert, a schedule and `lanectl clean` all run this one reclaim.

The settings of the cleanup this replaces (the removed `cleanup` keys, `[[holdings]]`, `[[cleanup.sweeps]]`, and the cleaning keys of a recipe) are refused with an error that names the `[space]` key to use instead.
