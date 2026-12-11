---
id: "01a22fc5-1a18-7484-a8ab-c6d56c3ce1dd"
key: "DEC-26"
rejected: ["A test that looks for the numbers in the help", "Marks in the doc comments replaced after the command is built", "A constant for each default of the timing beside its default value", "Taking the numbers out of the help", "Reading the width of a priority from the integer type beside the parser", "The exit codes in the help, in this change"]
serves: ["REQ-25"]
title: "The help texts that state a number are built by functions in one module of the command, which read the constants of the core and decide no value"
---
A module of the command, `help`, holds the functions that build the help texts in which a number is stated, and the two long texts that end `--help` and `config show --help`. Each number is handed to `format!` by name, so a name that is not handed over does not compile. The module reads values and decides none.

The core makes its numbers readable. Defaults of the settings that were private numbers of seconds are public constants of a length of time: how long a pushed command may run, and how long the guard waits before it confirms. (Two more, the grace of a worktree and how long an owner is still told, went with the removal of worktrees and the inbox.) The number of events of one round of pushing is public. A priority has a least and a greatest value as constants, so the width is decided in the type and the help reads it there; the parser is tied to the same type through the constructor. The defaults of the timing are read from the default value itself, when the help is built, and get no constant of their own, because that would be a second place.

A command whose long help states a number keeps its first paragraph as a doc comment and takes the whole text from a function. An argument whose help states a number takes its help from a function and keeps a doc comment that states none. A text is written in the form the derive gives a doc comment: one line for a paragraph, an empty line between paragraphs, no full stop at the end of a short text.

A length of time is said in two ways. Where the settings write seconds, the help says the number of seconds. Where a person says a length, a function says it in the largest unit that divides it; one day is said as 24 hours, as the help said it before.

The help of every command was the same text as before, but for one full stop at the end of a short help (of `inbox --all`, a command since removed) that no other short help had.

Rejected. A test that looks for a number in the help writes the number a third time. Marks replaced after the command is built are checked only when the program runs, and the help holds braces of its own. Taking the numbers out weakens the promise that the help alone is enough. The integer type beside the parser is near the width and not tied to it.

Known and left. The exit codes in the help are numbers that are promised not to change, and have constants; they are about forty places and are left for a change of their own. The documentation of the crates writes some of the same numbers, and documentation cannot read a constant. Two defaults are told as a share of another setting, twice a tick and half of a hold, and the core has no constant for the share; the help of the two budgets does not say the case in which the core gives another value. The example file in the help of the settings holds example values, which state no default.
