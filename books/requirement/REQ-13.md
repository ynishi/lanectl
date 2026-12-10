---
id: "01a22513-1341-7660-877f-a166a4428afa"
key: "REQ-13"
grounds: ["F-12"]
title: "What needs a lease and what only writes build output are told apart, a command is told by its subcommand, and a sighting says where the process ran"
---
A recipe says which commands need a lease and which only write build output. The guard judges the first kind only. The question whether a build runs anywhere, which a reaction for a quiet machine asks, counts both: every command that counted as a build before still counts there.

A command can be told by its subcommand, the first word after the options, and a script run by an interpreter can be named by its file name. A user can add patterns to the built-in lists without copying them. Settings that could never match are refused.

A sighting and the guard's events say where the process was found: the directory, and the workspace when it is inside one. When that could not be read, the record says so and why; a record from before places were kept says that instead.
