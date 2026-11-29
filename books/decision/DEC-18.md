---
id: "01a2271b-8063-77fe-a0b2-453cd890b92b"
key: "DEC-18"
rejected: ["One state machine that carries the level in its states", "Each level as a gauge of its own, with no covering", "No levels in the tool: thresholds written as conditions of reactions", "A column for each level in the table of gauge states", "Carrying the state of a renamed disk over by its path", "Reporting a recovery when a critical level is taken out of the settings"]
serves: ["REQ-17"]
title: "A gauge is told by a name, a rule and what it watches are one value, each level has the state machine there was, and one function decides which level speaks"
---
This widens DEC-9 and DEC-10.

A gauge has a name: `disk` for the disk of `[health.disk]`, `disk:<name>` for one of `[health.disks.<name>]`, `memory`, `swap`. One function writes the name and one reads it. The kind follows from the name and is asked of the name only. A name of an added disk is letters, digits, `-` and `_`, so the name of a gauge with its level cannot read as another gauge and a settings key stays unambiguous.

What is watched and how it is judged are one value. It holds the name, the path of a disk, and the ladder: the first level, an optional critical one, and one interval to repeat at. Its constructors take plain amounts and choose the direction from the kind, and nothing outside the health module can build limits, a level or a ladder, so a rule for a disk with the limits of swap cannot be made. The round, the record and `status` take this one value; nothing carries a rule and its subject apart.

The ladder is checked where it is made: the critical level enters strictly beyond the first, and leaves no nearer to healthy than the first leaves. So a reading short of the critical level is always short of the first, and a first level that recovered means the critical one recovered.

Each level has the state machine there was, unchanged. One function judges a round: the critical level first; if it is then alerting, the first level is covered. A covered level says nothing and orders nothing; a normal one that is short starts waiting, and one that waits or alerts keeps its times. If the critical level is not alerting, the first is judged as always. So a gauge makes at most one alert and one order in a round, and when the reading leaves the critical level into the band of the first, the first alerts in that round if its hold has passed.

An alert, a recovery and a reaction name the gauge and the level together. The owner of a reaction and the key of its record are made from that. The first level is not written, by one rule the three writers share, which is why the stored text of settings from before is the same.

A stored record is fitted to the settings in one place: kept when it is about the same thing, with any level the rule no longer has set to normal; made new when the thing changed; dropped when the rule is gone. The round, the start of a daemon and `status` all go through it. A waiting reaction is shown while its own level is still short, not by the one line `status` shows for the gauge.

The store has a table of gauges and a table with one row for each level that is not normal. A record is written and removed across both in one transaction. A row that could not be read before the change is carried over as normal.

Rejected. One state machine with the level in its states multiplies the table of transitions and still needs two states at once, a first level reported while the critical one waits. Levels as separate gauges both alert on every fall to critical, and the second order is skipped. Thresholds as conditions of reactions put the judging of a limit in two places. A column for each level writes the level's name into the shape of the table. Carrying a renamed disk's state by its path gives a gauge two things that tell it apart. A recovery reported for a level taken out of the settings would say the resource recovered when it did not.

Known and accepted. While a critical level covers the first, a reaction of the first that waits stays listed in `status` until the critical level ends. A first level that first runs short while covered counts from that round. Two gauges that alert in one round send one order; the other is skipped as busy and runs at its repeat (DEC-10), and added disks make that more likely; two rules for paths on one volume meet it every time. A disk that is renamed starts as a new gauge, and the records of its reactions start again. A critical level taken out of the settings ends without a recovery event. The interval to repeat at is one for all levels. A critical hold that is not written is the hold of its first level.
