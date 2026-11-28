---
id: "01a2203f-20ff-7225-8574-e30df22c0d26"
key: "DEC-7"
rejected: ["Judge by the working directory alone", "Judge by the process group", "Judge by an environment variable handed to the build", "Count a lease as covering only processes of its own resource class or its own workspace"]
serves: ["REQ-7"]
title: "A heavy process belongs to a lease when it descends from a process of the lease's holder; the workspace decides only for a lease that names no process"
---
A lease already records the processes that stand for its holder (DEC-1). A heavy process is covered by a lease when it is one of those processes or descends from one. A lease that names no process, one kept alive by its heartbeat alone, cannot be judged that way; for such a lease a heavy process is covered when the innermost workspace known to lanectl that contains its working directory is the workspace of the lease. A heavy process that no lease covers, that is the user's own and for which everything needed could be read, is outside. Everything else is unknown.

Which processes are heavy is decided once for each reading of the process table, by the patterns of the recipes: a pattern names the program and the arguments that make it a build. A recipe also names the daemons of its build system, which are not judged, and the user names programs whose descendants are left alone, such as a language server.

The working directory alone was rejected: it lets a second session in the same directory pass (F-6). The process group was rejected: a child can leave its group, and a build started from a shell shares the group of the shell. An environment variable was rejected: one platform hides the environment of some programs even from their own user, and a build daemon keeps the environment of the first client that started it. Matching the resource class or the workspace was rejected: `lanectl run --class test -- cargo test` holds a lease of one class for a recipe of another, builds start builds, and a build changes directory. As a result a long-lived process that holds a manual lease covers every heavy process below it. lanectl counts, for each lease, how often more than one build entry ran below it at the same time, so that this can be seen and the rule changed.
