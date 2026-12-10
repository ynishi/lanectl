# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- A series of the free space of each watched disk: the daemon keeps a point
  of the reading of its health round when the free space moved by 256 MiB or
  more since the last point of that disk, or 15 minutes have passed, for 14
  days (`history/free.NNNNNN.jsonl` in the state directory). `lanectl disk`
  prints the points (`at`, `disk`, `volume`, `free`) since `--since` (14 days
  by default) and the largest falls among them (at most 5, each within an
  hour: `from`, `to`, `before`, `after`, `fell`); the daemon answers it at
  `POST /disk`.
- The OS memory pressure as a gauge of the health check: `[health.pressure]`
  (`hold`, `on_alert`) and an optional `[health.pressure.critical]` watch the
  level the OS gives (`kern.memorystatus_vm_pressure_level` on macOS; PSI
  `/proc/pressure/memory` on Linux, elevated at `some avg10` of 10 or more and
  critical at `full avg10` of 10 or more). A level is a stage, not an amount,
  so the table takes no `below`, `above` or `recover_*`. `status` and the
  health records name it `pressure`.
- `lanectl clean --dry-run` prints the order in which a reclaim would take
  places, with the band and kind of each and who claims it; `--survey` prints
  every place of the scope in its band, and what is never taken with why (not
  with `--dry-run`), and `--survey --sizes` adds the size of each, read in
  parallel; `--critical` reclaims
  at the pressure `critical`. The output is a `CleanReport` (`at`, `end`,
  `outcome`), with the outcome `not_set`, `no_mark`, `free_unread`,
  `surveyed`, `planned` or `reclaimed`.
- A reclaim records `space_removed` for each removal (the location, kind,
  band, outcome and `freed`: how much more the disk had free after it),
  `space_reclaimed` (the pressure, the need, how many places it tried and
  what the disk says was freed) and `need_unmet`
  (the pressure, the need and how much is short) when less is free after it
  than wanted.
- `status` has a `space` field: the last reclaim (`at`, `pressure`, `need`,
  `picked`, `freed`, `short`), or null when none was recorded.
- `[space.claims]`: the resources a live lease of each class claims besides
  its own workspace. Claims are made from the live leases each time and are
  not stored; a claimed place is removed only by a `critical` reclaim, and
  only while the run that claims it is held in the queue (under the holder
  name `lanectl-clean`).
- A time limit on how long a `run` holds its slot, as a CI job has one:
  `[max_hold]` in the settings file gives seconds (or `"none"`) by class, with
  3600 for `build` and `rust` and no limit for `server` and other classes when
  nothing is written; `run --max-hold SECS|none` overrides it for one run. The
  daemon decides when the limit has passed and tells the run, which sends
  SIGTERM to the command's process group, SIGKILL after `timing.signal_grace`,
  gives the slot back, says the limit and the time held on one `lanectl:` line
  and exits with 123. `status` shows the limit of each run's lease after the
  time of its grant, and `config show` lists `max_hold.<class>`.
- The daemon runs an HTTP server on a loopback address: `[daemon] listen`
  (`LANECTL_DAEMON_LISTEN`, by default `127.0.0.1:0`; a host other than
  `127.0.0.1` or `[::1]` is refused). It writes the address it got to
  `daemon.addr` in the state directory and removes it when it stops; a daemon
  that cannot listen does not start (exit 125). `GET /status` answers the JSON
  of `status --json`, and `GET /schema` lists the endpoints with the JSON
  Schema of their answers.
- `status` asks the running daemon and shows its answer. Answered by the
  daemon, the settings line says `settings: the daemon's`;
  `config show --daemon` shows the settings the daemon runs with. A daemon that
  answers with an error makes `status` fail (exit 125) instead of reading the
  store.
- Sweeps that remove by themselves: a `[[cleanup.sweeps]]` entry may name
  `remove = [relative paths]` or `empty = true` in place of `program`, and
  lanectl removes it itself, only under a stored hold, walking by file
  descriptor from `frees` without following a link or crossing onto another
  volume (a mount inside what is removed is left), one entry at a time, so that
  the budget or a cancel stops it between two entries. A sweep that removes is
  first asked where `frees` stands (a plain directory apart from every holding's
  root, every workspace lanectl knows (a work tree under `cleanup.roots` or a
  directory a job was run in: `frees` may neither hold one nor lie inside one,
  so a workspace and its sources are never removed) and the home, settings and
  state directories, or it is skipped as `unplaced`; the JSON of that skip says
  `"with": "workspace"` and the workspace). The record has a `sweep_removed` event, and `clean --json` has,
  for each sweep, an `action` (`program`, `remove` or `empty`) and, for one that
  removes, the end (`removed`, `unlisted`, `refused`, `failed` or `stopped`).
  A program sweep keeps `program` and `args` at the top of its JSON as before;
  a future version will have them in `action` only. `config show --json` has
  the `action` of each sweep as well.

- The queue and the leases: `lanectl run` takes a slot of a lane, runs a
  command and gives the slot back; `acquire`, `release` and `heartbeat` do the
  same in steps; `status` shows the leases, the waiting jobs and why each
  waits; `config show` prints every setting in effect and the layer it came
  from. A lease lives as long as a process of its holder, or as long as it is
  renewed. Recipes for Cargo, Gradle, .NET and Node are built in.
- `lanectl daemon`: one per state directory. It frees the slots of holders that
  are gone, runs the guard, the health check and the reactions.
- The guard: a heavy build that runs outside every lease is recorded
  (`guard.mode = "shadow"`, the default) or asked to end and then forced
  (`"enforce"`). A build is covered by descent from the holder of a lease.
- The health check: a rule for the free space of a disk, the available memory
  or the swap in use alerts once after a holding time, repeats at an interval,
  recovers once, and can run commands or a cleaning when it alerts.
- Terms for the reactions of an alert: an `on_alert` entry may carry `when =
  "quiet"` (run only when no lease is active, no job waits, no cleaning holds a
  workspace and no build runs anywhere; not knowing counts as not quiet) and
  `min_interval` in seconds (not started again within that time, even after a
  start that failed). An entry left out for either reason is recorded once for
  as long as the reason stays of one kind (`reaction_skipped` has the new
  reasons `too_soon` and `not_quiet`), and `status` lists the entries that
  wait. Two entries with terms in one list that do the same are refused; entries
  without terms may repeat, as before. A reaction whose terms could not be
  checked is not run and is recorded as `unchecked`.
- `lanectl worktrees` (`--project NAME`, `--dry-run`): removes the git
  worktrees of the projects written under `[worktrees.projects.<name>]` (a
  `repo`, a `mode`, and the terms `grace`, `pushed`, `merged`, `idle` and
  `main_branch`) that nobody uses any more, one line for each worktree with the
  reason in words, and `--json`. Nothing is removed unless a project is written
  with `mode = "on"` (the default, `dry_run`, only says what it would remove),
  and nothing runs by itself unless a schedule is written with `{ do =
  "worktrees" }` (or `project = "NAME"` for one project), which an `on_alert`
  refuses. Whatever the terms say, a worktree is never removed when it is the
  main checkout, locked or prunable, holds another work tree at any depth, has a
  change or an untracked file, a merge, rebase, cherry-pick, revert or bisect in
  progress, a submodule or a commit no branch, tag or remote reaches, is covered
  by a keep, has a process working inside it, has a lease, a waiting job or a
  hold, or when any of that could not be read. It is removed with `git worktree
  remove`, without force, while the worktree is held in the queue (a dry run asks
  the same question and stores nothing); git's refusal is in the output and the
  log, ignored files go with the worktree and the branch is never removed. Only
  a removal is recorded (`worktree_removed`). `[worktrees] git` names the git
  program (`/usr/bin/git` by default). The first signal lets the worktree being
  removed finish and starts no other.
- `[health.env]`: variables for the commands of every alert, laid over the
  daemon's environment; a `PATH` there is also where the program is looked up.
- Schedules and time limits for the health check: `[[health.schedule]]` runs a
  list of commands, and a cleaning of every volume, every `every` seconds, with
  or without a rule, optionally only when the machine is quiet; each reaction
  of it has a required `timeout`. A restart does not move a schedule, and one
  that fell due while the daemon was down runs once. In a round with an alert,
  the alert goes first. An `on_alert` entry may carry `timeout` too: a command
  that runs longer is stopped as a stop of the daemon stops it, a cleaning is
  cancelled and waited for, and `reaction_timed_out` is recorded. `status`,
  `log` and `config show` show schedules; the events of a schedule are named
  `schedule:<name>`.
- A schedule at a time of day: `[[health.schedule]]` takes `at = "03:00+09:00"`
  instead of `every` (the offset is required). Days it missed while the machine
  slept or the daemon was down make one run.
- A keep that lapses when unused: `lanectl keep <dir> --idle <secs>` holds the
  directory until no job or lease of lanectl has used a workspace it covers for
  that long; the daemon then removes it and records `workspace_unkept` with how
  long it went unused. Keeping the directory again starts the time again.
- Two levels for a health rule, and more than one disk: `[health.disk.critical]`
  (and the same under `memory` and `swap`) is a second level with limits past
  the rule's own, a `hold` that is the rule's unless written, and an `on_alert`
  of its own. While the critical level alerts, the first says and runs nothing,
  and when the critical level ends in the band of the first, that alerts at once
  if its `hold` has passed. A disk is added with `[health.disks.<name>]` (the
  fields of `[health.disk]`, a `path` no other disk has) and is watched as
  `disk:<name>`. `status` shows one line for each, with the level
  (`disk /: critical since …`) and, in `--json`, a `name` for an added disk and
  a `level` for a critical one; `log` says `disk critical` and `disk:data`. A
  critical limit that is not past the rule's own is refused naming its key. A
  file with neither reads and behaves as before.
- Two more things the health check can measure. The limits of `[health.memory]`
  (and its `critical` table) may be written as a share of the total memory
  (`below = "15%"`, `recover_above = "20%"`: a whole number from 0 to 100 and a
  percent sign), all of one unit in a rule; a share is compared exactly, and
  only memory takes one. `[health.processes.<name>]` watches the resident
  memory of the processes that its `match` (a list of tables with `program`,
  `any_arg` and `no_arg`, as for a recipe's patterns but without `lead` and
  `script`) names, summed, under the name `processes:<name>`, with `above`,
  `recover_below`, `hold`, `on_alert` commands and a `critical` table as swap
  has. `older_than` (seconds) and `larger_than` (a size) leave out the young
  and the small processes, so "an old build daemon that holds over 1 GiB" is
  one group; a process whose memory could not be read is not summed and is
  counted apart in the event. The process table is read once in a round that
  watches a group, and not at all otherwise. `status`, `status --json` (`kind`
  `processes`), `log` and `config show` show a group by its name; a changed
  `match`, `older_than` or `larger_than` starts the group's state again, with
  no recovery recorded. One thing that used to load now does not: a rule whose
  limit could never be passed (a `recover_below` of swap or of a process group
  at 0, a `recover_above` of memory at 100%, a `recover_above` at the largest size) is refused
  naming the key, where it used to run as a rule that never recovers. Every other settings file reads and behaves as before.
- `lanectl clean`: removes the build output of workspaces nobody uses, holding
  each workspace in the queue while it works. It only lists what it would
  remove until `cleanup.mode = "on"`.
- `lanectl service install | uninstall | status`: registers the daemon with
  launchd (macOS) or systemd (Linux) as a service of the user's own account.
- `lanectl keep` and `lanectl unkeep`, and `cleanup.keep`: say that the build
  output of a directory must stay. A keep on a directory inside a workspace is
  gone around; the rest of the workspace is cleaned.
- `cleanup.roots`: directories below which cleanup finds work trees by itself.
  A work tree inside a workspace is never cleaned as part of the outer one.
- The time an output directory was last written counts as use for a recipe
  whose clock is trusted (`recipes.<r>.output_clock`; only Cargo by default).
- A recipe's output rules apply at every place inside a workspace where its
  marker file stands.
- An external tool may do the removing: `[recipes.<r>.clean] tool = …` for a
  recipe, `[[cleanup.targets]]` for the work trees under a path. It runs under
  the hold of its workspace and is given only a place that may be cleaned.
- `cleanup.work_budget`, and cancelling a cleaning: the first signal to
  `lanectl clean` ends it cleanly.
- `[[cleanup.sweeps]]`: a tool for what belongs to no workspace, run only while
  no build runs anywhere and every known workspace could be held;
  `cleanup.sweep_budget`.
- A wait says why on stderr: when `run` or `acquire --wait` begins to wait,
  when the reason or the holders change, and every `timing.wait_notice_every`
  seconds (60 by default) while nothing changes. A slot that comes after a wait
  says `got a slot after <time>`; one that was free at once says nothing. A
  wait that ran out says where the job stood. The job's record gets a `job_waiting` event when the kind of
  reason changes.
- A `run` called from inside the slot of a lease of the same class takes no
  slot of its own and records no job: its command runs in the slot above it.
  A lease of another class in between is passed over; a cleaning nearer than
  the lease it wants keeps it waiting for a slot of its own.
- Exit code 3 from `run` and `acquire` (with or without `--wait`): no slot can
  come by waiting, because no lane runs the class (a class other than `build`
  has no capacity until the settings give it one). The job is cancelled at once with the reason `unservable`.
- `lanectl history`: the jobs, with how long each waited and ran and how it
  stands or ended. Every job that has not ended is listed; of those that have,
  the newest `--limit` (50 by default) within `--since` (24 hours by default;
  `90s`, `15m`, `2h`, `3d`) are. `--owner` and `--workspace` narrow it, and the
  last line says how many jobs are listed and when the oldest was queued.
- `lanectl log`: the events of jobs and of the daemon as one list, oldest
  first, with `--since`, `--limit`, `--kind` and `--job`.
- `lanectl wait (--job ID | --lease ID | --owner NAME)`: follows jobs until
  they have ended, takes no slot and writes nothing, and prints one line for
  each as `history` does. A job whose process is gone counts as ended. Exit 0
  means it watched the jobs and they ended, whatever their own result; 2 means
  there was nothing to watch, because the job had ended already (its line is
  printed, and stderr says so); 1 means no record of what was named; 124 the
  time ran out; 128+n a signal. It says on stderr that it waits, and every
  `timing.wait_notice_every` seconds while it does. It is for the end of a job
  that another session runs; the end of a `run` started in the background is
  learned from the shell.
- `--wait-timeout none` for `run`, `acquire --wait` and `wait`: a wait that
  never gives up because of time. It ends when the slot comes (or the jobs
  end), on a signal, or when no slot can come by waiting. `timing.wait_timeout`
  stays a number of seconds.
- Light commands: a recipe's `light` list names commands that write build output
  but need no lease (`cargo check` and `cargo clippy` by default). The guard does
  not judge them, so they are never recorded or stopped; a cleaning still counts
  them as a process that may write, and a sweep as a build.
- A pattern of a recipe may say `lead` (the first word of the arguments, the
  subcommand, is one of these) and `script` (the file name of that first word is
  one of these), so that a script an interpreter runs can be named in the
  settings (`node /x/vitest.mjs`). The first word skips what starts with `-` or
  `+` and the value of each option in the recipe's `value_flags` (a list of its
  own, one per recipe; Cargo's options that take a value are listed by
  default).
- `heavy_add` and `light_add` in a recipe: patterns added after the list as it
  stands, so a build tool is added without rewriting the built-in list. A layer
  that writes `heavy` or `light` replaces the list of the layers below it, and
  its own adds go after it.
- Where the guard found a build when it first saw it: `status` and `log` say the
  workspace it was in, or its directory when it was in none of the workspaces
  lanectl knows, or why that is not known; `--json` has `place`, `cwd` and
  `workspace` for a build of `status` and for the events of the guard
  (`stray_seen`, `stray_cleared`, `stop_asked`, `stop_denied`, `process_stopped`).
  What was recorded before reads as `not_recorded`.
- The help for a coding agent says how to see whether the guard stopped a build
  that ended with 143 (`lanectl log --kind stop_asked --since 10m`).
- `guard.stop_scope` (`"process"`, the default, or `"tree"`; also
  `LANECTL_GUARD_STOP_SCOPE`): with `"tree"` the guard follows each process below
  a build outside a lease as a stray of its own, confirms it with the build, and
  in the mode `enforce` asks it to stop in the same steps, one process at a time.
  A process of another user, a build daemon, a light command, a program the user
  leaves alone, one a lease or a cleaning covers (or below a holder) and one the
  queue knows as someone's are left out, with what is below them. A process whose
  parent is gone is followed while its build was asked to stop and for a while
  after. `status` lists such a process under its build as `below pid N` (`--json`
  has `origin` and `root_pid`, and the place is `not_read`). Nothing changes
  until `guard.stop_scope` is written.
- What a running daemon was started with, in `status` and `config show
  --daemon`. A daemon reads its settings once, so a settings file changed since
  was invisible and `status` showed the settings of whoever asked. When it
  starts, the daemon now records the text of its settings file and the
  `LANECTL_*` variables it had, and the program it runs (path, version, and
  what the file looked like), in the write of its start (a new table
  `daemon_run`; a store written by this version cannot be opened by an older
  lanectl). Under `daemon: running` come two lines: `program:` says whether the
  file has been replaced (`replaced since the daemon started; it still runs the
  old one`), is gone, or cannot be told, and whether the lanectl that asks is the
  daemon's file; `settings:` says the daemon's are the same as this call reads,
  or that N differ and which, ten at most (`--json` all of them, as `config
  show --json` writes values). The guard and health blocks of `status` are now
  built with the daemon's settings, not the settings of the call; when the
  daemon left no record (one of an older lanectl), did not record (see below)
  or its record cannot be read, the line says so and the settings of the call
  are used, never silently. `lanectl config show --daemon` (also `--origin` and
  `--json`) prints the settings the daemon started with, or says why there are
  none and exits 0; it opens the store, and a plain `config show` still does
  not.
- `service status` and `service install` say how a definition differs: the
  program, a variable such as `LANECTL_STATE_DIR` (`LANECTL_STATE_DIR: /a ->
  /b`), or something else in the file. `--json` has `differs`, and
  `installed_path`, the `PATH` the service was installed with. An `install`
  over a definition that was the same but for its `PATH` says so (`the
  definition was the same apart from PATH, which is now the one of this
  shell`; `--json` has `"changed":"path"`).
- A daemon that cannot name its own program file starts all the same (a
  warning in its log), and `status` says nothing is known of whether the
  lanectl that asks is the daemon's file instead of failing.
- `lanectl inbox --owner NAME [--peek] [--all] [--json]`: when a git worktree is
  removed, every owner that had a job in it (or in a workspace inside it) within
  `notify.lookback` (7 days unless written) under a name it gave itself gets a
  note, written in the same transaction as the `worktree_removed` event. `inbox`
  prints the unread notes, oldest first, as lines of the time, the kind and what
  `log` says of the event, and marks them read in the same transaction (`--peek`
  marks none, `--all` lists the newest 50, read or not, and marks none); with no
  note it says `no notes for NAME`. The name lanectl gives a `run` that names no
  owner (`run-<pid>`) is never told, and nothing is written for a dry run, a
  `clean` or a sweep.
- A command that names its owner (`run --owner`, `acquire`, `wait --owner`,
  `keep --owner`, `unkeep --owner`) ends with one line on stderr when that owner
  has notes it did not read (`lanectl: 2 unread notes for agent-a; read them
  with: lanectl inbox --owner agent-a`), after the result is written. It changes
  neither stdout nor the exit code and marks nothing read; a command that names
  no owner says nothing, and a count that cannot be read is a warning in the log.
- `[notify]` and `[[notify.push]]` in the settings file. `notify.lookback`
  (seconds, 604800 unless written) and `notify.every` (seconds, 5 unless
  written) are longer than zero and shown by `config show`. A push rule has a
  `name`, `kinds` (kinds of events of the daemon, one or more), an `argv` (an
  absolute program and its arguments) and a `timeout` (seconds, 30 unless
  written). The daemon has a fourth loop that, every `notify.every` seconds,
  reads up to 100 events recorded after the last one it dealt with and runs, one
  at a time, the command of every rule that names the event's kind, in the order
  written, with `LANECTL_PUSH_SEQ`, `LANECTL_PUSH_KIND` and `LANECTL_PUSH_EXE`
  (the program the daemon was started as) added to its environment. Events from
  before a daemon first ran with a rule are not pushed. With no rule written the
  loop does nothing. A rule that names `daemon_started`, `daemon_stopped`,
  `push_failed` or a kind of event of a job, a program that is not an absolute
  path, a name used twice, no kind or a `timeout` of zero is refused naming its
  key.
- A command that could not be started, ended with a status other than 0 or ran
  past its `timeout` is recorded as the new kind of event `push_failed` (the
  `seq` of the event, the rule and why; `lanectl log --kind push_failed`) and is
  not run again for that event. A stop of the daemon is not a failure: it cuts a
  command short without recording anything, starts no other and leaves the event
  to the next daemon, which runs its rules again.
- `lanectl log --watch-seq SEQ` shows the one event of the daemon at that place
  of the record, whenever it happened, so that a push command can read the event
  it was run for (`"$LANECTL_PUSH_EXE" log --watch-seq "$LANECTL_PUSH_SEQ"
  --json`). It cannot be given with `--since`, `--kind`, `--job` or `--limit`; a
  place with no event is said on stderr and exits 1, as `wait` does for a job
  that is not there.
- A burst per class of a lane (`burst = { build = 3 }` under `[lanes.local]`)
  and `timing.burst_settle` (seconds, 60 unless written). When every slot
  within the capacity is held, the next job in line may take one more slot, up
  to the burst, while the health check finds memory and swap normal, readable
  and read within three daemon ticks, and at most one each `burst_settle`. A
  job that waits for this says why: `resources_short`, `resources_unknown` or
  `burst_settling` (with the time it ends). Such a grant is a `lease_granted`
  event with the detail `burst`. A running job is never stopped for it. A
  burst below the capacity of its class, or for a class with no capacity, is
  refused naming its key. With no burst written nothing changes.
- `status` writes `burst` after the class of a lease granted above the
  capacity, and its JSON gives such a lease `"slot":"burst"`.
- The log line of a reaction that ran says how its command ended (`exited 0`,
  `killed by signal 9`, or `could not start` and why); its JSON line has the
  same as `outcome`.
- A ledger of what holds disk space, written by the user in `[[holdings]]` of
  the settings file (never from the environment or a repository), and a census
  of what no holding accounts for. A holding has a `kind` (`build_output`,
  `work_copy`, `transcript`, `cache`, `container_store`, `log`) that fixes what
  it may carry; a combination it does not allow, a cap whose `high` is not above
  its `low`, or a length of time of zero is refused naming the key (for example
  `holdings[1].reclaim_when.idle_for`). A `cache` is reclaimed through the sweep
  it names when its `reclaim_when` says so (`above = { high, low }` or
  `idle_for`); a `container_store` runs a sweep with `{volume}` in its
  arguments once for each volume it names that no container uses; a doubt (a
  keep, a size or a time that could not be read, a volume in use) keeps the
  holding. A sweep that a holding names no longer runs as one of the cleanup's
  own; a sweep with `{volume}` that no container store names is refused.
- `[census]` (`scan`, `top`, `min_size`, `min_growth`) and `do = "census"` in a
  `[[health.schedule]]` run or a disk alert: the largest directories under the
  scan roots are measured, and a directory under no root of the ledger is
  recorded as `disk_unaccounted` when it is new or has grown by `min_growth`
  since it was last reported. The census only reads. A transcript or a log with
  `warn_above` is recorded as `holding_warned` when it goes above `high` and when
  it is back to `low` or under; a size that cannot be read changes nothing.
  `status` shows the last census.
- `lanectl clean` removes a `work_copy` holding whole, with everything in it,
  once its owner has ended, its `grace` has passed and nothing keeps it, and only
  with `cleanup.mode = "on"` (the default, `dry_run`, and `--dry-run` say which
  copies it would remove and hold and remove nothing). Its place in a run is
  after the holdings that can be reclaimed and before the other sweeps. An owner
  of `"job"` is the jobs run in the root or in a workspace inside it, ended when
  none is open; an owner of `"session:NAME"` is taken to have ended when no job
  of that name is open, which is an approximation, since lanectl holds no process
  of a session. An owner with no job at all is not known to have ended. A copy is
  kept, and `clean` says why, when a keep covers it or lies inside it, a process
  works inside it, another work tree is inside it, its root is a link or is not
  there or overlaps another holding's root, the user's home or lanectl's own
  settings or state directory, it is on another volume than a disk alert's, a
  lease, a waiting job or another cleaning holds it, or anything of this could not
  be read. The copy is held in the queue while it is removed, what changes fast is
  read again under the hold, and the owners who worked in it find a note in their
  inbox. A removal is recorded as `work_copy_removed`; `clean` has `work_copies` in
  its JSON and a line for each copy.
- `sweep_ran` and `sweep_skipped` say by which path the sweep ran: the cleanup's
  own, or the holding that names it.

### Changed

- A disk alert's reactions run in a reaction loop of their own, so freeing
  space never waits for another alert's order or a schedule that runs, and a
  disk order no longer cuts them short. In the disk's loop a critical order
  still cuts a warning one.
- The reclaim of space no longer measures anything. The walk starts at the
  fixed place of each `allow` rule, tells a resource by its name and the
  marker beside it in the same listing (no look per entry), never enters a
  resource it found, and reads the age of one from a few marker files in it.
  The reclaim removes in the order of deletion one place at a time, reads the
  free space of the disk again after each, and stops as soon as the need is
  met; git, and the look for a work tree deeper than directly inside, are
  asked only of the place about to be removed. What a walk found is kept in
  `space-found.json` in the state directory for six hours and used again for
  the same scope (a place gone is dropped; the scope is walked again when what
  was kept is used up and more is wanted). Sizes are read only by
  `clean --survey --sizes`.
- Monitoring is only a trigger. While a level stays short, its `on_alert` is
  due at every round of the daemon, not only when the alert is recorded: an
  entry runs when no order is running and its `min_interval` (now its
  cooldown, counted from its last start) has passed. `health.repeat_after`
  still sets how often a lasting alert is recorded and pushed again, and holds
  back no reaction. Nothing else holds a reaction back: a held lease, a build,
  a restart of the daemon or a change of the settings does not, and the first
  round that finds the level short orders it. Orders still run one at a time,
  each under its `timeout`, critical alerts before warnings before schedules,
  and a critical alert still stops a lower order. An order that finds another
  running is made again at the next round instead of waiting in memory.
- A schedule that finds the reaction loop busy is tried again at the next
  round (it was held back for 300 s); it is recorded as `busy` once for each
  due moment.
- `space_reclaimed` also says how long the reclaim took (`took`); a record
  written by an earlier version has none.
- A burst is judged by the OS memory pressure only. The memory available and
  the swap in use are capacity: a machine can have little of either free and
  still be under no pressure, so they no longer close or open the gate of a
  burst. Settings files written before keep loading unchanged: a lane with a
  burst and no `[health.pressure]` has the pressure watched with the default
  hold (60 s) and no command, and nothing is refused for its absence. Without a
  burst and without the table, the pressure is not watched. Saved state of an
  earlier build loads as before; the new gauge only adds records.
- Breaking: `lanectl clean` is now the reclaim of disk space, configured by
  `[space]` in the settings file (read from the file only; nothing is
  reclaimed without it), and the cleaning of workspaces, the sweeps, the
  holdings and the work copies are gone. It is resource management: it
  removes regenerable resources only, of the kinds `cargo_target`,
  `gradle_build`, `gradle_project` (build output), `node_modules`,
  `python_venv` (dependencies, each known by the project file beside it) and
  `cache` (`~/.cargo/registry`, `~/.cargo/git`, `~/.gradle/caches`,
  `~/.npm/_cacache`, `~/.nuget/packages`, `~/.cache/*`,
  `~/Library/Caches/*`). It never removes a worktree, a clone, source files
  or any other directory or file: it walks through them to find the
  resources inside, and removing worktrees stays the `worktrees` command and
  schedule. `[space]` has a scope (`root`, the home unless written, with
  `allow` and `deny` rules that say where to look; nothing is looked into by
  default and `deny` wins; an `allow` that names any other directory makes
  nothing in it removable but the resources inside), `recover_above`
  (`[health.disk]`'s when not written), `[[space.resources]]` (a build cache,
  its `kind`, the `locations` of its copies and how many `copies` to have),
  `[space.ages.<kind>]` (`idle_after`, `stale_after`) and `[space.claims]`.
  The need is `recover_above` minus the free space now. Each resource found
  is put in a band, taken in the order `stale`, `idle`, `recent`, `kept`,
  `claimed`, the largest first within a band. The pressure `warning` (the
  default, a disk alert's first level, a schedule) reaches `stale` and `idle`
  only; `critical` (`--critical`, a disk alert's `critical` level) reaches
  every band. A resource that git tracks files in (a committed `dist`, a
  vendored directory), one whose tracked files could not be read, one that
  holds a denied place, and build output or dependencies that hold a git work
  tree are never taken; git is asked again right before each removal. lanectl
  removes each resource itself and runs no program for it. A disk alert's and a
  schedule's `{ do = "clean" }` run the same reclaim, and the first signal
  stops it before its next removal.
- Breaking: the keys of the old cleaning are refused, in the settings file or
  as a `LANECTL_` variable, with an error that names the key and the `[space]`
  key to use instead: `cleanup.mode`, `cleanup.idle_after`, `cleanup.roots`,
  `cleanup.work_budget`, `cleanup.sweep_budget`, `[[cleanup.targets]]`,
  `[[cleanup.sweeps]]`, `[[holdings]]`, and a recipe's `artifacts`, `clean`
  and `output_clock`. `[cleanup]` keeps `max_hold` (how long a hold for a
  removal lasts) and `keep`.
- A keep now orders and no longer forbids: a place a keep touches is in the
  band `kept`, taken after every place that is not kept or claimed, and only
  by a `critical` reclaim.
- The census no longer knows holdings: it walks `census.scan` and records its
  largest directories (`disk_unaccounted` for one at or above
  `census.min_size`, again when it has grown by `census.min_growth`).
  `holding_warned` is gone.
- The events of the old cleaning are retired: `artifacts_purged`,
  `artifact_kept`, `clean_tool_ran`, `sweep_ran`, `sweep_skipped`,
  `sweep_removed`, `holding_warned` and `work_copy_removed`. An older history
  line of one of these kinds is read as a `retired` event, with its kind and
  its time only.
- The state file of an earlier build is upgraded when the daemon opens the
  store, not refused. A `state.json` of version 1 (written by builds before
  the records became the domain types) is copied to `state.json.v1`, the files
  `history/*.jsonl` are renamed to `*.jsonl.v1` (kept for a person to read, not
  converted: what ended before the upgrade is no longer in `history` and
  `log`), and a `state.json` of version 2 is written. What the daemon cannot
  observe again is carried: the keeps, the jobs that are queued or running, the
  active leases, the schedules, when each reaction and schedule was last
  started, the last use of each workspace, the notes counter and the push
  cursor, and the last watch seq (the greater of the file's and the history's,
  so no seq is given twice). The gauges, the sightings, what a reaction waits
  for, the loads of the leases, the census and the notes of the inbox are
  dropped and are observed again. A part that cannot be read fails the open
  naming `state.json` and the part, and leaves every file as it was. A crash
  during the upgrade is resumed by the next open.
- When `cleanup.roots` is set, it now limits what `clean` cleans: a workspace
  a job ran in that lies outside every root is skipped (a job run in the home
  directory no longer makes `clean` walk the home), and a workspace under a
  root that could not be read is skipped as well, with the root reported as
  unreadable. With no roots set, every workspace lanectl knows is looked into
  as before.
- The places the operating system protects in the home directory now keep out
  every walk of `clean` too (finding work trees under `cleanup.roots` and
  cleaning), not only the census.
- A `cleanup.roots` entry that is, or lies in, a protected place is refused
  naming `cleanup.roots`, the entry and the place, as a `census.scan` entry
  is.
- The store is plain files, and SQLite is gone: the daemon holds its state in
  memory and keeps it in `state.json` (written beside and renamed over) and in
  JSON Lines under `history/` (`jobs`, `events` and `watch`, files of 10,000
  lines, the newest 4 of each kept). The records are the domain types written
  as JSON. A `lanectl.db` of an earlier SQLite version is not read: the daemon
  starts with an empty store and leaves the file alone. The error kind
  `store_busy` (503) is gone. The status lines of a daemon that never started
  or is not running are gone: `status` only ever shows a running daemon.
- Breaking: the setting `timing.store_busy_timeout` (and its variable
  `LANECTL_TIMING_STORE_BUSY_TIMEOUT`) is removed, as there is no other
  writer of the store to wait for. The settings file refuses keys it does not
  know, so a file that still sets it fails to load until the line is deleted;
  the variable is ignored. `config show` no longer lists it.
- The daemon keeps the line: the waiting jobs, the leases and the holds of
  cleanings live in its memory, read from the store once when it starts, and
  it is the only writer of the history of jobs, leases and events. `run`,
  `acquire`, `release`, `heartbeat` and `wait` ask it over its loopback server
  and open no store. With no daemon to reach these commands stop with exit
  125 and say to start it with `lanectl service install`. The server lists
  the new endpoints and the schemas of their requests in `GET /schema`.
- Every command that reads or writes the store asks the daemon, so only the
  daemon opens it: `status`, `history`, `log`, `inbox`, `keep`, `unkeep`,
  `clean` and `worktrees` stop with exit 125 when no daemon answers, as the
  lane commands do, and print what they printed before. `clean` and
  `worktrees` run in the daemon, with the daemon's settings: an edit to
  `config.toml` applies to them once `lanectl service install` has started
  the daemon again. Their first Ctrl-C still stops the removal.
- `status` no longer compares the daemon's settings and program file with
  the caller's, since the daemon answers it: the lines of settings that
  differ, `(this lanectl is another file)` and `rebuilt with the defaults ..`
  are gone, and so are `caller`, `rebuilt_by`, `defaults_may_differ` and
  `differs` in its JSON. `config show --daemon` beside `config show` shows
  that difference.
- A `run` holds its slot through its connection to the daemon, as a stream
  that stays open, and no longer renews a heartbeat: when the connection
  closes, the daemon ends the lease. When the daemon restarts, the command of
  a `run` goes on, and the `run` offers its lease again every second; the new
  daemon grants nothing new for up to 10 seconds after it starts, so returning
  runs come first, and ends the leases of runs that did not come back. A slot
  held by a lease of `acquire` keeps its expiry across a restart.
- `history` and `wait` show the jobs as stored, no longer as a reclaim would
  leave them.
- The reactions of the health check run in an order of rank. An alert's order
  that finds the loop busy now waits and is run when the loop is free (a
  critical one before a warning one) and no longer is skipped as `busy`, unless
  its alert cleared meanwhile. An order of a `critical` alert stops the running
  order of a schedule or of a lower level at once (SIGTERM, then SIGKILL after
  `timing.signal_grace`), records `reaction_preempted` (JSON `detail`:
  `by_resource` and `by_level` name the critical alert) and, when steps were
  left, one `reaction_skipped` with the reason `preempted`, and runs in the next
  round. A stopped alert's order comes back and runs after it; a stopped
  schedule's waits for its next period. A schedule that cannot be handed on is
  still skipped as `busy` once and stays due. The cleaning of a critical disk
  alert no longer waits for the builds: it holds the workspaces nothing uses,
  goes on around the others, and runs a sweep whatever builds run. The store
  has no new migration.
- The `root` of a `work_copy` holding is the copy itself, the one directory that
  `lanectl clean` removes whole, and not a directory of copies: write one holding
  for each copy (`root = "/work/copies/agent-1"`, not `"/work/copies"`). Before
  this a `work_copy` was only accounted for and nothing was removed, so no
  existing setting moves anything; a root written as the parent of several copies
  is removed with them as soon as the mode is `on`, unless another work tree (a
  `.git` below the root) is found inside it.
- `log --json` shows two more fields on an event of the daemon: `seq`, its place
  in the record, and `to`, the owners whose inbox holds a note about it (empty
  when none does).
- The store has a new migration (`inbox` and `push_cursor`). Once this version
  has opened a state directory, a lanectl from before it can no longer open the
  store there: its schema is newer than that program.

- The `--owner` of `run`, `acquire` and `keep` no longer accepts a name of the
  form `run-<number>`: that is the name lanectl gives a `run` that names no
  owner. The `--owner` of `history`, `wait` and `unkeep` still accepts it.
- `service status` no longer says `differs` because the `PATH` of the shell
  that asks is not the one the service was installed with. The `PATH` of a
  definition is the installing shell's, for the commands the daemon starts, and
  is not compared; every other difference counts as before.
- The state directory lanectl makes, and any parent of it that was not there,
  is made with the mode 0700, and the database file with 0600 (with its `-wal`
  and `-shm`), by every command. A state directory or store that was already
  there is left as it is by every command but `lanectl daemon`, which makes the
  ones that are the user's, and that others can read, private before it records
  its settings (the text of a settings file and the `LANECTL_*` variables can
  hold a token), and says so in its log: other users can no longer read a store
  a daemon has started in. A daemon whose state directory or store is another
  user's, or could not be made private, still runs and records nothing of its
  settings; `status` says so.

- `cargo check` and `cargo clippy` are no longer judged by the guard: they are
  light commands. A cleaning still sees the workspaces they run in as in use,
  and a sweep as a build, as before. They no longer count in the builds shown
  below a lease in `status`.
- The heavy commands of Cargo are decided by the subcommand (the first word of
  the arguments after options and their values), not by any word among them:
  `cargo check -p test` is no longer heavy. A subcommand that follows an option
  that takes a value which `value_flags` does not list is read in any position
  and the command is light, so the guard does not judge it and a cleaning still
  counts it. A cargo command that was heavy before (it had one of the words
  anywhere, as `cargo fmt -p test` has `test`) is heavy or light now, so what a
  cleaning sees does not shrink; a command that was not heavy before is as it
  was.
- Cargo's own aliases are told apart too: `b`, `t` and `r` are heavy as `build`,
  `test` and `run` are, and `c` is light as `check` is.
- A `cargo check` below `rust-analyzer` was left alone as a build the guard
  does not judge, which a sweep counted whatever recipes it named. It is a light
  command now: a sweep counts it when its recipe is among the sweep's
  `blocked_by` or when `blocked_by` names none, and a cleaning counts it as a
  writer, as before. A `cargo build` below `rust-analyzer` is as before.
- `acquire` without `--wait` exits 3 instead of 2, and says `unservable` in
  JSON instead of `busy`, when no lane runs the class. 2 stays for a slot that
  is not free now.
- The documentation and `--help` now match what lanectl does: only a local lane
  exists, only the class `build` has a capacity by default, and a class no lane
  runs ends with 3 at once. `lanectl worktrees`, the exit codes of `wait` and
  `log --watch-seq`, every JSON `outcome`, the `LANECTL_CLEANUP_*` variables and
  the `timing` keys are described. No behaviour changed.

- When `clean` does not run a sweep because it could not be told whether a
  build runs, it now says why. The text names the processes whose command could
  not be read, with the name the process table gives each (`the command of pid
  9711 (rustc) could not be read`), or says that the processes could not be
  listed, and counts the ones it does not name (at most eight are named). In
  JSON, `skipped` for `builds_unknown` has `unsure`, a list of `{"why":
  "command", "pid", "started_at_micros", "name"}` and `{"why": "listing"}`, and
  `more`. The same goes into the record of the daemon, and `log` says it: the
  `detail` of a `sweep_skipped` event is now `<name>: <why it did not run>`
  instead of the sweep's name alone, in `log --json` too, so a `[[notify.push]]`
  command that reads the `detail` gets the new text. Whether a sweep runs is
  decided as before. A record written by an earlier version is read as before and
  says only that it could not be told.

### Removed

- The census: `[census]`, `{ do = "census" }` in a disk alert's `on_alert` or
  a `[[health.schedule]]` run, the walk of the largest directories, the
  `disk_unaccounted` event and `health.census` of `status`. A settings file
  (or a `LANECTL_CENSUS` variable) that still writes the table is refused
  naming `census`, and an entry that still writes the `do` is refused naming
  its `do`; both say it was removed and that `lanectl disk` shows when the
  free space fell. A store that kept a census still loads, with it passed
  over, and `disk_unaccounted` events and time limits of a census in the
  history are read back as retired records.
- `when` (`always` or `quiet`) of an `on_alert` entry and of a
  `[[health.schedule]]`. A settings file that still writes it is refused
  naming its key (`health.disk.on_alert[0].when`, `health.schedule[0].when`):
  remove it. A reaction is no longer held for a quiet machine.
- The reasons `too_soon` and `not_quiet` of `reaction_skipped`: an entry in its
  cooldown is simply not due and records nothing. Such events written by an
  earlier version are read back as retired `reaction_skipped` records.
- The list of reactions that wait in `status` (`health.waiting`) and what an
  overdue schedule waits for (`Overdue.waiting`): nothing waits any more. The
  record of a reaction keeps only its last start; a record an earlier version
  wrote with what it waited for still loads.
- The removal of git worktrees: `lanectl worktrees`, the table `[worktrees]`
  (`git` and `[worktrees.projects.<name>]`), a schedule's `{ do = "worktrees" }`
  and its `project`, and the event `worktree_removed`. lanectl removes only
  regenerable resources (build output, dependencies, caches); a worktree no
  longer used is for its owner to remove.
- Keeps: `lanectl keep`, `lanectl unkeep`, `cleanup.keep`, the band `kept`,
  `keeps` in `status`, and the events `workspace_kept` and `workspace_unkept`.
  The bands are `stale`, `idle`, `recent` and `claimed`: a live lease's claim
  is the only thing that holds a place back.
- The inbox: `lanectl inbox`, the notes for owners, the line about unread notes
  at the end of a command that names its owner, `notify.lookback`, and `to` in
  an event of `log`.
- A settings file that still writes `cleanup.keep`, a `[worktrees]` table,
  `notify.lookback`, `LANECTL_CLEANUP_KEEP`, or a schedule step `do =
  "worktrees"` or with a `project` is refused naming the key; nothing replaced
  them. `keep`, `unkeep`, `inbox` and `worktrees` are commands clap does not
  know (exit 125). A `state.json` with keeps, notes or the record of a removed
  worktree still loads: they are dropped, and their old events are read as
  retired.

### Fixed

- `lanectl worktrees` no longer removes a worktree that holds files git
  ignores other than build output and caches (a `.env`, local settings, data,
  notes): `.gitignore` says what is not shared, not what may be deleted. Such
  a worktree is kept with the reason `IgnoredNotCache`, and one whose ignored
  files cannot be read is kept too. Only `target/` (next to a `Cargo.toml`),
  `build/` (next to a Gradle script), `.gradle/`, `node_modules/` (next to a
  `package.json`), `.venv/`, `__pycache__/` and `.DS_Store` may go with a
  worktree.
- The census no longer enters the places macOS protects in the home directory
  (`Desktop`, `Documents`, `Downloads`, `Pictures`, `Movies`, `Music`, `Public`,
  and in `Library`: `Mobile Documents`, `CloudStorage`, `Mail`, `Messages`,
  `Safari`, `Calendars`, `Containers`, `Group Containers`,
  `Application Support/AddressBook` and `Photos`), so walking a scan root in
  the home no longer makes macOS ask for permission. Such a directory is
  counted as the entry it is and never opened; `status` lists it as "not looked
  at (protected place)", a reason of its own that is not "could not tell", and
  the directories above it as "not all counted"; `status --json` has them as
  `withheld` (`dir`, `why`: `protected`, `short_of_protected` or
  `home_unknown`). A scan root that is, or lies in, such a place is refused in
  the settings, naming the root and the place. When the home directory is not
  known (`HOME` unset or not an absolute path), no scan root is walked and the
  result says so (`home_unknown`). Linux has no such places and walks as before.
  A store written by an earlier version gains the table `census_withheld`.
- A critical disk alert is no longer dropped while the reaction loop is busy
  with a long command or schedule: it waits at the front of the line, stops a
  lower order that runs, and its cleaning runs even while builds run.
- `lanectl service install` on macOS, when the service is already registered,
  no longer fails with `launchctl bootstrap` exit status 5 and leaves the daemon
  stopped. It now waits until launchd says the old job is gone (up to 10 seconds)
  before it loads the new one, stops with an error that says what remains when
  the job does not go, and says that the old registration was taken out and the
  new definition was not loaded when the load itself fails.
- `lanectl clean` no longer keeps a workspace as "could not be told" because a
  build ended before its working directory was read. Such a process writes
  nothing and is no longer counted as a doubt; one whose directory could not be
  read still is. On a busy machine, where builds start and end all the time,
  `clean` could remove nothing.
