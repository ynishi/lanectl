---
id: "01a22d34-51cf-713e-9ab4-fee4807a73f2"
key: "REQ-24"
grounds: ["F-23"]
title: "A closed set names its values once: a value left out of a list or a table does not compile, no name or stored tag is empty, and nothing that is stored, set or printed changes"
---
For an enum without data that has names, the values and their names are written once, where the type is declared. The list of the values, the name of a value and the value of a name come from that one declaration. A name that is empty, or the same as another of its set, does not compile.

The kinds of a job event and of the end of a sighting are sets of this kind. A type with data gives its kind by a match over every variant, and the code that reads a row builds the value by a match over every kind.

Every tag the store writes comes from a match over every value or from the name the domain gives. No value has the empty text as its tag.

Whether a reason for keeping a workspace is recorded is decided in one place, and the store asks that place. A row written by an earlier version with a reason that is no longer recorded is still read.

What is stored, what the settings accept, the JSON and the words of `log` stay as they are, letter for letter. Two messages of the settings may change the way they list names.
