---
id: "01a22806-0cee-7789-bb7d-0d556bce185f"
key: "REQ-19"
grounds: ["F-18"]
title: "Work trees of a project named in the settings are removed under conditions the settings choose, and never when they hold work or are in use or cannot be read"
---
The settings name projects, each a git repository. For each, the conditions that must all hold before a linked work tree is removed can be chosen: a grace after it was made, that everything is on a remote, that it is merged into the main branch, that it has not been touched for a time. A project that asks for none of the last three is refused.

Whatever the conditions, a work tree is not removed when it is the main checkout, is locked or about to be pruned, holds another work tree, holds commits nothing else reaches, is in the middle of a git operation, has submodules, has changes or files git does not track, has files git ignores that are not the output of a build or a tool, has a process working inside it, has a lease, a waiting job or a hold in it or in a workspace inside it, or when any of this could not be read. A keep does not stop the removal of a work tree: it only puts what it covers later in a reclaim of space (REQ-43).

Being on a remote and merged is not enough. `.gitignore` marks what is not shared, not what may be deleted: an ignored file (a `.env`, local settings, data, notes) exists nowhere else. A work tree is removed only when every ignored entry in it, anywhere in the tree, is a known cache or build output; when the ignored entries cannot be read it is kept.

Nothing is removed unless a project says so: the default only reports what would be removed and why each other one is kept. Nothing runs on its own unless a schedule asks for it. A removal is not forced, is not cut short, and leaves the branch.

The report gives one line for each work tree with the reason in plain words. Only an actual removal is recorded as an event.
