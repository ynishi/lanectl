---
id: "01a22789-8c2c-710c-9dd0-0ffbf89bfb53"
key: "REQ-18"
grounds: ["F-17"]
title: "A memory rule can be written as a share of the total, and the resident memory of a named group of processes can be watched with the same levels and reactions"
---
The limits of a memory rule may be written as a percentage of the total memory. Within one rule every limit is a size or every limit is a share. A share is compared exactly, and a reading exactly at a limit is neither short nor recovered, as for sizes.

The settings can name groups of processes. A group has one or more patterns of program and arguments, and optionally an age and a size a process must exceed to count. The summed resident memory of the processes that count is watched like any other resource: limits, a hold, a critical level, reactions that run a command.

A process whose command cannot be read does not count. One whose resident memory cannot be read is left out of the sum and is not counted as using nothing.

When what a group selects is changed, its state starts again, as when the path of a disk is changed.

A limit that could never be passed on the way back, so that an alert would never end, is refused when the settings are read. Other settings written before load and behave as before, and the stored text of the events of memory, disk and swap is the same.

`status` and `log` name a group as `processes:<name>`.
