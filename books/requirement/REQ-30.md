---
id: "01a238c7-09ee-757d-aecd-c629e5a56d80"
key: "REQ-30"
grounds: ["F-29"]
title: "The kinds of a sighting state, the parts each holds, and what a state can tell about its end are decided in the domain, once; adding a kind is a compile error everywhere it matters"
---
The kinds of a sighting state, their names and the stance of each kind are declared in one place. Everything else asks that place. No code keeps a second list of the kinds.

The domain decides which parts each kind holds, in both directions: from a sighting to its stored parts, and from a kind and parts back to a sighting. A set of parts that does not fit the kind is an error that names the part, not the column. The store alone maps a part to the name of its column, and spells the name of each of those columns once.

Whether a sighting has ended, when and why, and when it was flagged, are answered by the sighting. The command line, the output record and the tests do not match on the variants to find them out.

Every way to build a sighting goes through one function, so the rule that a suspected sighting has the same `since` and `began_at` is made in one place.

When a kind is added, each match that depends on the kind fails to compile and shows where. A kind that the store forgot can no longer reach run time.

What is stored, and what `config`, `status` and `log` print, stay as they were. A stored row that has one fault is reported as before. A row with two or more faults may be reported by a different fault than before; this is accepted and said in the decision.
