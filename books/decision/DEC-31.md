---
id: "01a238c7-09ee-757d-aecd-c62a067bcdf2"
key: "DEC-31"
rejected: ["A `MisfitColumn` error that carries the name of the column, as `Place` and `Origin` do", "Building the state in the store and comparing it with the row to find the misfit part", "Keeping the list of sample states and adding a test that counts the variants", "A kind enum for `Stopping` as well"]
serves: ["REQ-30"]
title: "`SightingStateKind` is declared once with `named!`; the store reads and writes a sighting only through `Sighting::state_parts` and `Sighting::from_stored`, with a `MisfitPart` error that the store maps to column names; `Finish` and `flagged_at` replace the matches"
---
In `sighting.rs`, `SightingStateKind` is declared with `named!`, as `SightingEndKind` and `OriginKind` are. It gives the list of kinds, the name of each and a way back from a name. `SightingState::kind` is one exhaustive match. `SightingState::name` and `standing` ask the kind. The kind decides its own stance. Every new match is exhaustive and has no `_` arm.

The parts that a state holds are `StateParts`, and their names are `StatePart`. `Sighting::state_parts` gives the parts of a sighting. `Sighting::from_stored` takes the subject, `began_at`, a kind and parts, and gives a sighting or a `MisfitPart` that names the part that is missing or too many. The two are the inverse of each other. They are `pub(crate)` and exist only with the `infra` feature or in tests. `SightingStateKind` is `pub`, as the other kinds are.

The store (`sighting_row.rs`) drops its sample states and `owns`. The `state IN (...)` filter is made from the list of kinds. The writing side writes the name and the parts. The reading side turns the `state` column into a kind and the other columns into parts, then calls `from_stored`. `part_column` maps a part to the name of its column. A small macro, `part_column_name!`, holds the five spellings, and both `part_column` and the `COLUMNS` string are made from it, so they cannot differ.

`Finish { at, end }`, `SightingState::finish` and `flagged_at` tell whether and when a state ended and when it was flagged. `Sighting::finish` and `Sighting::flagged_at` pass the question on. The command line, the output record and the tests use them. One test that has only a `SightingState` uses `SightingState::finish`. `asked_fate` is not changed: it is one exhaustive match in the module that owns it, and going through `finish` would weaken it.

`step` and `with_state` build their sighting through `Sighting::from_parts`. Now only `from_parts` makes the rule that a suspected sighting has the same `since` and `began_at`. `SightingState::parts` drops `since` for a suspected state and `from_parts` restores it from `began_at`; a test of the round trip holds them together.

The order in which the store reads a row changes. Before: the name, the shape of the parts, their values, then the subject. Now: the name, the values, the subject, then the shape. A row with one fault is reported as before. A row with two faults can be reported by the other one: a wrong shape with an unreadable value is now the value, and a wrong shape with a bad subject column is now the subject. In every case the result is `Corrupt` and the row is not read.

A `MisfitColumn` error was rejected because it puts the spelling of the store's columns into the domain. Building the state in the store and comparing it with the row was rejected because the store would still decide which kind holds which part. Keeping the samples and counting the variants in a test was rejected because the copy stays. A kind enum for `Stopping` was rejected because its names are only printed and nothing reads them back.

Not changed here: the schema, the output, the `MisfitColumn` of `Place` and `Origin`, and the copy of `since` in a suspected state, which a type could remove but which touches many tests and is a different decision.
