//! Build/Test lane manager for local coding agents
//!
//! The umbrella crate: the one name users depend on, and the
//! `lanectl` command (`src/main.rs`, behind the default `cli`
//! feature). The code lives in `lanectl-core`; this crate re-exports
//! it. A library user writes `default-features = false` to leave out what only
//! the command needs. Its doc is the front page of the project's
//! documentation.
//!
//! Several coding agents working on one machine start heavy builds and test
//! runs at the same time, and they compete for CPU, memory and disk. The
//! faster and more accurate the agents become, the more their work waits on
//! Build/Test, whose time and resources do not shrink with a better model.
//! lanectl treats Build/Test as a managed resource: jobs wait in a queue for a
//! slot on a lane, a lease records who holds the slot and expires when its
//! holder dies, a guard flags heavy builds that run without a slot, and every
//! change of state is recorded as a timestamped event, so waiting time and
//! running time can be measured apart.
//!
//! # Glossary
//!
//! - **Job**: one Build/Test request — a command, the workspace it runs in, the
//!   resource class it needs and its priority.
//! - **Resource class**: a kind of slot (`build`, or one a user defines), with a
//!   capacity per lane. Only `build` has a capacity by default (1, on the lane
//!   `local`); a lane runs another class only when the settings give that class a
//!   capacity.
//! - **Burst**: an optional ceiling of a class on a lane, at least its capacity
//!   (`burst = { build = 3 }` under `[lanes.local]`). When every slot within the
//!   capacity is held, the next job in line may take a slot above it, up to the
//!   burst, only while the health check finds the OS memory pressure normal,
//!   readable and read within three daemon ticks, and only one each
//!   `timing.burst_settle` (60 s by default). The memory available and the swap
//!   in use are capacity and do not decide it. Otherwise the job waits and says
//!   why: `resources_short` when the pressure is elevated or critical,
//!   `resources_unknown` when it is not known to be normal, and
//!   `burst_settling` (with `until_micros`, when the next slot above the
//!   capacity may be given) when it is normal but the last such slot was given
//!   less than
//!   `timing.burst_settle` ago. A job that runs is never stopped for this. The
//!   grant is recorded as a `lease_granted` event marked `burst`.
//! - **Lane**: a place a job runs. Only a local lane, this machine, runs jobs
//!   now; the settings refuse a lane of another kind. A lane that runs a job on
//!   another host (ssh), on a CI runner or in a managed environment does not
//!   exist yet.
//! - **Lease**: the fact that a job holds a slot on a lane: its holder, when it
//!   started, its last heartbeat and its expiry.
//! - **Owner**: the agent session that asked for a job, identified by name and
//!   by what tells whether it is still alive.
//! - **Workspace**: the directory a job runs in, usually a git worktree. lanectl
//!   knows the ones a job was run in.
//! - **Project**: a git repository named in `[worktrees.projects.NAME]` of the
//!   settings, with the terms a worktree of it must meet before `lanectl
//!   worktrees` removes it.
//! - **Scope**: what `lanectl clean` may look at and take back, written in
//!   `[space]` of the user's own settings file: a `root` (the home unless
//!   written) and `allow` and `deny` rules over it. Nothing is allowed unless a
//!   rule allows it, and `deny` wins.
//! - **Place**: a directory the walk of the scope finds that holds space: a
//!   Cargo `target`, a Gradle `build` or `.gradle`, a `node_modules`, a cache, a
//!   git worktree or clone, or a place that no kind fits and that a `name:` or
//!   `glob:` rule of `allow` names itself (`other`).
//! - **Resource**: one build cache with one or more copies, written as a
//!   `[[space.resources]]` entry (a name, a kind, the locations of its copies,
//!   and how many copies to have). The copies beyond that many are stale.
//! - **Band**: where a place stands in the order of deletion: `stale`, `idle`,
//!   `recent`, `kept`, `claimed`, the earlier first. Age gives the first three
//!   (`[space.ages.<kind>]`); a keep puts a place in `kept`, and a live lease's
//!   claim in `claimed`.
//! - **Pressure**: how far a reclaim reaches. `warning` takes only `stale` and
//!   `idle`; `critical` may take every band.
//! - **Claim**: the word of a live lease that a place is in use: its own
//!   workspace, and the places of the resources `[space.claims]` names for its
//!   class. Claims are not stored; they are made from the leases each time.
//! - **Census**: the walk of the disk, a `do = "census"` of a `[[health.schedule]]`
//!   or a disk alert, that records the largest directories under `census.scan`.
//!   A directory that holds `census.min_size` or more is recorded as
//!   `disk_unaccounted`, again only when it has grown by `census.min_growth`
//!   since. The census only reads; it removes nothing.
//! - **Hold**: the fact that a workspace is held for a removal, kept in the
//!   queue beside the leases (and listed as `cleanings` by `status`). While it
//!   lasts, no job for that workspace, or for one that contains it or lies
//!   inside it, is given a slot; it ends when the process that took it is gone,
//!   and at `cleanup.max_hold` whether or not that process is alive.
//! - **Inbox**: the notes written for an owner, one for each event of the daemon
//!   that is about a place the owner worked in. When a git worktree is removed,
//!   each owner that had a job in it within `notify.lookback` (7 days by
//!   default), and gave its own name (not the `run-<pid>` name lanectl gives a
//!   `run` that names none), gets a note, written in the same transaction as the
//!   event. `lanectl inbox --owner NAME` reads them and marks them read.
//! - **Push rule**: a command the user names in `[[notify.push]]`, by an absolute
//!   path in their own settings file, that the daemon runs for each event of the
//!   kinds the rule names, with the place of the event in its environment, so
//!   that the command can read the event and tell whoever it likes.
//! - **Keep**: the word that a directory should stay as long as possible. It is
//!   declared with `lanectl keep` (one for each directory and owner, with an
//!   optional end: a time, or a span the directory may go unused before the
//!   keep lapses) or written as a line of `cleanup.keep` in the settings. A
//!   place a keep touches is in the band `kept`: it goes after every place that
//!   is not kept or claimed, and only a `critical` reclaim reaches it. A keep
//!   never forbids a removal.
//! - **Guard**: the check, made by the daemon, that finds heavy builds outside
//!   a lease: a build is outside a lease when it is neither a process of a
//!   lease's holder nor below one, nor below the process that holds a
//!   workspace for a removal, and, for a lease whose holder has no process,
//!   does not run in that lease's workspace. In the mode `shadow`, the default,
//!   it only records what it finds. In the mode `enforce`, it also asks such a
//!   build to stop.
//! - **Service**: the daemon registered with the service manager of the user's
//!   own session (a LaunchAgent on macOS, a `--user` unit on Linux), so that it
//!   runs without being started by hand. A service manager does not promise one
//!   instance; the lock of the state directory does.
//! - **Health check**: the daemon's reading of the disk, the memory, the swap
//!   and the OS memory pressure, for the resources the settings have a rule
//!   for. A rule has a limit to enter a shortage, a limit to leave it and a
//!   time the shortage must last (the pressure has a stage in place of the
//!   limits); a shortage that has lasted is an alert, and the rule may list
//!   commands to run at an alert.
//!
//! # Map
//!
//! - [`domain`]: the model above and its rules.
//! - [`app`]: the use cases and the ports they need.
//! - [`infra`]: the adapters — storage, the process table, resource probes,
//!   the service manager, the local runner of commands, and git for the
//!   worktrees of the projects.
//!
//! # Layers
//!
//! ```text
//! lanectl (lib, and the command with `cli`) ──> lanectl-core
//!
//! lanectl-core:   infra ──> app ──> domain
//! ```
//!
//! `lanectl` holds the command and nothing else of its own; everything the
//! command does is a call into `lanectl-core`. Inside the core, `domain` is the
//! model and is pure, `app` runs the use cases through ports, and `infra`
//! implements the ports for each platform (the only kind of lane is local).
//!
//! The end-to-end tests of this crate use `lanectl-test-support` as a
//! development dependency, so the sandbox they run `lanectl` in is one for this
//! crate and for `lanectl-machine-tests`. `lanectl-core` uses it as a
//! development dependency only for the helper that runs a program a test wrote.
//!
//! # Command line
//!
//! ```text
//! lanectl run [--class C] [--priority N] [--owner NAME] [--workspace DIR]
//!                      [--recipe R]... [--wait-timeout SECS|none] -- <command>...
//! lanectl acquire --owner NAME (--pid PID | --ttl SECS) [--class C] [--priority N]
//!                      [--workspace DIR] [--recipe R]... [--wait [--wait-timeout SECS|none]] <what>
//! lanectl release --lease ID [--result TEXT]
//! lanectl heartbeat --lease ID
//! lanectl status
//! lanectl history [--since LENGTH] [--owner NAME] [--workspace DIR] [--limit N]
//! lanectl log [--since LENGTH] [--kind KIND]... [--job ID] [--limit N]
//! lanectl log --watch-seq SEQ
//! lanectl inbox --owner NAME [--peek] [--all]
//! lanectl wait (--job ID | --lease ID | --owner NAME) [--wait-timeout SECS|none]
//! lanectl daemon
//! lanectl clean [--dry-run] [--survey] [--critical]
//! lanectl worktrees [--project NAME] [--dry-run]
//! lanectl keep <DIR> [--until TIME | --idle SECS] [--owner NAME]
//! lanectl unkeep <DIR> [--owner NAME]
//! lanectl service install [--print]
//! lanectl service uninstall [--print]
//! lanectl service status
//! lanectl config show [--origin] [--daemon]
//! ```
//!
//! `lanectl --help` and `lanectl <command> --help` describe every option; the
//! definition of the arguments is the only list of them. Names (owner, class,
//! recipe) are 1 to 64 characters of ASCII letters, digits, `-`, `_` and `.`.
//! The `--owner` of `run`, `acquire` and `keep`, which says who asks, refuses
//! the form `run-<number>`, the name lanectl gives a `run` that names no owner;
//! the `--owner` of `history`, `wait`, `unkeep` and `inbox`, which names an owner
//! to look for, accepts any name. A lease id is the UUID that `acquire` prints.
//!
//! ## Commands
//!
//! **`run`** takes a slot, runs the command in it and gives the slot back. It
//! waits in line while no slot is free, in priority order and then in order of
//! arrival. The command runs in the workspace (the current directory unless
//! `--workspace` says otherwise) with the environment its recipes add, and its
//! output is lanectl's own output. The command goes after `--`.
//! `--wait-timeout` overrides the setting `timing.wait_timeout` for this call:
//! the command line is the last layer of the settings, above the environment.
//! `--class` and `--priority` are about this request only and are not settings.
//! `--wait-timeout none` waits for a slot with no limit of time: the wait ends
//! when the slot comes, on a signal, or when no slot can come by waiting. The
//! same value is read for `acquire --wait` and `wait`; the setting itself stays
//! a number of seconds, so a wait with no limit is asked for by each call. For
//! `acquire`, `--wait-timeout` without `--wait` is a usage error, `none` too.
//!
//! While `run` (or `acquire --wait`) waits, stderr says why, one note
//! (`WaitNote`) each, so a quiet command is not taken for a stuck one:
//! `lanectl: {"Voice":{"Began":...}}` with where the job stands when the wait
//! begins, `NewReason` or `NewHolders` when the kind of reason or the holders
//! change, `Still` every `timing.wait_notice_every` seconds (60 by default)
//! while nothing changes, and `Granted` with how long it waited when the slot
//! comes (a slot that was free at once says nothing). The reason is the one
//! `status` shows. A wait that ran out ends with a report of where the job
//! stood. A class that no lane runs (a class other than `build` has no capacity
//! until the settings give it one) cannot get a slot by waiting, so it is not
//! waited for: `run` and `acquire` (with or without `--wait`) report it and
//! exit 3.
//!
//! A `run` called from inside a command that holds a slot of the same class (a
//! command of an outer `run`, or of a process an `acquire --pid` named) takes no
//! slot of its own: its command runs in the slot above it, nothing is recorded
//! for it, and a `Nested` note on stderr names the lease. It ends with
//! its command's own code. Which slot is above it is read from the chain of
//! parent processes, the one the guard judges by; when the process list cannot
//! be read it says so and waits for a slot of its own.
//!
//! The second example needs the class `test` to have a capacity in the settings
//! (`capacity = { build = 1, test = 4 }` under `[lanes.local]`); without one the
//! call exits 3.
//!
//! ```text
//! lanectl run -- cargo test --workspace
//! lanectl run --class test --priority 5 --wait-timeout 600 -- ./run-suite.sh
//! ```
//!
//! **`acquire`** takes a slot for work the caller runs itself, and prints the
//! lease id. `--pid PID` holds the slot while that process exists; `--ttl SECS`
//! holds it until that many seconds pass without a `heartbeat`. Exactly one of
//! the two is required. Without `--wait`, a slot that is not free is refused at
//! once; with it, `acquire` waits like `run`. Every call makes a new lease, even
//! for the same owner name.
//!
//! ```text
//! lease=$(lanectl acquire --owner agent-1 --pid $$ "integration tests")
//! lanectl acquire --owner agent-2 --ttl 600 --wait --wait-timeout 120 "image build"
//! ```
//!
//! **`release`** gives back the slot of a lease made by `acquire`. A lease made
//! by `run` is not released from outside: only the run ends it.
//!
//! ```text
//! lanectl release --lease "$lease" --result "42 passed"
//! ```
//!
//! **`heartbeat`** tells lanectl that the holder of a lease is alive, which a
//! lease made with `--ttl` needs within every `SECS`.
//!
//! **`history`** lists the jobs, the one queued first first, with how long each
//! waited and ran and how it stands or ended. A job that has not ended is always
//! listed (its times are so far); of the jobs that have, the newest `--limit`
//! (50 by default, 1 to 1000) that ended within `--since` (a length such as
//! `90s`, `15m`, `2h` or `3d`; 24 hours by default) are, and the limit counts
//! those only. `--owner` and `--workspace` narrow the list. It reads the record
//! and writes nothing, so a job whose process is gone shows as running until a
//! command that writes, or the daemon, reclaims it. It prints `rows` (each a
//! `job` and its `course`: how long it waited and ran, and its outcome),
//! `count` and `oldest`.
//!
//! **`log`** lists the events of jobs and of the daemon as one list, oldest
//! first: the newest `--limit` of them within `--since`, as `lines`, each an
//! event of a job (with the job's id) or of the daemon (which belongs to no
//! job). `--kind` keeps the events of one kind (repeat it for several; `log
//! --help` lists the names) and `--job ID` those of one job, and none of the
//! daemon's. An event of the daemon has its place in the record (`seq`) and
//! the owners whose inbox holds a note about it (`to`, empty when none does).
//! `log --watch-seq SEQ`
//! shows the one event of the daemon at that place, whenever it happened (it is
//! not cut by `--since` or `--limit`, and cannot be given with `--since`,
//! `--kind`, `--job` or `--limit`); it is how a command that the daemon runs for
//! a push rule reads the event it was run for. A place with no event exits 1,
//! as `wait` does for a job that is not there (the JSON is the place, `N`).
//!
//! **`inbox`** prints the notes of the owner `--owner NAME`: the unread ones,
//! oldest first, and marks them read in the same transaction, so two commands
//! that run at once do not both print a note. `--peek` prints them and marks
//! nothing, and `--all` prints the newest 50 notes, read or not, and marks
//! nothing. With no note it prints an empty list and exits 0. It prints the
//! `owner` and its `letters`, each the event it is about and whether it was
//! read. A note is written for an owner who had a job in the removed
//! worktree, or in a workspace inside it, within `notify.lookback`; nothing is
//! written for a dry run or for `clean`.
//!
//! A command that names its owner (`run --owner`, `acquire`, `wait --owner`,
//! `keep --owner`, `unkeep --owner`) ends with one line on stderr when that
//! owner has notes it did not read, after the result is written and without
//! changing it (the exit code and stdout are the command's own):
//!
//! ```text
//! lanectl: {"unread":{"count":2,"owner":"agent-a"}}
//! ```
//!
//! It marks none read, and says nothing for a command that named no owner (a
//! `run` with the name lanectl gives it, `run-<pid>`, is never told). A count
//! that cannot be read says nothing and leaves a warning in the log.
//!
//! **`wait`** follows other jobs until they have ended: `--job ID`, the job of
//! `--lease ID`, or the jobs asked for under `--owner NAME`. It takes no slot
//! and writes nothing. The jobs followed are those that had not ended when it
//! began; a job asked for later under the same name is not followed. A job whose
//! process is gone counts as ended, as the next command that writes would find
//! it. When they have ended it prints them, as `history` does, and exits 0,
//! whatever their own results (the outcome of each says how it ended): 0 means
//! that it watched them and they ended. When there was nothing to watch,
//! because the last job of the name (or the job or lease named) had ended
//! already, it prints that job and exits 2; the report is `NothingLive` where
//! the other is `Ended`. A caller that has just started a job must not take
//! that for the end of its job: the record may have been read before the job was
//! in it, and a name that is used again matches an old job. A name that was never
//! asked for exits 1
//! (`"Unknown"`). While it waits, a note on stderr says so when it begins
//! (`lanectl: {"Watching":{"live":2}}`) and every `timing.wait_notice_every`
//! seconds (`StillWatching`). It gives up after `--wait-timeout` seconds (`timing.wait_timeout` by
//! default) with 124, or never with `none`; a signal ends it with 128+n.
//!
//! `wait` is for the end of a job that another session runs. The end of a `run`
//! started in the background is learned from the shell, which has its exit code:
//!
//! ```text
//! lanectl run --wait-timeout none -- cargo test --workspace &
//! wait $!
//! ```
//!
//! `wait --owner` may match an old job of the same name; `--job` and `--lease`
//! name one job.
//!
//! **`status`** prints the daemon's report (`StatusReport`) and the limit of
//! each run it serves:
//!
//! - `lanes`: each lane with its capacities and the leases it holds;
//!   `expiring`: the leases the next round will reclaim, and why;
//! - `waiting`: the waiting jobs in line order, each with where it stands (a
//!   job for a workspace that is held for a removal waits for that hold);
//!   `cleanings`: the held workspaces, with their holder and the time the hold
//!   ends at the latest;
//! - `keeps`: the keeps in force, `Declared` (the directory, who asked and
//!   until when: `Never`, `At` a time, or `Idle` for a time) or `Settings`
//!   (`cleanup.keep`);
//! - `space`: the last reclaim of space (`at`, `pressure`, `need`, `picked`
//!   (how many places it tried), `freed`, and `short` when less was free after
//!   it than wanted),
//!   or null when none was recorded;
//! - `daemon`: the daemon that answers (its `beat`: who it is, when it started
//!   and last finished a round) and the `record` of what it started with: the
//!   program and whether the file is the `Same`, `Replaced` (it still runs the
//!   old one), `Gone` or `Unknown` since it started;
//! - `guard`: the mode it is built with, the builds outside a lease
//!   (`strays`, each a sighting: the process, its command, its place, and its
//!   state: flagged, being stopped and how far that has got, or ended),
//!   `recently_cleared`, and the `loads` of each lease (in how many rounds
//!   builds ran below it, in how many two or more ran at once, and the most at
//!   once). With the guard off there is no build outside a lease, since what is
//!   stored then is left over from before;
//! - `health`: each watched resource with its gauge (`NotRead`, `Ok`, or
//!   `Short` with its level and since when) and whether it can be read, each
//!   schedule the settings write (`NotSeen`, `Next`, or `Overdue` and since
//!   when), and the census.
//!
//! It writes nothing. A daemon reads its settings once, when it starts, and
//! builds the report with them, so an edit to the settings file shows only
//! after the daemon has started again; `config show --daemon` beside `config
//! show` shows the difference.
//!
//! `status` asks the running daemon (`GET /status` at the address in
//! `daemon.addr` in the state directory) and prints its answer. With no
//! daemon to reach (no `daemon.addr`, or nothing takes a connection at it, as
//! after a daemon was killed) `status` says how to start one and exits 125. A
//! daemon that was reached and answered with an error (its store failed) is
//! an error of `status` (exit 125, the daemon's causes on stderr).
//!
//! **`daemon`** runs in the foreground until it gets SIGINT, SIGTERM or SIGHUP,
//! and then exits 0. It does not put itself in the background: it is meant to be
//! started by the service manager of the platform (launchd, systemd). Only one
//! runs per state directory, decided by a lock on `daemon.lock` in it; a second
//! prints that a daemon already runs for the state directory and exits 0, so
//! a service manager that restarts a failed process does not start it again in
//! a loop. Once at start and then at every `timing.daemon_tick` it frees the
//! slots of holders that are gone, with the same reclaim a command runs, so a dead holder's slot is free
//! without waiting for a command. It records the events of its start and its
//! stop, and keeps in its memory when it started, when it last finished a round
//! and which program it runs (the path, the version and what the file looked
//! like: its size and the time it was changed); it starts all the same, with a
//! warning in its log and a mark that says the file could not be looked at,
//! when it cannot name its own file. `status` shows these. Before it records,
//! the daemon makes the state directory and the files in it readable by their
//! owner only, if they are not (see Security).
//!
//! Beside its loops the daemon runs an HTTP server on `daemon.listen` (by
//! default `127.0.0.1:0`, a port the system picks; only `127.0.0.1` and `[::1]`
//! are accepted). After taking the lock it binds that address and writes the
//! address it got into `daemon.addr` in the state directory, and records its
//! start, before the server answers anything and before its first round; when
//! it cannot (the port is taken), it does not start and exits 125, and a start
//! that cannot be recorded removes `daemon.addr` again. On its signal it ends
//! its loops first, then stops the server and removes `daemon.addr`. The server
//! answers `GET /status` with the JSON of `status` (an error with
//! `{"kind": "store", "error": [..]}` and 500) and `GET /schema` with each
//! endpoint, its method, its path and the JSON Schema of its answers.
//!
//! In a second loop, at every `timing.guard_tick`, the daemon reads the process
//! table and looks for heavy builds outside a lease: the commands that each
//! recipe names as heavy (a `cargo build`, a Gradle run, a `dotnet test`, an
//! `npm test`), except those below a program the user leaves alone
//! (`guard.exempt_ancestors`, by default `rust-analyzer`) and the build daemons
//! of a recipe. A build is outside a lease when it is neither a process of the
//! holder of a lease nor below one, and, for a lease whose holder has no
//! process (`acquire --ttl`), does not run in the workspace of that lease. A
//! build below the process that holds a workspace for a removal (a `clean`, or
//! a removal of worktrees) is covered by that hold in the
//! same way, in every mode: it is not outside a lease, it is not recorded
//! and not asked to stop while the hold lasts (one that was already followed
//! as outside a lease before the hold began is recorded as cleared), and it is
//! no lease's, so no lease counts it and `status` shows nothing for it. When
//! the hold is over, whether its holder is
//! gone or its time is up, what still runs is judged like any other build. One
//! that stays outside for `guard.confirm_after` is flagged and recorded, and
//! recorded again as cleared when it ends or a lease covers it. In the mode
//! `shadow`, the default, this is all the guard does: nothing is signalled or
//! stopped. `guard.mode = "off"` turns it off. `status` shows what it recorded.
//!
//! What a recipe calls heavy is decided by the subcommand, not by any word of
//! the arguments: a pattern's `lead` lists the words one of which must be the
//! first of the arguments, and its `script` the file names one of which must be
//! the file name of that first word, for a program that runs a script (`node
//! /x/vitest.mjs`), which a pattern written in the settings can name. The first
//! word is the first argument that does not start with
//! `-` or `+`, skipping, for each option the recipe lists in `value_flags`, the
//! value that follows it (`cargo --color always build` is a `build`; the options
//! of Cargo that take a value are listed by default). So `cargo
//! build` and `cargo test` are heavy and `cargo check -p test` is not. A recipe
//! also lists `light` commands, which write build output but need no lease:
//! `cargo check` and `cargo clippy` by default. The guard does not judge a light
//! command, so it is never recorded or stopped (not even below a language
//! server, which no longer matters for it), and it is not counted below a lease.
//! A recipe's lists are replaced in a layer of the settings by writing
//! `heavy` or `light`, and added to by `heavy_add` and `light_add`, which go after
//! the list as it stands (the built-in one or what an earlier layer made); a
//! later layer that writes `heavy` drops what an earlier layer added. `value_flags`
//! is one list for the recipe, and the last layer that writes it is the one used.
//!
//! The guard records where it found a build when it first saw it: its working
//! directory, resolved, and the innermost workspace lanectl knows that contains
//! it, if there is one. `status` and `log` say it (`in <workspace>`, `at <dir>,
//! in no workspace`, or why it is not known: the directory could not be read, no
//! path could be made of it, or the process was gone before it was read), and
//! the JSON has `place` (`at`, `cwd_unreadable`, `not_resolved`, `gone` or
//! `not_recorded` for what was written before places were kept), with `cwd` and
//! `workspace` for `at`. The place of a build is the one it had when it was
//! first seen, and does not change if the build moves.
//!
//! With `guard.mode = "enforce"` the guard also asks a flagged build to stop,
//! one round after it was flagged and only if the build is still judged outside
//! a lease at that round. By default it asks that one process, and never its
//! group, with SIGTERM; with `guard.stop_scope = "tree"` it also asks the
//! processes below it, each one as a stray of its own and by the same steps
//! (see below). It asks the process, if it is still there and still judged
//! outside a lease after `guard.stop_grace` (10 seconds unless set), with SIGKILL. It
//! asks each of the two once; a build that survives SIGKILL is shown by
//! `status` as one that does not stop, once a later round has seen it there,
//! and is not asked again. A build that the system does not let the daemon
//! signal is recorded once as refused, shown as a finding that could not be
//! stopped, and not asked again; it ends when the process is gone, a lease
//! covers it or it is no longer judged. Right before it
//! signals, it reads the process's start time again, and a process that is not
//! the one that was flagged (the id was reused) is left alone; it never
//! signals process 0 or 1, or lanectl's own process. A build that a lease
//! covers by then, or that is no longer judged (a command that could not be
//! read, an owner that is not the user) is not stopped. A build flagged under
//! `shadow` is flagged again, for the whole `guard.confirm_after`, before it
//! can be stopped under `enforce`, and so is a build that was being asked to
//! stop under `enforce` and is read as outside a lease under another mode, so
//! changing the mode never stops a process on what was seen before. What each
//! step did is recorded and shown by `status`: `asked to stop`, `stopped`,
//! `could not be asked`.
//!
//! With `guard.stop_scope = "tree"` every process below a build outside a lease
//! is one more stray: it has a sighting of its own, goes through the same steps
//! and is asked one process at a time, never as a group and never an ancestor of
//! the build. A process is left out, and what is below it with it, when it is
//! another user's or its owner could not be read, its command could not be
//! read, it is a program the user leaves alone, a build daemon or a light
//! command, a lease or a hold covers it or holds a process above it, or the
//! queue knows it as someone's (a holder, the owner of a running or a waiting
//! job). The confirming time of a process below a build counts from when the
//! build was first suspected, so one that starts late is flagged a round after
//! it is first seen. In the mode `enforce`, a process whose parent is gone is
//! followed while the build it was below was asked to stop, and for twice
//! `guard.confirm_after` plus twice `guard.stop_grace` after that build ended,
//! or for as long as it was itself asked. `status` lists a process below a
//! build indented under it, as `below pid N`, with the place `not read` (the
//! directory of such a process is not asked for), and the JSON gives its
//! `origin` and `root_pid`. In the mode `shadow` this shows what `enforce` would
//! stop. Going back to the scope `process` ends what was followed below a build
//! as no longer judged.
//!
//! In its long round, the daemon also checks the resources of the machine, but
//! only those the settings file has a rule for: `[health.disk]` (the free space
//! of the volume that holds a path), `[health.memory]` (the memory available to
//! programs, as a size or as a share of the total) and `[health.swap]` (the
//! swap in use), `[health.pressure]` (the memory pressure the OS gives:
//! `kern.memorystatus_vm_pressure_level` on macOS, PSI `/proc/pressure/memory`
//! on Linux; warning while it is elevated and, with
//! `[health.pressure.critical]`, critical while it is critical; it takes `hold`
//! and `on_alert` and no limits), and `[health.processes.<name>]`, the resident
//! memory of the processes a `match` of patterns names, summed (named
//! `processes:<name>`; it reads the process table once in a round that watches
//! such a group). With no rule written, which is the default, nothing is read,
//! except that a lane with a burst has the pressure watched with the default
//! hold and no command when `[health.pressure]` is not written. A rule gives two limits and a holding time:
//! a resource that is past the first limit for the whole of `hold` is recorded
//! as an alert, the alert is recorded again every `health.repeat_after` while
//! the shortage lasts (the record only: the alert's `on_alert` is due at every
//! round while it lasts), and a reading past the second limit records the
//! recovery once. A reading between the two limits changes nothing, so a
//! resource that hovers near the line does not alert and recover over and over.
//! A rule may have a second level, `[health.disk.critical]` (and the same for
//! memory and swap), with limits past the first level's: while it alerts, the
//! first level says and runs nothing, and a thing alerts at one level at most
//! in a round. More disks are watched with `[health.disks.<name>]` (named
//! `disk:<name>`; no two disks may name the same path). `status` shows each,
//! at the most serious level that was reported, and `log` names the disk and
//! the level.
//! A resource that cannot be read is recorded as such, once, and its state is
//! left as it was; a read that takes longer than `timing.probe_timeout` (10
//! seconds unless set) is given up and counts as a read that cannot be done, so
//! a disk that does not answer holds up neither the other resources nor the
//! daemon's other work, and a resource that keeps failing is warned about once
//! on stderr. A state belongs to the rule it was recorded under: when the
//! `path` of the disk rule is changed the disk starts again as not read, and
//! the state of a resource whose rule is removed is dropped. A rule's
//! `on_alert` lists commands (`{ do = "command", argv =
//! [".."] }`) that run at each alert, as the user the daemon runs as, in the
//! directory it was started in, one command after the other. They run in a loop
//! of their own, so a slow command delays neither the guard nor the next check;
//! one alert's commands run at a time, and an alert that comes while another's
//! commands still run waits and is run when they are over, unless it has
//! cleared meanwhile, so no command answers a shortage that is over; a
//! critical alert does not wait for a schedule's or a warning's commands but
//! stops them (see the schedules below). When the daemon is stopped, a command that
//! is running is sent SIGTERM and killed after `timing.signal_grace`, and the
//! commands of the same alert that have not started are not run. The disk's
//! `on_alert` can also list `{ do = "clean" }`, which runs the reclaim of space
//! that `clean` runs below: at the pressure `warning` for the first level of
//! the alert, and `critical` for its `critical` level. When the daemon is
//! stopped, a reclaim that is still running stops before its next removal and
//! releases what it holds; one that has not ended after `timing.signal_grace`
//! (a removal that hangs) is given up: the daemon ends with exit 0 and a note
//! on stderr, and the hold it took ends by itself.
//!
//! Monitoring is only a trigger: while a level alerts, its `on_alert` is due at
//! every round of the daemon. An entry runs when no order is running and its
//! cooldown has passed: `min_interval = <seconds>` keeps it from being started
//! again within that time of the last time it was started or tried to be, even
//! when its program could not start. An entry in its cooldown is simply not
//! due, and nothing is recorded for it. Nothing else holds an entry back: not a
//! lease, not a build, not a restart of the daemon or a change of the settings
//! (the first round that finds the level short orders it). An entry without
//! `min_interval` runs at every round its level alerts and the loop is free,
//! reads nothing to decide and writes no record. A `when` (the old `always` or
//! `quiet`) is refused naming its key. `[health.env]` adds
//! variables to the environment of every command of an alert, over the
//! daemon's own; a `PATH` written there is also where the command's program is
//! looked up. An entry may also carry `timeout = <seconds>`:
//! a command that runs longer is sent SIGTERM and killed after
//! `timing.signal_grace`, a reclaim is cancelled and waited for, and
//! `reaction_timed_out` is recorded.
//!
//! The same loop runs `[[health.schedule]]`: reactions that run every so many
//! seconds or once a day, with or without a rule. A schedule has a `name`,
//! an `every` or an `at` (one of the two, not both), a required
//! `timeout` for each of its reactions, and a `run` list of commands,
//! `{ do = "clean" }`, which reclaims space at the pressure `warning`, `{ do = "worktrees" }`, which
//! removes the unused worktrees of every project (as `lanectl worktrees` does),
//! and `{ do = "worktrees", project = "NAME" }`, which does so for one project.
//! With `every` it is due that many seconds
//! after a daemon first saw it and then after it was last started. With `at`
//! (`"03:00+09:00"`: `HH:MM`, then `Z`, `+HH:MM` or `-HH:MM`) it is due at the
//! first such time of day after the time it was last started, or else first
//! seen. The offset is required, because lanectl reads no time zone. A restart
//! does not move either, and a schedule that fell due while the daemon was down
//! runs once: the days an `at` missed make one run, not one each. The events
//! of a schedule are the ones of an alert's reactions, named `schedule:<name>`.
//! In a round with an alert, the alert's order goes first and a schedule waits for the next round, and schedules that are due
//! together run one a round, the one due longest first; a schedule that cannot be
//! handed on because a reaction runs is recorded once as skipped (`busy`) and
//! stays due. An alert's order that finds the loop busy is not dropped: it
//! waits (a newer order of the same alert replaces it, and one whose alert has
//! cleared is not run) and goes when the loop is free, a critical one before a
//! warning one. An order of a critical alert does not wait for a running
//! schedule or warning order: it stops that order as a stop of the daemon
//! stops a command, records `reaction_preempted` (with the critical alert) and,
//! when steps were left, one `reaction_skipped` with the reason `preempted`,
//! and runs in the next round. An alert's order that was stopped comes back
//! and runs after the critical one; a schedule's waits for its next period.
//! The settings are described in [`infra::config_toml`].
//!
//! In a fourth loop, the daemon runs the commands of the push rules
//! (`[[notify.push]]`, none by default; with none written the loop reads and
//! sleeps for nothing). Every `notify.every` seconds (5 by default) it reads the
//! events of the daemon recorded after the last one it dealt with (the push
//! cursor; a daemon that finds none starts at the newest event, so the past is
//! not pushed), up to 100, oldest first, and for each runs, one at a time, the
//! command of every rule that names the event's kind, in the order the rules are
//! written. The command is an absolute program and its arguments, run as the
//! user the daemon runs as, with the daemon's environment and three more
//! variables: `LANECTL_PUSH_SEQ` (the place of the event), `LANECTL_PUSH_KIND`
//! (its kind) and `LANECTL_PUSH_EXE` (the program the daemon was started as,
//! which a command can call so that it does not depend on a `PATH` that holds
//! another lanectl; it is not given when the daemon could not name its own
//! program file by an absolute path). It reads the event with `"$LANECTL_PUSH_EXE" log --watch-seq
//! "$LANECTL_PUSH_SEQ"`. An older record of a kind this version no longer has
//! (the events of the cleaning that `[space]` replaced) is read as a `retired`
//! event, with its kind and its time only. A command that could not be started, ended with
//! a status other than 0, or ran past its `timeout` (30 seconds unless written;
//! it is stopped as a reaction is, with SIGTERM and then a kill after
//! `timing.signal_grace`) is recorded as `push_failed` (its `seq`, the rule and
//! why) and is not run again for that event. A stop of the daemon is no failure:
//! a command it cuts short is not recorded, no other is started, and the cursor
//! stays, so the next daemon runs that event's rules again (a rule that had
//! delivered it runs twice). A rule cannot name `daemon_started`,
//! `daemon_stopped` or `push_failed`, nor a kind of event of a job. While the
//! daemon is not running nothing is pushed; what was recorded meanwhile is pushed
//! when a daemon with rules starts again. A push cursor is stored only when the
//! daemon that started last had rules: a daemon that starts with no rule written
//! removes it, so a rule written later pushes what happens from the start of the
//! daemon that has it, not what was recorded while there was none. A round that reads 100 events is followed at
//! once by the next; a shorter one sleeps `notify.every`.
//!
//! ```text
//! lanectl daemon
//! ```
//!
//! **`clean`** takes disk space back, as `[space]` in the user's own settings
//! file says. It is resource management: it removes regenerable resources
//! only (build output, dependencies a package manager installs, the caches of
//! tools), and never a worktree, a clone, source files or any other directory
//! or file; removing worktrees is `worktrees`. `[space]` is read from that
//! file only, never from the environment or a repository, and with none
//! written `clean` walks and removes nothing. The keys are described in
//! [`infra::config_toml`]:
//!
//! ```toml
//! [space]
//! root = "~"                       # the scope; the home when not written
//! allow = ["~/projects", "glob:~/Library/Caches/*"]   # where resources are looked for
//! deny = ["~/projects/precious"]   # deny wins
//! recover_above = "40GiB"          # not written: [health.disk]'s recover_above (a size)
//!
//! [[space.resources]]
//! name = "rust-targets"
//! kind = "cargo_target"            # cargo_target | gradle_build | gradle_project | node_modules | python_venv | cache
//! locations = ["glob:~/projects/*/target"]
//! copies = 2                       # copies beyond this many are stale (1 unless written)
//!
//! [space.ages.cargo_target]
//! idle_after = 259200              # seconds untouched before idle (3 days unless written)
//! stale_after = 1209600            # and before stale (14 days unless written)
//!
//! [space.claims]                   # what a live lease of each class claims, besides its own workspace
//! rust = ["rust-targets"]
//! ```
//!
//! A rule of `allow` or `deny` is a directory, absolute or under `~` (it and
//! everything below it), `name:NAME` (any path with a part of that name) or
//! `glob:PATTERN` (`*` and `?` inside a name, `**` for any number of names).
//! Nothing is looked into unless a rule allows it, and a place outside the root
//! or one the operating system protects (see the census below) is never looked
//! at, whatever the rules say. The rules say where to look; the kinds say what
//! may be removed. The walk starts at the fixed place of each `allow` rule (the
//! directory of a path rule, the part of a glob before its first wildcard, the
//! root for a name rule), follows no link and does not cross to another
//! volume. It does not enter a resource it found, and does not enter a
//! directory that a `deny` rule or a protected place closes. It finds the
//! resources by their name and what stands beside them in the same listing,
//! with no other read: `target` beside
//! a `Cargo.toml` (`cargo_target`), `build` and `.gradle` beside a Gradle build
//! file (`gradle_build`, `gradle_project`), `node_modules` beside a
//! `package.json`, `.venv` beside a `pyproject.toml`, `requirements.txt`,
//! `setup.py`, `setup.cfg` or `Pipfile` (`python_venv`), and the caches
//! `.cargo/registry`, `.cargo/git`, `.gradle/caches`, `.npm/_cacache`,
//! `.nuget/packages`, `.cache/*` and `Library/Caches/*` of the root (`cache`).
//! Any other directory (a git work tree, a clone, a source directory) is only
//! walked through to find the resources inside, and a file is never taken: an
//! `allow` rule that names one makes nothing in it removable but the resources
//! inside.
//!
//! Each place is put in a band. A place a live lease claims is `claimed`; one
//! a keep touches is `kept`; a copy of a resource beyond its `copies` (the
//! claimed copies count first, then the newest) is `stale`; any other is
//! `stale`, `idle` or `recent` by how long it has gone untouched, against the
//! ages of its kind. A lease claims its own workspace and the places of the
//! resources that `[space.claims]` names for its class. Claims are not stored:
//! they are made from the live leases each time, so a claim begins and ends
//! with its lease.
//!
//! Some resources are never taken, at any pressure: one that git tracks files
//! in (a committed `dist`, a vendored directory: source, not output), one
//! about which that could not be read, one that holds a denied place, and
//! build output or dependencies that hold a git work tree (an editable
//! checkout in a `.venv`). The walk sees a `.git` directly inside a resource;
//! one deeper, and the files git tracks, are read only for the resource about
//! to be removed, right before its removal, and a resource that holds either
//! by then is skipped.
//!
//! The age of a place is read from a few marker files in it (for `target`:
//! `debug`, `release` and `.rustc_info.json`; for `node_modules`: the lock
//! file the package manager writes there; for a cache: its own directory and
//! those right below it), not from every file in it.
//!
//! The need is `recover_above` minus the free space of the volume of the root
//! now; when that much is free already, a reclaim walks and removes nothing.
//! A reclaim takes the bands in order, `stale`, `idle`, `recent`, `kept`,
//! `claimed`, within a band the oldest first. Nothing is measured: it removes
//! one place at a time, reads the free space of the disk again after each,
//! and stops as soon as the need is met (or the free space cannot be read).
//! What a walk found is kept in the state directory (`space-found.json`) for
//! six hours and used again for the same scope instead of a walk: a place that
//! is gone is dropped, and when what was kept is used up and more is still
//! wanted the scope is walked again, once. At the pressure `warning` (the default, a disk alert's first level, a
//! schedule) it reaches only `stale` and `idle`; at `critical` (`--critical`,
//! a disk alert's `critical` level) it reaches every band. A claimed place is
//! removed only while the run that claims it is held in the queue, under the
//! holder name `lanectl-clean`, so that a job for that workspace waits
//! meanwhile; one whose run cannot be held is skipped. lanectl removes each
//! place itself, by file descriptor, without following a link or leaving the
//! volume, and runs no program for it.
//!
//! `--dry-run` takes nothing and prints the order in which places would be
//! taken, each with its band, kind and who claims it. `--survey` (not with
//! `--dry-run`) walks the scope and prints every place in its band, and what
//! is never taken with why; `--sizes` (only with `--survey`) adds the size of
//! each, read in parallel. Neither removes or records
//! anything. The output is a `CleanReport` (`at`, `end`, `outcome`), whose
//! `outcome` is `not_set` (no `[space]`), `no_mark` (no `recover_above`, here
//! or in `[health.disk]`), `free_unread` (the free space could not be read),
//! `surveyed`, `planned` or `reclaimed`. A reclaim records a `space_removed`
//! event for each removal (the location, kind, band, outcome and `freed`: how
//! much more the disk had free after it), one `space_reclaimed` (the pressure,
//! the need, how many places it tried and what the disk says was freed), and
//! `need_unmet` (the
//! pressure, the need and how much is short) when less is free after it than
//! was wanted. `status` shows the last one as `space`.
//!
//! The first SIGINT, SIGTERM or SIGHUP that `lanectl clean` receives cancels
//! the reclaim before its next removal: a removal that has started is
//! finished, every hold is released, and it exits 128 plus the signal number.
//! It exits 0 whenever it ran, also when nothing was removed, and 125 when
//! lanectl itself failed. A disk alert's and a schedule's `{ do = "clean" }`
//! run the same reclaim.
//!
//! `[cleanup]` keeps two keys: `max_hold`, how long a hold for a removal lasts
//! at most, and `keep`, absolute paths that are always kept (in the band
//! `kept`). The keys of the cleaning that `[space]` replaced (`cleanup.mode`,
//! `cleanup.idle_after`, `cleanup.roots`, `cleanup.work_budget`,
//! `cleanup.sweep_budget`, `[[cleanup.targets]]`, `[[cleanup.sweeps]]`,
//! `[[holdings]]`, and a recipe's `artifacts`, `clean` and `output_clock`) are
//! refused, in the settings file or as a `LANECTL_` variable, with an error
//! that names the key and the `[space]` key to use instead.
//!
//! **The census.** `[census]` (`scan`, `top`, `min_size`, `min_growth`, all
//! written) and `{ do = "census" }` in a `[[health.schedule]]` run, or in a disk
//! alert's `on_alert`, make the daemon walk the directories of `census.scan`
//! and record the largest directories under them. A directory that holds
//! `min_size` or more is recorded as `disk_unaccounted`, once, and again when
//! it has grown by `min_growth` since it was last recorded. What could not be
//! read is not said to be gone. The census only reads: nothing is removed for
//! it. `status` shows the last census.
//!
//! On macOS no walk of the disk (the census, the reclaim of space) enters the
//! places the system protects in the home directory: `Desktop`, `Documents`, `Downloads`, `Pictures`, `Movies`, `Music`
//! and `Public`, and in `Library` `Mobile Documents`, `CloudStorage`, `Mail`,
//! `Messages`, `Safari`, `Calendars`, `Containers`, `Group Containers`,
//! `Application Support/AddressBook` and `Photos`, so that walking a scan root in
//! the home does not make macOS ask for permission. Such a directory is counted
//! as the entry it is and is never opened; `status` lists it as "not looked at
//! (protected place)", which is not "could not tell", and the directories above
//! it as "not all counted". A `census.scan` root that is, or lies in, one of
//! them is refused naming the root and the place. The home directory is read
//! from `HOME`; when it is not an absolute path, no scan root is walked (the
//! census cannot tell which are protected) and `status` says "not looked at (the
//! home directory is not known)"; the reclaim of space then takes nothing.
//! Linux has no such places.
//!
//! ```text
//! lanectl clean --dry-run
//! ```
//!
//! **`worktrees`** removes the git worktrees of the projects written in the
//! settings when nothing uses them any more. A project is a table
//! `[worktrees.projects.NAME]` with the `repo` whose worktrees it looks at, a
//! `mode` (`off`, `dry_run` or `on`; `dry_run` unless written) and the terms a
//! worktree must meet: made at least `grace` seconds ago (900 unless written),
//! `pushed` (every commit is on a remote; true unless written), `merged` (HEAD
//! is in `main_branch`, or in the branch of the main checkout; false unless
//! written) and `idle` (not touched for that many seconds; not looked at unless
//! written). A project that asks for none of `pushed`, `merged` and `idle` is
//! refused. `[worktrees] git` is the git program (`/usr/bin/git` unless
//! written). Nothing is removed unless a project is written with `mode = "on"`;
//! `--dry-run` narrows any mode to `dry_run`, and `--project NAME` looks at one
//! project. Whatever the terms say, a worktree is never removed when it is the
//! main checkout, locked or prunable, holds another work tree (a directory with
//! a `.git`, however deep), has a change or a file git does not track, has a
//! merge, rebase, cherry-pick, revert or bisect in progress, has a submodule or
//! a commit that no branch, tag or remote reaches, is covered by a keep, has a
//! process whose working directory is inside it, has a lease, a waiting job or
//! a hold for a removal, or when anything that decides this could not be read. It is
//! removed with `git worktree remove`, without force, so git's refusal is in the
//! output; the branch is never removed, and of the files git ignores only
//! build output and caches go with the worktree (any other ignored file keeps
//! it). It prints each project with each of its worktrees and why it was
//! or was not removed. The command runs by hand or from a `[[health.schedule]]` entry with
//! `{ do = "worktrees" }`. When an owner had a job in a worktree that is
//! removed, it gets a note (see `inbox`). The first SIGINT, SIGTERM or SIGHUP
//! cancels the run: it finishes the worktree it is removing, releases every
//! hold, starts no other and exits 128 plus the signal number. It exits 0 when
//! it ran, also when nothing was removed or git refused a worktree, and 125 when
//! lanectl itself failed.
//!
//! **`keep`** says that a directory should stay as long as possible, so that
//! `clean` takes it last, and **`unkeep`** takes the word back. `DIR` is made
//! absolute against the current directory and need not exist. A keep is the word
//! of one owner about one directory: `--owner NAME` names the owner (`user` when
//! left out, the same for both commands, so `unkeep DIR` takes back what `keep
//! DIR` said), the same owner keeping the same directory again replaces its own
//! keep (a new `--until` or `--idle`, and the same keep), and another owner's
//! keep of it stands beside it. `--until TIME` ends the keep at an instant given
//! as RFC 3339 (`2026-12-01T09:30:00Z`, the form `status` prints, or with an
//! offset such as `+09:00`). `--idle SECS` makes the keep lapse once the
//! directory has gone that many seconds unused: used means a job of lanectl
//! queued, started or ended, or a lease held, in a workspace the keep covers,
//! or the keep being declared again; the daemon removes a keep that lapsed in
//! its next round, and records it as taken back after that many seconds unused.
//! A keep whose directory could not be read never lapses, and neither does a
//! line of `cleanup.keep`. The times of files and git are not looked at. The
//! two cannot be given together (exit 125); a keep with neither lasts until
//! `unkeep`. A keep whose end is not later than now is refused (exit 125),
//! because it would never count. A
//! place of `clean` is kept (in the band `kept`) when a keep names it, a
//! directory that contains it, or a directory inside it. A keep orders and
//! does not forbid: only a `critical` reclaim reaches the band `kept`, and it
//! takes it after every band before it. Which of two spellings of one place is
//! meant does not matter: the places are compared as the file system resolves
//! them (a link is followed), and a keep on a directory that does not exist yet
//! is compared as written after the part that exists. `keep` stores the place
//! that way and `unkeep` looks it up that way, so `unkeep` takes back a keep
//! given through a link when it is named by the place itself, and the other way
//! round. A place that cannot be read (a loop of links, no permission) is an
//! error (exit 125), not a guess. `unkeep` removes only the
//! owner's own keep and says which other keeps still name the directory (another
//! owner's, or a line of `cleanup.keep`), because those still stand; taking back
//! a keep that is not there is a success and says so (exit 0). `status` lists
//! the keeps in force, with who asked and until when (for an idle keep, its span
//! and the time it lapses if the directory is not used), and marks the ones from
//! the settings. The setting `cleanup.keep` is a list of absolute paths that are
//! always kept, in the same sense; it is written in the settings file, and a path that is not
//! absolute is refused naming the key. A keep is recorded when it is declared
//! and when it is taken back.
//!
//! ```text
//! lanectl keep /work/main --until 2026-12-01T09:00:00Z
//! kept /work/main  by user, until 2026-12-01T09:00:00Z
//! lanectl clean --survey     # the places under /work/main are in the band `kept`
//! lanectl unkeep /work/main
//! unkept /work/main  by user
//! ```
//!
//! **`service`** keeps the daemon running by registering it with the service
//! manager of the platform, as a service of the user and never of the system,
//! so nothing needs root. `service install` writes a LaunchAgent
//! (`$HOME/Library/LaunchAgents/local.lanectl.daemon.plist`, loaded with `launchctl
//! bootstrap gui/<uid>`) on macOS, and a `--user` unit
//! (`$XDG_CONFIG_HOME/systemd/user/lanectl.service`, by default under
//! `$HOME/.config`, enabled with `systemctl --user`) on Linux, and starts the
//! service at once. It then starts with the user's session and is started again
//! only after it failed, with a pause between two starts that the definition
//! sets: not after a clean stop, and not after a second daemon found the lock of the state directory
//! held and exited 0 (the lock is what keeps one daemon per state directory;
//! launchd and systemd do not). Its standard output and standard error go to
//! `daemon.log` in the state directory, which is not rotated.
//!
//! The service is given what the installing shell had decided, because a
//! service manager starts a job with an environment of its own: the state
//! directory in effect as `LANECTL_STATE_DIR`; the settings file as
//! `LANECTL_CONFIG` when the shell named one, else `XDG_CONFIG_HOME` when it was
//! set (it decides where the default file is); and `PATH`, because the commands
//! a health rule runs at an alert are found through it. Other `LANECTL_*`
//! variables are not carried: the settings file is where a setting of the
//! daemon is written. The service runs the `lanectl` that installed it, at the
//! path `std::env::current_exe` gave; `service install` again, which is always
//! safe, replaces the definition and starts the service again, so run it after
//! lanectl is moved or upgraded or the places or `PATH` change. `service
//! status` says whether the service is installed, whether it runs (`running
//! (pid ..)`, `not running` with how it ended last when the manager says,
//! `state unknown` when the manager's answer was not understood, which is
//! never guessed, or `the manager's command failed: ..` with the command, its
//! exit and what it said when `launchctl` or `systemctl` itself failed), and
//! whether the definition on disk is the one this lanectl would write now
//! (`definition: current`, or `differs ..; run `lanectl service install`
//! again`, followed by a line for each way it differs: `program: <old> ->
//! <new>`, `LANECTL_STATE_DIR: <old> -> <new>` or another variable, or that
//! something else in the file differs, which is also what a file that cannot be
//! read back says; `install` says the same of the definition it replaced, and
//! says so when it was the same apart from the `PATH`, which it writes again as
//! the one of its shell: `"changed":"path"`). The
//! `PATH` in the definition is the one of the shell that ran `install`, for the
//! commands the daemon starts, and is not compared with the `PATH` of the shell
//! that asks, so it makes no difference of its own; the JSON gives it as
//! `installed_path`. `service uninstall` stops the service and removes the definition,
//! and says `not installed` and succeeds when there is none. The manager's
//! `launchctl bootout` or `systemctl disable --now` may be passed over only
//! when it says the job is not loaded; any other failure of it stops the
//! uninstall before the definition is removed, and the error says the
//! definition was left in place.
//! `--print` on `install` and `uninstall` writes nothing and runs nothing: it
//! prints each step of what would happen, the files with their content and the
//! commands, made by the same code that carries them out; for `uninstall` that
//! plan is decided from whether the definition is there (reading it changes
//! nothing), so with nothing installed `--print` says `not installed`, the same
//! as the real run. None of the three `service` commands makes the state
//! directory or opens the store: they work with a store that is locked or
//! damaged, and `--print` creates no file. The paths the service is given are
//! made absolute against the working directory first, because a service manager
//! starts the daemon in a directory of its own. Exit codes: 0 when
//! the command ran (also for `--print`, for an `uninstall` with nothing
//! installed and for a `status` of a service that is not installed or not
//! running), and 125 when lanectl itself failed (see the table below). A
//! platform without launchd or systemd, or without a known home directory,
//! fails with 125 and says so; the failure of the manager's own command
//! (`launchctl`, `systemctl`) is printed with the command, its exit status and
//! what it said.
//!
//! ```text
//! lanectl service install --print    # look first: nothing is written or run
//! lanectl service install
//! lanectl service status
//! lanectl service uninstall
//! ```
//!
//! **`config show`** shows the settings that apply; with `--origin`, each value
//! is followed by the layer it came from (`default`, `file`, `env` or `args`).
//! With `--daemon` it asks the running daemon for the settings it runs with
//! (read once when it started), in the same form; it needs the settings of
//! this call to be readable, as every command does (a settings file that is
//! refused fails it), and opens no store. With no daemon to ask it says that
//! no daemon answered (`no record:`), shows no setting and exits 0. The settings file, its keys and the `LANECTL_*` variables are described in
//! [`infra::config_toml`], and are not repeated here; that includes the keys of
//! `timing` with their defaults and units.
//!
//! ## Output
//!
//! Every command prints one line of JSON on stdout: the serde of the value its
//! use case returned, an externally tagged enum where the result has variants.
//! The notes a command gives while it works (it waits, it runs below another
//! run, the owner has unread notes) go to stderr, each line `lanectl: ` and
//! one JSON value. So do the warnings the library logs
//! (`{"level":"WARN","message":...}` with their fields) and a failure of
//! lanectl itself (`{"error":[...]}`: the error and each of its causes).
//!
//! ```text
//! $ lanectl acquire --owner agent-1 --ttl 600 build
//! {"Granted":{"lease":"0192f3a0-6b1c-7d3e-9a41-5c2b8e0f1a77"}}
//! $ lanectl acquire --owner agent-2 --ttl 600 build
//! {"Busy":{"ahead":0,"reason":{"NoFreeSlot":{"holders":["agent-1"]}}}}
//! ```
//!
//! `status` prints the report of its use case (`lanes`, `expiring`, `waiting`,
//! `cleanings`, `keeps`, `space`, `daemon`, `guard`, `health`) and `max_holds`, the
//! limit of each run the daemon serves, by lease id. `GET /schema` of the
//! daemon gives the JSON Schema of each answer of its server. Times are
//! microseconds since the Unix epoch; lengths of time are microseconds too.
//!
//! ## Exit codes
//!
//! | code | meaning |
//! |---|---|
//! | 0 | `run`: the command exited 0. `acquire`: a slot was granted. `release`: released or already released. `heartbeat`: renewed. `daemon`: it ended on a signal (also when it gave up a reclaim of space), or another daemon already runs for the state directory. `clean`: it ran, whatever it removed or kept (also nothing, and also with no `[space]`). `worktrees`: it ran, whatever it removed or kept (a worktree git refused included). `keep`: the keep was declared (also one that replaced the owner's own). `unkeep`: the owner's keep was removed, or there was none to remove. `service install`: installed and started, or the plan was printed. `service uninstall`: removed, nothing was installed, or the plan was printed. `service status`: it said whether the service is installed and running, whatever the answer. `status`, `history`, `log`, `inbox` (also with no note), `config show`, `--help`, `--version`. `wait`: it watched the jobs and every one has ended, whatever its own result |
//! | 1 | `release`: the lease had expired, is a command's lease, or does not exist. `heartbeat`: the lease is over or does not exist. `wait`: no job was ever asked for under that name, or there is no such id. `log --watch-seq`: no event of the daemon is at that place |
//! | 2 | `acquire` without `--wait`: no slot is free now. `wait`: there was nothing to watch, because the job had ended already (its line is printed) |
//! | 3 | `run`, and `acquire` with or without `--wait`: no slot can come by waiting, because no lane runs the class; nothing was run or held. A command run by `run` may also exit 3 itself, as with 124 and 125; stderr tells them apart |
//! | 124 | the wait for a slot, or for jobs to end, ran out of time (`--wait-timeout`) |
//! | 125 | lanectl itself failed (settings, store, the place for its files, a usage error, the service manager that is not there or whose command failed), the wait was removed from the line, or a child that could not be recorded was stopped |
//! | 126 | `run`: the command was found but cannot be executed |
//! | 127 | `run`: the command was not found |
//! | 128+n | ended by signal n: the command, or lanectl while it waited; `clean` and `worktrees`, cancelled by the signal (the place or worktree being removed was finished first) |
//! | other | `run`: the exit code of the command |
//!
//! The values follow `timeout(1)` and the shell. A usage error is 125 and not
//! the 2 clap would give, because `acquire` uses 2 for "no slot is free". When
//! `run` is sent SIGINT, SIGTERM or SIGHUP, it passes the signal to the
//! command's process group and exits with the command's result; a second
//! signal, or the end of the grace period in the settings, kills the group.
//!
//! # Example
//!
//! A machine where at most two builds may run at once, and Cargo's own
//! parallelism is capped. The settings file is
//! `$HOME/.config/lanectl/config.toml` (or the place `LANECTL_CONFIG` names):
//!
//! ```toml
//! [lanes.local]
//! kind = "local"
//! capacity = { build = 2 }
//!
//! [recipes.cargo]
//! env = { CARGO_BUILD_JOBS = "4" }
//! ```
//!
//! Each agent then runs its build and test through lanectl, from the
//! workspace it works in:
//!
//! ```text
//! $ lanectl run -- cargo test
//! ```
//!
//! If two runs already hold the two slots, this one waits, and `lanectl status`
//! in another terminal shows it in line. When a slot is free it starts
//! `cargo test`, which has `CARGO_BUILD_JOBS=4` because the workspace holds a
//! `Cargo.toml` and the `cargo` recipe applies. The command's output appears as
//! usual, the slot is given back when it ends, and the exit code is
//! `cargo test`'s, so the call can stand in for `cargo test` in a script. If
//! the agent is killed in the middle, the command it started keeps the slot
//! until the command ends.
//!
//! # Run it always
//!
//! The daemon (see `daemon` above) frees the slots of holders that died, records
//! the builds outside a lease and watches the resources, but only while it runs.
//! To have it run whenever you are logged in, register it with the service
//! manager of your own user once:
//!
//! ```text
//! $ lanectl service install --print    # what would be written and run; nothing is
//! $ lanectl service install
//! $ lanectl service status
//! service: running (pid 4242)
//! file: /opt/u/Library/LaunchAgents/local.lanectl.daemon.plist
//! definition: current
//! ```
//!
//! After lanectl is moved or upgraded, `lanectl service status` says `definition:
//! differs ..` and how (the program that moved, the variable that changed); run
//! `lanectl service install` again. A `PATH` that differs from the one of the
//! shell that installed it is not a difference. `lanectl service uninstall`
//! removes it. See `service` above for what the service is given and when it
//! is started again.
//!
//! # Security
//!
//! lanectl runs as the user who installed it, and acts only on that user's
//! processes and directories. Only a local lane runs jobs, so no work leaves
//! the machine.
//!
//! `lanectl worktrees` removes a git worktree only of a project the user wrote
//! in the settings, and only with `git worktree remove`, without force: git
//! refuses a worktree that has changes or is locked, and the branch is never deleted. The
//! command runs when the user runs it or a schedule the user wrote asks for it.
//!
//! `service install` registers a job of the user who runs it, never of the
//! system, and asks for no right the user does not have: the definition is a
//! file in the user's own `$HOME/Library/LaunchAgents` or `$HOME/.config/systemd/user`,
//! and the job runs as that user. It runs the `lanectl` file that installed it,
//! with a copy of the installing shell's `PATH`, state directory and settings
//! file place (see `service`), so whoever can replace that file or write the
//! definition can run a program as the user; that is the user's own
//! permission and no wider. The definition holds no secret unless a variable
//! the user passes (`PATH`) does.
//!
//! The daemon's server listens on a loopback address only (`daemon.listen`
//! refuses any other host) and asks for no token: any process of this machine,
//! of any user, can read what `status` shows (the owners, the commands and the
//! directories of jobs). It answers only the reads above and changes nothing.
//!
//! The state directory holds what the daemon keeps: `state.json`, what must
//! survive a restart (the jobs and leases that have not ended, the keeps, the
//! notes of the inbox, the push cursor, and so on), written to a temporary file
//! and renamed over the old one; and `history/`, one JSON Lines file per
//! segment of each stream: `history/jobs.NNNNNN.jsonl` (the jobs and leases
//! that ended), `history/events.NNNNNN.jsonl` (the events of jobs) and
//! `history/watch.NNNNNN.jsonl` (the events of the daemon, each with its
//! `seq`). A segment closes at 10,000 records, and the newest 4 segments of
//! each stream are kept. A daemon that finds a `state.json` of version 1 (the
//! format of an earlier lanectl) upgrades it once: it keeps the keeps, the jobs
//! and leases that have not ended, the schedules and the last use of each
//! workspace, copies the old file to `state.json.v1`, renames each history
//! file to its name with `.v1` after it, never read again, and starts a new
//! history. What it drops (the gauges, the sightings, the census, the notes
//! of the inbox) it observes again.
//!
//! The commands and directories of jobs are in these files, so they are for
//! their owner alone. The state directory lanectl makes (and any parent of it
//! that was not there) is made with the mode 0700. A state directory that was
//! there is not changed by `status`, `run` or any other command; `lanectl
//! daemon` makes it private, if it is the user's and others can read it,
//! before it records anything, and says so in its log. A user who relied on
//! others reading the state can no longer do so once a daemon has started in
//! it.
//!
//! The commands a rule lists in `on_alert` run as the user the daemon runs as.
//! They come only from the user's own settings file, which lanectl finds by
//! `LANECTL_CONFIG` or the user's configuration directory, and never from a
//! repository: a file in the current directory or in a workspace is not read,
//! so whoever writes a repository cannot make the daemon run anything. The
//! settings file is as trusted as the user's shell profile: whoever can write
//! it can run commands as the user.
//!
//! The guard in the mode `enforce` sends a signal to a process of the user the
//! daemon runs as: SIGTERM, then SIGKILL. The default is `shadow`, which sends
//! nothing, and only the user's own settings can set another mode; a file in a
//! repository cannot. Which processes can be a target is bounded by the heavy
//! patterns of the recipes (the commands the user's settings name as heavy) and
//! by the judgement that no lease covers the process, and a process the guard
//! cannot judge (an owner or a command that cannot be read) is never one. What
//! decides is read from the process table, whose entries are claims of the
//! system and not proofs: a build that changes its own name to match a heavy
//! pattern can be stopped, and a command a lease's holder runs through a
//! wrapper that is not a descendant of the holder's process can be judged
//! outside the lease. See Limitations before turning `enforce` on.
//!
//! What `clean` can delete is bounded, and what bounds it comes only from that
//! file. `[space]` is read from the user's own settings file and nowhere else:
//! no repository, environment variable or command line argument can write it
//! or widen it, and with none written nothing is removed. It deletes only a
//! regenerable resource of a known kind (build output, dependencies, a cache
//! of a tool) inside the root of `[space]` that an `allow` rule covers and no
//! `deny` rule does; never a worktree, a clone, source files or any other
//! directory or file, never a place the operating system protects, and never
//! what is guarded: a resource that git tracks files in, a resource that holds
//! a denied place, build output or dependencies that hold a git work tree, or
//! a resource about which such a fact could not be read. lanectl removes a place
//! itself and runs no program for it: by file descriptor, without following a
//! link, without crossing to another volume, and only from a directory whose
//! path has at least three parts. Whoever can write under an allowed place can
//! make a directory there that `clean` may take, but only inside what the user
//! allowed. A keep only puts a place later in the order: it comes from the
//! user's own settings file (`cleanup.keep`) or from `lanectl keep`, which
//! writes the user's own store. Resolving a keep's path reads the file system
//! for the path named (and its parents), never a workspace's contents.
//!
//! # Compatibility
//!
//! Before 1.0, a minor version may change the command line, the configuration
//! and the stored state. This version keeps its state in `state.json` of
//! version 2 and `history/` (see Security). It upgrades a `state.json` of
//! version 1 once and refuses one of a newer version; an earlier lanectl
//! cannot read what this one wrote, so two versions cannot share one state
//! directory.
//!
//! # Limitations
//!
//! - A slot above a capacity (a burst) counts every job alike: a heavy build
//!   and a light one take one slot each. What keeps the machine from too many
//!   is the burst itself, one such slot each `timing.burst_settle`, and the
//!   memory pressure the health check reads, which is watched whenever a lane
//!   has a burst. Whether a reading is recent is judged with the
//!   `timing.daemon_tick` of the command that asks, so a daemon started with a
//!   longer tick can leave its readings looking old, and then no such slot is
//!   given.
//! - lanectl never creates a worktree. `lanectl worktrees` removes the git
//!   worktrees of the projects written in the settings, when they meet the
//!   project's terms and none of the conditions that keep a worktree. `clean`
//!   can also take a git work tree or clone that `[space]` allows, when git has
//!   all of its work elsewhere; it uses no `git worktree remove`, so git's own
//!   record of a linked worktree is left for `git worktree prune`.
//! - A worktree that something else removes, or that an agent removes by
//!   mistake, is outside lanectl's reach; an owner is told only of a removal
//!   that `lanectl worktrees` made.
//! - A note is written only for an owner that had a job (`run`, `acquire`) in the
//!   removed place, under a name it gave itself, within `notify.lookback` of the
//!   removal. An agent that only worked there without a job, a `run` that named
//!   no owner, and an owner that last used the place longer ago than the
//!   look-back are not told (the event and the push are there all the same). An
//!   owner name is a word the agent writes: two agents that use one name share
//!   one inbox, and the one that reads first marks the notes read. The person
//!   who runs `worktrees` is not left out, as lanectl does not know who it is.
//!   Notes and events are never removed.
//! - A push is at least once. A command that failed is not run again (its event
//!   is in `log`, and the note is in the inbox), and one that a stop of the
//!   daemon cut short is run again by the next daemon, as is a rule that had
//!   delivered an event whose other rules had not finished. Nothing is pushed
//!   while no daemon runs.
//! - When the removal of a worktree is recorded, the owners to tell are read in
//!   the same transaction. If that fails, the whole write fails: the event is
//!   not recorded and the hold ends at its time limit, so no event is left
//!   without the notes it was meant to have.
//! - If the record of a failed push (`push_failed`) cannot be written, that is a
//!   warning in the log and the push goes on: trying the event again would run
//!   its command a second time.
//! - When `lanectl run` itself is killed with SIGKILL, its child is left
//!   running: the lease is reclaimed because its holder died, and what the child
//!   still runs is a build outside every lease, a stray for the guard.
//! - Incremental compiles while an agent is still writing code are not what
//!   the queue is for; it is for the build and test run at the end of a change.
//! - lanectl starts nothing in the background by itself. Without the daemon,
//!   the slot of a holder that died is reclaimed by the next lanectl command,
//!   not at the moment it died, so until some command runs the record still
//!   shows the slot as held; with the daemon running, it is reclaimed at the
//!   daemon's next round, which is at most one `timing.daemon_tick` away (and
//!   at once when the daemon starts). `status` shows a slot that is about to be
//!   reclaimed as such.
//! - The daemon is not kept running by lanectl: the service manager of the
//!   platform starts it and restarts it. With a daemon that was killed there is
//!   none to answer, and `status` says how to start one.
//! - The service is the user's own and lasts as long as the user's session: a
//!   LaunchAgent runs while the user is logged in to the desktop, and a
//!   `--user` unit while the user has a session or, with `loginctl
//!   enable-linger`, always. `launchctl bootstrap gui/<uid>` needs the user's
//!   desktop session, so from a plain `ssh` login with none it fails and
//!   `launchctl`'s own message is printed. `systemctl --user` needs the user's
//!   systemd instance and its bus, which a bare `su` or a container may not have;
//!   `status` then says that the manager's command failed, with what it said
//!   (which is not `state unknown`: that is for an answer that came and was not
//!   understood), and an `uninstall` stops there and leaves the definition in
//!   place, so the service is not left running with no definition to remove it
//!   by. Only macOS (launchd) and Linux (systemd) are
//!   known; elsewhere `service` fails with 125 and says so. lanectl does not
//!   look for a service of another label or name, a definition that was
//!   deleted by hand while its job is still loaded, or a daemon started by hand:
//!   `service status` knows only what it registered.
//! - The service runs the program at the path it was installed from. `service
//!   status` is the only reminder after an upgrade moved it, and `PATH` is a
//!   copy of the installing shell's: a `PATH` that changes later reaches the
//!   daemon at the next `service install`. A `launchctl bootstrap` straight after
//!   the `bootout` of a job that was loaded can fail while launchd still removes
//!   the old job; `service install` again finishes it. The log `daemon.log` is
//!   appended to and never rotated.
//! - On Linux the unit file is written under the `XDG_CONFIG_HOME` of the shell
//!   that runs `service install` (by default `$HOME/.config`), while `systemctl
//!   --user` looks for units where the user manager's own environment says. When
//!   the two differ (a desktop session that sets `XDG_CONFIG_HOME` and a shell
//!   that does not, or the other way round), the unit is not found: `systemctl
//!   --user enable` fails and its error says so, and `service status` reads the
//!   file lanectl wrote, not the one the manager would find.
//! - What launchd and systemd say is read from output that is written down, not
//!   from the managers: the adapters' reading of `launchctl print`, `systemctl
//!   show`, and of the exit statuses and words that mean "that job was not
//!   loaded" could only be tested against such written-down output and a runner
//!   that runs nothing, never against a real `launchctl` or `systemctl`, so a
//!   version of either that words them differently can fail a command that
//!   should have passed, or leave a state as `state unknown`. Anything that is
//!   not understood is shown as unknown, and nothing is guessed.
//! - The health check reads a resource only when a rule is written for it, and
//!   an alert only records and runs what the rule lists: commands and, for the
//!   disk, a reclaim of space (see `clean`). It stops no build and removes no file of
//!   its own. The disk is read as the space available to the
//!   user on the volume that holds the rule's `path`; a path on no volume the
//!   platform lists is read as a failure and not as a shortage. A read of the
//!   disk that does not return (a mount that does not answer) is given up after
//!   `timing.probe_timeout`, but its thread cannot be stopped: it is left, no
//!   second read of that resource is started while it lasts (those rounds fail
//!   at once), and the `daemon` command does not wait for it when it ends. A command of
//!   `on_alert` that is still running when the daemon is killed (SIGKILL) is
//!   not stopped by lanectl, and its output goes where the daemon's does.
//! - A command of `on_alert` has no time limit unless its entry has a
//!   `timeout` (a schedule's reactions always have one): without it only the
//!   stop of the daemon ends one that does not end. A command that hangs holds
//!   the loop that runs the reactions, so no other order runs meanwhile (each
//!   is made again at every round while its level alerts); only an order of a
//!   critical alert stops it, and only when it is a schedule's or a warning's.
//!   With a `timeout` it holds the loop for at most that long and
//!   `timing.signal_grace`. A schedule that runs also holds it, and a critical
//!   alert's order stops it, so a schedule's `timeout` does not decide how
//!   late a critical alert is. No order waits in memory: one that is not
//!   handed on in a round is made again at the next.
//! - A time limit does not end a reclaim that is in the middle of a removal:
//!   the limit cancels the reclaim, which stops before its next removal, but a
//!   removal that has started runs until it
//!   returns, and the loop is held until then (only the stop of the daemon
//!   gives it up). A clock set back makes a schedule wait until the time has
//!   passed the start of its last run plus `every` again (or the next `at`
//!   after it); a large step back stops it for as long.
//! - `[health.env]` reaches the commands of `on_alert` and of the schedules and
//!   nothing else: not the recipes' commands.
//! - The guard stops no process unless `guard.mode` is `enforce`, which is not
//!   the default. It sees only the processes of the user it runs as, and a process whose
//!   command or start time the platform does not give is not judged. A heavy
//!   build is found by the program name and the arguments of its recipe's
//!   patterns, so a build started through a wrapper that changes them (a script
//!   run by an interpreter, which the table shows as the interpreter) is not
//!   found until a pattern names it. A pattern's `script` names it by the file
//!   name of the script the interpreter runs (with `value_flags` for the options
//!   of the interpreter that take a value), as the table shows it; no script is
//!   named by default.
//! - The first word of the arguments is taken to be the subcommand. An option
//!   that takes a value and is not in the recipe's `value_flags` makes its value
//!   the first word (`cargo --foo x build` reads `x`), and the command is then
//!   not a `build`: it fits no pattern as written. Two cases follow, and the
//!   guard errs on the side of not stopping. A command that would have been
//!   heavy is read again with the words of the `lead` of the recipe's patterns
//!   accepted in any position, and one that fits is light: the guard does not
//!   judge it. A value that happens to be the word of a heavy command (`cargo
//!   --foo build check`) can still be taken for the subcommand and be heavy
//!   when it is not; `value_flags` is how that is kept small. A cargo command
//!   that was heavy before the subcommand decided (it had one of the words
//!   anywhere, as `cargo fmt -p test` has `test`) is heavy or light now; a
//!   command that was not heavy before is as it was. Cargo's own aliases `b`, `t`, `r` and `c` are in the lists; an alias
//!   the user defines is a word of its own and is found when a pattern names it.
//!   A `script` is not read again this way: a script that was not found is not
//!   judged, which is what it was before.
//! - A process whose start time cannot be read (mostly the processes of other
//!   users) is not in the listing. A build started below such a process is not
//!   seen as a descendant of a lease holder above it, and can be recorded as
//!   outside a lease although a lease covers it. lanectl cannot tell a chain of
//!   parents that was cut there from one that reached its top (an ordinary
//!   shell on a machine that hides some processes from the user has a cut chain
//!   above it, so reading every cut chain as unknown would find nothing). With
//!   `enforce`, such a build is flagged and then stopped like any other. So
//!   before turning `enforce` on, read what the guard recorded in `shadow`
//!   (`status`, the `strays` and the `recently_cleared` it lists) on the
//!   machine and the harness that will run it: a build that was recorded as
//!   outside a lease and that a lease should have covered means that this
//!   limit applies there, and `enforce` would stop it.
//! - With `guard.stop_scope = "tree"`, what the guard stops is what runs below a
//!   build it judges outside a lease, so a build whose chain of parents was cut
//!   (the limit above) is stopped with everything below it. A process that a
//!   build started and that has nothing to do with the build, such as a server
//!   a build script started, is below it too, while the build runs and for the
//!   time after the build was asked to stop that the guard follows an orphan,
//!   and `enforce` can stop it; a program that is not to be stopped goes into
//!   `guard.exempt_ancestors`, which leaves it and what is below it alone. A
//!   process whose parent is gone is not followed when its build was not asked
//!   to stop (it ended by itself, or was refused), when it first shows more
//!   than that time after the build was asked, or when the record of the build
//!   is gone (only the newest ended sightings are kept); each of these leaves
//!   the process alone. A `lanectl` command that runs below a build outside a
//!   lease (`status`, for one) can be one of these processes, and ends before
//!   the confirming time passes. Each process below a build is a sighting and
//!   the events of one, so a build with many processes records many.
//! - A build that does not end at SIGKILL (a process in an uninterruptible
//!   state) stays in the listing; the guard asks it once and, when a later
//!   round has seen it there, shows it as not stopping. A process that was
//!   stopped by `enforce` and whose request was sent just before the daemon
//!   ended is recorded as gone while stopping, without saying whether it was
//!   asked.
//! - A lease that covers a build can be granted after the guard has decided to
//!   stop it and before it signals: the decision is made in the transaction
//!   that judges the round, the signal is sent after it, and the queue is not
//!   read again in between. The window is at most the time between those two
//!   stages of one round. Right before it signals, the daemon reads the
//!   process id and the start time again and leaves a process that is not the
//!   one that was flagged alone, but not the queue, so a build that a lease
//!   covered in that window can still be signalled. The next round sees the
//!   lease and ends the sighting as covered.
//! - A lease whose holder has no process (`acquire --ttl`) covers every heavy
//!   build in its workspace, whoever started it. A lease whose holder is a
//!   long-lived process (`acquire --pid` of an agent) covers every heavy build
//!   below that process, in any directory and however many, and lanectl does
//!   not limit them; `status` counts, for each lease, how often more than one
//!   ran at once. The workspace is the innermost one lanectl has run a job in:
//!   a build in a directory it has never seen is taken to be in the enclosing
//!   workspace. A build whose parent is gone (a build the holder left behind)
//!   is outside a lease.
//! - A build below the process that holds a workspace for a removal is
//!   covered, and the cover is the same ancestry that a lease's holder gives:
//!   whatever the build's directory, owner or exemption say, and however many
//!   there are. When the daemon is the holder, every process the daemon
//!   starts is covered while the hold lasts. Such a build is covered until the hold ends, at the
//!   latest at `cleanup.max_hold`, and is judged like any other afterwards. It
//!   belongs to no lease: it is in no lease's count, and `status` does not
//!   show it.
//! - A process's start time is read to the second. If the same process id is
//!   reused within the same second, the new process cannot be told from the old
//!   one.
//! - A hold for a removal stops only what goes through lanectl: a process that
//!   does not (a build started without `lanectl run`, an editor) can still
//!   enter a held workspace. `clean` does not read the process table: what tells
//!   it that a place is in use is its band (a live lease's claim, a keep, the
//!   time it was last touched), so a place in use that none of these shows (a
//!   cache that a build outside lanectl reads) can be taken at its band.
//! - The time a place was last touched is the newest modification time of a
//!   few marker files in it, not of every file: a write deep inside that does
//!   not touch a marker is not seen, and a use that only reads a place does
//!   not change it.
//! - What a walk found is used again for six hours: a resource made since is
//!   not seen until the next walk (a reclaim walks again when what was kept
//!   is used up and more is still wanted).
//! - Removal stops when the disk says enough is free; free space another
//!   program takes or gives back meanwhile counts too.
//! - The owner of `keep` and `unkeep` is a name the caller gives (`user` by
//!   default), not proof of who the caller is, and any owner may take back
//!   another's keep by naming it with `--owner`.
//! - The walk of `clean` goes down to a fixed depth below the root, and does
//!   not go into `.git` or a resource it found: a place deeper than that, or
//!   inside a resource, is not found. A git work tree is gone into, so what is
//!   inside it is found too. A link is not followed and another volume is not
//!   entered. A `node_modules`, `target` or `.venv` without its marker beside
//!   it is not a resource. What could not be read is listed as such and never
//!   measured as empty.
//! - `clean` removes only regenerable resources (build output, dependency
//!   directories, caches), never a work tree, a clone, a source directory or a
//!   file. Only a claimed place is held while it is removed; a job can start
//!   in any other place while it is being removed.
//! - A reclaim that the daemon gives up at its stop (one that does not close
//!   within `timing.signal_grace`) leaves the removal it had started running on
//!   its thread until the daemon's process ends. Only the first signal that
//!   `lanectl clean` receives is acted on, and a removal that has started is
//!   not cut short by it.
//! - A hold lasts at most `cleanup.max_hold`, whether or not its holder is
//!   alive. A removal that takes longer loses its hold part way, and a job for
//!   that workspace can then start while the rest is still being removed. A
//!   hold covers the workspace keys of its group and nothing else, each
//!   compared exactly: the workspace and the known workspaces that overlap it
//!   when the group is built, which is just before that workspace is looked at.
//!   A job for a path inside the held workspace that was never seen as a
//!   workspace before the hold has another key, so it is not made to wait; one
//!   that is first used after the hold is taken is not covered either. A reclaim that
//!   the daemon gives up at its stop keeps its hold until its holder is gone or
//!   its time is up.
//! - The evidence that a `run` is alive is the `lanectl run` process and the
//!   command it started (the leader of its process group). If the leader ends
//!   while other processes of its group go on, the slot is given up.
//! - Where the process table cannot be read, liveness is the heartbeat deadline
//!   alone. If the deadline passes while the command goes on, the slot can be
//!   given to another job while the command is still running, so the capacity
//!   of a lane can be exceeded.
//! - Between starting the command and recording it as part of the holder's
//!   evidence, a short moment, `lanectl run` being killed with SIGKILL leaves
//!   the command running with its slot given up.
//! - The command runs in a process group of its own, also when lanectl has a
//!   terminal, so a Ctrl-C reaches the command only through lanectl, which
//!   passes it on. A command that reads the terminal's stdin stops.
//! - How long a wait has gone unseen is measured with the wall clock. A machine
//!   that sleeps and wakes finds its waiting `run` and `acquire --wait` removed
//!   from the line, and they exit with 125; a command that already holds a slot
//!   is not removed.
//! - Among waiting jobs whose lanes only partly overlap, the order in which
//!   slots are given is conservative: a job can be made to wait while a slot is
//!   free. The capacity is never exceeded.
//! - A request no lane can run (a class no lane has) is not waited for: `run`
//!   and `acquire` end with 3 and say why. The way out is a capacity for the
//!   class in the settings.
//! - The census lists directories to a fixed depth below the scan roots: what
//!   lies deeper counts in the size of the directory that holds it. A size is
//!   what the blocks of a tree take, links not followed, so a file with several
//!   hard links in one tree counts once and a mount point inside a tree counts
//!   what the mount holds.
//! - A place the system protects is told by its name below the home directory,
//!   as `HOME` gives it, without regard to the case of the letters. What is in a
//!   protected place is not in any size the census lists, and is never taken by
//!   `clean`.
#![warn(missing_docs)]

pub use lanectl_core::*;
