---
id: "01a2353c-c5b6-706c-aed5-eaabda10ed6b"
key: "DEC-28"
rejected: ["The lists in the help and the documentation kept by hand and checked by a test", "The sentences that say a key is written in the file only kept and checked by a test", "A function that adds the name of a field to the key of an entry given as text", "Keeping the order in which the environment layer read the guard's variables", "Deciding in the settings, beside the keys, which keys the environment can write"]
serves: ["REQ-27"]
title: "The families of keys are declared with `named!`; the environment layer decides by one exhaustive match for each family and one list of the families; the keys of entries are made from typed positions"
---
The five families of keys (`defaults`, `timing`, `guard`, `health`, `cleanup`) are declared with `named!` in its form that makes a public list. A key added to a family is in its list, and two keys of a family cannot have one name.

The environment layer has, for each family, an exhaustive match that gives for each key how a variable is read, or nothing when no variable writes it, and one function that goes through the families. Reading the variables, telling a known variable from an unknown one, and `environment_settings`, the public list of each key with its variable, are made from that function. A key added to a family does not compile until the match says whether a variable writes it. The method on the families that said so is gone, and so is the reading step written for each key. The layer now reads the guard's variables in the order of the family, so when two of them are wrong another one may be reported first.

The help of `config show` prints the list from `environment_settings`. The table in the documentation of the crates is replaced by a sentence that points at that list. The sentences that said of a key that it is written in the file only, or that no variable writes it, lost that part; a sentence that says the settings come from the user's own file and never from a repository kept it. Keeping them and checking them by a test was rejected: a test that the copy agrees still leaves a copy.

The kinds of entries each have an enum of their fields: an entry of `on_alert` and a step of a schedule (the tools and targets of the cleaning of workspaces had one too, until DEC-42 removed them). A position (a list of `on_alert` and an index, a schedule and a step) makes the key of the entry and the key of a field of it. The file layer hands the positions down instead of text, and the functions that check values take the whole key and add no field. These are internal to the core crate. The four functions that made the keys of entries are gone.

The error for a length of zero is one constant of the settings.

Known and left. The fields of the data read from the file are spelt by serde apart from the enums of fields, and a test or `deny_unknown_fields` finds a difference. Which keys the command line can write is not decided in one place. What an alert may do is decided in several places, which is the next change.
