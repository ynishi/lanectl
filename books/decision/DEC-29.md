---
id: "01a2359f-7e36-74c8-b86c-507b37e186fd"
key: "DEC-29"
rejected: ["One entry that takes the kind and the words, with the readers checking the list of the place first", "A function that tells whether a place may do a kind, with the reaction built as before and converted", "An enum of the kinds of each place", "The three readers kept and their lists compared by a test"]
serves: ["REQ-28"]
title: "Each place has an entry in two stages: `here` decides by one exhaustive match whether the place may do a kind and gives a token that alone can build the reaction from its words"
---
Each place has a first stage, `here`, with one exhaustive match on `DoKind`: an alert of memory, swap or processes may run a command; an alert of the disk may run a command or clean; a step of a schedule may do all three. `here` gives a token whose only field is the function that builds the reaction from the words of `argv` (and, for a step, from its project); the field is private, so the second stage can be called only for a kind the place may do. `DoPlace` names the places, and its list of kinds calls the same `here`.

The reader of the file calls `here` right after reading the name of the `do`, then reads `when`, `min_interval` and `timeout`, then builds. Every match handles only the errors that stage can return. One entry that took the kind and the words at once was rejected: the readers checked the list first, and the entry's refusal became an arm no input reaches.

The rule that a command needs words, and that a cleaning and a removal of worktrees take none, is one function for each kind, which the entries and the reading of a stored reaction share. The rule that a project goes only with the removal of worktrees is one function over the project as written and as read, so the step checks it before the project's name is read, as before, and the store checks it after.

The errors for a `do` a place does not have are one, which takes the place: the phrase is the place's, and the list is made from the place's kinds. The texts are as they were.

The kind of a reaction of the disk or of a schedule, and the words of a command line, are methods of the domain that the report of the settings calls.

One error changes. An entry of the disk's `on_alert` that writes `do = "worktrees"` and also a wrong `when`, `min_interval` or `timeout` is now refused at its `do`, as an entry of memory or swap already was; it used to be refused at the other key.
