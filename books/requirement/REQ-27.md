---
id: "01a2353c-c5b6-706c-aed5-eaaa51d90377"
key: "REQ-27"
grounds: ["F-26"]
title: "The keys of a family, which keys an environment variable can write, and the key of a field of an entry are each decided in one place, and nothing else says them by hand"
---
The keys of a family of settings are declared once, with their names, and the list of them is made from that declaration.

Which keys an environment variable can write, and how each is read, is decided in one place. Telling a known variable from an unknown one, reading the variables, and the list the help shows are made from it. The help of `config show` lists every such key with its variable, and the documentation points at that list instead of naming keys or variables. No sentence says of one key that a variable can or cannot write it; a sentence that says settings come from the user's own file and never from a repository stays.

The key of a field of an entry is made from the kind of the entry and a field that kind has, so a key a kind of entry does not have cannot be made.

The error for a length of zero is one text.

The store, the settings file, the names of the variables, which keys they can write and the output of `config show` stay as they were. The help of every command stays the same text but for the help of `config show`, in its paragraph on the environment and in one sentence on `cleanup.keep` and `cleanup.roots`.
