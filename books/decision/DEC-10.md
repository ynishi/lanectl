---
id: "01a2203f-20ff-7225-8574-e310eb215c7b"
key: "DEC-10"
rejected: ["Report whenever a reading is past its limit", "One list of reactions for every kind of resource", "Run the reaction inside the check"]
serves: ["REQ-9"]
title: "A resource is judged by a limit to enter, a limit to leave and a time to hold; the reaction is set per kind of resource and runs apart from the check"
---
Each resource has a state: normal, pending since a time, or alerting. A reading past the entering limit makes it pending; when it has stayed there for the holding time, the state becomes alerting and one alert is recorded. A reading back past the leaving limit records one recovery. Between the two limits nothing changes. While alerting, the alert is repeated at a set interval. A reading that could not be taken leaves the state as it is; failing readings are followed by a state of their own and reported once.

The function that judges a reading also returns the order for the reaction, so nothing else decides what to do. The kinds of resource differ in what may be done: removing build output belongs to the disk rule only, and the types say so, so a rule for memory cannot carry it. An order is run by a reaction loop of the daemon (the disk's orders by a loop of their own). An order that finds its loop running another is not kept: while the level stays short the next round makes it again (DEC-43), so no reaction runs for a shortage that is already over.

Reporting every reading past the limit was rejected: it repeats one shortage many times (F-8). One list of reactions was rejected: it would allow a reaction that makes no sense for the resource and leave the check to refuse it at run time. Running the reaction inside the check was rejected: it would hold up the next check and the guard.
