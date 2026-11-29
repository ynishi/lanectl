# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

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
- `[health.env]`: variables for the commands of every alert, laid over the
  daemon's environment; a `PATH` there is also where the program is looked up.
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
  come by waiting, because no lane runs the class or every lane that does is
  off. The job is cancelled at once with the reason `unservable`.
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

### Changed

- `acquire` without `--wait` exits 3 instead of 2, and says `unservable` in
  JSON instead of `busy`, when no lane runs the class or every such lane is off.
  2 stays for a slot that is not free now.

### Fixed

- `lanectl service install` on macOS, when the service is already registered,
  no longer fails with `launchctl bootstrap` exit status 5 and leaves the daemon
  stopped. It now waits until launchd says the old job is gone (up to 10 seconds)
  before it loads the new one, stops with an error that says what remains when
  the job does not go, and says that the old registration was taken out and the
  new definition was not loaded when the load itself fails.
