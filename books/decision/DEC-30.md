---
id: "01a23886-be26-72ce-8a31-4426484e33e7"
key: "DEC-30"
rejected: ["A virtual machine for macOS", "A fake process table that the product takes through a flag or a variable", "The machine tests behind a cargo feature", "The machine tests chosen by a filter of nextest", "One shell script for each platform"]
serves: ["REQ-29"]
title: "`build.rs` declares the platforms, the machine tests are a package of their own, and `xtask` verifies each gate in an isolation and is the one place that says green"
---
`crates/lanectl-core/build.rs` has one table of the platforms, each with its `target_os`. It makes the cfg `lanectl_platform`, which the code that must choose a type uses (a target that is not supported is `not(lanectl_platform)`, never a negated list), and `infra::platform` with `Platform`, `Platform::ALL`, `Target` and `CURRENT`, which the code that decides on a value uses. The table reads `CARGO_CFG_TARGET_OS`, the platform the crate is built for.

The tests that need an isolated machine are the package `lanectl-machine-tests`, and the helpers that they share with the end-to-end tests of `lanectl` are `lanectl-test-support`. A plain test run leaves the package out. Every machine test begins with `Isolation::from_env()`, which fails when `just verify <platform>` did not set it. `Isolation` and `CanaryExpect` are two types, and the names of their variables are spelled only there. `e2e_health_terms` no longer depends on the machine: it is fenced and asserts that the lease is named.

`crates/xtask` has `Gate` (`Common` and one for each platform), `verify(gate)` with exhaustive matches, and `Verdict` with `Pass`, `Fail` and `NotRun` and the id of the work tree (written to `target/verify/<gate>.json` and read as the same type). On Linux the checks run in a container, with `--init`, as a user that is not root, and the build output is given to cargo as an argument and kept in a volume that is removed above 15 GB. On macOS they run as the user `_lanectl_e2e`, which `xtask setup-macos` prints the steps for and which a person makes with `sudo`; the programs and a file of variables are copied to a directory of the run, and an installed `run` that differs from the repository's fails the gate. The canary runs outside the isolation and inside it, and the machine tests are not run when either direction is wrong. `green()` is the one function that adds up `Gate::ALL`, and CI makes its jobs from `xtask gates --matrix`.

The Justfile, CONTRIBUTING.md, AGENTS.md and `check.yml` call `xtask` and say what green means in the same words. The commit of whyshelf is a constant of `xtask`, printed by `xtask whyshelf-rev`.

A virtual machine for macOS was rejected because its image does not fit the disk. A fake process table in the product was rejected because it gives the product a path only the tests take, and macOS reads the table with a system call the fake would not reach. A feature or a filter was rejected because a public crate would get a feature with no meaning, or the split would be a string in a file.

The sweep and the reading of the argument lists of other users' processes are not changed.
