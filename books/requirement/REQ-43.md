---
id: "01a25f37-94f3-74f4-8f1a-89d0f8e29fc6"
key: "REQ-43"
grounds: ["F-8", "F-9", "F-10"]
replaces: ["REQ-11"]
title: "Disk space is reclaimed by removing regenerable resources only, where the user allows, in an order of priority, only as much as is needed; never a worktree, a clone or source"
---
The reclaim of disk space is resource management. What it removes is regenerable resources only: build output (a Cargo `target`, a Gradle `build` and `.gradle`), the dependencies a package manager installs again (`node_modules`, a Python `.venv`), and the caches tools keep (`~/.cargo/registry`, `~/.cargo/git`, `~/.gradle/caches`, `~/.npm/_cacache`, `~/.nuget/packages`, `~/.cache/*`, the entries of `~/Library/Caches`). It never removes a worktree, a clone, source files, or any other directory or file: removing those frees nothing worth having in resource terms and risks loss. A worktree or a clone is walked into to find the resources inside it. Removing worktrees stays the separate `worktrees` command and schedule.

lanectl looks for resources below one root, the home unless `[space] root` names another, as far as the rules `space.allow` and `space.deny` of the user allow. The rules say where to look; the kinds of resource say what may be removed: an Allow rule that names any other directory makes nothing in it removable but the resources inside. A rule is a path and what lies below it, a directory name anywhere (`name:<dir>`) or a pattern (`glob:`). What no Allow rule covers is not looked into, a Deny rule wins over an Allow rule, what lies outside the root is not touched, and a place the operating system protects is never touched whatever the rules say. A walk never enters a denied place and never follows a link.

A resource directory that git tracks files in (a committed `dist/`, a vendored directory) is not regenerable and is never removed, at any pressure; nor is one about which that could not be read, one that holds a denied place, or build output or dependencies that hold a git work tree. Whether git tracks files in a resource is asked when the resources are found and again right before each removal.

A reclaim removes as much as is needed and no more. The need is the free space to recover above (`space.recover_above`, by default the leaving limit of the first level of `[health.disk]`) less the free space now; with no need nothing is walked or removed. What is removed goes in an order of priority, in bands: stale (untouched for long) first, then idle, then recent, then what a keep covers, then what a run of a lane claims; inside a band the oldest first, then the largest. The ages are set per kind of resource. A build cache that lives in several places is one resource, and its copies beyond the number the user wants are stale. A warning takes only what is stale or idle. A critical shortage may take every band, and what a run claims only while that run is held in the queue for the removal; what cannot be held is skipped.

A keep (`lanectl keep`, `cleanup.keep`) and the claim of a running job on its workspace and on the caches its lane class uses only put what they cover later in the order. They never make it impossible to remove, and a keep no longer stops the removal of a worktree. A claim lasts only as long as its lease, so a run that ended, failed, was cancelled or expired leaves none behind.

When the need is still not met after everything that may be removed was removed, the reclaim says so (NeedUnmet), in its output and in the record. `lanectl clean` can show what it would remove, each with its band and the reason, and every candidate and every resource that is never removed with why, without removing anything. A disk alert, a schedule and `lanectl clean` all run this one reclaim.

The settings of the cleanup this replaces (the removed `cleanup` keys, `[[holdings]]`, `[[cleanup.sweeps]]`, and the cleaning keys of a recipe) are refused with an error that names the `[space]` key to use instead.
