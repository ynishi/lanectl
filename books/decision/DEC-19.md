---
id: "01a22789-8c2c-710c-9dd0-0ffc12f49a70"
key: "DEC-19"
rejected: ["The unit as a type parameter of the ladder", "Three new kinds: a share of memory, the memory of one named runtime, a count of old daemons", "Turning a share into bytes once at start", "A total that may be missing in the reading the rules judge", "Counting a process whose memory cannot be read as zero", "Keeping the state of a group when its selection changes", "Refusing a limit that can never be reached on the way in", "Taking the guard's lead and script words in a group's pattern"]
serves: ["REQ-18"]
title: "A limit is a size or a share, a reading meets a level in one function, what an event writes down is a value of its own, and a group of processes is one gauge that selects by pattern, age and size"
---
This widens DEC-9 and DEC-18.

A limit is a size or a share of the total. The two have no order between them: one function compares two of the same unit and answers nothing for two of different units. The limits of one level are checked for one unit where they are made, and the levels of a rule where the ladder is made. Only the constructor for memory takes a share; the others take sizes, so there is no way to hand a share to a disk, to swap or to a group.

A reading meets a level in one function of the level. It decides whether the reading is of that gauge, the kind and for a group the name; takes from the reading the value in the unit of the limits; and answers short, between or recovered. No answer means the reading is not of this gauge, and nothing moves. The state machine asks this and compares nothing itself, which replaces two checks of the kind and three comparisons. A share is compared exactly, by multiplying, so strictly past a limit means the same for a share as for a size.

The reading of memory that the rules judge always has the total. What an event carries and the store writes is a value of its own, made from the reading by one function; for memory, disk and swap it is what was stored before, so the stored text does not change.

A group of processes is one more gauge. It has a name and a selection: patterns of program and arguments, and optionally an age and a size to exceed. One function of the domain says which processes count and gives the sum, the number, and the number whose memory could not be read. A process counts when its command is readable and matches a pattern, once even if it matches two; when the age is set, it must have run strictly longer, and a start that looks later than now is an age of zero; when the size is set, its memory must be readable and strictly larger. Its owner is not asked. The function takes the list and the time as values.

The process list gains one read that also gives resident memory, either read or unreadable, never a zero for unreadable. The guard's read is unchanged. The health round makes that read once in a round that has a group, under the time limit of the other reads; a failed read is a failed reading for every group; with no group it is not made.

What a group selects is part of what it is about: a mark made from the selection by one function is stored and compared, never parsed, so a changed selection starts the record again and nothing is said to have recovered that was never short. The limits, the hold and the reactions are not part of it.

A group's pattern takes program, any_arg and no_arg. The words that test the first argument are not taken, because that test needs the list of options that take a value, which a group does not have.

A limit that could never be passed on the way back is refused: zero for a rule short above, the whole or the largest size for a rule short below.

Rejected. A unit in the type of the ladder still needs a sum of two ladders where the settings decide the unit, for the gain of two checks. Three new kinds put the names of tools in the domain and need a third unit for a count. Turning a share into bytes at start makes the settings need a probe and shows a number nobody wrote. A total that may be missing lets a share rule fall silent for good. A zero for unreadable memory hides a process that may be the largest. Keeping the state across a changed selection reports the recovery of something else. Refusing a limit never reached on the way in was built and taken back: such a rule only never alerts, it is a way to watch without alerting, and tests of earlier steps use it.

Known and accepted. The share is available over total as the library reports them, not the pressure figure of the operating system. Resident memory counts shared pages once for each process. A process whose command cannot be read is not counted, and one whose memory alone cannot be read only shows in the number of the reading. Processes started by reactions count when they match. An alert does not list process ids. With a group in the settings every health round reads the memory of all processes. An earlier version of the command cannot read the events of a group.
