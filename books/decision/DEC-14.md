---
id: "01a22513-1341-7660-877f-a1672b6e6ed8"
key: "DEC-14"
rejected: ["Drop `check` and `clippy` from the heavy list without a second list", "Keep matching a word anywhere and only add the second list", "Keep a second list of the same words for cleanup, and warn when a user removes it", "A pattern of the program alone that catches whatever nothing else matched", "Built-in patterns for scripts run through `node` that were not seen on a real machine"]
serves: ["REQ-13"]
title: "A recipe has heavy and light patterns, one function finds the first word of a command, and the place of a process is read once and kept with the sighting and its events"
---
A recipe has two lists. Heavy patterns name what needs a lease; light patterns name what writes build output without one. Classifying tries daemons, then heavy, then light. Only a heavy match is asked whether an exempt program is above it. A light process is not judged by the guard, makes no sighting and is not counted under a lease; cleanup counts it as a writer of its workspace, and the question whether a build runs anywhere counts it when its recipe is asked about. The two questions of cleanup stay two functions, because they answer differently about daemons and exempt builds.

The first word of a command is the first argument that is neither an option nor the value of an option the recipe lists in `value_flags`. A pattern can ask that this word be one of some words (`lead`, compared as written, for a subcommand) or that its file name be one of some names (`script`, for what an interpreter runs). The recipe holds `value_flags` and passes it when a match is asked; a pattern does not carry a copy. The built-in Cargo lists are by `lead`, with Cargo's own short names, and skip the values of `-C`, `--config`, `--color` and `-Z`.

A first word can still be mistaken, when an option that takes a value is not listed. For the guard the safe side is not to judge; for cleanup it is to count. So a process that matched nothing is tried once more against the recipe's patterns that have a `lead`, with the lead words read as words anywhere, and a match makes it light. The net is derived from the patterns themselves: there is no second list to keep in step, a pattern a user adds gets the same net, and no setting can remove it. Every Cargo command that was heavy before is heavy or light now.

Lists in the settings are folded layer by layer: a layer that writes `heavy` or `light` replaces the list, and its `heavy_add` or `light_add` is appended after. A `lead` word that begins like an option, and a `value_flags` word that does not, are refused with the key.

The process table's port returns where a process is: the directory and the workspace it lies in, or why that is not known (the directory could not be read, the path could not be resolved, the process was gone). The location the judging uses is derived from that value, so the directory is read once. A sighting keeps the place it was first found at, and each event of the guard copies it when it is made, so the log does not depend on the sighting still being stored. A record from before this change reads as not recorded, which is not the same as not readable. One table holds the stored names of these states.

Rejected. Dropping the two commands without a second list lets cleanup remove output under a running check. Matching anywhere keeps `cargo check -p test` heavy. A second list of the same words is the same knowledge twice, and a warning does not hold the invariant. A catch-all by program makes every `java` or `node` process a build. Patterns for `node` scripts were left out because what was looked at on a real machine (`npm test`) is already found, and the rest was not looked at; `script` lets a user name them.

Not in this step: stopping the processes below a stray one, a chain of parents that is cut, and telling the stopped session.
