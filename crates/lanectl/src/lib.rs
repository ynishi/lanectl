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
//!   burst, only while the health check finds memory and swap normal, readable
//!   and read within three daemon ticks, and only one each `timing.burst_settle`
//!   (60 s by default). Otherwise the job waits and says why:
//!   `resources_short` when memory or swap is short, `resources_unknown` when
//!   they are not known to have room, and `burst_settling` (with
//!   `until_micros`, when the next slot above the capacity may be given) when
//!   they have room but the last such slot was given less than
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
//!   knows the ones a job was run in, and, for `clean`, the git work trees under
//!   `cleanup.roots`.
//! - **Project**: a git repository named in `[worktrees.projects.NAME]` of the
//!   settings, with the terms a worktree of it must meet before `lanectl
//!   worktrees` removes it.
//! - **Artifact**: output inside a workspace that a build can regenerate. A
//!   recipe names the directories its build writes output to (`target` of
//!   Cargo, `build` and `.gradle` of Gradle, `bin` and `obj` of .NET), each
//!   with the file that must stand beside it; nothing else is ever removed.
//! - **Tool**: a program the user names, by an absolute path in their own
//!   settings file, to remove the output of a recipe or of the work trees under
//!   a directory, instead of lanectl's own directory rules. It runs under the
//!   hold of the workspace, in a place that holds no boundary, once for the
//!   workspace or once for each place; it is not a build and takes no slot.
//! - **Sweep**: a program the user names, by an absolute path in their own
//!   settings file, for what belongs to no workspace (a cache every build system
//!   shares). It runs after the workspaces, only when no build runs anywhere on
//!   the machine and every known workspace is held for it, and it is given no
//!   workspace.
//! - **Holding**: a holder of disk space the user wrote down in a `[[holdings]]`
//!   entry of their own settings file: a name, a kind and a root. The kind is
//!   one of `build_output`, `work_copy`, `transcript`, `cache`,
//!   `container_store` and `log`, and fixes what the entry may carry: a
//!   `transcript` or a `log` is measured and may warn (`warn_above`), and
//!   lanectl never removes it; a `cache` is reclaimed by a sweep; a
//!   `container_store` is reclaimed by a sweep for the volumes it names, each
//!   once and only when no container uses it; a `work_copy` is a copy of a work
//!   tree that an owner has, and is removed whole once that owner has ended and
//!   its grace has passed. A combination a kind does not allow is refused naming
//!   its key.
//! - **Ledger**: the holdings of the settings together with the sweeps: a sweep
//!   that a holding names runs for that holding only, the others are the sweeps
//!   `lanectl clean` runs as before. A sweep with `{volume}` in its arguments
//!   runs only for a container store's volumes, once for each.
//! - **Census**: the walk of the disk, a `do = "census"` of a `[[health.schedule]]`
//!   or a disk alert, that measures the roots of the ledger and the largest
//!   directories under `census.scan`. A directory under no root of the ledger
//!   that holds `census.min_size` or more is recorded as `disk_unaccounted`,
//!   again only when it has grown by `census.min_growth` since. The census only
//!   reads; it removes nothing. A transcript or a log that goes above
//!   `warn_above.high` is recorded as `holding_warned` (entered), and when it is
//!   back to `warn_above.low` or under, as left; a size that cannot be read
//!   changes no warning.
//! - **Root**: a directory named in `cleanup.roots` (none by default) under
//!   which `lanectl clean` looks for git work trees (a directory that holds a
//!   `.git`), so that it can clean work trees no job of lanectl was run in.
//! - **Place**: a directory of a workspace where a recipe's marker file stands
//!   (the workspace itself, or `services/api` below it), beside which the
//!   recipe's output is looked for.
//! - **Boundary**: a place inside a workspace that a cleaning of the workspace
//!   goes around: a directory a keep names, and a work tree that lies inside it
//!   (a `<repo>/trees/<name>`, a submodule, a nested clone: any directory
//!   that holds its own `.git`), which lanectl need not know.
//! - **Hold**: the fact that a workspace is held for a cleaning, kept in the
//!   queue beside the leases. While it lasts, no job for that workspace, or for
//!   one that contains it or lies inside it, is given a slot; it ends when the
//!   process that took it is gone, and at a time limit whether or not that
//!   process is alive. A sweep holds every workspace lanectl knows at once, as
//!   one hold.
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
//! - **Keep**: the word that the build output of a directory must stay. It is
//!   declared with `lanectl keep` (one for each directory and owner, with an
//!   optional end: a time, or a span the directory may go unused before the
//!   keep lapses) or written as a line of `cleanup.keep` in the settings. A
//!   workspace a keep covers is never cleaned; a keep inside a workspace is a
//!   boundary, and the rest of the workspace is cleaned around it.
//! - **Guard**: the check, made by the daemon, that finds heavy builds outside
//!   a lease: a build is outside a lease when it is neither a process of a
//!   lease's holder nor below one, nor below the process that holds a
//!   workspace for a cleaning, and, for a lease whose holder has no process,
//!   does not run in that lease's workspace. In the mode `shadow`, the default,
//!   it only records what it finds. In the mode `enforce`, it also asks such a
//!   build to stop.
//! - **Service**: the daemon registered with the service manager of the user's
//!   own session (a LaunchAgent on macOS, a `--user` unit on Linux), so that it
//!   runs without being started by hand. A service manager does not promise one
//!   instance; the lock of the state directory does.
//! - **Health check**: the daemon's reading of the disk, the memory and the
//!   swap, for the resources the settings have a rule for. A rule has a limit
//!   to enter a shortage, a limit to leave it and a time the shortage must
//!   last; a shortage that has lasted is an alert, and the rule may list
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
//! lanectl [--json] run [--class C] [--priority N] [--owner NAME] [--workspace DIR]
//!                      [--recipe R]... [--wait-timeout SECS|none] -- <command>...
//! lanectl [--json] acquire --owner NAME (--pid PID | --ttl SECS) [--class C] [--priority N]
//!                      [--workspace DIR] [--recipe R]... [--wait [--wait-timeout SECS|none]] <what>
//! lanectl [--json] release --lease ID [--result TEXT]
//! lanectl [--json] heartbeat --lease ID
//! lanectl [--json] status
//! lanectl [--json] history [--since LENGTH] [--owner NAME] [--workspace DIR] [--limit N]
//! lanectl [--json] log [--since LENGTH] [--kind KIND]... [--job ID] [--limit N]
//! lanectl [--json] log --watch-seq SEQ
//! lanectl [--json] inbox --owner NAME [--peek] [--all]
//! lanectl [--json] wait (--job ID | --lease ID | --owner NAME) [--wait-timeout SECS|none]
//! lanectl [--json] daemon
//! lanectl [--json] clean [--dry-run]
//! lanectl [--json] worktrees [--project NAME] [--dry-run]
//! lanectl [--json] keep <DIR> [--until TIME | --idle SECS] [--owner NAME]
//! lanectl [--json] unkeep <DIR> [--owner NAME]
//! lanectl [--json] service install [--print]
//! lanectl [--json] service uninstall [--print]
//! lanectl [--json] service status
//! lanectl [--json] config show [--origin] [--daemon]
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
//! While `run` (or `acquire --wait`) waits, stderr says why, one line each, so a
//! quiet command is not taken for a stuck one: `lanectl: waiting for a slot:
//! every slot is held (by agent-a); 2 ahead` when the wait begins, a line again
//! when the kind of reason changes or the holders change, and `lanectl: still
//! waiting (1m): ...` every `timing.wait_notice_every` seconds (60 by default)
//! while nothing changes, and `lanectl: got a slot after 1m` when the slot
//! comes (a slot that was free at once says nothing). The reason is the one
//! `status` shows. A wait that ran
//! out ends with `lanectl: gave up waiting for a slot: the wait timed out:`
//! and where the job stood. A class that no lane runs (a class other than
//! `build` has no capacity until the settings give it one) cannot get a slot by
//! waiting, so it is not waited for: `run` and
//! `acquire` (with or without `--wait`) say `no slot can be had by waiting` and
//! exit 3.
//!
//! A `run` called from inside a command that holds a slot of the same class (a
//! command of an outer `run`, or of a process an `acquire --pid` named) takes no
//! slot of its own: its command runs in the slot above it, nothing is recorded
//! for it, and stderr says `running inside the slot of lease ...`. It ends with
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
//! listed (its times are so far, and end with `+`); of the jobs that have, the
//! newest `--limit` (50 by default, 1 to 1000) that ended within `--since` (a
//! length such as `90s`, `15m`, `2h` or `3d`; 24 hours by default) are, and the
//! limit counts those only. `--owner` and `--workspace` narrow the list. The
//! text is a table with the columns `queued`, `owner`, `class`, `waited`, `ran`,
//! `end` and `work`, and ends with one line that says how many jobs are in it
//! and when the oldest was queued. It reads the record and writes nothing, so a
//! job whose process is gone shows as running until a command that writes, or
//! the daemon, reclaims it. In JSON it is `{"outcome":"history","jobs":[..],
//! "count":N,"oldest_queued_at_micros":T}`; each job has its `job` id, `owner`,
//! `class`, `workspace`, `work`, `queued_at_micros`, `waited` and `ran` (each a
//! `state` of `done`, `so_far` or, for `ran`, `not_started`, with `micros`) and
//! `end` (a `kind` of `waiting`, `running`, `finished`, `cancelled`, `dropped`
//! or `expired`, with what says why).
//!
//! **`log`** lists the events of jobs and of the daemon as one list, oldest
//! first: the newest `--limit` of them within `--since`. A line has the time, the
//! job's id (or `watch` for an event of the daemon, which belongs to no job), the
//! kind and what it says (`job_waiting  no_free_slot ahead=0`). `--kind` keeps
//! the events of one kind (repeat it for several; `log --help` lists the names)
//! and `--job ID` those of one job, and none of the daemon's. In JSON an event of
//! the daemon has its place in the record (`seq`) and the owners whose inbox
//! holds a note about it (`to`, empty when none does). `log --watch-seq SEQ`
//! shows the one event of the daemon at that place, whenever it happened (it is
//! not cut by `--since` or `--limit`, and cannot be given with `--since`,
//! `--kind`, `--job` or `--limit`); it is how a command that the daemon runs for
//! a push rule reads the event it was run for. A place with no event is said on
//! stderr and exits 1, as `wait` does for a job that is not there
//! (`{"outcome":"no_such_event","seq":N}` in JSON).
//!
//! **`inbox`** prints the notes of the owner `--owner NAME`: the unread ones,
//! oldest first, one line each (the time of the event, its kind and what it
//! says, as `log` words it), and marks them read in the same transaction, so two
//! commands that run at once do not both print a note. `--peek` prints them and
//! marks nothing, and `--all` prints the newest 50 notes, read or not, and marks
//! nothing. With no note it prints `no notes for NAME` and exits 0. In JSON it is
//! `{"outcome":"inbox","owner":"..","notes":[..]}`, each note the event as `log
//! --json` shows it with `read_at_micros` (null for a note that was unread when
//! it was listed). A note is written for an owner who had a job in the removed
//! worktree, or in a workspace inside it, within `notify.lookback`; nothing is
//! written for a dry run, a cleaning or a sweep.
//!
//! A command that names its owner (`run --owner`, `acquire`, `wait --owner`,
//! `keep --owner`, `unkeep --owner`) ends with one line on stderr when that
//! owner has notes it did not read, after the result is written and without
//! changing it (the exit code and stdout are the command's own):
//!
//! ```text
//! lanectl: 2 unread notes for agent-a; read them with: lanectl inbox --owner agent-a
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
//! it. When they have ended it prints one line for each, as `history` does, and
//! exits 0, whatever their own results (the `end` of a line says how each
//! ended): 0 means that it watched them and they ended. When there was nothing
//! to watch, because the last job of the name (or the job or lease named) had
//! ended already, it prints that job's line and exits 2; stderr says `nothing to
//! wait for` and the JSON has `"outcome":"nothing_to_wait_for"` where the other
//! has `"outcome":"ended"`. A caller that has just started a job must not take
//! that for the end of its job: the record may have been read before the job was
//! in it, and a name that is used again matches an old job. A name that was never
//! asked for exits 1
//! (`"outcome":"unknown"`). While it waits, stderr says so when it begins
//! (`lanectl: waiting for 2 jobs to end`) and every `timing.wait_notice_every`
//! seconds. It gives up after `--wait-timeout` seconds (`timing.wait_timeout` by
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
//! **`status`** shows each lane with the leases it holds, the leases the next
//! command will reclaim and why, and the waiting jobs in line order with where
//! each stands (a job for a workspace that is held for a cleaning waits with
//! `its workspace is held while build output is removed`; the held workspaces
//! are listed under `cleaning` with their holder and the time the hold ends at
//! the latest, when there are any; the keeps in force are listed under `keeps`,
//! when there are any, each with its directory and who asked and until when
//! (`until unused for 3600s (lapses at .. at the earliest)` for an idle keep), or
//! `from the settings (cleanup.keep)`), and ends with one line saying whether the daemon runs
//! (`daemon: running (pid 123), last round ..`, `daemon: not running (..)`,
//! `daemon: unknown (..)` when its process could not be read, or
//! `daemon: never started`). Under the line of a running daemon come up to
//! two lines about what it started with, because a daemon reads its settings
//! once, when it starts, and runs the program it was started as: `  program:
//! 0.1.0, /path/lanectl, unchanged since the daemon started` (or `replaced
//! since the daemon started; it still runs the old one`, `gone since ..`, or
//! `whether it changed since the daemon started is not known`, and `(this
//! lanectl is another file)` when the lanectl that asks is not the daemon's
//! file, or `(whether this lanectl is the same file is not known)` when it
//! cannot name its own file, which does not stop `status`), and `  settings: the daemon's, the same as this call reads` or `the
//! daemon's; 2 differ from what this call reads (start the daemon again to
//! apply)` followed by a line for each that differs, `    guard.mode = shadow
//! (this call: enforce)`, ten at most and `and N more` for the rest (`--json`
//! lists them all, in the form `config show --json` gives its values). The guard's and the
//! health check's blocks are built with the daemon's settings when `status` can
//! know them, and then `settings` says so; when it cannot, they are built with
//! the settings of this call, and the line says why: `settings: this call's; the
//! running daemon left no record of its own` (a daemon of an older lanectl), `..;
//! the daemon did not record its settings: ..` (see Security), or `..; the
//! daemon's record could not be read: ..`, never the settings of this call
//! given as the daemon's. The settings are the daemon's own, built again from
//! what it recorded when it started (the text of its settings file and its
//! `LANECTL_*` variables) by the code that builds the settings of this call; a
//! settings file or variable changed since is the difference the line shows.
//! The lanes, the waiting jobs and the keeps are always the settings of this
//! call, which are the ones the command that asks runs with. After
//! the daemon's lines comes the guard's block (`guard: shadow, nothing
//! outside a lease`, or `guard: shadow, 1 build outside a lease` with one line
//! per build (in the mode `enforce` the word is `enforce`, and a build that is
//! being stopped says how far that has got: `to be asked to stop (graceful)`,
//! `asked to stop (graceful) at ..`, for a build that was killed and a later
//! round has seen there, `asked to stop (forced) at ..; it is still running
//! and does not stop`, and for a build that may not be asked, `could not be
//! stopped: it may not be asked (graceful), as of ..; it is not asked
//! again`), a `recently cleared` list, and a `lease loads` list that says, for
//! each lease, in how many rounds builds ran below it, in how many two or more
//! ran at once, and the most at once). With the guard off in the settings it is
//! built with it says `guard: off` and lists no build outside a lease, since what is
//! stored then is left over from before. When the daemon is not running, the
//! builds listed are from its last round, and the line says so (`guard: shadow,
//! 1 build outside a lease as of the daemon's last round (the daemon is not
//! running)`). The last block is the health check's: `health: nothing watched`
//! when the settings have no rule and no schedule, otherwise `health:` and one line for each
//! watched resource (`  disk /: ok`, `  disk /: short since .. (alerting)`,
//! `  memory: short since .. (not yet reported)`, `  swap: cannot be read since
//! ..`, or `not read yet` until a read of it has worked, which stays so while
//! its reads fail: `  disk /: not read yet (cannot be read since ..)`); with
//! the daemon not running, the header says the lines are as of its last round
//! (unless the daemon has read nothing yet). After them comes a line for each
//! reaction of an alert that waits, as the settings it is built with still write it (`  disk:
//! command free-disk waits: a lease is active (since ..)`, `  disk: clean waits:
//! its minimum interval is not over (since ..)`), and a line for each schedule
//! the settings write (`  schedule "free-disk": next due ..`, `due since ..,
//! waits: a lease is active (since ..)` when it is due and has not been
//! started, or `not seen by a daemon yet`). It writes nothing.
//!
//! `status` first asks the running daemon (`GET /status` at the address in
//! `daemon.addr` in the state directory) and shows its answer, the same text
//! and JSON. A daemon builds that answer with its own settings and compares them
//! with its own reading, so the line then says `settings: the daemon's, the same
//! as this call reads`, and the lanes, the waiting jobs and the keeps are the
//! daemon's; `config show --daemon` shows what the daemon runs with, to compare
//! with `config show`. With no daemon to reach (no `daemon.addr`, or nothing
//! takes a connection at it, as after a daemon was killed) `status` reads the
//! store itself, as described above; that path stays until every command asks
//! the daemon. A daemon that was reached and answered with an error (its store
//! was busy, or failed) is an error of `status` (exit 125, the daemon's message
//! on stderr), and the store is not read in its place.
//!
//! **`daemon`** runs in the foreground until it gets SIGINT, SIGTERM or SIGHUP,
//! and then exits 0. It does not put itself in the background: it is meant to be
//! started by the service manager of the platform (launchd, systemd). Only one
//! runs per state directory, decided by a lock on `daemon.lock` in it; a second
//! prints `lanectl: a daemon is already running for <state dir>` and exits 0, so
//! a service manager that restarts a failed process does not start it again in
//! a loop. Once at start and then at every `timing.daemon_tick` it frees the
//! slots of holders that are gone, with the same reclaim a command runs, so a dead holder's slot is free
//! without waiting for a command. It records when it started, when it stopped
//! and when it last finished a round; `status` reads that record and the
//! process table to say whether it runs. When it starts it also records, in the
//! same write (and starts all the same, with a warning in its log and a mark that
//! says the file could not be looked at, when it cannot name its own file),
//! which program it runs (the path, the version and what the file
//! looked like: its size and the time it was changed) and what its settings were
//! built from (the text of the settings file, and the `LANECTL_*` variables it
//! had); `status` and `config show --daemon` use that record only while the beat
//! says it is the running daemon's. Before it records, the daemon makes the state
//! directory and the store readable by their owner only, if they are not (see
//! Security).
//!
//! Beside its loops the daemon runs an HTTP server on `daemon.listen` (by
//! default `127.0.0.1:0`, a port the system picks; only `127.0.0.1` and `[::1]`
//! are accepted). After taking the lock it binds that address and writes the
//! address it got into `daemon.addr` in the state directory, before its first
//! round; when it cannot (the port is taken), it does not start and exits 125.
//! On its signal it ends its loops first, then stops the server and removes
//! `daemon.addr`. The server answers `GET /status` with the JSON of `status
//! --json` (an error with `{"kind": "store_busy" | "store", "error": [..]}` and
//! 503 or 500) and `GET /schema` with each endpoint, its method, its path and the
//! JSON Schema of its answers.
//!
//! In a second loop, at every `timing.guard_tick`, the daemon reads the process
//! table and looks for heavy builds outside a lease: the commands that each
//! recipe names as heavy (a `cargo build`, a Gradle run, a `dotnet test`, an
//! `npm test`), except those below a program the user leaves alone
//! (`guard.exempt_ancestors`, by default `rust-analyzer`) and the build daemons
//! of a recipe. A build is outside a lease when it is neither a process of the
//! holder of a lease nor below one, and, for a lease whose holder has no
//! process (`acquire --ttl`), does not run in the workspace of that lease. A
//! build below the process that holds a workspace for a cleaning (`clean`, or
//! what the daemon runs when the disk runs low) is covered by that hold in the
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
//! server, which no longer matters for it), and it is not counted below a lease;
//! a cleaning still counts it as a process that may write, and a sweep as a
//! build. A recipe's lists are replaced in a layer of the settings by writing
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
//! command, a lease or a cleaning covers it or holds a process above it, or the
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
//! swap in use), and `[health.processes.<name>]`, the resident memory of the
//! processes a `match` of patterns names, summed (named `processes:<name>`; it
//! reads the process table once in a round that watches such a group). With no
//! rule written, which is the default, nothing is read. A rule gives two limits and a holding time:
//! a resource that is past the first limit for the whole of `hold` is recorded
//! as an alert, the alert is recorded again every `health.repeat_after` while
//! the shortage lasts, and a reading past the second limit records the
//! recovery once. A reading between the two limits changes nothing, so a
//! resource that hovers near the line does not alert and recover over and over.
//! A rule may have a second level, `[health.disk.critical]` (and the same for
//! memory and swap), with limits past the first level's: while it alerts, the
//! first level says and runs nothing, and a thing alerts at one level at most
//! in a round. More disks are watched with `[health.disks.<name>]` (named
//! `disk:<name>`; no two disks may name the same path). `status` shows one line
//! for each, at the most serious level that was reported, and `log` says
//! `disk critical` or `disk:data`.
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
//! `on_alert` can also list `{ do = "clean" }`, which cleans the workspaces on
//! the volume that ran short, as `clean` does below; a cleaning that is still
//! running when the daemon is stopped is given `timing.signal_grace` too, and
//! is then given up: the daemon ends with exit 0 and a note on stderr, and the
//! workspace it holds is released by itself (see `clean`).
//!
//! An `on_alert` entry may carry terms. `when = "quiet"` runs it only when no
//! lease is active, no job waits, no cleaning holds a workspace and no build
//! runs anywhere on the machine; a machine on which that cannot be told is not
//! quiet. `min_interval = <seconds>` keeps it from being started again within
//! that time of the last time it was started or tried to be, even when its
//! program could not start. An entry that is left out for either reason is
//! recorded once (`reaction_skipped`, with the reason) for as long as the reason
//! stays of one kind, and again when the kind changes, when the entry runs,
//! when a new shortage begins or when the daemon starts; `status` lists the
//! entries that wait. An entry without terms runs at every alert, reads nothing
//! to decide and writes no record, as it always did. `[health.env]` adds
//! variables to the environment of every command of an alert, over the
//! daemon's own; a `PATH` written there is also where the command's program is
//! looked up. The tools a `{ do = "clean" }` runs do not get them: they start
//! in the daemon's environment. An entry may also carry `timeout = <seconds>`:
//! a command that runs longer is sent SIGTERM and killed after
//! `timing.signal_grace`, a cleaning is cancelled and waited for, and
//! `reaction_timed_out` is recorded.
//!
//! The same loop runs `[[health.schedule]]`: reactions that run every so many
//! seconds or once a day, with or without a rule. A schedule has a `name`,
//! an `every` or an `at` (one of the two, not both), a
//! `when` (`always` or `quiet`, asked once for the whole schedule), a required
//! `timeout` for each of its reactions, and a `run` list of commands,
//! `{ do = "clean" }`, which cleans every volume, `{ do = "worktrees" }`, which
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
//! "$LANECTL_PUSH_SEQ" --json`. The `detail` of a `sweep_removed` event is the
//! sweep's name (and the holding that names it), as for `sweep_ran`. The `detail` of a `sweep_skipped` event is
//! `<name>: <why it did not run>`, the sweep's name and the reason in the words
//! `clean` uses (for a build that could not be told, the processes whose command
//! could not be read, or that the processes could not be listed). A command that could not be started, ended with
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
//! **`clean`** removes the build output of the workspaces lanectl has run jobs
//! in, and of the git work trees under the directories you name in
//! `cleanup.roots`. It removes only the directories a recipe names as its output
//! (`artifacts`: `target` beside a `Cargo.toml`, `build` and `.gradle` of Gradle,
//! `bin` and `obj` beside a `*.csproj` or `*.fsproj`, and what a recipe of your
//! own lists), each only beside the marker file the recipe names, in the
//! workspace or in a directory below it where that marker stands (a place), only
//! when it is a plain directory on the workspace's own volume (not a link), and,
//! when the recipe asks for it, only with a valid `CACHEDIR.TAG`. `node_modules`,
//! source files, the markers and the workspace itself are never removed. A
//! workspace is cleaned only when it has been idle for `cleanup.idle_after` and
//! no process that may write is in it or in a workspace that overlaps it (one
//! that contains it or lies inside it): a heavy build of a recipe, a light
//! command of a recipe (a `cargo check`), a build
//! daemon, a build that the guard leaves alone (an editor's language server), or
//! a process whose command or place could not be read, which keeps the
//! workspace as well (a process that ended before its place was read does
//! not: it writes nothing). It takes a hold on the workspace in the queue first, so
//! that while its output is removed a job for it waits (`status` shows the
//! reason), and a workspace with a lease, with a waiting job, or whose
//! overlapping workspace has either, is kept. It looks at the processes, the
//! keeps, the places and the time of the output once more after the hold and
//! before it removes anything, and the hold ends when the cleaning is done,
//! however it ended. A workspace that a keep covers (see `keep` below) is never
//! cleaned: nothing is looked at in it, and the report says who asked for the
//! keep and until when (`kept: agent-1 asked to keep /work/main (until ..)`); a
//! keep whose path could not be read keeps the workspace as well, and the report
//! says which keep it was (`kept: could not tell whether the keep on /work/old
//! (agent-1) covers it`), and a keep that has ended counts for nothing. A keep
//! on a directory inside a workspace, and a work tree inside it, are
//! boundaries: the rest of the workspace is cleaned around them, the search for
//! places stops at them (nothing below one is found), and an output directory
//! that holds one (a keep on `release` inside `target`) is not removed (`kept target
//! (cargo): a keep, or another workspace, is inside it ..`). A work tree inside
//! a workspace is any directory that directly holds an entry called `.git`, a
//! linked work tree, a submodule or a nested clone, whether or not lanectl
//! knows it: the cleaning of the outer workspace never searches in it and never
//! removes its output, and it is cleaned only as a workspace of its own, when a
//! job was run in it or it lies under a root.
//!
//! The work trees under `cleanup.roots` (absolute paths, none by default, in the
//! settings file) are the directories that directly hold an entry called
//! `.git` (a repository, or the file a linked work tree has), at a root or below
//! it down to a depth limit (`DISCOVERY_DEPTH` of the finder), the ones nested in
//! another (`<repo>/trees/<name>`) as well; a link is never followed and a
//! directory on another volume is not entered. A marker file of a recipe does
//! not make a workspace, and only a regular file is a marker (a link by the
//! name of one is not). Places are searched down to a limit of their own
//! (`PLACE_SEARCH_DEPTH` of the cleaner). They are
//! workspaces of the run like the ones a job was run in: where processes work,
//! which workspaces overlap, which are held together and whether a build runs in
//! one are answered for all of them. Whether a workspace is idle is told by its
//! last job and, for a recipe whose `output_clock` is `trusted` (the built-in
//! Cargo recipe's is; Gradle's and .NET's were not measured and are `untrusted`,
//! as is any recipe you write unless you say so), by when its output was last
//! written: the newest modification time among the output directory, its entries
//! and their entries. A work tree no job was run in is cleaned only when every
//! recipe found in it is trusted and the output is old enough; with one that is
//! not, nothing says whether it is in use and it is kept (`kept: no job of
//! lanectl is known in it ..`); with none that names output, it is not in the
//! report. A directory under a root that could not be read is listed in the
//! report and is not searched for work trees (a workspace a job was run in is
//! still judged on its own), and a workspace in which a directory could not be
//! read is kept. An output directory whose `CACHEDIR.TAG` could not be read is
//! kept as one that could not be looked at (`kept target (cargo): it could not
//! be looked at`), which is not the same as one with no valid tag (`kept
//! target (cargo): it has no valid CACHEDIR.TAG`). What it removed, and what it kept except a
//! workspace kept because cleaning is off, because it was used recently, because
//! of a keep, because nothing says it is in use, because it is on another volume
//! than the one that ran short, and a directory kept for a boundary, is
//! recorded; the report of the run lists every workspace that has something to
//! say.
//!
//! What it does is limited by the setting `cleanup.mode`, which is `dry_run` by
//! default: with it `lanectl clean` removes nothing, and prints the directories
//! it would remove with their sizes and the workspaces it keeps with the reason.
//! To remove, set `cleanup.mode = "on"` in the settings file. `--dry-run` shows
//! what would be removed without removing it when the mode is `on` (the command
//! line can narrow the mode and never widen it), and `cleanup.mode = "off"` does
//! nothing. The exit code is 0 whenever it ran, also when nothing was removed
//! and also when a tool failed, 128 plus the number of the signal when a signal
//! cancelled it (see below), and 125 when lanectl itself failed. The same
//! cleaning runs for a disk alert whose `on_alert` lists `{ do = "clean" }`, over
//! the workspaces on the volume that ran short, in the same mode.
//!
//! **Tools.** By default lanectl removes the directories of the recipes found
//! with its own rules. A recipe's output can be taken away by a program instead,
//! and so can that of every work tree under a directory, and the settings say
//! so, in the user's own settings file (never a repository):
//!
//! ```toml
//! # A recipe is cleaned by directory rules or by a tool, never both: a layer that
//! # writes either replaces the means of the layers below it.
//! [recipes.node.clean]
//! tool = { program = "/opt/tools/bin/cleaner", args = ["--clean", "{workspace}"], scope = "workspace" }
//!
//! # The work trees at or below `under` are cleaned by this tool and not by their
//! # recipes' means; the deepest `under` that holds a workspace wins.
//! [[cleanup.targets]]
//! under = "/work/big"
//! tool = { program = "/opt/tools/bin/cleaner", args = ["--place", "{place}"], scope = "place" }
//!
//! [cleanup]
//! work_budget = 600   # seconds the work of one workspace may take once held; half of max_hold if left out
//! ```
//!
//! A tool of `scope = "workspace"` runs once for the workspace and its arguments
//! hold `{workspace}`; one of `scope = "place"` runs once for each place the
//! recipe was found at (for a target rule, each place any recipe was found at)
//! and its arguments hold `{place}`, the absolute directory of the place. The
//! marker of the other scope, or none, is refused when the settings are read,
//! naming the key. What lanectl guarantees: the tool is given only a workspace
//! or a place that lanectl decided may be cleaned (the same decision as for a
//! directory rule: the workspace was idle, no keep covers it, no process may be
//! writing in it, and it is held in the queue) and that holds no boundary, so a
//! keep inside it, or a work tree that lies inside it, keeps the tool from being
//! run (`no tool was run for crates/a: ..`; it is said at every run and not
//! recorded), and it is run under the hold, after the workspace was looked at
//! once more, one tool at a time. In a dry run nothing is started: the report
//! says which program with which arguments would run, and where. What lanectl
//! does not guarantee: that the tool stays inside what it was given, which is
//! the tool's own promise. A tool is not a build and takes no slot of a lane: a
//! workspace that is held makes a job for it wait whatever slots are free, and
//! making the cleaning wait for a slot as well would hold the workspace longer
//! for nothing. What a tool is for is removing what a build left, and a command
//! that builds is not one. A recipe cleaned by a tool has no `output_clock`
//! (lanectl cannot read the time of what a tool removes), so a work tree with
//! no job of lanectl whose recipe is one is kept as not tracked, and a clock
//! written for it is refused; a target rule's tool takes the clock of the
//! recipes found, as their directory rules say. Each run is in the report
//! (`tool /opt/tools/bin/cleaner --clean /work/a  (for node, in .): ended with status 0`, or `failed:
//! it ended with status 3`, `stopped: ..`, `could not be started: the program
//! was not found`) and, for a real run, in the record; a tool that fails does not
//! stop the cleaning of the other workspaces.
//!
//! The work of one workspace after its hold is taken (reading again, the
//! search for places, removing directories, the tools) has a time budget,
//! `cleanup.work_budget`, counted from the moment the hold was taken; it plus
//! `timing.signal_grace` must be shorter than `cleanup.max_hold`, so that a tool
//! that is killed at the end of the grace period is gone before the hold ends
//! (the settings are refused otherwise). The budget and a cancel are asked
//! between two directories, never in the middle of one: a removal that has
//! started is finished and the hold is not released before it returns. A tool
//! that is still running when the budget is over is asked to end (SIGTERM to its
//! process group) and killed when `timing.signal_grace` has passed, and the
//! workspace is reported as `stopped`. The first SIGINT, SIGTERM or SIGHUP that
//! `lanectl clean` receives cancels the cleaning the same way: it closes by
//! itself, with every hold released, starts no workspace after it, and exits 128
//! plus the signal number; a later signal is not acted on while it closes. The
//! daemon, when it is stopped, cancels the cleaning it runs and waits for it to
//! close for `timing.signal_grace`.
//!
//! **Sweeps.** Some of what a build leaves belongs to no workspace: a cache that
//! every build system of the machine shares, a package cache. A program that
//! cleans such a thing is named in the user's own settings file, one
//! `[[cleanup.sweeps]]` entry for each, and is run by `lanectl clean` after the
//! workspaces, and by a disk alert's `{ do = "clean" }` the same way:
//!
//! ```toml
//! [cleanup]
//! sweep_budget = 900   # seconds a sweep may take once the workspaces are held; half of max_hold if left out
//!
//! [[cleanup.sweeps]]
//! name = "caches"                           # used once
//! program = "/opt/tools/bin/free-caches"    # an absolute path
//! args = ["--all"]                          # plain text: no {workspace} or {place}
//! frees = "/"                               # absolute: the volume it frees space on, and where it starts
//! blocked_by = ["gradle", "node"]           # recipes whose heavy processes stop it; every recipe if left out
//! ```
//!
//! What it removes can be in use by a build anywhere, so a sweep is the most
//! disruptive cleaning there is and runs only when two things hold. Every workspace
//! lanectl knows (the ones a job was run in and the work trees under
//! `cleanup.roots`) must be held for it at once, or none is: a lease, a waiting
//! job or another hold in any one of them, or a directory under a root that
//! could not be read (so that the workspaces are not all known), stops it. And no
//! build may run anywhere on the machine, in a workspace or not, looked at after
//! the hold is taken, once more a fraction of a second later when a process could
//! not be read: a heavy or light process of a recipe `blocked_by` names (every
//! recipe when it names none), a build that the guard leaves alone because of an
//! ancestor (an editor's language server, which has no recipe to be left out by;
//! a light command below one is counted as a light command, by its recipe), and a
//! process whose command could not be read (which is not known not to be a
//! build) stop it. A build daemon does not, because a daemon stays idle for hours
//! and would keep a sweep from ever running, and a keep does not either, because
//! a sweep touches no workspace; a sweep that stops daemons is the one the user
//! wrote. Under a disk alert only the sweeps whose `frees` is on the volume that ran
//! short run, and one whose volume could not be told does not. The report has a
//! line for each sweep (`sweep caches  /opt/tools/bin/free-caches --all: ended with
//! status 0`, or `would run`, or `not run: a build runs on the machine`), and the
//! record keeps how each ended and every reason it did not run but a mode that is
//! off.
//!
//! What a sweep removes can also be written, and then lanectl removes it itself
//! and not a program (use this for a cache that is only to be removed, rather
//! than a shell with `rm`):
//!
//! ```toml
//! [[cleanup.sweeps]]
//! name = "gradle-old"
//! frees = "/home/me/.gradle/caches"           # the entries are relative to it
//! remove = ["8.12/transforms", "build-cache-1"]
//!
//! [[cleanup.sweeps]]
//! name = "go-build"
//! frees = "/home/me/.cache/go-build"
//! empty = true                                # everything directly in `frees`, not `frees` itself
//! ```
//!
//! Exactly one of `program`, `remove` and `empty = true` is written (`args` goes
//! with `program` only). The line for it says `sweep gradle-old  remove
//! 8.12/transforms, build-cache-1: removed 2, 0 absent`, `sweep go-build  empty:
//! removed 14, left 1 (link)`, or in a dry run `would remove ..` / `would empty`;
//! an entry that was refused (`refused 8.12/transforms: 8.12 is a link`) or failed
//! (`failed build-cache-1: permission denied ..`) ends it, and the record keeps it
//! as a `sweep_removed` event.
//!
//! While the sweep runs, a job for any known workspace waits (`status` shows the
//! workspace as held), for at most `cleanup.sweep_budget`, which is half of
//! `cleanup.max_hold` unless written and obeys the same limit as `cleanup.work_budget`.
//! The program starts in the directory `frees` names, with the environment of the
//! process that runs it, in a process group of its own, and is stopped as a tool
//! is: asked to end (SIGTERM) when the budget is over or the cleaning is
//! cancelled, killed `timing.signal_grace` later. Every hold is released
//! afterwards, whatever came of it, and a sweep that fails does not stop the next.
//! `--dry-run` decides each sweep the same way and says which would run, and
//! starts nothing. A sweep is not a tool of a workspace: it is given no directory
//! and no workspace, and it takes no slot of a lane.
//!
//! **Holdings.** What holds disk space is written as a ledger, one
//! `[[holdings]]` entry for each holder, in the user's own settings file only:
//! never in the environment, never in a repository. The `kind` of an entry fixes
//! which other fields it takes, and an entry that carries one its kind does not
//! take, lacks one it needs, has a length of time of zero or a cap whose `high`
//! is not above its `low` is refused naming the key of the field (for example
//! `holdings[1].reclaim_when.idle_for`):
//!
//! | kind | needs | may have | reclaimed by |
//! | --- | --- | --- | --- |
//! | `transcript`, `log` | | `warn_above` | nothing: measured and warned about |
//! | `build_output` | | | the cleanup of workspaces: only accounted for |
//! | `cache` | `sweep`, `reclaim_when` | | its sweep, run once |
//! | `container_store` | `sweep`, `reclaim_when`, `engine`, `volumes` | | its sweep, once for each volume that is not in use |
//! | `work_copy` | `owner` (`"job"` or `"session:NAME"`), `grace` | | `lanectl clean`, which removes the root whole once the owner has ended and the grace has passed (see below) |
//!
//! ```toml
//! [[holdings]]
//! name = "gradle-cache"                     # used once
//! kind = "cache"
//! root = "/Users/me/.gradle/caches"         # absolute; used once
//! sweep = "gradle-caches"                   # a [[cleanup.sweeps]] entry that no other holding names
//! reclaim_when = { above = { high = "15GiB", low = "8GiB" } }   # or { idle_for = 604800 }
//! ```
//!
//! A sweep that a holding names is that holding's and no one else's: it is not
//! run with the sweeps of the cleanup, and a sweep is named by one holding at
//! most. A sweep with `{volume}` in an argument runs only for the volumes of a
//! `container_store`, with the marker replaced by the name of the volume, once for
//! each volume that no container uses (the `engine` is asked); it is refused when
//! no container store names it, also when no `[[holdings]]` is written.
//!
//! `lanectl clean` (and a disk alert's `{ do = "clean" }`) goes through the
//! workspaces, then the holdings that can be reclaimed, then the work copies
//! that can be removed whole (below), then the other sweeps.
//! Whether a holding is reclaimed is decided from what was read of it, and a
//! doubt keeps it: a keep over its root (or inside it), a size or a time that
//! could not be read, every volume in use. A holding that is reclaimed passes
//! the checks of any sweep: the mode, the hold of every workspace, no build
//! running, and the volume of a disk alert. The report has a line `holding NAME:
//! kept: <why>` or `holding NAME: reclaim ...` with the sweeps that ran, and the
//! record says by which path a sweep ran (`sweep_ran`, `sweep_removed`, `sweep_skipped`). A
//! transcript or a log is never reclaimed, and a `clean` never warns about one.
//!
//! **Work copies.** The `root` of a `work_copy` is the copy itself: the one
//! directory that is removed, with everything in it. It is not a directory of
//! copies: a root written as the parent of several copies is removed with all of
//! them, unless another work tree (a `.git` below the root, not its own) is found
//! inside it, which keeps it; a parent of copies that are not git work trees cannot
//! be told from a copy. Its `owner`
//! is `"job"`, the jobs `lanectl run` ran in the root or in a workspace inside
//! it, or `"session:NAME"`. lanectl holds no process of a session (the process a
//! `run` records is lanectl's own, and is gone with the job), so a session is
//! taken to have ended when no job of that name is open, and an owner of either
//! kind ended when its last job did; an owner with no job at all is not known to
//! have ended. That approximation leaves a gap, a session that lives on while it
//! has no job, which the `grace` and the processes inside the copy cover: a copy
//! inside which any process works is kept.
//!
//! `lanectl clean` removes a work copy whole, after the holdings that can be
//! reclaimed and before the other sweeps, only with `cleanup.mode = "on"` (the
//! default, `dry_run`, only says it would), and only when all of these hold,
//! each read now, a doubt keeping the copy: the root is a directory and not a
//! link, is not the root of another holding and does not contain or lie inside
//! one, and does not contain the home of the user or the directory of lanectl's
//! settings or state (nor lie inside the last two); no keep covers it or lies
//! inside it; no other work tree (a directory with its own `.git`) is inside it;
//! no process has its working directory inside it; its owner has ended and the
//! grace has passed since; the whole root could be read (its size is what is
//! reported as removed); and, for a disk alert's cleaning, it is on the volume
//! that ran short. A candidate is then held in the queue, as a workspace is
//! while it is cleaned (a lease, a waiting job or another cleaning refuses the
//! hold, and the copy stays), what changes fast (where the root stands, the
//! keeps, the processes inside, the owner and the grace) is read again under the
//! hold, and the removal is started only if all of it still holds and the hold has
//! `cleanup.work_budget` of time left. The directory is removed with the program
//! lanectl runs as, not with a tool, and only when its path has at least three
//! parts. The owners who worked in it find a note in their inbox, and the removal
//! is recorded as `work_copy_removed` (never a dry run, and not a copy that
//! stayed: the report of `clean` says why each stayed).
//!
//! **The census.** `[census]` (`scan`, `top`, `min_size`, `min_growth`, all
//! written) and `{ do = "census" }` in a `[[health.schedule]]` run, or in a disk
//! alert's `on_alert`, make the daemon walk the disk and read what each holding
//! takes. A directory under no root of the ledger that holds `min_size` or more
//! beyond what the listed directories and the roots in it take is recorded as
//! `disk_unaccounted`, once, and again when it has grown by `min_growth` since it
//! was last recorded. A transcript or a log with `warn_above` is recorded as
//! `holding_warned` when it goes above `high`, and again when it is back to `low`
//! or under; a keep does not silence it, because a keep is a word about what is
//! removed and a warning removes nothing. What could not be told (a directory
//! that could not be read, a root whose size could not be read, a path that could
//! not be placed) is not said to be under no root and not said to be gone; sizes
//! that do not add up are shown as a mismatch. The census only reads: nothing is
//! removed for it. `status` shows the last census.
//!
//! On macOS the census does not enter the places the system protects in the home
//! directory: `Desktop`, `Documents`, `Downloads`, `Pictures`, `Movies`, `Music`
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
//! home directory is not known)". Linux has no such places.
//!
//! ```text
//! lanectl clean --dry-run
//! dry run: nothing was removed; set cleanup.mode = "on" ...   (stderr)
//! /work/project
//!   would remove target (cargo)  1.5 GiB
//! would remove 1 directories, 1.5 GiB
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
//! a cleaning hold, or when anything that decides this could not be read. It is
//! removed with `git worktree remove`, without force, so git's refusal is in the
//! output; the branch is never removed, and files git ignores go with the
//! worktree. The output has one line for each worktree, with the reason in
//! words. The command runs by hand or from a `[[health.schedule]]` entry with
//! `{ do = "worktrees" }`. When an owner had a job in a worktree that is
//! removed, it gets a note (see `inbox`). The first SIGINT, SIGTERM or SIGHUP
//! cancels the run: it finishes the worktree it is removing, releases every
//! hold, starts no other and exits 128 plus the signal number. It exits 0 when
//! it ran, also when nothing was removed or git refused a worktree, and 125 when
//! lanectl itself failed.
//!
//! **`keep`** says that the build output of a directory must stay, so that
//! `clean` never removes it, and **`unkeep`** takes the word back. `DIR` is made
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
//! workspace is kept when a keep names it or a directory that contains it. A
//! keep that names a directory inside it keeps that directory: the rest of the
//! workspace is cleaned around it. Which of two spellings of one place is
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
//! always kept; it is written in the settings file, and a path that is not
//! absolute is refused naming the key. A keep is recorded when it is declared
//! and when it is taken back.
//!
//! ```text
//! lanectl keep /work/main --until 2026-12-01T09:00:00Z
//! kept /work/main  by user, until 2026-12-01T09:00:00Z
//! lanectl clean
//! /work/main
//!   kept: user asked to keep /work/main (until 2026-12-01T09:00:00Z)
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
//! the one of its shell: `--json` `"changed":"path"`). The
//! `PATH` in the definition is the one of the shell that ran `install`, for the
//! commands the daemon starts, and is not compared with the `PATH` of the shell
//! that asks, so it makes no difference of its own; `--json` gives it as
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
//! With `--daemon` it shows the settings the running daemon was started with, in
//! the same form, built again from what the daemon recorded when it started; it
//! needs the settings of this call to be readable, as every command does (a
//! settings file that is refused fails it); it opens the store (an ordinary
//! `config show` does not) and, when there is no
//! record that is the running daemon's, when the daemon did not record its input
//! or when the record cannot be read, says that and why, shows no setting and
//! exits 0. The settings file, its keys and the `LANECTL_*` variables are described in
//! [`infra::config_toml`], and are not repeated here; that includes the keys of
//! `timing` with their defaults and units.
//!
//! ## Output
//!
//! Results go to stdout; warnings and explanations go to stderr, each line
//! starting with `lanectl: `.
//!
//! Text (the default) is short and made to be read by a script:
//!
//! ```text
//! $ lanectl acquire --owner agent-1 --ttl 600 "build"
//! 0192f3a0-6b1c-7d3e-9a41-5c2b8e0f1a77
//!
//! $ lanectl status
//! lane local (local) capacity: build 1
//!   0192f3a0-6b1c-7d3e-9a41-5c2b8e0f1a77  agent-1  build  manual  since 2026-01-05T09:30:00Z, last heartbeat 2026-01-05T09:30:00Z
//! waiting
//!   1. 0192f3a1-0000-7000-8000-000000000001  agent-2  build  priority 5  manual: image build, queued 2026-01-05T09:30:12Z
//!      every slot is held (by agent-1); 0 ahead
//! ```
//!
//! `acquire` prints the lease id and nothing else on stdout. `run` prints
//! nothing of its own. A lease that will be reclaimed is listed under
//! `expiring`, with the reason and "the next command reclaims it". A lease
//! granted above its lane's capacity (a burst) has `burst` after its class, and
//! `"slot":"burst"` in the JSON; one within the capacity has neither.
//!
//! `--json` prints one JSON object on one line instead. Its `"outcome"` field
//! is the name of the result variant, and the other fields depend on it:
//!
//! ```text
//! {"outcome":"granted","lease":"0192f3a0-6b1c-7d3e-9a41-5c2b8e0f1a77"}
//! {"outcome":"busy","ahead":0,"reason":{"kind":"no_free_slot","holders":["agent-1"]}}
//! {"outcome":"ran","child":{"state":"exited","code":7}}
//! {"outcome":"cancelled","reason":{"kind":"timeout"}}
//! {"outcome":"status","lanes":[],"expiring":[],"waiting":[],"cleaning":[],"keeps":[],"daemon":{"state":"never_ran"},"guard":{"mode":"shadow","current":false,"strays":[],"recently_cleared":[],"loads":[]},"health":{"current":false,"watched":[]}}
//! {"outcome":"daemon_already_running","state_dir":"/var/lib/example/lanectl"}
//! {"outcome":"clean","mode":"dry_run","workspaces":[{"workspace":"/work/project","removed":[{"recipe":"cargo","dir":"target","bytes":1610612736}],"kept":[]}],"unreadable":[]}
//! {"outcome":"kept","keep":{"origin":"declared","id":"0192f3a0-6b1c-7d3e-9a41-5c2b8e0f1a78","path":"/work/main","owner":"user","at_micros":1700000000000000,"until_micros":null},"replaced":null}
//! {"outcome":"unkept","path":"/work/main","owner":"user","removed":null,"standing":[{"origin":"settings","path":"/work/main"}]}
//! {"outcome":"service_installed","file":"/srv/u/Library/LaunchAgents/local.lanectl.daemon.plist","before":"nothing"}
//! {"outcome":"service_status","state":"installed","file":"/srv/u/Library/LaunchAgents/local.lanectl.daemon.plist","run":{"state":"running","pid":4242},"definition":"current"}
//! ```
//!
//! Every `outcome`, by command:
//!
//! - `run`: `ran` (with `child`), `not_started` (`failure`, `causes`),
//!   `cancelled` (`reason`, `last`), `unservable` (`position`: no slot can come
//!   by waiting), `waiter_gone` (the place in the line was lost) and
//!   `child_untracked` (the child could not be recorded and was stopped).
//! - `acquire`: `granted`, `busy`, `unservable`, `cancelled` and `waiter_gone`.
//! - `release`: `released`, `already_released`, `already_expired`,
//!   `not_releasable` and `not_found`.
//! - `heartbeat`: `renewed`, `ended` and `not_found`.
//! - `status`, `history`, `log` and `inbox`: the outcome of the same name;
//!   `log --watch-seq` with no event at that place: `no_such_event`.
//! - `wait`: `ended`, `nothing_to_wait_for`, `unknown`, and `stopped` (`reason`,
//!   `live`: the wait ended by time or signal while jobs were still live).
//! - `daemon`: `daemon_finished`, `daemon_abandoned` (a cleaning was given up)
//!   and `daemon_already_running`.
//! - `clean` and `worktrees`: the outcome of the same name.
//! - `keep` and `unkeep`: `kept` and `unkept`.
//! - `config show`: `config`, and with `--daemon` also `config_unavailable`.
//! - `service`: `service_install_plan`, `service_installed`,
//!   `service_uninstall_plan`, `service_uninstalled`, `service_not_installed` and
//!   `service_status`.
//!
//! The `service` objects: `service install` gives `service_installed` with the
//! `file` and what the file held `before` (`nothing`, `same` or `different`), or
//! with `--print` `service_install_plan`; `service uninstall` gives
//! `service_uninstalled` with the `file`, `service_not_installed` (also with
//! `--print`: with nothing installed the plan has no step and says so, as the
//! real run does), or `service_uninstall_plan`. A plan has `steps`, each with a
//! `step` of `create_dir`, `write_file` (with `path` and `content`),
//! `remove_file` or `run` (with `program`, `arguments` and `absent`: the ends of
//! the command that mean the thing it acts on was not there, each an `exit` and
//! the `stderr_contains` that must go with it, or null; any other end but exit
//! status 0 is a failure that stops the plan).
//! `service_status` has a `state` of `not_installed` or `installed`; the
//! latter also has the `file`, a `run` object whose `state` is `running` (with
//! `pid`), `not_running` (with `last_exit`, null or `{"kind":"code","code":..}`
//! or `{"kind":"signal","signal":..}`), `unknown` (the answer was not
//! understood) or `manager_failed` (the manager's command ran and failed, with
//! its `program`, `arguments`, `exit` and `stderr`), and `definition`,
//! `current` or `differs`, with `differs` (the same word, a list of `{"kind":
//! "program", "installed", "now"}`, `{"kind":"environment", "name",
//! "installed", "now"}` (null for a variable that one side does not give) and
//! `{"kind":"other"}`, left out unless it differs) and `installed_path` (the
//! `PATH` of the definition, left out when it gives none or could not be read
//! back); `service_installed` has the same `differs` for the definition it
//! replaced. The `daemon` object of `status`, while the daemon runs, has
//! `program` (`version`, `path`, `match`: `same`, `replaced`, `gone` or
//! `unknown`, and `caller`: `same_file` or `another`; left out when the daemon
//! left no record) and `settings`: `from` is `daemon` (with `rebuilt_by`,
//! `defaults_may_differ` and `differs`, a list of `{"key", "daemon", "here"}`
//! with the values as `config show --json` gives them, null for a side that has
//! none, and `daemon_text` and `here_text`, each value as `config show` writes
//! it, left out for a side that has none) or `this_call` (with `why`: `no_record`, `withheld` with `reason`
//! `not_owner` or `could_not_tighten`, or `unreadable` with `error`, the error
//! and its causes). `config show --daemon --json` gives the same `config`
//! object, or `{"outcome":"config_unavailable","why":..}` with the same
//! `reason` or `error`.
//!
//! The `clean` object has the `mode` the run went by (`off`, `dry_run` or `on`;
//! with `dry_run`, `removed` lists what would be removed), one entry in
//! `workspaces` for each workspace lanectl knows that has something to say (a
//! work tree under a root with no job and nothing to clean has none), and the
//! `unreadable` directories under the roots, as paths (none when every root was
//! read): the directories in `removed` with their `recipe`, `dir` and `bytes`
//! (and, for one beside a marker below the workspace, its `place`, a path from
//! the workspace; the workspace itself has none), and what was left alone in
//! `kept`, each item with a `kind` (`workspace` with a `reason`, `in_use` with a
//! `why`, `own_process_unreadable`, `directory` with its `recipe`, `place` when
//! it has one, `dir` and `why` (`holds_boundary` for an output directory that
//! holds a keep or another workspace), `failed`, `tool_would_reach` (a tool
//! was not run for its `place`, when it has one, because a boundary is in it) or
//! `stopped` with a `cause`, `budget` or `cancelled`). A workspace that ran or
//! would run tools has `tools`, each with its `program`, `args`, `place` when it
//! has one, the `recipe` whose tool it is (none for a target rule), and either
//! `would_run: true` (a dry run) or an `end`: `exited` with its `code`,
//! `signaled` with its `signal`, `stopped` with its `cause`, `not_started`
//! with its `failure` (`not_found`, `not_executable` or `other`) or
//! `end_unknown`. When the settings name sweeps, the object has `sweeps`, one
//! entry for each with its `name`, its `action` (`kind`: `program` with its
//! `program` and `args`, `remove` with its `entries`, or `empty`; a program sweep
//! also keeps `program` and `args` at the top of the entry, which a future
//! version will drop in favour of `action`), and what came of it:
//! the same `end` fields as a tool's, for one that removes itself an `end` of
//! `removed` (with `removed`, `absent`, `left`, the `count` of names left and
//! the `first` of them with their `why`, and `kept_mounts`), `unlisted` (with the
//! `refusal`), `refused` (with the `entry`, the `refusal` and `removed`), `failed`
//! (with the `entry`, the `failure` and `removed`) or `stopped` (with the `cause`:
//! `budget`, `cancelled` or `no_room`, and `removed`), `would_run: true` (a dry run), or
//! `skipped`, an object whose `why` says why it did not run and that carries
//! only what that reason has: `in_use` (with `in_use`: `leased`, `waiting` or
//! `already_held`, what in the queue uses a workspace), `builds_running` (with
//! `builds`, how many builds run), `stopped` (with `cause`, `budget` or
//! `cancelled`, for a budget that was over or a cancel raised before the
//! program was started), `builds_unknown` (with `unsure`, the reasons it could
//! not be told whether a build runs, at most eight, by process id, and `more`,
//! how many more there were; each reason has a `why`: `command`, a process whose
//! command could not be read, with its `pid`, its `started_at_micros` and
//! `name`, the name the process table gives it, or `null`, which is shown and
//! never decides anything, or `listing`, that the processes could not be
//! listed), `unplaced` (a sweep that removes, with `place`: its `problem`,
//! `missing`, `not_plain_dir`, `overlaps` (with `with`: `holding`, `home`,
//! `config` or `state`, and the `holding` for the first) or `unknown`), or one of
//! `mode_off`, `discovery_incomplete`, `other_volume`,
//! `volume_unknown` and `own_process_unreadable` (no other field). When the
//! ledger has a cache or a container store, the object has `holdings`, before
//! `sweeps`, one entry for each with its `holding` name and a `decision`, `keep`
//! (with a `why` that carries only what its reason has: `kept`, `keep_inside`,
//! `keep_unknown`, `not_read` and `unreadable` with the `fact` that was not
//! read, `busy` with the volumes `in_use`, `recently_written`, `nothing_written`
//! or `under_cap`) or `reclaim` (with the `sweep` and, for a container store, the
//! `volumes` that run and the ones `held_back`), and `sweeps`, what came of each
//! sweep run for it, as above. When the ledger has a work copy, the object has
//! `work_copies` after `holdings`, one entry for each with its `holding` name and
//! a `plan`: `candidate` (with its `root` and its `size_bytes`, and an `outcome`
//! whose `result` is `removed` with the `unplaced` processes that could not be
//! placed, `would_remove`, `refused` with the `in_use` that stopped the hold,
//! `replanned` with `stays`, the reason that kept it under the hold,
//! `own_process_unreadable`, `store_unread`, or `failed` with the `error` in
//! words) or `keep` (with `stays`, an object whose `why` says why it stays and
//! carries only what that reason has: `missing`, `not_plain_dir`, `overlaps`
//! with `with`, `holding` (and the `holding` name) or `home`, `config` or `state`,
//! `place_unknown`, `kept`, `keep_inside`, `keep_unknown`, `other_volume`,
//! `volume_unknown`, `unreadable`, `inner_work_tree` with `inner` and its
//! `count` for `some`, `processes_inside` with the `count`, `inside_unknown`
//! with its `doubt`, `holder_active`, `holder_unknown`, `holder_unread`,
//! `in_grace` with `ended_micros` and `until_micros`, `key_unread`, `not_held`,
//! `root_moved` and `no_room`). `status --json` has `health.census` when a census
//! has run: `at_micros`, `unaccounted` (`dir`, `residual_bytes`), `warned`
//! (`holding`, `since_micros`) and, when there are any, `stale`, `incomplete`,
//! `withheld` (`dir` and `why`: `protected`, `short_of_protected` or
//! `home_unknown`) and `mismatch`. The object has `cancelled: true` when a
//! signal cancelled the cleaning, and no such field otherwise. The `reason` of a
//! `workspace` item is one of `mode_off`, `declared`, `keep_unknown`,
//! `activity_unknown` (a directory, or the time of the output, could not be
//! read), `not_tracked` (no job is known and the time of the output is not
//! trusted), `recently_used`, `other_volume`, `volume_unknown`, `busy` and
//! `busy_unknown`. A `workspace` item whose `reason` is `declared` also has `keep`,
//! the keep that stood for it; one whose `reason` is `keep_unknown` has `keep`
//! too, the keep whose path could not be read, so whether a keep covers the
//! workspace could not be told. No other `reason` has a `keep`. A keep, wherever
//! it is shown, has an `origin`:
//! `declared` with its `id`, `path`, `owner`, `at_micros` and `until_micros`
//! (null when it does not end), or `settings` with its `path` only (a keep a
//! `reason` names that is not among the ones the workspace was judged against,
//! which `clean` does not produce, has the `origin` `unlisted` with its `id`). The
//! `keep` object has the `keep` declared and the `replaced` one of the same
//! owner and path (or null); the `unkept` object has the `path` and `owner`,
//! the declaration `removed` (null when there was none) and the keeps still
//! `standing` on the path. The `keeps` array of `status` has the keeps in force.
//! The `cleaning` array of `status` has the holds: each with its
//! `workspace`, the workspaces that `overlapping` it, its `holder`, the `pid`,
//! and `began_at_micros` and `until_micros`. A job waiting for a held workspace
//! has the reason `workspace_being_cleaned`.
//!
//! The `daemon` object of `status` has a `state` of `never_ran`, `running`,
//! `not_running` or `unknown`; the last three also carry `pid`,
//! `started_at_micros` and `beat_at_micros`. Its `guard` object has the `mode`
//! (`off`, `shadow` or `enforce`), `current` (`false` when the daemon is not
//! running, so the `strays` are from its last round), the flagged builds in
//! `strays` (none when the mode is `off`), the last ended ones in
//! `recently_cleared` (newest first, each with an `end`: why it ended, one of
//! `covered_later`, `no_longer_judged`, `exited_itself`, `guard_off`,
//! `stopped_graceful`, `stopped_forced` and `gone_while_stopping`) and, in
//! `loads`, the counts of each lease that has any. A
//! build there has its `pid`, `program`, `args`, `recipe`,
//! `outside_since_micros` and its place (`place`, and `cwd` and `workspace` when
//! there are any, as described with the guard); one that is flagged has `flagged_at_micros`, and one
//! that is being asked to stop, or that could not be, has a `stopping` object
//! with its `state` (`pending` until the request is recorded, then `asked`, or
//! `refused` for a build that may not be asked), its `kind` (`graceful` or
//! `forced`), `asked_at_micros` once asked, `refused_at_micros` when refused
//! and `not_stopping: true` when it was killed and a later round has seen it
//! there. Its
//! `health` object has `current` (`false` when the daemon is not running, so
//! the states are from its last round) and `watched`, one entry for each
//! resource with a rule: its `kind` (`disk`, `memory`, `swap` or `processes`),
//! its `name` for a disk that was added (`disk:data`) and for a group of
//! processes (`processes:java`), left out otherwise, the `path` for a disk, its
//! `state` (`not_read` until a read of it has worked, `ok`,
//! `pending` for a shortage not yet reported, or `alerting`), `since_micros`
//! for `pending` and `alerting` only, `level` (`critical`) for those two when
//! the shortage is at a level after the first, and a `probe` whose `state` is `readable`
//! or `failing` (with `since_micros`). When a reaction of an alert waits,
//! `health` also has `waiting`, one entry for each: its `resource`, what it
//! does (`do` is `command` with its `argv`, or `clean`), the kind of reason that
//! keeps it (`why`: `too_soon`, `leases`, `waiting`, `cleaning`,
//! `builds_running` or `builds_unknown`) and `since_micros`; the list is left
//! out when none waits. When the settings write schedules, `health` has
//! `schedules`, one entry for each: its `name` and its `state`: `not_seen`,
//! `scheduled` (with `next_micros`) or `due` (with `since_micros`, and `why` and
//! `why_since_micros` when it waits). In `config show --json` an `on_alert`
//! entry has `when` (`quiet`) and `min_interval` and `timeout` (seconds) only
//! when it has those, and `health.schedule` lists each schedule with its
//! `name`, `every` (seconds) or `at` (the time of day and its offset; exactly
//! one of the two), `when` (only when `quiet`), `timeout` and `run`.
//!
//! For `run`, the JSON follows the command's own output as the last line.
//! Times in it are microseconds since the Unix epoch, in fields ending in
//! `_micros`. A failure of lanectl itself is never JSON: it is a line on
//! stderr.
//!
//! ## Exit codes
//!
//! | code | meaning |
//! |---|---|
//! | 0 | `run`: the command exited 0. `acquire`: a slot was granted. `release`: released or already released. `heartbeat`: renewed. `daemon`: it ended on a signal (also when it gave up a cleaning), or another daemon already runs for the state directory. `clean`: it ran, whatever it removed or kept (a tool that failed included). `worktrees`: it ran, whatever it removed or kept (a worktree git refused included). `keep`: the keep was declared (also one that replaced the owner's own). `unkeep`: the owner's keep was removed, or there was none to remove. `service install`: installed and started, or the plan was printed. `service uninstall`: removed, nothing was installed, or the plan was printed. `service status`: it said whether the service is installed and running, whatever the answer. `status`, `history`, `log`, `inbox` (also with no note), `config show`, `--help`, `--version`. `wait`: it watched the jobs and every one has ended, whatever its own result |
//! | 1 | `release`: the lease had expired, is a command's lease, or does not exist. `heartbeat`: the lease is over or does not exist. `wait`: no job was ever asked for under that name, or there is no such id. `log --watch-seq`: no event of the daemon is at that place |
//! | 2 | `acquire` without `--wait`: no slot is free now. `wait`: there was nothing to watch, because the job had ended already (its line is printed) |
//! | 3 | `run`, and `acquire` with or without `--wait`: no slot can come by waiting, because no lane runs the class; nothing was run or held. A command run by `run` may also exit 3 itself, as with 124 and 125; stderr tells them apart |
//! | 124 | the wait for a slot, or for jobs to end, ran out of time (`--wait-timeout`) |
//! | 125 | lanectl itself failed (settings, store, the place for its files, a usage error, the service manager that is not there or whose command failed), the wait was removed from the line, or a child that could not be recorded was stopped |
//! | 126 | `run`: the command was found but cannot be executed |
//! | 127 | `run`: the command was not found |
//! | 128+n | ended by signal n: the command, or lanectl while it waited; `clean` and `worktrees`, cancelled by the signal (the directory or worktree being removed was finished first) |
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
//! The daemon records the text of the settings file and the `LANECTL_*`
//! variables it started with in the store, which may hold a token written in a
//! command of a rule or in a variable, so the store is for its owner alone. The
//! state directory lanectl makes (and any parent of it that was not there) is
//! made with the mode 0700 and the database with 0600, by every command, and
//! SQLite makes the files of its log with the mode of the database. A state
//! directory or store that was there is not changed by `status`, `run` or any
//! other command; `lanectl daemon` makes the ones that are the user's, and that
//! others can read, private before it records anything, and says so in its log. A
//! daemon whose directory or store belongs to another user, or could not be made
//! private, still runs, records nothing of its settings (`status` says so and
//! shows the settings of its own call), and writes nothing of them into a place
//! others can read. A user who relied on others reading the store can no longer
//! do so once a daemon has started in it.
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
//! file. It deletes only a directory that a recipe's `artifacts` names, by one
//! name (no separator, not `.` or `..`) directly in a workspace, or in a
//! directory below it where the recipe's marker file stands (a path of names
//! with no `..`, reached through real directories only), and only when the file
//! the recipe names stands beside it, the directory is a real directory (never a
//! link, never a mount point of another volume), holds no keep and no work
//! tree of its own (no directory at or below it that holds a `.git`, whether or
//! not lanectl knows it), and, if the recipe asks, holds a valid `CACHEDIR.TAG`
//! (one that could not be read is not taken for a valid one). The check
//! is made again at the moment of removing, and a link inside the directory is
//! unlinked and never entered. A file in a workspace or a repository cannot add
//! a rule or widen a name, because the rules are read from the user's own file
//! and nowhere else, and cleaning is a dry run until the user writes
//! `cleanup.mode = "on"`. The workspaces it looks at are the ones lanectl has
//! run a job in, and the git work trees (a directory that holds a `.git`) under
//! the directories the user's own settings file names in `cleanup.roots`, which
//! is empty unless the user writes it, and which no repository, environment
//! variable or command line argument can set. The walk of a root follows no
//! link and does not leave the root, and a work tree is found only by a `.git`
//! entry: a recipe's marker file alone does not make a workspace. Whoever can
//! write under a root can make a directory in it a work tree, and so a target of
//! the cleaning, but only of what a recipe names as output. The same `.git`
//! entry protects: a directory that holds one inside a workspace is a work tree
//! of its own, whether or not lanectl knows it, and the cleaning of the outer
//! workspace never searches in it and never removes its output; that is
//! cleaned only as a workspace of its own, when a job was run in it or it lies
//! under a root. Source files, `node_modules` and the workspace itself
//! are never looked at for removal. A keep can only hold a cleaning back, never
//! widen it: it comes from the user's own settings file (`cleanup.keep`) or from
//! `lanectl keep`, which writes the user's own store, and a keep that cannot be
//! read keeps the workspace. Resolving a keep's path reads the file system for
//! the path named (and its parents), never a workspace's contents. What a
//! workspace's own jobs and processes say is read as before; the time of the
//! output, which a person or an editor writing there changes, only ever keeps a
//! workspace (a recently written output is a use), and it is read only for a
//! recipe the user's own file trusts or the built-in Cargo recipe.
//!
//! A tool is the one thing `clean` runs that it did not itself decide the
//! effect of. What is run, and only that, comes from the user's own settings
//! file: a program is an absolute path written in a recipe's `clean.tool` or in a
//! `[[cleanup.targets]]` entry there, and nothing in a repository can name one,
//! add an argument or change a scope (a name that `PATH` would resolve and a
//! relative path are refused when the settings are read). `LANECTL_CONFIG` chooses which
//! file is the settings file, so whoever sets it for lanectl chooses the tools
//! too. lanectl gives a tool only a workspace or a place it
//! decided may be cleaned and that holds no boundary, runs it under the hold of
//! the workspace and as the user lanectl runs as, with the environment of the
//! process that runs it and no argument but the ones written, and stops it with
//! the budget or a cancel; it does not look at what the tool prints, or checks
//! that the tool leaves what is outside the directory it was given alone: that
//! is the tool's promise. Whoever can write the user's settings file can run a
//! program as the user, as they could without lanectl.
//!
//! A sweep is the same kind of thing, and a more disruptive one, because what it
//! removes belongs to no workspace and lanectl gives it nothing. Its program is an
//! absolute path written in a `[[cleanup.sweeps]]` entry of the user's own
//! settings file, and nothing in a repository can name one or change its
//! arguments (a name that `PATH` would resolve and a relative path are refused
//! when the settings are read, as
//! for a tool; so is a marker of a tool's scope in its arguments, and a
//! `blocked_by` that names no recipe, which a typo would otherwise leave
//! unblocked). lanectl decides when it runs (only when no build runs anywhere and
//! every known workspace is held, see Limitations for what that cannot see), runs it
//! as the user lanectl runs as, with the environment of the process that runs it and
//! no argument but the ones written, and stops it with its budget or a cancel;
//! what it removes, and whether it stops build daemons, is its own and is not
//! checked.
//!
//! A sweep that only removes (`remove` or `empty`, in place of `program`) is not
//! a program, and lanectl does the removing itself, so what it removes is
//! checked and not promised. It is run under the same conditions and a stored
//! hold only (never in a dry run), and only where `frees` stands as a plain
//! directory (not a link) that overlaps no holding's root and none of the
//! home, settings or state directory. Each entry is a relative path of plain
//! names (no `..`, no absolute path, no marker), walked from `frees` by file
//! descriptor without following a link, so a link on the way, an entry outside
//! `frees` or on another volume is refused, and a mount inside what is removed is
//! left. It does not change the permissions of a read-only directory to remove it:
//! that entry fails. It is stopped between two entries by the budget, a cancel or
//! a hold that has too little time left. It runs as the user lanectl runs as, and
//! whoever can write the user's settings file can name what it removes, as they
//! could with a program.
//!
//! # Compatibility
//!
//! Before 1.0, a minor version may change the command line, the configuration
//! and the stored state. The store of this version has two tables
//! (`inbox`, `push_cursor`) that an older lanectl does not know: once this
//! version has opened a state directory, an older lanectl cannot open its store
//! (its schema is newer than the program), so the two versions cannot share one.
//!
//! # Limitations
//!
//! - A slot above a capacity (a burst) counts every job alike: a heavy build
//!   and a light one take one slot each. What keeps the machine from too many
//!   is the burst itself, one such slot each `timing.burst_settle`, and the
//!   memory and swap rules of the health check, which must both be written for
//!   any such slot to be given. Whether a reading is recent is judged with the
//!   `timing.daemon_tick` of the command that asks, so a daemon started with a
//!   longer tick can leave its readings looking old, and then no such slot is
//!   given.
//! - lanectl never creates a worktree. `lanectl worktrees` removes the git
//!   worktrees of the projects written in the settings, when they meet the
//!   project's terms and none of the conditions that keep a worktree; every other
//!   worktree is left alone, and `clean` removes only build output.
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
//!   platform starts it and restarts it. A daemon that was killed leaves its last
//!   record in the store, and `status` shows it as not running.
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
//!   disk, a cleaning (see `clean`). It stops no build and removes no file of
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
//!   the loop that runs the reactions, so every alert that comes meanwhile
//!   waits for it, whatever its terms (`when = "quiet"` and `min_interval` are
//!   asked when the order runs, not before); only an order of a critical alert
//!   stops it, and only when it is a schedule's or a warning's. With a
//!   `timeout` it holds the loop for at most that long and `timing.signal_grace`.
//!   A schedule that runs also holds it, and a critical alert's order stops
//!   it, so a schedule's `timeout` does not decide how late a critical alert
//!   is. A waiting order is kept in memory only: a stop of the daemon records
//!   each as skipped (`shutting_down`).
//! - A time limit does not end a cleaning that is in the middle of a removal:
//!   the limit cancels the cleaning, which stops between two directories and in
//!   the budget of a tool, but a removal that has started runs until it
//!   returns, and the loop is held until then (only the stop of the daemon
//!   gives it up). A clock set back makes a schedule wait until the time has
//!   passed the start of its last run plus `every` again (or the next `at`
//!   after it); a large step back stops it for as long.
//! - `[health.env]` reaches the commands of `on_alert` and of the schedules and
//!   nothing else: not the tools a `{ do = "clean" }` runs, which start in the daemon's own
//!   environment, and not the recipes' commands. Whether a build runs anywhere
//!   is read from the process table of the user the daemon runs as, so a build
//!   of another user is not seen by `when = "quiet"`.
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
//!   judge it, and a cleaning and a sweep still count it, as they count a
//!   build. A value that happens to be the word of a heavy command (`cargo
//!   --foo build check`) can still be taken for the subcommand and be heavy
//!   when it is not; `value_flags` is how that is kept small. A cargo command
//!   that was heavy before the subcommand decided (it had one of the words
//!   anywhere, as `cargo fmt -p test` has `test`) is heavy or light now, so what a
//!   cleaning sees does not shrink; a command that was not heavy before is as it
//!   was. Cargo's own aliases `b`, `t`, `r` and `c` are in the lists; an alias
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
//! - A build below the process that holds a workspace for a cleaning is
//!   covered, and the cover is the same ancestry that a lease's holder gives:
//!   whatever the build's directory, owner or exemption say, and however many
//!   there are. What is covered is every process below the holder, not only the
//!   cleaning tools that lanectl starts. When the daemon is the holder, which it
//!   is for a cleaning that a disk alert starts, every process the daemon
//!   starts is covered while the hold lasts; the daemon starts only the
//!   commands of an alert's reactions and cleaning tools, one at a time, so
//!   that is all that can be below it. A build that a cleaning's tool leaves
//!   running is covered until the hold ends, at the latest at `cleanup.max_hold`,
//!   and is judged like any other afterwards. A build below a cleaning belongs
//!   to no lease: it is in no lease's count, so a tool that starts builds is not
//!   seen by `status`.
//! - A process's start time is read to the second. If the same process id is
//!   reused within the same second, the new process cannot be told from the old
//!   one.
//! - Cleaning holds a workspace in the queue, which stops only what goes
//!   through lanectl: a process that does not (a build started without
//!   `lanectl run`, an editor) can still enter a held workspace. lanectl looks
//!   for such processes before it takes the hold and once more right after it,
//!   not while the removal runs, and processes of other users are not looked at
//!   at all, so one of theirs that writes in a workspace is not counted. A look
//!   that could not tell whether a build runs in a workspace is made again, twice,
//!   a fraction of a second apart, so a process caught between `fork` and `exec`
//!   does not keep it. On a machine where some of the user's processes always have
//!   a command or a working directory that cannot be read, a cleaning keeps every
//!   workspace with the reason that it could not tell whether a build runs there.
//! - The owner of `keep` and `unkeep` is a name the caller gives (`user` by
//!   default), not proof of who the caller is, and any owner may take back
//!   another's keep by naming it with `--owner`.
//! - The work trees `clean` finds under `cleanup.roots` are the git work trees
//!   (a directory that directly holds a `.git`): a directory that is not under
//!   version control is not a workspace unless a job was run in it, and one
//!   deeper than the depth limit of the walk, or on another volume than its
//!   root, is not found. A work tree made after the walk of a run, which is made
//!   once at the start, is not known until the next run. Looking for the places
//!   of a workspace, and for work trees, reads the directory tree of each, down
//!   to a depth limit, at every run and for every workspace, before it is known
//!   whether the workspace is idle; a disk alert with many work trees under a
//!   root does that for all of them.
//! - What `clean` reads of a workspace it was not told about cannot be
//!   complete. A writer whose working directory is outside the workspace
//!   (`cargo --manifest-path`, an editor) is not seen as a process in it, and a
//!   build started outside lanectl is not made to wait by a hold; they are
//!   guarded only by the time the output was last written (while it is trusted
//!   and within `cleanup.idle_after`) and by a keep. The time of the output
//!   shows only that something wrote there: a use that only reads it is not
//!   seen, and one that writes below the depth the reader looks at, or into
//!   another `target` directory, is not seen either; only the Cargo output was
//!   measured, and the Gradle and .NET recipes are not trusted. A workspace that
//!   has a job recorded and a recipe that is not trusted is judged by its last
//!   job alone, as before. A work tree nested in another (a directory that holds
//!   its own `.git`: a linked work tree, a submodule, a nested clone) is a
//!   boundary for the outer one whether or not lanectl knows it, so the outer
//!   workspace's own output is cleaned and what is in the nested one is left to
//!   it: it is cleaned only as a workspace of its own, when a job was run in it
//!   or it lies under a root, and a nested work tree no job was run in, outside
//!   every root, is never cleaned. An output directory with a `.git` anywhere
//!   below it is kept whole (`holds_boundary`), and telling that reads the
//!   directories of the output. A keep deep in a workspace hides only what is
//!   inside the kept directory from the search for places.
//! - A marker is a regular file. A link by the name of a marker (a `Cargo.toml`
//!   that leads to a file elsewhere, or dangles) is not followed and is not a
//!   marker, so a workspace whose manifest is a link has no place there and its
//!   output is not removed.
//! - A directory that could not be read under a root is not searched for work
//!   trees, and is listed in the report; so is one that could be read only in
//!   part. A work tree in or below it is not found through the root, though a
//!   job recorded in it still makes it a workspace. A directory named like an
//!   output directory (`build`, `bin`, `target`) is walked into above every work
//!   tree, so `<root>/build/project` is found, and not below one.
//! - A tool's own lookups (a program it runs by name, a library it loads) use
//!   the environment of the process that runs it, and for the daemon that is
//!   the `PATH` the service was installed with, which is not the one of a
//!   shell: another program may be found, or none. The program lanectl starts is
//!   a path and does not depend on it; a tool that fails for this reason ends
//!   with its status and is in the report and the record.
//! - A sweep is told that no build runs by the processes the table lists at the
//!   moment of the look, after the hold. A build that starts after it, while the
//!   sweep runs, is not stopped by the sweep and is made to wait only if it goes
//!   through lanectl in a workspace lanectl knows: one in a workspace lanectl does
//!   not know (no job was run in it and it is under no root), or started without
//!   `lanectl run`, is not made to wait, and neither is one for a workspace
//!   first used after the hold was taken, which is not in it. What the sweep
//!   removes can also be in
//!   use by a process that is not a heavy process of any recipe (an editor, a
//!   build daemon, a language server that is not below another build): the table
//!   cannot tell a cache that is in use from one that is not, so a daemon is not
//!   counted, and such a process is not seen. Whether the sweep stops daemons is
//!   what the user wrote it to do. The processes of other users are not looked at.
//!   A directory under a root that could not be read, and a process that could
//!   not be read, keep a sweep from running rather than being taken for
//!   nothing; on a machine where some of the user's processes always have a command
//!   that cannot be read, no sweep runs.
//! - A sweep's own lookups (a program it runs by name, a library it loads) use
//!   the environment of the process that runs it, which for the daemon is the
//!   `PATH` the service was installed with, as for a tool: another program may
//!   be found, or none. The program lanectl starts is a path and does not depend
//!   on it. A sweep that is still running when the daemon gives up the cleaning
//!   (one that does not close within `timing.signal_grace` of its stop) has its
//!   process group killed, as a tool has, and the holds it took end by themselves
//!   when their holder is gone or at `cleanup.max_hold`.
//! - A tool given the root place of a repository that has work trees nested in
//!   it (a `<repo>/trees/<name>`, a submodule) is never run there, because the
//!   root holds those boundaries (`no tool was run for .: ..`, at every run).
//!   To clean the output at the root of such a repository, use directory rules.
//!   A keep, or another workspace lanectl knows, anywhere below the place holds
//!   it (compared by path, also inside an output directory or `node_modules`);
//!   a nested work tree lanectl does not know (a `.git`) is looked for in the
//!   source of the place only: not inside `.git`, `node_modules` or the output
//!   directories of the recipes found, and not deeper below the place than the
//!   search for places goes below a workspace, so one deeper than that is not
//!   seen and the tool may reach it.
//! - A cleaning that is dropped, which the daemon does when one does not close
//!   within `timing.signal_grace` after its stop, kills (SIGKILL) the process
//!   group of the tool it was running, whether or not the tool ignored the
//!   request to end that the stop's cancel made of it, so that no tool goes on
//!   removing once the hold is gone. The kill is one system call that is not
//!   waited for: the group is gone a moment after, and a process stuck in the
//!   kernel ends when the kernel lets it. Only the first signal that
//!   `lanectl clean` receives is acted on; the ones after it are kept and
//!   nothing more while the cleaning closes, so a removal that hangs is ended
//!   only by a signal lanectl does not catch.
//! - A hold lasts at most `cleanup.max_hold`, whether or not its holder is
//!   alive. A removal that takes longer loses its hold part way, and a job for
//!   that workspace can then start while the rest is still being removed. A
//!   hold covers the workspace keys of its group and nothing else, each
//!   compared exactly: the workspace and the known workspaces that overlap it
//!   when the group is built, which is just before that workspace is looked at.
//!   A job for a path inside the held workspace that was never seen as a
//!   workspace before the hold has another key, so it is not made to wait; one
//!   that is first used after the hold is taken is not covered either. A cleaning that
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
//! - The census lists directories to a fixed depth below the scan roots, and
//!   the time of the last write below a root is looked at to a fixed depth too:
//!   what lies deeper counts in the size of the directory that holds it, and a
//!   write deeper is not seen. A size is what the blocks of a tree take, links
//!   not followed, so a file with several hard links in one tree counts once and a
//!   mount point inside a tree counts what the mount holds.
//! - A place the system protects is told by its name below the home directory,
//!   as `HOME` gives it, without regard to the case of the letters. What is in a
//!   protected place is not in any size the census lists, but the root of a
//!   holding that lies in one is still measured, as before, since the ledger
//!   asks for it.
//! - Which volumes of a container store are in use is what `ps --filter
//!   volume=NAME` of the engine says about the containers that run. A stopped
//!   container that holds a volume is not asked about: the program of the sweep
//!   (`volume rm`) refuses it. An engine that is not there, or does not answer in
//!   time, keeps the holding.
//! - A holding is reclaimed only by `lanectl clean` and a disk alert's
//!   `{ do = "clean" }`: nothing reclaims it at the moment a warning enters, and
//!   a `build_output` holding is only accounted for. A `work_copy` is removed
//!   whole by the same command, once its owner has ended: a session is taken to
//!   have ended when no job of its name is open, which is an approximation, and a
//!   directory that is a parent of copies and not a copy is removed with them
//!   unless another work tree is inside it.
#![warn(missing_docs)]

pub use lanectl_core::*;
