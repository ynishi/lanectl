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
| `clean` | remove the build output of workspaces nobody uses |
| `worktrees` | remove the git worktrees of your projects that nothing uses |
| `keep`, `unkeep` | say that a directory's build output must stay, or take it back |
| `service` | register the daemon as a service of your user (`install`, `uninstall`, `status`) |
| `config show` | print the settings in effect and where each came from |

`lanectl --help` is written to be enough for a coding agent by itself: how to
wrap a command, what each exit code means, and what to do when a wait runs out.
`lanectl config show --help` says where the settings file is and how to write
it. The crate documentation (`cargo doc --open`) has the rest.

### Keep a workspace's build output

`lanectl clean` removes the build output of workspaces nobody uses (it only
says what it would remove until you set `cleanup.mode = "on"`). To say that a
workspace's output must stay, keep it, and take the word back when it need not:

```sh
lanectl keep /work/main --until 2026-12-01T09:00:00Z   # --until is optional
lanectl unkeep /work/main
```

`clean` never touches a kept workspace, and a keep on a directory inside a
workspace keeps that directory while the rest of the workspace is cleaned around
it. `lanectl status` lists the keeps in force, and `cleanup.keep` in the
settings file names directories that are always kept.

A keep you might forget to take back can end by itself instead:
`lanectl keep /work/main --idle 3600` lapses once no job or lease of lanectl
has used the directory for an hour, and the daemon then removes it. Keeping the
directory again starts the hour again. `--idle` and `--until` cannot be given
together.

By default `clean` looks only at workspaces lanectl has run a job in. Name the
directories that hold your git work trees in `cleanup.roots` (for example
`roots = ["/work"]` under `[cleanup]`) and it finds the work trees there too,
including ones nested in another. Once roots are named they also limit the
cleaning: a workspace a job ran in that lies outside every root is skipped, and
a root that cannot be read is reported (the workspaces under it are skipped
too). A work tree no job was run in is cleaned only
when the build system found in it has a trusted output time (`output_clock`, on
by default for Cargo), because nothing else says it is not in use.

To have a program of yours remove the output instead of lanectl's own rules,
name it in your settings file, for one recipe or for every work tree under a
directory. lanectl runs it only in a directory that holds no keep and no other
work tree, under the same hold, and the first Ctrl-C ends the cleaning cleanly:

```toml
[[cleanup.targets]]
under = "/work/big"
tool = { program = "/opt/tools/bin/cleaner", args = ["--clean", "{workspace}"], scope = "workspace" }
```

What belongs to no workspace, such as a cache every build system of the machine
shares, can be cleaned by a program of yours too: a sweep. It runs after the
workspaces, only when no build runs anywhere on the machine and every workspace
lanectl knows could be held (jobs for them wait while it runs), and a disk
alert's `{ do = "clean" }` runs the ones that free space on the volume that ran
short. `clean` says why a sweep did not run.

```toml
[[cleanup.sweeps]]
name = "caches"
program = "/opt/tools/bin/free-caches"
frees = "/"   # the volume it frees space on, and where it starts
```

A sweep that only removes is not written with a shell: name what goes, and
lanectl removes it itself, under the same hold and the same conditions, never
following a link or crossing onto another volume. `remove` lists paths relative
to `frees`; `empty = true` removes everything directly in `frees` (not `frees`
itself). Exactly one of `program`, `remove` and `empty` is written. A
directory that is not a plain directory apart from every holding's root, the
home, the settings and the state, or a read-only directory, is not removed
(`clean` says why); `frees` may not hold or lie inside a workspace lanectl
knows.

```toml
[[cleanup.sweeps]]
name = "gradle-old"
frees = "/home/me/.gradle/caches"
remove = ["8.12/transforms", "build-cache-1"]

[[cleanup.sweeps]]
name = "go-build"
frees = "/home/me/.cache/go-build"
empty = true
```

### Know what holds the disk

Write what holds disk space as holdings in your settings file (they are read
from nowhere else), and lanectl measures them, warns about the ones it never
removes, reclaims the ones you let it, and tells you about space that no holding
accounts for. A holding's `kind` fixes what it may carry; a combination it does
not allow is refused naming its key.

```toml
[[holdings]]
name = "claude-transcripts"
kind = "transcript"           # measured and warned about; never removed by lanectl
root = "/Users/me/.claude/projects"
warn_above = { high = "30GiB", low = "20GiB" }

[[holdings]]
name = "gradle-cache"
kind = "cache"                # reclaimed through the sweep it names, when it is above `high`
root = "/Users/me/.gradle/caches"
sweep = "gradle-caches"       # a [[cleanup.sweeps]] entry that no other holding names
reclaim_when = { above = { high = "15GiB", low = "8GiB" } }   # or { idle_for = 604800 }

[[holdings]]
name = "docker"
kind = "container_store"      # only the volumes named here, and only when no container uses them
root = "/Users/me/Library/Containers/com.docker.docker/Data/vms/0/data"
engine = "/usr/local/bin/docker"
volumes = ["lanectl-verify-target"]
sweep = "docker-volumes"
reclaim_when = { idle_for = 86400 }

[[cleanup.sweeps]]
name = "docker-volumes"
program = "/usr/local/bin/docker"
args = ["volume", "rm", "{volume}"]   # runs once for each volume that is not in use
frees = "/Users/me/Library/Containers/com.docker.docker/Data"

[census]                      # without it the census does not run
scan = ["/Users/me"]
top = 30
min_size = "2GiB"             # what no holding accounts for, below this, is not reported
min_growth = "1GiB"           # a directory reported before is reported again when it grew this much

[[health.schedule]]
name = "census"
every = 21600
when = "quiet"
timeout = 900
run = [{ do = "census" }]
```

A holding is reclaimed by `lanectl clean` (and so by a disk alert's `{ do =
"clean" }`) after the workspaces, through the same checks as a sweep; a keep
over its root, a size or a time that could not be read, and a volume in use keep
it. The census only reads: `lanectl log --kind disk_unaccounted` lists the
directories under no holding, `--kind holding_warned` the warnings, and `status`
shows the last census.

On macOS the census never opens the places the system protects in the home
directory (`Documents`, `Desktop`, `Downloads`, `Pictures`, `Movies`, `Music`,
`Public`, and in `Library`: `Mobile Documents`, `CloudStorage`, `Mail`,
`Messages`, `Safari`, `Calendars`, `Containers`, `Group Containers`,
`Application Support/AddressBook` and `Photos`), so a scan root in the home does
not make macOS ask for permission. Such a directory is counted as the entry it
is, and `status` lists it as "not looked at (protected place)", and the
directories above it as "not all counted". A scan root that is, or lies in, one
of them is refused in the settings. The same places are kept out of by every
walk of `clean` as well (finding work trees under `cleanup.roots` and cleaning
them), and a `cleanup.roots` entry that is, or lies in, one of them is refused
in the settings too. When the home directory is not known, no scan root is
walked and `status` says so. Linux has no such places.

### Remove a work copy once its owner has ended

A `work_copy` holding is one copy of a work tree that an agent or a job made, and
`lanectl clean` removes it whole once its owner has ended and its grace has
passed. Its `root` is the copy itself, never a directory of copies: whatever is
below the root goes with it.

```toml
[[holdings]]
name = "agent-1-copy"
kind = "work_copy"
root = "/Users/me/work/copies/agent-1"
owner = "session:agent-1"     # or "job": the jobs run in the root or in a workspace inside it
grace = 3600                  # seconds after the owner has ended before the copy may go
```

- An owner `job` has ended when no job in the root or in a workspace inside it is
  open, at their last use.
- An owner `session:NAME` has ended when no job of that name is open, at the
  latest end of those jobs. lanectl holds no process of the session itself, so
  this is an approximation: a session that lives on without a job is covered by
  the grace, and by the next point.
- The copy stays while any process works inside it, while it holds another work
  tree (a `.git` below its root), while a keep covers it or lies inside it, and
  while anything about it (its place, its size, its owner) cannot be read. A root
  that is missing, a link, inside or around another holding's root, or that is or
  holds the home, the settings directory or the state directory, stays too. A
  directory of copies that are not git work trees cannot be told from one copy,
  so do not write one as a root.
- It is removed only with `[cleanup] mode = "on"`, under a hold that no job of
  the copy can start through, after its facts are read again under that hold.
  With the default `dry_run` lanectl only says it would remove it.
  `lanectl log --kind work_copy_removed` lists the copies removed, and the owners
  that used the copy are told in their inbox.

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
when = "quiet"
timeout = 120
run = [{ do = "worktrees" }]
```

A worktree is never removed when it is the main checkout, locked or prunable,
holds another work tree (anywhere below it, in an ignored directory too), has a
change or an untracked file, a merge, rebase, cherry-pick, revert or bisect in
progress, a submodule or a commit no branch, tag or remote reaches, is covered
by a `lanectl keep`, has a process working inside it, has a lease, a waiting job
or a cleaning hold, or when any of that could not be read. It is removed with
`git worktree remove`, never forced: git's refusal is in the output, files git
ignores go with the worktree and the branch stays. `lanectl worktrees --dry-run`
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
  # Only on a quiet machine, at most once an hour.
  { do = "command", argv = ["/opt/tools/bin/restart-build-daemons", "swap"], when = "quiet", min_interval = 3600, timeout = 300 },
  { do = "command", argv = ["/opt/tools/bin/restart-database"], when = "quiet", min_interval = 3600, timeout = 120 },
]

[health.processes.java]           # the resident memory of all java processes, summed
match = [{ program = ["java"] }]
above = "16GiB"
recover_below = "14GiB"
on_alert = [
  { do = "command", argv = ["/opt/tools/bin/restart-build-daemons", "java"], when = "quiet", min_interval = 3600, timeout = 300 },
]
```

An entry runs at the alert, and again at each `health.repeat_after` while the
shortage lasts, if its terms allow it. `when = "quiet"` means that no lease is
held, no job waits, no cleaning holds a workspace and no build runs anywhere on
the machine. An idle build daemon is not a build, so it does not stop a quiet
entry. `min_interval` is the least number of seconds between two starts of the
entry. Each entry keeps its own record, named by its rule, its level and its
`argv`. So the memory entry and the swap entry above can run a few minutes
apart: the script must be safe to run twice in a row.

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
  at a time. An alert that comes while another order runs waits and is run
  when the loop is free, unless its condition cleared meanwhile. An alert at a
  `critical` level does not wait: it stops the running order of a schedule or
  of a lower level (the same SIGTERM, then SIGKILL after the grace), the steps
  of that order that were left out are recorded once as `preempted`, and the
  critical order runs in the next round. The order of a lower level that was
  stopped comes back and runs after it; a schedule's waits for its next
  period. A cleaning that a critical alert of the disk asks for does not wait
  for the builds either: it holds the workspaces nothing uses and goes on
  around the others. Keep the `timeout` of an entry short all the same.

lanectl records each run in its log (`lanectl log --kind <kind>`):
`reaction_ran` when a command ends or cannot start, with the rule, the
command and how it ended (`exited 0`, `killed by signal 9`, or `could not
start` and why); `reaction_timed_out` when its
`timeout` came; `reaction_preempted` with the critical alert that stopped an
order; and `reaction_skipped` with the reason when an entry was left
out (for example too soon, the machine was not quiet, or `preempted`). A skip is recorded once for as
long as its reason stays of one kind, and `lanectl status` lists the entries
that wait. The script's own output goes where the daemon's output goes.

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

When a critical alert stops a cleaning of a lower alert's order that had already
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
