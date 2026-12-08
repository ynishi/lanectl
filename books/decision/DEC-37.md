---
id: "01a25583-523e-71a4-8f73-d747f4bad884"
key: "DEC-37"
rejected: ["A larger channel for the reaction loop", "A second reaction loop for the disk", "Fixing only the dropped orders and not the sweep"]
serves: ["REQ-39"]
title: "Alert orders wait ranked in the daemon, a critical one cuts what runs, and a critical sweep holds only idle workspaces"
---
The daemon keeps one reaction loop. The slow loop keeps the newest order of each alarm in PendingAlerts and drops one only when its alarm is cleared (not when it could not be read); it sends the highest OrderRank (critical, then warning, then schedule) when the loop is free and its channel empty. Preemption::decide lets only a critical order cut a running order of a lower tier, by the sequence number of that order; the cut order is cancelled and waited for, never dropped, and an alert's is given back to PendingAlerts. Each order has one OrderStop holding the strongest OrderCut (preempted, then shutdown); a step's time limit stays per step. Sweep::decide takes an Urgency: a critical one does not ask about builds, ignores blocked_by and holds only the idle workspaces (Queue::hold_idle). Warning reactions that ask for a quiet machine are unchanged. Rejected: a larger channel still lets a long schedule hold the loop; a second loop runs cleanings side by side that contend for the same holds; fixing only the dropped orders leaves the caches, which free the most, unremoved while builds run.
