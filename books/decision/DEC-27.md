---
id: "01a234e5-3d6a-77c8-a08f-69bfd701257a"
key: "DEC-27"
rejected: ["One table of exit codes from which every command's help picks its lines", "A test that looks for the numbers in the help", "A constant for the share of the hold, handed to the help", "The rule of the default budget written in words in the help"]
serves: ["REQ-26"]
title: "The help texts that state an exit code are built in the help module from the exit-code constants; the budgets point at `config show`"
---
Every help text that states an exit code of lanectl is a function of the module `help`, and each number is handed to `format!` by name from the constants of the command's exit codes. A signal is said as that base plus n. The commands whose long help states one keep their first paragraph as a doc comment and take the whole text from the function, as DEC-26 did for the commands whose help states a default.

The long help of the command said the two meanings of 2 with one number. It now says them in two clauses, each from its own constant, so a change of one of them cannot leave the help wrong without a sign. The status of a pushed command and of the service manager is not a code of lanectl and is left as text.

The help states no git program: the `worktrees` command, whose help read the default of `[worktrees] git`, was removed with that setting. The git the reclaim of space reads with is `DEFAULT_GIT` of its adapter (`infra/space_git`), which no setting changes.

The default of the two budgets is half of the hold, or half of what is left after the grace when the grace leaves no room; the settings keep that rule in one function. The help said only the first case. Writing the whole rule in the help would copy it, and a constant for the share would still leave the two cases copied. The help now says that the default comes from `max_hold` and `timing.signal_grace` and that `config show` prints it, which it does for the value in force.

The help of every command was the same text as before but in the exit codes and the budgets.

Rejected. One table of exit codes would change how each command says what a code means. A test that looks for a number writes it again.

Known and left. The documentation of the crates writes exit codes and the rule of the budgets, and cannot read a constant. The text for an agent says 143 for a build the guard stopped, a signal number added to the base, and the signal number is not a constant of the product. The help does not say the limit on a budget that is written, that it and the grace must end before the hold.
