---
id: "01a22bc4-20d1-7566-988b-389db3805e06"
key: "DEC-24"
rejected: ["Naming the build whose exemption could not be told", "Relying on the hiding ancestor being counted by the other rule", "A value for \"no cause recorded\" inside the reason a sweep did not run", "A flat row of optional fields in the store", "A hand-written table of the names of the kinds of cause", "A lint that keeps the name of a process out of the deciding code", "Showing the causes of a workspace kept as \"could not be told\" in the same change", "Changing what is decided once the name is known"]
serves: ["REQ-23"]
title: "\"Could not be told\" carries its causes: a process with the name the table gives it, or the listing; the ancestor that hides a build is named where it is found; a record without causes is a form of the record, not of the decision"
---
A command that could not be read carries the name the process table gives the process, or that it gives none. The name is made where the command is made. It has one way out, for output, and no comparison with text.

Where the classifying finds that an ancestor's command could not be read, it says which ancestor: the nearest one. The decision whether a build runs anywhere turns that ancestor into a cause, and a process whose own command could not be read into a cause, and leaves out a process that is named twice. The listing that could not be made is the third cause and stands alone: with no listing nothing else is known. For every listing the answer is "could not be told" exactly when it was before.

The causes are a value that cannot be empty. It names at most eight processes, in the order of their ids, and counts the rest. Two ways make it, from a decision and from a record, and both go through one function, so the limit, the order and the refusal of an empty value are in one place.

The reason a sweep did not run carries the causes. What the record gives back is a type of its own: a reason as decided, or "a build could not be told, and no cause was recorded", which is what a row of an earlier version reads as. The deciding code cannot make the second.

In the store the causes are a list in the free detail of the event, each one a form with the fields of its kind and no other, and an unknown field is refused. A row without the list is the earlier form. A row with a count and no cause, or with the listing beside anything else, is refused as broken. No table changes. The JSON of `clean` has the same content in the form of that output; the two forms are separate promises, each fixed by its own test.

The sentence that says why a sweep did not run is made in one place, and `clean` and `log` both use it. `log` shows the name of the sweep and that sentence; a command the daemon runs for such an event reads the same words. A name is printed with its control characters escaped.

Rejected. The build is the symptom; the ancestor is what could not be read. The other rule does not always count the ancestor, and the answer would have changed for such a listing. A value for an old record inside the reason would let any code make a doubt without a cause. Optional fields let a row hold what no kind has. A table of names beside the forms is the same list twice. A lint for the name can be written, with a rule and an exception to keep, for one value that is only shown; the two places where a name could change a decision are named in the documentation of the type and are covered by tests. The workspace side has the same gap and was not seen after the change of DEC-23; it is a change of its own. Deciding by the name would change the rule that what cannot be told counts as a build, and needs the facts this change makes visible.

Known and accepted. A name comes from the process table and can be anything a program was called. On Linux the table cuts it to fifteen characters. The reaction to an alert reads the same decision and keeps no cause.
