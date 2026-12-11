---
id: "01a2605c-8f8e-720e-856c-3d7f8e404360"
key: "DEC-43"
rejected: ["Keeping when = \"quiet\" beside the cooldown", "Turning an old when into a cooldown without a word", "Re-firing an order only after repeat_after", "Keeping the newest order of each alarm in a list beside the loop"]
replaces: ["DEC-15"]
serves: ["REQ-14", "REQ-16"]
title: "Monitoring is only a trigger: a level that stays short orders its reactions at every round, and a reaction runs unless its cooldown is on; nothing on the machine holds it back"
---
This replaces DEC-15 and changes DEC-17 where it speaks of a quiet machine.

A shortage is the trigger and nothing else. `GaugeState::assess` makes an order at every reading that leaves a level alerting; `hold` still keeps a short blip from alerting, and `repeat_after` only paces the repeated alert event, not the orders. A reaction runs when the reaction loop is free and its cooldown is over: `Conditioned::cooldown` is the one owner of that rule, and the cooldown is `min_interval`, counted from the reaction's last run (also a run whose program could not start). A reaction without one runs at every round. The daemon drops the reactions still in their cooldown from an order before it ranks the orders, so an order that has nothing due does not hold the loop; the reaction loop asks again from the record just before it runs a reaction and writes the start there. A record that cannot be read or written is said (`Unchecked`) and the reaction does not run; a cooldown is said nothing about.

Runs keep their time limit. A disk alert's orders run in a reaction loop of their own, where a critical one may cut a warning one (the decision on the disk's own loop); the other orders run one at a time in the reaction loop, a critical order before a warning one before a schedule, and a critical order there may cut a running order of a lower tier (`Preemption::decide`). An order that finds its loop busy is dropped; the next round makes it again while the level alerts. A schedule that finds the loop busy is said busy once for its due moment and is a candidate again at the next round. A schedule has no condition any more.

Leases, waiting jobs, cleanings and builds are not asked about. A restart or a change of the settings does not hold firing back: the orders come from the alerting state, which the store keeps, and the cooldown from the records, which the store keeps too. Records an earlier version wrote, with what a reaction waited for, still load, and their `waiting` is not read; skips of the removed kinds read as retired events. A settings file that still writes `when` is refused naming the key, with what to write instead. A cleaning's event says what it picked, what the disk freed and how long it took.

Why. Waiting for a quiet machine let a busy machine starve the very reaction that frees it: a lease held all day kept a cleaning from running while the disk filled. The waiting needed its own records, notices said once, a status view and retries, each with its own rules.

Rejected. Keeping `when` beside the cooldown keeps every one of those parts. Turning an old `when` into a cooldown silently gives a reaction terms nobody wrote. Re-firing only after `repeat_after` makes a short level wait for the alert's clock. A list of pending orders beside the loop is state that the alerting level already holds.
