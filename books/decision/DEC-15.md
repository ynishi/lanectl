---
id: "01a22528-702a-7420-8311-33701eecdd3a"
key: "DEC-15"
rejected: ["Terms for the whole list of a rule instead of for each reaction", "Terms kept in a list beside the order, matched to the reactions by position", "Quiet meaning only that no lease is held", "A scheduled run of reactions in this step", "A limit of time for one reaction in this step"]
serves: ["REQ-14"]
title: "Each reaction carries its own terms, one function admits it just before it would run, and only the reaction loop writes what it remembers"
---
This widens DEC-10. A rule and the order made from it hold each reaction together with its terms: when it may run (always, or only when quiet) and an optional least interval. The order is still made by the judging of the gauge and by nothing else; it now also carries when the shortage began, which that judging passes in. When an alert is reported and how often it repeats is unchanged.

Just before a reaction with terms would run, the reaction loop reads the facts and one function decides. It is given what is remembered of that reaction, when the shortage began and when the daemon started, the time, and whether the machine is quiet; it answers whether to run, what to remember next, and whether to say that the reaction was skipped. The interval is asked first, then quietness. The time of the last attempt is written also when the program could not be started, so a broken setting is not tried faster than its interval. A remembered time that lies in the future, after the clock was set back, is counted from now and does not make the reaction run sooner.

Quiet is decided by one function from the queue as it stands after reaping, read without writing, and from the question cleanup already asks before a sweep, gathered by the same shared code. The reasons have a fixed order (a lease, a waiting job, a cleaning, builds running, builds unknown), so that the same facts give the same kind of reason. A hold left by an earlier cleaning of the same order counts.

A skip is recorded once while the same kind of reason lasts. It is said again when the reaction has run, when the kind changes, when a new shortage began and when the daemon was started; all four are decided by that one function, from the times it is given. Only the reaction loop writes what is remembered, so the check and the loop, which run side by side, never write the same row. When the facts could not be read or the memory could not be written, the reaction does not run and an event says it was not checked, each time.

A reaction is named by its resource and by what it does. Two reactions with terms that do the same in one list are refused, because they would share a memory; reactions without terms keep none and may repeat. A reaction without terms reads no fact and runs as before. The names of the reasons and of the terms have one owner each.

`[health.env]` is added to the environment of the commands of reactions, over the daemon's own; a `PATH` given there is also where the program is looked for. It does not reach the tools a cleaning starts.

Rejected. Terms for the whole list cannot say that the notice goes at once and the heavy tool waits. Terms beside the order are matched by position, which no type holds. Leases alone say little while most builds run outside lanectl. Scheduled runs need a second maker of orders and an owner that is not a resource, and are decided on their own. A limit of time is decided with them.

Known risk, unchanged by this step: a reaction has no limit of time, and while one runs every later order is skipped.
