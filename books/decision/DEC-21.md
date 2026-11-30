---
id: "01a22a13-a8d0-766e-b133-3c810fa34a15"
key: "DEC-21"
rejected: ["Recording each setting as text and reading the mode back", "Writing every setting to columns", "A commit id put into the build", "Comparing with the program file of the caller", "Reloading the settings in a running daemon", "Tightening the state directory on every command", "A second service label for each state directory"]
serves: ["REQ-20"]
title: "The daemon records what its settings were built from and its program; the reader builds them again through the one entry, and one function chooses whose settings the report uses"
---
At its start, in the write that records the start and the first beat, the daemon writes one row: who wrote it (the same holder and time as the beat), the version, the program (the text that names the file, and a mark of the file), and the input the settings were built from: the text of the settings file and the variables with the settings prefix. The command line is not recorded: the daemon's layer of it is empty, which a test holds.

The mark is opaque to the domain; an adapter makes it from the size and the time of change. It is read, missing, or unread, three values, so a file that is not there is never taken for one that could not be read. The input is a value of the application layer and is not parsed in the domain.

A record belongs to the running daemon only when it names the beat's holder and start; one function decides. A row left by an earlier daemon, when a daemon without this feature started later, is thereby no record.

The reader builds the settings again from the recorded input with the function that builds the settings of every call, so there is one parser and no second place that says what a mode is. The outcome is one of: no record, withheld, unreadable (the error kept as its type), read. One function chooses the settings for the guard and health parts and says where they came from: the daemon's, or the call's with the reason. Lanes, the queue and keeps stay the call's, which the calling command itself uses.

The difference between the two sets of settings is found on typed values, key by key; text is made only where it is shown. Whether the program was replaced is asked of the file the record names, through a port given to `status` as an argument: same, replaced, gone, unknown. Whether the caller is that same file is a separate value, with unknown when the caller cannot name itself; when it is not the same, or the file was replaced, the report says the defaults used are the caller's.

A state directory that lanectl creates is made for its owner only, and so is the store. An existing looser one is tightened only when a daemon starts, since only the daemon writes the record. Where the place belongs to another user, or cannot be tightened, the daemon runs and records that the input was withheld and why.

A definition is the same when the text rendered now, with the PATH taken from the installed file, equals the file byte for byte; otherwise the adapter's reading of its own format explains the difference by program and variable, and what it cannot explain is said to be something else. An install that rewrote only the PATH says so.

Rejected. Text per setting makes a second place that decides the mode and breaks when a format changes. Columns per setting need a mapper for every type and a change for every new key. A commit id is wrong whenever the build script does not rerun. The caller's own file is the wrong thing to compare: from another copy nothing can be said of the daemon's. A reload changes the mode under running loops, which the code assumes does not happen. Tightening on every command changes a directory the user pointed at on a mere read, and fails commands that worked. One daemon for one user is what is asked for.

Known and accepted. The text of the settings file and the prefixed variables are copied into the store. Built again by another version, a key whose default changed shows the reader's default; the report says when that can be. The mark does not tell two files of the same size and time apart. `status` reads the store of the calling shell's state directory; a service registered for another one shows as not running there, and `service status` names the variable. `config show --daemon` needs the call's own settings to be valid, like every command that opens the store. A record row that is damaged is a store error, like any other row.
