---
id: "01a2632d-f55b-77d5-b9fc-832b896c24f8"
key: "DEC-47"
rejected: ["One reaction loop for every order, where a critical disk order cuts what runs (DEC-37)", "Keeping a disk order that waits in a list beside the loop", "A larger channel for the one reaction loop", "A reaction loop for every gauge", "Letting a disk order cut another alert's order or a schedule"]
replaces: ["DEC-37"]
serves: ["REQ-39"]
title: "A disk alert's orders run in a reaction loop of their own, where only a critical disk order cuts a warning one; the other orders keep the one reaction loop, where a critical order cuts a lower tier; a critical cleanup reclaims at critical pressure"
---
This replaces DEC-37.

The daemon has two reaction loops, each fed by a channel of one place (`app/daemon.rs`). At every round the slow loop takes the disk's alerts out of the orders of the round, before the ranking of DEC-17, and hands the one of the highest rank (a critical before a warning; of two watched disks, one) to the disk's own loop. Freeing space never waits for another alert's order or for a schedule that runs, and a disk order cuts nothing short in the other loop. In the disk's loop at most one order runs: a critical disk order cuts a running warning disk order short (`Preemption::decide`, by the sequence number of the running order), the cut order is cancelled and waited for, and the critical one is made again at the next round and runs when the loop is free. A disk order that finds its loop busy and cannot cut it is dropped; the next round makes it again while the level is short (DEC-43).

The other orders keep the one reaction loop: a critical order before a warning one before a schedule, one at a time, and a critical order may cut a running order of a lower tier there. Each order has one OrderStop holding the strongest cut (preempted, then shutdown); a step's time limit stays per step. At a stop both loops end, and the daemon ends abandoned when either loop abandoned its order.

A critical disk alert's cleanup runs the reclaim of space at critical pressure (DEC-42): it does not ask about builds, may reach every band, and takes what a running job claims only while that job is held in the queue for the removal.

Why. On 2026-12-08 a critical disk alert was skipped as busy three times while a schedule held the one loop, and the disk ran out (REQ-39). DEC-37 let a critical alert cut what ran, but a warning disk alert still waited behind a long schedule or a memory reaction, and a critical one cut work that had nothing to do with the disk. Freeing space is what keeps the machine able to run anything else.

Rejected. One loop for every order makes the disk wait for whatever holds it, and cutting that work loses it. A list of waiting orders is state the alerting level already holds (DEC-43). A larger channel still lets a long order hold the loop. A loop for every gauge runs restarts and other commands side by side for no gain. A disk order that cuts other orders stops work it does not need stopped, now that it does not wait for them.

Known and accepted. A schedule's cleaning (at warning pressure) and a disk alert's cleaning can run at the same time: nothing keeps two reclaims apart, and they may pick the same places; DEC-37 rejected a second loop for this. Two disks that alert in one round take turns, one order a round.
