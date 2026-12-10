# lanectl

Build/Test lane manager for local coding agents

## Use

Install the command from a checkout, and start the daemon, which keeps the
slots, as a service of your user (see [Run it always](#run-it-always)):

```sh
cargo install --path crates/lanectl --locked
lanectl service install
```

Every command but `config` and `service` asks the daemon; with no daemon
running they stop with exit 125 and say how to start one. `clean` and
`worktrees` run in the daemon with its settings: after an edit to
`config.toml`, run `lanectl service install` to start it again.

Put `lanectl run --` in front of a heavy build or test command. It waits for a
slot, runs the command and gives the slot back; the output and the exit code
are the command's own.

```sh
lanectl run -- cargo test --workspace
lanectl status          # who holds a slot, who waits and why
lanectl history         # the jobs, how long each waited and ran, how it ended
lanectl log             # the events of jobs and of the daemon, oldest first
```

One build runs at a time by default. No settings file is needed.

A long job can run in the background. Give it no limit on the wait for its
slot, and learn its end from the shell, which has its exit code:

```sh
lanectl run --wait-timeout none -- cargo test --workspace &
wait $!
```

A command that hangs does not keep its slot for ever. A run holds its slot for
at most an hour in the classes `build` and `rust` (no limit for `server` and
for classes the settings do not name); at the limit the command is sent
SIGTERM, then SIGKILL, the slot is given back and `run` exits with 123. Set the
limit per class, or per run:

```toml
[max_hold]
rust = 1800          # seconds; "none" for no limit
```

```sh
lanectl run --max-hold none -- ./serve-docs
```

A lane counts its slots per class, so kinds of work can have limits of their
own. To let unit tests run beside each other and run end-to-end tests or
checks of the real program one at a time, give the lane a second class and
name it on the commands of that kind:

```toml
# $HOME/.config/lanectl/config.toml
[lanes.local]
capacity = { build = 2, e2e = 1 }
```

```sh
lanectl run -- cargo test --lib                    # the class the recipes give (build)
lanectl run --class e2e -- cargo test --test e2e   # one at a time, apart from builds
```

Each class has its own limit; there is no limit on the sum of them. The recipes
cannot tell an end-to-end test from another test, so `--class` (on `run` or
`acquire`) is what puts a command in that class. A class the lane does not
list is refused at once with exit 3. `lanectl config show --origin` shows
`lanes.local.capacity.e2e` once the file has it.

A class can also have a burst, next to its capacity: `burst = { build = 3 }`
under `[lanes.local]`. When every slot within the capacity is held, one more
job may start, up to the burst, but only while the daemon's health check finds
the OS memory pressure normal, readable and read recently, and only one such
job each `timing.burst_settle` (60 s by default). The pressure is the level the
OS itself gives (`kern.memorystatus_vm_pressure_level` on macOS, PSI
`/proc/pressure/memory` on Linux), not an amount: the memory available and the
swap in use are capacity and do not decide a burst. A lane with a burst has the
pressure watched even when `[health.pressure]` is not written (hold 60 s, no
command); write the table to change the hold or to run a command on an alert:

```toml
[health.pressure]                 # warning while the pressure is elevated
hold = 60
on_alert = [{ do = "command", argv = ["/opt/tools/bin/notify", "pressure"] }]

[health.pressure.critical]        # optional: while the pressure is critical
hold = 10
```

When the pressure is elevated, critical or not known, or the last such job
started less than `timing.burst_settle` ago, jobs wait at the capacity and
`status` says which of these it is. A running job is never stopped for this. A burst below
the capacity, or for a class with no capacity, is refused.

`lanectl wait` is for the end of a job that another session runs: it follows a
job, the job of a lease, or the jobs of an owner (`--job ID`, `--lease ID`,
`--owner NAME`), takes no slot, and exits 0 when they have ended, whatever
their result. Exit 2 means there was nothing to watch, because the job had
ended already. A name that is used again may match an old job: prefer `--job`
or `--lease`.

The commands, one line each (`lanectl <command> --help` has the details):

| command | what it does |
|---|---|
| `run` | take a slot, run a command in it, give the slot back |
| `acquire` | take a slot for work you run yourself; prints the lease id |
| `release` | give back the slot of a lease made by `acquire` |
| `heartbeat` | say that the holder of a lease is still alive |
| `status` | show who holds a slot, who waits and why, and the daemon |
| `history` | list the jobs, with how long each waited and ran |
| `log` | list the events of jobs and of the daemon |
| `inbox` | read the notes about worktrees you worked in that were removed |
| `wait` | wait until jobs that another session runs have ended |
| `daemon` | run the daemon in the foreground |
| `clean` | take disk space back by removing build output, dependencies and caches, where `[space]` in your settings file allows (never a worktree, a clone or source) |
| `worktrees` | remove the git worktrees of your projects that nothing uses |
| `keep`, `unkeep` | say that `clean` should take a directory last, or take it back |
| `service` | register the daemon as a service of your user (`install`, `uninstall`, `status`) |
| `config show` | print the settings in effect and where each came from |

`lanectl --help` is written to be enough for a coding agent by itself: how to
wrap a command, what each exit code means, and what to do when a wait runs out.
`lanectl config show --help` says where the settings file is and how to write
it. The crate documentation (`cargo doc --open`) has the rest.

### Take disk space back

`lanectl clean` is resource management: it takes disk space back by removing
regenerable resources only. That is build output (Cargo `target`, Gradle
`build` and `.gradle`), dependencies a package manager installs again
(`node_modules`, a Python `.venv`), and the caches of tools
(`~/.cargo/registry`, `~/.cargo/git`, `~/.gradle/caches`, `~/.npm/_cacache`,
`~/.nuget/packages`, `~/.cache/*`, `~/Library/Caches/*`). It never removes a
worktree, a clone, source files or any other directory or file: it only walks
through them to find the resources inside. Removing worktrees is
`lanectl worktrees`, which is unchanged. `clean` does nothing until you write
`[space]` in your settings file (it is read from nowhere else):

```toml
[space]
root = "~"                       # the scope; the home when not written
allow = ["~/projects", "glob:~/Library/Caches/*"]   # where resources are looked for
deny = ["~/projects/precious"]   # deny wins
recover_above = "40GiB"          # not written: [health.disk]'s recover_above

[[space.resources]]              # one build cache with its copies
name = "rust-targets"
kind = "cargo_target"            # cargo_target | gradle_build | gradle_project | node_modules | python_venv | cache
locations = ["glob:~/projects/*/target"]
copies = 2                       # copies beyond this many are stale

[space.ages.cargo_target]        # seconds untouched before idle, and before stale (3 and 14 days unless written)
idle_after = 259200
stale_after = 1209600

[space.claims]                   # what a live lease of each class claims, besides its own workspace
rust = ["rust-targets"]
```

Nothing is looked into unless an `allow` rule covers it, and `deny` wins. A
rule is a directory (it and everything below it), `name:NAME` (any path with a
part of that name) or `glob:PATTERN`. The rules say where to look; the kinds
say what may be removed, so an `allow` rule that names any other directory
makes nothing in it removable but the resources inside. A resource is known by
its name and what stands beside it in the same directory listing: `target`
beside a `Cargo.toml`, `build` and `.gradle` beside a Gradle build file,
`node_modules` beside a `package.json`, `.venv` beside a `pyproject.toml`,
`requirements.txt`, `setup.py`, `setup.cfg` or `Pipfile`. The walk starts at
the fixed place of each `allow` rule (so `~/.cargo/registry` is found without
walking the home), does not enter a resource it found, and reads the age of a
resource from a few marker files in it (a profile directory of `target`, the
lock file a package manager writes in `node_modules`), not from every file.
What a walk found is kept for six hours and used again. The need is
`recover_above` minus the free space now. Each resource
found is put in a band, and the bands are taken in order:

| band | what is in it |
|---|---|
| `stale` | untouched for `stale_after`, or a copy of a resource beyond its `copies` |
| `idle` | untouched for `idle_after` |
| `recent` | touched lately |
| `kept` | a keep touches it |
| `claimed` | a live lease claims it: its own workspace, or a resource `[space.claims]` names for its class |

Within a band the oldest goes first. Nothing is measured: resources are removed
one at a time, the free space of the disk is read again after each, and the
reclaim stops as soon as the need is met. The pressure `warning` (the default, a disk alert's first level, a
schedule) reaches only `stale` and `idle`; `critical` (`--critical`, a disk
alert's `critical` level) reaches every band. A claimed place is removed only
while the run that claims it is held in the queue (as `lanectl-clean`), and is
skipped when it cannot be held. Never taken, at any pressure: a resource that
git tracks files in (a committed `dist`, a vendored directory: that is source),
one that holds a denied place, build output or dependencies that hold a git
work tree, and a place the operating system protects. git is asked only of the
resource about to be removed, right before its removal.

```sh
lanectl clean --survey     # every resource in its band, and what is never taken and why
lanectl clean --survey --sizes   # the same, with the size of each (reads every file)
lanectl clean --dry-run    # the order in which resources would be taken
lanectl clean              # take it; --critical to reach every band
```

A disk alert's or a schedule's `{ do = "clean" }` runs the same reclaim. Each
removal is recorded as `space_removed`, the whole as `space_reclaimed`, and
`need_unmet` when less is free after it than wanted; `lanectl status` shows the
last one as `space`. The first Ctrl-C stops it before the next removal.

The cleaning of earlier versions is gone: `cleanup.mode`, `cleanup.idle_after`,
`cleanup.roots`, `cleanup.work_budget`, `cleanup.sweep_budget`,
`[[cleanup.targets]]`, `[[cleanup.sweeps]]`, `[[holdings]]`, and a recipe's
`artifacts`, `clean` and `output_clock` are refused with an error that names
the `[space]` key to use instead. `[cleanup]` keeps `max_hold` and `keep`.

### Keep a directory

To say that `clean` should take a directory last, keep it, and take the word
back when it need not:

```sh
lanectl keep /work/main --until 2026-12-01T09:00:00Z   # --until is optional
lanectl unkeep /work/main
```

A place a keep touches is in the band `kept`: only a `critical` reclaim reaches
it, after everything that is not kept. A keep orders; it does not forbid.
`lanectl status` lists the keeps in force, and `cleanup.keep` in the settings
file names directories that are always kept.

A keep you might forget to take back can end by itself instead:
`lanectl keep /work/main --idle 3600` lapses once no job or lease of lanectl
has used the directory for an hour, and the daemon then removes it. Keeping the
directory again starts the hour again. `--idle` and `--until` cannot be given
together.

### Know what holds the disk

The census walks the directories you name and records the largest of them. It
only reads.

```toml
[census]                      # without it the census does not run
scan = ["/Users/me"]
top = 30
min_size = "2GiB"             # a directory below this is not reported
min_growth = "1GiB"           # a directory reported before is reported again when it grew this much

[[health.schedule]]
name = "census"
every = 21600
timeout = 900
run = [{ do = "census" }]
```

`lanectl log --kind disk_unaccounted` lists the large directories it found, and
`status` shows the last census.

On macOS the census never opens the places the system protects in the home
directory (`Documents`, `Desktop`, `Downloads`, `Pictures`, `Movies`, `Music`,
`Public`, and in `Library`: `Mobile Documents`, `CloudStorage`, `Mail`,
`Messages`, `Safari`, `Calendars`, `Containers`, `Group Containers`,
`Application Support/AddressBook` and `Photos`), so a scan root in the home does
not make macOS ask for permission. Such a directory is counted as the entry it
is, and `status` lists it as "not looked at (protected place)", and the
directories above it as "not all counted". A scan root that is, or lies in, one
of them is refused in the settings. The walk of `clean` never enters them
either, whatever `[space]` allows. When the home directory is not known, no
scan root is walked, `status` says so, and `clean` takes nothing. Linux has no
such places.

### Remove git worktrees nobody uses

`lanectl worktrees` removes the git worktrees of the projects you name in your
settings file when nothing uses them any more. It removes nothing unless a
project is written with `mode = "on"` (the default, `dry_run`, only says what it
would remove), and it runs only by hand or from a schedule you write:

```toml
[worktrees.projects.webapp]
repo = "/work/webapp"      # the repository whose worktrees it looks at
mode = "on"
grace = 900               # left alone this long after it was made
pushed = true             # every commit is on a remote
# merged = true           # HEAD is in main_branch (for a repository with no remote)
# idle = 86400            # not touched for this long

[[health.schedule]]       # optional: have the daemon run it every five minutes
name = "worktrees"
every = 300
# or: at = "03:00+09:00"   # daily at that time (offset required) instead of every
timeout = 120
run = [{ do = "worktrees" }]
```

A worktree is never removed when it is the main checkout, locked or prunable,
holds another work tree (anywhere below it, in an ignored directory too), has a
change or an untracked file, has a file git ignores that is not build output or
a cache (only `target/` next to a `Cargo.toml`, `build/` next to a Gradle
script, `.gradle/`, `node_modules/` next to a `package.json`, `.venv/`,
`__pycache__/` and `.DS_Store` may go), a merge, rebase, cherry-pick, revert or bisect in
progress, a submodule or a commit no branch, tag or remote reaches, is covered
by a `lanectl keep`, has a process working inside it, has a lease, a waiting job
or a hold for a removal, or when any of that could not be read. It is removed with
`git worktree remove`, never forced: git's refusal is in the output, only those
caches go with the worktree, and the branch stays. `lanectl worktrees --dry-run`
says what would be removed and why each other worktree is kept.

### Tell agents that their worktree was removed

An agent that worked in a worktree that is then removed does not notice by
itself. Name the agent with `--owner` on its commands (`run --owner agent-a`,
`acquire --owner agent-a`), the same name every time, and lanectl writes a note
for it when a worktree it had a job in is removed:

```sh
lanectl run --owner agent-a -- cargo test --workspace
# ... later, `lanectl worktrees` removes the worktree ...
lanectl run --owner agent-a -- cargo test --workspace
# lanectl: {"unread":{"count":1,"owner":"agent-a"}}
lanectl inbox --owner agent-a
# {"owner":"agent-a","letters":[...]}   (each note with the worktree_removed event it is about)
```

The line on stderr ends every command that names its owner (`run`, `acquire`,
`wait --owner`, `keep`, `unkeep`) and changes neither its output nor its exit
code. `inbox` marks the notes read (`--peek` does not, `--all` lists the read ones
too). An owner is told when its last job in the removed worktree is no longer
ago than `notify.lookback` (7 days); the name lanectl gives a `run` that names no
owner is never told.

The daemon can also run a command of yours for each event, to tell an agent by
other means. The command reads the event from lanectl, through the program the
daemon was started as, so it does not depend on the `PATH` the daemon has
(`LANECTL_PUSH_EXE` is not given when the daemon could not name its own program
file by an absolute path):

```toml
[[notify.push]]
name = "tell-agents"
kinds = ["worktree_removed"]
argv = ["/abs/path/to/notify-agent"]
timeout = 30
```

```sh
#!/bin/sh
# /abs/path/to/notify-agent: keep one line of JSON for each event; `to` lists the
# owners that have a note about it
"$LANECTL_PUSH_EXE" log --watch-seq "$LANECTL_PUSH_SEQ" >> /abs/path/to/pushed.jsonl
```

A command that fails or runs out of time is recorded (`lanectl log --kind
push_failed`) and not run again for that event.

### Run it always

`lanectl daemon` keeps the line for the slots: `run`, `acquire`, `release`,
`heartbeat` and `wait` ask it, and `clean` and `worktrees` take their holds
from it. It also frees the slots of holders that died, records builds that run
outside a lease and watches the disk, memory and swap. To have it run whenever
you are logged in, register it once as a service of your own user (launchd on
macOS, `systemd --user` on Linux; no root):

```sh
lanectl service install --print   # shows what would be written and run; does neither
lanectl service install
lanectl service status            # running? is the definition current?
```

After lanectl is moved or upgraded, `service status` says the definition
differs, and how: run `lanectl service install` again. The `PATH` of the shell
that asks is not compared with the one the service was installed with.
`lanectl service uninstall` removes it. The crate documentation says what the
service is given and when it is started again.

A `run` holds its slot through its connection to the daemon: when the `run`
is gone, the daemon frees the slot. When the daemon restarts, a `run` keeps
its command running and offers its slot again every second; the new daemon
grants nothing new for up to 10 seconds, so that the runs come back first.

A daemon reads its settings once, when it starts. While it runs, `lanectl
status` asks it and shows its answer: which program it runs and whether that
file has been replaced since. `lanectl config show --daemon` prints the settings
it started with, to compare with `lanectl config show`; start it again
(`lanectl service install`) to apply a change.

The daemon answers on a loopback address (`[daemon] listen`, by default
`127.0.0.1:0`, a free port) that it writes to `daemon.addr` in its state
directory; `GET /schema` there lists what it serves. Any local process can read
it, so do not run it on a machine you share with users you do not trust.

### Restart build daemons or a database when memory runs short

On a developer machine, JVM build daemons (Gradle, Kotlin) and a local
database (PostgreSQL, for one) can grow for hours until memory or swap runs
short. Restarting them frees that memory. lanectl does not restart anything
itself. A rule of the health check runs a script of yours, and the script
decides what to restart and how:

```toml
[health.memory]                   # the memory available to programs
below = "2GiB"
recover_above = "3GiB"
on_alert = [
  # Memory short is urgent: this runs even while builds run, at most every 10 minutes.
  { do = "command", argv = ["/opt/tools/bin/restart-build-daemons", "memory"], min_interval = 600, timeout = 300 },
]

[health.swap]                     # the swap in use
above = "8GiB"
recover_below = "6GiB"
on_alert = [
  # At most once an hour while the swap stays high.
  { do = "command", argv = ["/opt/tools/bin/restart-build-daemons", "swap"], min_interval = 3600, timeout = 300 },
  { do = "command", argv = ["/opt/tools/bin/restart-database"], min_interval = 3600, timeout = 120 },
]

[health.processes.java]           # the resident memory of all java processes, summed
match = [{ program = ["java"] }]
above = "16GiB"
recover_below = "14GiB"
on_alert = [
  { do = "command", argv = ["/opt/tools/bin/restart-build-daemons", "java"], min_interval = 3600, timeout = 300 },
]
```

The alert is only a trigger. While a level stays short its entries are due at
every round of the daemon (`timing.daemon_tick`), not only when the alert is
recorded; `health.repeat_after` says only how often the alert is recorded
again. An entry runs when no other order is running and its `min_interval` (the
least number of seconds between two starts of the entry, its cooldown) has
passed. Nothing else holds it back: a held lease, a running build or a restart
of the daemon does not. An entry without `min_interval` runs at every round its
level is short and the loop is free. Each entry with a `min_interval` keeps its
own record, named by its rule, its level and its `argv`. So the memory entry
and the swap entry above can run a few minutes apart: the script must be safe
to run twice in a row. The `when` key of earlier versions (`always` or
`quiet`) is refused: remove it.

lanectl gives the script only the words of `argv`. The argument (`memory`,
`swap`, `java`) is how the script knows why it runs. It runs as the user the
daemon runs as, in the directory the daemon was started in, not through a
shell. Its environment is the daemon's, with the variables of `[health.env]`
laid over it. A service starts with little in its environment, so set `PATH`
there if the script needs it.

The script must do these things itself:

- Decide what to stop. Stop only the build daemons that are idle, or the whole
  set of build daemons with the build tool's own stop command. The memory entry
  runs while builds run, so it must not kill a daemon that a build is using.
- Restart the database, and wait until it accepts connections (for PostgreSQL,
  `pg_isready`) before it exits.
- Exit with a status other than 0 when something failed, so that the run is
  recorded as failed.
- Finish within its `timeout`. A command that is still running then is sent
  SIGTERM and killed after `timing.signal_grace`. The reactions run one order
  at a time, critical alerts before warnings before schedules. An alert whose
  order finds another running is ordered again at the next round, unless its
  condition cleared meanwhile. An alert at a `critical` level does not wait: it
  stops the running order of a schedule or of a lower level (the same SIGTERM,
  then SIGKILL after the grace), the steps of that order that were left out are
  recorded once as `preempted`, and the critical order runs in the next round.
  The order of a lower level that was stopped is ordered again while its level
  is short; a schedule's waits for its next period. A `{ do = "clean" }` of a critical alert of the disk reclaims at the
  pressure `critical` and may reach every band (see
  [Take disk space back](#take-disk-space-back)). Keep the `timeout` of an
  entry short all the same.

lanectl records each run in its log (`lanectl log --kind <kind>`):
`reaction_ran` when a command ends or cannot start, with the rule, the
command and how it ended (`exited 0`, `killed by signal 9`, or `could not
start` and why); `reaction_timed_out` when its
`timeout` came; `reaction_preempted` with the critical alert that stopped an
order; `space_reclaimed` when a `clean` ends, with how many places it tried, what the
disk freed and how long it took; and `reaction_skipped` with the reason when an
order was left out (`busy` for a schedule, `preempted`, `shutting_down`, or
`unchecked` when its record could not be read or written). An entry in its
cooldown is not a skip and records nothing. The script's own output goes
where the daemon's output goes.

### Telling an agent to use it

Add this to the instructions the agent reads (`AGENTS.md`, `CLAUDE.md`):

```markdown
Run every build and test command through lanectl, so that agents on this
machine take turns: `lanectl run -- <command>`. Never start a build or a test
run without it. The exit code is the command's own; 124 means no slot came free
in time and the command did not run (see `lanectl status`, try again later);
123 means the command held its slot past its limit and was stopped.
Read `lanectl --help` once before the first use.
```

## Platforms

lanectl supports macOS and Linux (the service is launchd and `systemd --user`).
Windows is not supported: the code uses unix interfaces (`std::os::unix`,
`nix`, unix signals).

## Limitations

When `lanectl run` itself is killed with SIGKILL, its child is left running and
is a stray for the guard. The crate documentation lists the rest.

When a critical alert stops a reclaim of a lower alert's order that had already
done all its work, that order counts as stopped and runs once more after the
critical one; the entry's `min_interval` keeps that from being more than once.

## Crates

| crate | role |
|---|---|
| `lanectl` | Umbrella: the name users depend on and the `lanectl` command (`cargo install --path crates/lanectl --locked`). Re-exports the core; the command and what only it needs are behind the default `cli` feature, so a library user writes `default-features = false`. |
| `lanectl-core` | Core (SDK): `domain` (pure rules and types), `app` (use cases and their ports), `infra` (adapters with real I/O). |

A server that someone hosts for others becomes a crate of its own,
`lanectl-server`, with its own binary, when it is needed.

The layer rules are in `arch-lint.toml` and run with `cargo test`. A crate or layer
that does not fit the project is deleted, together with its `arch-lint.toml` scope.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
