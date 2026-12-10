//! The long help texts, with every number they state read from where the
//! number is decided.
//!
//! A help text says a default or a limit in words, so the number in it is
//! taken from the core's constant (or from `Timing::default()`), and an exit
//! code from the constants of [`super::exit`], and handed to `format!` by name. This module decides no value: it reads them, and a
//! default that changes there changes here with it. A text is written as clap's
//! derive writes a doc comment: a paragraph is one line of words, paragraphs are
//! apart by an empty line, and a short text has no full stop at its end.

use lanectl::app::settings::{
    DEFAULT_CONFIRM_AFTER, DEFAULT_GIT, DEFAULT_GRACE, DEFAULT_LISTEN, DEFAULT_LOOKBACK,
    DEFAULT_PUSH_TIMEOUT, Timing,
};
use lanectl::app::{ALL_LIMIT, ROUND_EVENTS};
use lanectl::domain::history::{DEFAULT_BACK, RecordLimit};
use lanectl::domain::job::Priority;
use lanectl::domain::time::Span;
use lanectl::infra::config_toml::environment_settings;

use super::exit::{
    EXIT_BUSY, EXIT_LANECTL, EXIT_NOT_EXECUTABLE, EXIT_NOT_FOUND, EXIT_NOTHING_TO_WATCH, EXIT_OK,
    EXIT_OVER_LIMIT, EXIT_REFUSED, EXIT_SIGNAL_BASE, EXIT_UNSERVABLE, EXIT_WAIT_TIMEOUT,
};

/// The units a length is told in, the largest first, with the number of
/// seconds in one.
const UNITS: [(u64, &str); 4] = [
    (86_400, "day"),
    (3_600, "hour"),
    (60, "minute"),
    (1, "second"),
];

/// A length of time in words: in the largest unit that divides it (days,
/// hours, minutes or seconds), with the unit in the singular when the number is
/// 1. A single day is told in hours, so that a day reads as `24 hours`.
fn length(span: Span) -> String {
    let secs = span.as_secs();
    if secs == 0 {
        return "0 seconds".to_owned();
    }
    let (size, unit) = UNITS
        .iter()
        .copied()
        .find(|&(size, unit)| secs.is_multiple_of(size) && (unit != "day" || secs / size > 1))
        .unwrap_or((1, "second"));
    let count = secs / size;
    if count == 1 {
        format!("{count} {unit}")
    } else {
        format!("{count} {unit}s")
    }
}

/// What `lanectl --help` ends with: what a coding agent does with the command,
/// read without any other document.
pub fn agent() -> String {
    format!(
        "\
For a coding agent:
  Put `lanectl run --` in front of every heavy build or test command, and do
  not start one without it:

      lanectl run -- cargo test --workspace

  It waits for a slot, runs the command and gives the slot back. The output and
  the exit code are the command's own. While it waits, stderr says why, so a
  quiet command is not a stuck one. {timeout} means the wait for a slot ran out
  and the command did not run: `lanectl status` shows who holds the slot; try
  again later. {unservable} means no slot can come by waiting (no lane runs the class):
  do not retry, change the class. {lanectl} means lanectl itself failed: read its message, do not retry
  blindly.

  The slots are counted per class. When the settings give a class of its own
  to a kind of work (end-to-end tests, a check of the real program), name it:
  `lanectl run --class e2e -- cargo test --test e2e`. Without `--class` the
  class is the one the recipes give. `lanectl config show` lists the classes
  of each lane (`lanes.local.capacity.<class>`).

  When the work is not one command (a server, several steps), hold the slot
  yourself and give it back when done:

      lease=$(lanectl acquire --owner NAME --pid PID --wait \"what the work is\")
      lanectl release --lease \"$lease\" --result \"how it ended\"

  PID is a process that lives as long as the work; when it is gone the slot is
  free again, so a forgotten release does not block others.

  A `run` you start in the background ends as any process you started does:
  you learn it from the shell (`wait $!` gives its exit code) or from the
  harness that runs it in the background. Give it no limit on the wait for its
  slot, so that it does not give up while others hold the slots:

      lanectl run --wait-timeout none -- cargo test --workspace &
      wait $!

  `lanectl wait` is for the end of a job that another session runs: it follows
  a job, the job of a lease, or the jobs asked for under a name, takes no slot
  and writes nothing. It ends when every job it began with has ended, and
  prints them as `history` does (how long each waited and ran, and how it
  ended). Exit {ok} means it watched them and they ended, whatever their own
  result. {nothing_to_watch} means there was nothing to watch, because the job had ended
  already (the job is printed); {refused} means no record of what was
  named; {timeout} the time ran out (`--wait-timeout SECS`, {wait_timeout} seconds by default,
  or `none`); {signal}+n a signal. A job whose process is gone counts as ended.
  `wait --owner NAME` may see an old job of the same name when a name is used
  again; name what you wait for by `--job` or `--lease` when you can.

  `lanectl history` lists the jobs (those that have not ended, and the newest
  that have, with how long each waited and ran) and `lanectl log` lists the
  events of jobs and of the daemon, oldest first; `--since 2h` and `--limit N`
  narrow both.

  Each command prints its result as one line of JSON on stdout (`run` after
  the command's own output), and each line lanectl writes on stderr is
  `lanectl: ` and one JSON value: a note while it waits, a warning, or the
  error with its causes.

  When a git worktree you worked in is removed, you are told. Name yourself
  with `--owner NAME` on `run` (or `acquire`, or `keep`), the same name every
  time; a command that names an owner ends with a line on stderr when that
  owner has notes it did not read:

      lanectl: {{\"unread\":{{\"count\":1,\"owner\":\"agent-a\"}}}}

  `lanectl inbox --owner NAME` prints the notes, oldest first, and marks them
  read (`--peek` does not mark them, `--all` lists the newest {all_limit} whether read or
  not). The name lanectl gives a `run` with no `--owner` is never told.

  Builds started without `lanectl run` are recorded by the daemon and shown by
  `lanectl status`, which also shows a disk, memory, swap or memory pressure that the daemon
  watches (or a group of processes) and finds short. If a build ended with 143, see whether the guard
  stopped it: `lanectl log --kind stop_asked --since 10m`.

  Keep a workspace whose build output must stay, so that `lanectl clean` never
  removes it, and take the word back when it need not:

      lanectl keep /work/main --until 2026-12-01T09:00:00Z
      lanectl unkeep /work/main

  A keep on a directory inside a workspace protects that directory, and the
  rest of the workspace is cleaned around it. Two agents that keep one
  directory do not undo each other: name yourself with `--owner NAME` on both
  commands (the default owner is `user`).

  Every command above but `config` asks the daemon, which keeps the line and
  the record; with no daemon running they exit {lanectl} and say so. The daemon is not started by them. A person runs it once to
  keep it running: `lanectl service install` registers it with launchd or
  systemd as a service of the user (no root), `lanectl service status` shows
  whether it runs and whether the registration is out of date after an
  upgrade, and `lanectl service uninstall` removes it. `--print` shows what
  `install` and `uninstall` would write and run, and does neither.

Settings:
  `lanectl config show --origin` prints every setting and where its value came
  from. `lanectl config show --help` says where the settings file is and how to
  write it.",
        wait_timeout = Timing::default().wait_timeout().as_secs(),
        all_limit = ALL_LIMIT,
        ok = EXIT_OK,
        refused = EXIT_REFUSED,
        nothing_to_watch = EXIT_NOTHING_TO_WATCH,
        unservable = EXIT_UNSERVABLE,
        timeout = EXIT_WAIT_TIMEOUT,
        lanectl = EXIT_LANECTL,
        signal = EXIT_SIGNAL_BASE,
    )
}

/// The keys an environment variable can write, a line for each with its
/// variable. The keys are in a column as wide as the longest. The core decides
/// which keys and which variables; this only sets them out.
fn environment_list() -> String {
    let settings = environment_settings();
    let width = settings
        .iter()
        .map(|setting| setting.key.len())
        .max()
        .unwrap_or(0);
    settings
        .iter()
        .map(|setting| format!("    {:<width$}  {}", setting.key, setting.variable))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What `lanectl config show --help` ends with: where the files are and how a
/// setting is written. The rule itself is in `lanectl-core`'s `config_toml`.
pub fn settings() -> String {
    format!(
        "\
Places (the first one that is set wins):
  settings file  $LANECTL_CONFIG
                 $XDG_CONFIG_HOME/lanectl/config.toml
                 $HOME/.config/lanectl/config.toml
  store          $LANECTL_STATE_DIR
                 $XDG_STATE_HOME/lanectl
                 $HOME/.local/state/lanectl

  The settings file is TOML and may be absent; a file named by LANECTL_CONFIG
  must exist. A file inside a repository or the current directory is not read.

The settings file:
  Each setting `config show` prints is a key of the file. For example
  `lanes.local.capacity.build = 2` is written as

      [lanes.local]
      capacity = {{ build = 2 }}            # two builds at a time
      burst = {{ build = 3 }}               # optional: a third while the memory pressure is normal; at least the capacity
                                          # (the pressure is watched for it, with [health.pressure] or without)

      [timing]
      wait_timeout = 600                  # seconds
      probe_timeout = 10                  # seconds the daemon waits for one read of disk, memory, swap or the memory pressure
      wait_notice_every = 60              # seconds between \"still waiting\" lines of a wait that has nothing new to say
      burst_settle = 60                   # seconds after a slot above the capacity before the next one

      [max_hold]                          # seconds a run may hold its slot, by class; \"none\" for no limit
      rust = 1800                         # not written: 3600 for build and rust, none for server and others

      [recipes.cargo]                     # applies where Cargo.toml is found
      env = {{ CARGO_BUILD_JOBS = \"4\" }}    # added to the command `run` starts

      [recipes.bazel]                     # a recipe of your own
      detect = [\"MODULE.bazel\"]
      class = \"build\"
      heavy = [{{ program = [\"bazel\"], any_arg = [\"build\", \"test\"] }}]

      [guard]                             # builds outside a lease, seen by the daemon
      mode = \"shadow\"                     # off | shadow | enforce; shadow only records, enforce stops
      confirm_after = 15                  # seconds; at least twice timing.guard_tick
                                          # (not written: {confirm_after} s, or twice the guard tick when longer)
      stop_grace = 10                     # seconds a build asked to stop has before it is killed (enforce)
      stop_scope = \"process\"              # process | tree; tree also stops what runs below a build (enforce)

      [health]                            # resources the daemon watches (none by default)
      repeat_after = 900                  # seconds between repeats of an alert that goes on

      [health.disk]                       # written only for a resource you want watched
      path = \"/\"                          # absolute; the volume that holds it
      below = \"10GiB\"                     # short below this (KiB, MiB, GiB, TiB, or bytes)
      recover_above = \"12GiB\"             # recovered above this; at least `below`
      hold = 60                           # seconds it stays short before the alert; 0 at once
      on_alert = [{{ do = \"command\", argv = [\"notify-send\", \"disk is low\"] }}]

      [health.disk.critical]              # a second level, past the first; the same fields but `path`
      below = \"5GiB\"                      # lower than the rule's `below`
      recover_above = \"6GiB\"              # not higher than the rule's `recover_above`
      hold = 0                            # not written: the rule's own `hold`
      on_alert = [{{ do = \"clean\" }}]       # while it alerts the first level says and runs nothing

      [health.disks.data]                 # another disk, watched as `disk:data`; its `path` must differ
      path = \"/Volumes/data\"
      below = \"50GiB\"
      recover_above = \"55GiB\"

      [health.swap]                       # short ABOVE `above`, recovered BELOW `recover_below`
      above = \"8GiB\"
      recover_below = \"6GiB\"
      on_alert = [{{ do = \"command\", argv = [\"/opt/tools/bin/restart-build-daemons\"], when = \"quiet\", min_interval = 3600, timeout = 300 }}]
                                          # a script of yours; only when quiet, at most once an hour, 300 s at most

      [health.memory]                     # short BELOW `below`; a size or a share of the total, one unit for the rule
      below = \"15%\"                       # a whole number 0 to 100 and a percent sign (only memory takes one)
      recover_above = \"20%\"

      [health.pressure]                   # the memory pressure the operating system reports: normal, elevated, critical
      hold = 30                           # seconds it stays elevated before the alert; it has no limits to write
      on_alert = [{{ do = \"command\", argv = [\"notify-send\", \"memory pressure\"] }}]

      [health.pressure.critical]          # alerts at the stage critical; written only with the table above
      hold = 0                            # not written: the rule's own `hold`

      [health.processes.java]             # the resident memory of the processes that `match`, summed; watched as `processes:java`
      match = [{{ program = [\"java\"] }}]    # one or more; each takes `program`, `any_arg` and `no_arg` (whole words)
      older_than = 10800                  # seconds; only processes that have run longer count (optional)
      larger_than = \"1GiB\"                # only processes that hold more count (optional)
      above = \"16GiB\"                     # short above this sum; the same fields as swap, with `on_alert` commands only
      recover_below = \"14GiB\"

      [cleanup]                           # what `lanectl clean` and a disk alert's {{ do = \"clean\" }} do
      mode = \"dry_run\"                    # off | dry_run | on; only `on` removes anything
      idle_after = 1800                   # seconds a workspace must have gone unused (0 is allowed)
      max_hold = 1800                     # seconds a workspace is held while it is cleaned, at most
      keep = [\"/work/main\"]               # absolute paths whose build output is never removed
      roots = [\"/work\"]                   # absolute directories to look for git work trees under (none by default)
      work_budget = 900                   # seconds the work of one workspace may take once held (default: from max_hold and timing.signal_grace; `config show` prints it)
      sweep_budget = 900                  # seconds a sweep may take once every workspace is held (default: from max_hold and timing.signal_grace; `config show` prints it)

      [[cleanup.targets]]                 # the work trees at or below `under` are cleaned by this tool instead
      under = \"/work/big\"
      tool = {{ program = \"/opt/tools/bin/cleaner\", args = [\"--clean\", \"{{workspace}}\"], scope = \"workspace\" }}

      [[cleanup.sweeps]]                  # a program for what belongs to no workspace; runs only when no build runs anywhere
      name = \"caches\"
      program = \"/opt/tools/bin/free-caches\"   # absolute path
      args = []                           # no {{workspace}} or {{place}}: a sweep is given no directory
      frees = \"/\"                         # absolute; the volume it frees space on, and where it starts
      blocked_by = [\"gradle\"]             # recipes whose heavy processes stop it (default: every recipe)

      [[cleanup.sweeps]]                  # a sweep that only removes is not written with a shell: name what goes
      name = \"gradle-old\"
      frees = \"/home/me/.gradle/caches\"   # absolute; the entries are relative to it, and it is not removed itself
      remove = [\"8.12/transforms\", \"build-cache-1\"]   # one of program, remove (relative paths) or `empty = true` (everything in `frees`)

      [[holdings]]                        # what holds disk space; read from this file only (none by default)
      name = \"claude-transcripts\"         # used once
      kind = \"transcript\"                 # build_output | work_copy | transcript | cache | container_store | log
      root = \"/home/me/.claude/projects\"  # absolute; used once
      warn_above = {{ high = \"30GiB\", low = \"20GiB\" }}   # transcript and log only: `holding_warned` above high, and when back to low

      [[holdings]]
      name = \"gradle-cache\"
      kind = \"cache\"                      # reclaimed by `lanectl clean` through the sweep it names
      root = \"/home/me/.gradle/caches\"
      sweep = \"gradle-caches\"             # a [[cleanup.sweeps]] entry that no other holding names
      reclaim_when = {{ above = {{ high = \"15GiB\", low = \"8GiB\" }} }}   # or {{ idle_for = 604800 }}

      [census]                            # without it the census does not run
      scan = [\"/home/me\"]                 # absolute directories to walk (not in a protected place, see below)
      top = 30                            # how many of the largest directories (1 to 1000)
      min_size = \"2GiB\"                   # what no holding accounts for, below this, is not reported
      min_growth = \"1GiB\"                 # a reported directory is reported again when it grew this much

      [recipes.cargo]                    # the directories a recipe's build writes output to
      artifacts = [{{ dir = \"target\", beside = [\"Cargo.toml\"], cachedir_tag = true }}]
      output_clock = \"trusted\"            # their time shows a build (default \"untrusted\"; written with `artifacts`)

      [notify]                            # telling owners that a worktree they worked in was removed
      lookback = {lookback_secs:<25}# seconds; an owner whose last job in it is no longer ago than this is told ({lookback})
      every = 5                           # seconds the daemon waits between two rounds of pushing events

      [[notify.push]]                     # a command the daemon runs for each event of these kinds (none by default)
      name = \"tell-agents\"                # used once
      kinds = [\"worktree_removed\"]        # one or more kinds of event of the daemon (`lanectl log --help` lists them)
      argv = [\"/abs/path/to/notify\"]      # an absolute program and its arguments
      timeout = 30                        # seconds the command may run, longer than zero ({push_timeout} unless written)

      [daemon]                            # how commands reach the daemon
      listen = {listen:<27}# 127.0.0.1:PORT or [::1]:PORT only (its server has no access control); port 0 lets the system choose

  This example does not list every key. A key that is not here is in the output of
  `config show` and in the crate documentation; so are the tables `[defaults]`,
  `[[health.schedule]]`, `[worktrees.projects.NAME]` and `[[notify.push]]`.
  A `[[holdings]]` entry takes only the fields its kind allows (a `container_store`
  also has `engine`, `volumes`, `sweep` and `reclaim_when`, and its sweep has
  `{{volume}}` in its `args`, run once for each volume that no container uses; a
  `work_copy` has `owner`, `\"job\"` or `\"session:NAME\"`, and `grace`, and its
  `root` is the copy itself, which `lanectl clean` removes whole once its owner
  has ended and the grace has passed); a field
  the kind does not take is refused naming its key. A disk alert's `on_alert`
  and a `[[health.schedule]]` run also take `{{ do = \"census\" }}`.
  On macOS the census never opens the places the system protects in the home
  (`Documents`, `Desktop`, `Downloads`, `Pictures`, `Movies`, `Music`, `Public`,
  and in `Library` `Mobile Documents`, `CloudStorage`, `Mail`, `Messages`,
  `Safari`, `Calendars`, `Containers`, `Group Containers`,
  `Application Support/AddressBook` and `Photos`): `status` lists them as not
  looked at (protected place) and the directories above them as not all
  counted, and a `scan` root in one of them is refused. With the home not known
  no root is walked, and `status` says so.
  A `[[health.schedule]]` entry has an `every` (seconds) or an `at` (daily, as in
  `at = \"03:00+09:00\"`; the offset from UTC is required), not both.

  [health.pressure] is the one measure of load: the stage of the memory
  pressure that the operating system itself reports (on macOS the sysctl
  `kern.memorystatus_vm_pressure_level`, on Linux `/proc/pressure/memory`, which
  needs a kernel with PSI: without it the pressure cannot be read and a burst
  never opens). It has no limits: the first level alerts at `elevated`, `critical`
  at `critical`, and each recovers below its stage. A lane's `burst` opens only
  while the stage is normal. Settings with a `burst` and no [health.pressure]
  still load: the pressure is watched with a `hold` of 60 and no command.
  [health.memory] and [health.swap] stay as watches of capacity and do not
  decide a burst.

  [health.memory] has `below` and `recover_above` like the disk, and
  [health.memory.critical], [health.swap.critical] and
  [health.processes.<name>.critical] are written as the disk's. A limit that
  could never be passed on the way back (swap or a group recovering below 0, a
  rule short below that recovers at 100%) is refused. `on_alert`
  commands run as you, from the daemon, and come only from this file.
  `when = \"quiet\"` runs an entry only when no lease is held, no job waits, no
  cleaning holds a workspace and no build runs (an idle build daemon is not a
  build); `min_interval` is the least number of seconds between two starts, and
  `timeout` how long it may run. lanectl runs the command and records how it
  ended; what the command restarts or stops is its own. The
  disk's `on_alert` also takes `{{ do = \"clean\" }}`, which cleans the workspaces on
  the volume that ran short; memory, swap and the memory pressure refuse it. The directories a
  cleaning may remove are only the `artifacts` of recipes, which come only from
  this file as well. `cleanup.keep` and `cleanup.roots` are set in this file;
  `lanectl keep` declares the same kind of keep from the command line.
  `cleanup.roots` is where `lanectl clean` looks for work trees
  that no job was run in: nothing is looked for until you write it. Once it is
  written, a workspace a job was run in outside every root is not cleaned
  either (it is reported as outside the roots). A root that is or lies in a
  place the operating system protects (`Desktop`, `Documents` in the home, ..) is
  refused, as a `census.scan` root is. A recipe's
  `output_clock` says whether the time its output was last written shows that a
  build ran (the built-in cargo recipe is `trusted`; a layer that writes
  `artifacts` without it makes it `untrusted`). A recipe's output can be taken
  away by a program instead (`[recipes.<name>.clean]` with `tool = {{ program,
  args, scope }}`), and so can that of the work trees under a directory
  (`[[cleanup.targets]]`): the program is an absolute path, `scope =
  \"workspace\"` runs it once and its args hold `{{workspace}}`, `scope =
  \"place\"` runs it for each place and its args hold `{{place}}`. It runs under
  the hold of the workspace, only in a directory that holds no keep and no other
  work tree, and what it removes is its own promise; it is a tool for removing
  what a build left, not a build, and takes no slot. These come only from this
  file.

  A sweep (`[[cleanup.sweeps]]`) is a program for what belongs to no workspace,
  such as a cache every build system shares. It runs after the workspaces, and
  only when no build runs anywhere on the machine (a build daemon does not
  count, and what you name in `blocked_by` narrows it to the recipes you list)
  and every workspace lanectl knows could be held: while it runs, a job for any
  of them waits, for at most `cleanup.sweep_budget`. A keep on `frees`, above
  it or inside it stops it.
  It is not a tool of a workspace: it is given no directory (`{{workspace}}` and
  `{{place}}` are refused), its program is an absolute path, `frees` is the
  absolute directory of the volume it frees space on (a disk alert runs only the
  sweeps whose `frees` is on the volume that ran short) and is where it starts,
  and its name is used once. What a program sweep removes, and whether it stops
  build daemons, is its own: that is your choice. A name in `blocked_by` that is
  no recipe is refused. Without a sweep nothing of this happens.

  A sweep that only removes is not a program: write `remove = [\"a/b\", ..]`
  (relative paths of plain names, in `frees`; none twice or inside another) or
  `empty = true` (everything directly in `frees`, not `frees` itself) in place
  of `program` and `args`, and lanectl removes it itself, under the same hold
  and the same conditions, only with `cleanup.mode = \"on\"` (`--dry-run` says
  what it would remove). It first checks where `frees` stands: a plain directory
  that overlaps no holding's root, nor the home, settings or state directory,
  or the sweep is not run. Then each entry is removed without following a link,
  leaving a directory that is another volume's mount, and stopping between two
  entries when `cleanup.sweep_budget` is over or the cleaning is cancelled. A
  link on the way, an entry outside `frees` or on another volume is refused and
  nothing more is removed; a name `empty` cannot remove (a link, a name that is
  not UTF-8) is left and counted. A read-only directory is not changed to be
  removed: that entry fails.

  A push rule (`[[notify.push]]`) has the daemon run a command for each event of
  the kinds the rule names, in the order the events were recorded, one command
  at a time and apart from the daemon's other work (every `notify.every`
  seconds, up to {round_events} events a round). The command is an absolute program and its
  arguments, run as you in the environment of the daemon with three more
  variables: LANECTL_PUSH_SEQ (the place of the event in the record),
  LANECTL_PUSH_KIND (its kind) and LANECTL_PUSH_EXE (the lanectl that runs the
  daemon, so the command does not depend on a `PATH` that may hold another one;
  it is not given when the daemon could not name its own program file by an
  absolute path).
  It reads the event, and the owners that have a note about it, from lanectl:

      #!/bin/sh
      # /abs/path/to/notify: keep one line of JSON for each event
      \"$LANECTL_PUSH_EXE\" log --watch-seq \"$LANECTL_PUSH_SEQ\" >> /abs/path/to/pushed.jsonl

  A command that cannot be started, ends with a status other than 0 or runs
  past its `timeout` is not run again for that event: `push_failed` is
  recorded (`lanectl log --kind push_failed`). The events that were recorded
  before the daemon first ran with a rule are not pushed; a stop of the daemon
  that cuts a command short leaves its event to be pushed again by the next
  daemon. A rule that names `daemon_started`, `daemon_stopped`, `push_failed` or
  a kind of event of a job is refused. These keys come only from this file.

  `daemon.listen` is where the daemon's local server listens. Any host other
  than 127.0.0.1 and [::1] (a name such as localhost, 0.0.0.0, another address)
  is refused naming the key. The daemon writes the address it got, with the
  port the system chose, to `daemon.addr` in the store directory, and the
  commands read it there.

  A key that does not exist is an error, so a misspelt key is reported.

The environment:
  A key listed below can also be set by a variable: LANECTL_ and the key in
  capitals with `.` as `_`, so `timing.wait_timeout` is
  LANECTL_TIMING_WAIT_TIMEOUT. The command line wins over the environment, and
  the environment over the file. Any other key is set in the file only.

{environment}",
        environment = environment_list(),
        confirm_after = DEFAULT_CONFIRM_AFTER.as_secs(),
        lookback_secs = DEFAULT_LOOKBACK.as_secs(),
        lookback = length(DEFAULT_LOOKBACK),
        push_timeout = DEFAULT_PUSH_TIMEOUT.as_secs(),
        round_events = ROUND_EVENTS,
        listen = format!("\"{DEFAULT_LISTEN}\""),
    )
}

/// The long help of `run`.
pub fn run() -> String {
    format!(
        "\
Take a slot, run a command in it, and give the slot back.

Waits in line when no slot is free. The command's own output goes to \
this process's stdout and stderr; then the report of the run (how it \
ended, how long it waited and ran) is printed as one line of JSON on \
stdout.

While it waits, stderr says why, one `lanectl: <json>` note at a time: \
when the wait begins, when the reason changes or another job takes the \
slot, and every `timing.wait_notice_every` seconds ({notice_every} by default) \
while nothing changes; a slot that came after a wait is told with how \
long it took, and one that was free at once is not told. The \
wait ends after `--wait-timeout` seconds \
(`timing.wait_timeout` by default); the command does not run then. \
`--wait-timeout none` never gives up because of time: the wait ends when \
the slot comes, on a signal, or when no slot can come by waiting.

Called from inside a command that `lanectl run` or `acquire --pid` \
started, for a slot of the same class, it takes no slot of its own: the \
command runs in the slot above it, and a note on stderr says so.

A slot is held for at most `--max-hold` seconds (`max_hold.<class>` by \
default: {max_hold} for `build` and `rust`, none for `server` and for a \
class the settings do not name; `--max-hold none` for no limit). At the \
limit the daemon says so: the command's process group is sent SIGTERM, \
then SIGKILL after `timing.signal_grace` seconds, the slot is given back, \
and the report says the limit and how long it was held.

Exit codes: the command's own; {timeout} the wait ran out; {over_limit} the command \
was stopped at its `--max-hold` limit (a command of yours may also exit {over_limit}); \
{unservable} no slot can come \
by waiting, because no lane runs the class (the command did not run, and a \
command of yours may also exit {unservable}); \
{lanectl} lanectl itself failed or the place in the line was lost; {not_executable} and {not_found} \
the command could not be started; {signal}+n ended by signal n.",
        notice_every = Timing::default().wait_notice_every().as_secs(),
        max_hold = lanectl::app::settings::DEFAULT_MAX_HOLD.as_secs(),
        over_limit = EXIT_OVER_LIMIT,
        timeout = EXIT_WAIT_TIMEOUT,
        unservable = EXIT_UNSERVABLE,
        lanectl = EXIT_LANECTL,
        not_executable = EXIT_NOT_EXECUTABLE,
        not_found = EXIT_NOT_FOUND,
        signal = EXIT_SIGNAL_BASE,
    )
}

/// The long help of `history`.
pub fn history() -> String {
    format!(
        "\
List the jobs, with how long each waited and ran, oldest queued first.

Shows every job that has not ended (waiting or running), whatever the \
window and the limit, and the newest jobs that ended within `--since` \
of now (a length: `90s`, `15m`, `2h`, `3d`; {back} by default), \
at most `--limit` of them ({limit} by default, {max} at most; the limit \
counts the jobs that ended). A job that waits or runs shows its time so \
far. `--owner` and `--workspace` narrow the list. It prints the jobs \
(`rows`), how many there are (`count`) and when the oldest was queued \
(`oldest`).

It reads the record and writes nothing; a job is shown as the record \
holds it, so one whose process is gone shows as running until a command \
that writes (or the daemon) reclaims it.

Exit codes: {ok} it listed (also nothing); {lanectl} lanectl itself failed.",
        back = length(DEFAULT_BACK),
        limit = RecordLimit::DEFAULT,
        max = RecordLimit::MAX,
        ok = EXIT_OK,
        lanectl = EXIT_LANECTL,
    )
}

/// The long help of `log`.
pub fn log() -> String {
    format!(
        "\
List what happened, oldest first: the events of jobs and of the daemon.

It prints the events (`lines`), each an event of a job (with the job's \
id) or of the daemon (which belongs to no job), with its time and kind. \
The newest `--limit` events within `--since` of now are shown \
({limit} and {back} by default). `--kind` keeps only that kind of event \
(repeat it for several; `lanectl log --help` lists the names), and \
`--job` keeps the events of one job, and none of the daemon's.

`--watch-seq N` shows the one event of the daemon that is at place N \
of the record, whenever it happened: it is the way a command that the \
daemon runs for a `[[notify.push]]` rule reads the event it was run for \
(`\"$LANECTL_PUSH_EXE\" log --watch-seq \"$LANECTL_PUSH_SEQ\"`). It \
cannot be given with `--since`, `--kind`, `--job` or `--limit`. \
Every event of the daemon carries its place (`seq`) and the \
owners whose inbox holds a note about it (`to`, empty when none does).

Exit codes: {ok} it listed (also nothing); {refused} `--watch-seq` names a place \
where there is no event; {lanectl} lanectl itself failed.",
        limit = RecordLimit::DEFAULT,
        back = length(DEFAULT_BACK),
        ok = EXIT_OK,
        refused = EXIT_REFUSED,
        lanectl = EXIT_LANECTL,
    )
}

/// The long help of `inbox`, with the number of notes `--all` lists taken from
/// [`ALL_LIMIT`].
pub fn inbox() -> String {
    format!(
        "\
Read the notes about places you worked in that were removed.

When a git worktree is removed (`lanectl worktrees`, by hand or from a schedule), \
every owner that had a job in it within `notify.lookback` ({lookback} by default) \
gets a note in its inbox, written in the same transaction as the \
`worktree_removed` event. `--owner NAME` is the name you gave `run --owner`, \
`acquire --owner` or `keep --owner`; the name lanectl gives a `run` that names \
no owner (`run-<pid>`) is never told.

It prints the unread notes (`letters`), oldest first, each with the event \
it is about, and marks them read in the same transaction, so two \
commands that run at once do not both read a note. `--peek` prints them \
and marks nothing. `--all` prints the newest {ALL_LIMIT} notes, read or not, \
and marks nothing.

A command that names an owner (`run --owner`, `acquire`, `wait --owner`, \
`keep --owner`, `unkeep --owner`) ends with a note on stderr that says how \
many notes that owner has not read; it marks none.

Exits {ok} (also when there is no note), and {lanectl} when lanectl itself failed.",
        lookback = length(DEFAULT_LOOKBACK),
        ok = EXIT_OK,
        lanectl = EXIT_LANECTL,
    )
}

/// The long help of `worktrees`.
pub fn worktrees() -> String {
    format!(
        "\
Remove the git worktrees of the projects in the settings that are no \
longer used.

A project is written in the settings file as \
`[worktrees.projects.<name>]` with the `repo` whose worktrees it looks \
at, a `mode` (`off`, `dry_run`, `on`; `dry_run` unless written), and \
the terms a worktree must meet: made at least `grace` seconds ago ({grace} \
unless written), `pushed` (every commit is on a remote; true unless \
written), `merged` (HEAD is in `main_branch`, or in the branch of the \
main checkout; false unless written) and `idle` (not touched for that \
many seconds; not looked at unless written). A project that asks for \
none of `pushed`, `merged` and `idle` is refused. `[worktrees] git` is \
the git program (`{git}` unless written; on macOS that is a stub \
that offers to install the developer tools when they are not \
installed).

Nothing is removed unless a project is written with `mode = \"on\"`, and \
`--dry-run` only narrows that to `dry_run`. Whatever the terms say, a \
worktree is never removed when it is the main checkout, locked or \
prunable, holds another work tree (a directory with a `.git`, however \
deep, in an ignored directory too), has a change, a file git does not \
track, a merge, rebase, cherry-pick, revert or bisect in progress, a \
submodule or a commit that no branch, tag or remote reaches, is covered \
by a keep (`lanectl keep`), has a process whose working directory is \
inside it, has a lease, a waiting job or a cleaning hold, or when \
anything that decides this could not be read. A worktree is removed \
with `git worktree remove`, without force; git's refusal is in the \
output, and the branch is never removed. Files git ignores (build \
output) go with the worktree.

It prints each project with each of its worktrees and why it was or was \
not removed. `--project` looks at one project. The command runs once and by hand; \
nothing runs by itself unless a schedule is written with `{{ do = \
\"worktrees\" }}` (or `{{ do = \"worktrees\", project = \"NAME\" }}`). The first \
SIGINT, SIGTERM or SIGHUP cancels the run: it finishes the worktree it is \
removing, releases every hold, starts no other and exits {signal} plus the \
signal number.

The daemon runs it, with the daemon's settings: an edit to the settings \
file applies once `lanectl service install` has started the daemon again.

Exits {ok} when it ran, also when nothing was removed or git refused a \
worktree, and {lanectl} when lanectl itself failed.",
        grace = DEFAULT_GRACE.as_secs(),
        git = DEFAULT_GIT,
        signal = EXIT_SIGNAL_BASE,
        ok = EXIT_OK,
        lanectl = EXIT_LANECTL,
    )
}

/// The long help of `lanectl`, with the exit codes read from [`super::exit`].
pub fn cli() -> String {
    format!(
        "\
Build/Test lane manager for local coding agents.

A slot on a lane is taken before heavy work starts and given back when it \
ends, so builds and test runs of several agents wait their turn instead of \
competing. Exit codes: {ok} success; {refused} a lease could not be released or \
renewed, `wait` found no record of what it was asked to follow, or `log \
--watch-seq` found no event at that place; {busy} `acquire` found no free slot; \
{nothing_to_watch} `wait` found nothing to watch because the job had ended already; \
{unservable} no slot can come by waiting (no lane runs the class); {timeout} the wait for a slot \
(or for jobs, in `wait`) ran out; {lanectl} \
lanectl itself failed; {not_executable} and {not_found} the command could not be started; {signal}+n \
ended by signal n; otherwise the code of the command run by `run`.",
        ok = EXIT_OK,
        refused = EXIT_REFUSED,
        busy = EXIT_BUSY,
        nothing_to_watch = EXIT_NOTHING_TO_WATCH,
        unservable = EXIT_UNSERVABLE,
        timeout = EXIT_WAIT_TIMEOUT,
        lanectl = EXIT_LANECTL,
        not_executable = EXIT_NOT_EXECUTABLE,
        not_found = EXIT_NOT_FOUND,
        signal = EXIT_SIGNAL_BASE,
    )
}

/// The long help of `acquire`.
pub fn acquire() -> String {
    format!(
        "\
Take a slot for work you run yourself; prints the lease id.

Give the slot back with `release --lease ID`. While the work runs, the \
slot is held as long as the process given by `--pid` exists, or as long \
as `heartbeat --lease ID` arrives within the `--ttl`.

With `--wait` it waits in line when no slot is free, and stderr says \
why as `run` does, until `--wait-timeout` seconds have passed \
(`timing.wait_timeout` by default; `none` never gives up because of \
time). Without `--wait`, a slot that is not free is refused at once, and \
`--wait-timeout` is a usage error.

Exit codes: {ok} a slot is held and its lease id is printed; {busy} no slot is \
free now and `--wait` was not given; {unservable} no slot can come by waiting, \
because no lane runs the class (with or \
without `--wait`); {timeout} the wait ran out; {lanectl} lanectl itself failed or \
the place in the line was lost; {signal}+n ended by signal n.",
        ok = EXIT_OK,
        busy = EXIT_BUSY,
        unservable = EXIT_UNSERVABLE,
        timeout = EXIT_WAIT_TIMEOUT,
        lanectl = EXIT_LANECTL,
        signal = EXIT_SIGNAL_BASE,
    )
}

/// The long help of `wait`.
pub fn wait() -> String {
    format!(
        "\
Wait until other jobs have ended; takes no slot and writes nothing.

Name what to follow with exactly one of `--job ID`, `--lease ID` (the job \
that lease was granted to) and `--owner NAME` (the jobs asked for under \
that name). The jobs followed are those that had not ended when `wait` \
began: a job that NAME asks for later is not followed. It ends when they \
all have, and prints them as `history` does. A job whose process is \
gone counts as ended. While it waits, a note on stderr says so when it \
begins and every `timing.wait_notice_every` seconds.

The wait ends after `--wait-timeout` seconds (`timing.wait_timeout` by \
default); `none` never gives up because of time.

It is for the end of a job that another session runs. The end of a \
`run` you started in the background is learned from the shell (`wait $!` \
gives its exit code). `--owner` may find an old job of the same name when \
a name is used again.

Exit codes: {ok} it watched the jobs and every one has ended, whatever its \
own result; {nothing_to_watch} there was nothing to watch, because the last \
job had ended already (it is printed); {refused} no job was ever asked for under that name, or no such \
id; {timeout} the time ran out; {lanectl} lanectl itself failed; {signal}+n ended by \
signal n.",
        ok = EXIT_OK,
        refused = EXIT_REFUSED,
        nothing_to_watch = EXIT_NOTHING_TO_WATCH,
        timeout = EXIT_WAIT_TIMEOUT,
        lanectl = EXIT_LANECTL,
        signal = EXIT_SIGNAL_BASE,
    )
}

/// The long help of `daemon`.
pub fn daemon() -> String {
    format!(
        "\
Run the daemon in the foreground until it gets a signal.

It is meant to be started by the service manager of the platform \
(launchd, systemd) and does not put itself in the background. Only one \
runs per state directory: a second one prints that a daemon already runs \
and exits {ok}, so a service manager that restarts on failure does not loop. \
Once at start and then at every `timing.daemon_tick` it frees the slots \
of holders that are gone; no other command frees them.

It reads its settings once, when it starts, and records in the store what \
they were built from (the text of the settings file and the `LANECTL_*` \
variables) and which program it runs, so that `lanectl status` and \
`lanectl config show --daemon` can say what it runs with. That record may \
hold a token, so the state directory and the store are made readable by \
their owner only first: a daemon started in a state directory that others \
can read makes it private (and says so in its log); one that cannot, or \
whose directory belongs to another user, still runs and records nothing.

It also watches for builds that run outside a lease: at every \
`timing.guard_tick` it reads the process table and records each heavy \
build (a `cargo build`, a Gradle run) that is neither a process of a \
lease's holder nor below one, and, for a lease with no process, is not in \
the workspace of that lease. A build outside a lease for \
`guard.confirm_after` is flagged. The guard only records (`guard.mode` \
`shadow`, the default) and stops nothing; `off` turns it off. With \
`guard.mode` `enforce` it also asks a flagged build to stop (SIGTERM, \
then SIGKILL after `guard.stop_grace`), and with `guard.stop_scope` \
`tree` the processes below it too: read what it recorded in \
`shadow` before you turn that on. \
`lanectl status` shows what it found and how many builds ran below each \
lease.

It also watches the disk, the memory, the swap, the memory pressure \
(the stage the operating system reports) and the resident \
memory of groups of processes, but only those the settings file has a \
rule for (`[health.disk]`, `[health.memory]`, `[health.swap]`, \
`[health.pressure]`, `[health.processes.<name>]`); with none written it reads nothing, \
except the memory pressure, which a lane with a `burst` has watched anyway. A resource that is \
past its limit for the rule's `hold` is recorded as an alert, again \
every `health.repeat_after` while it lasts, and once more when it has \
recovered. A read that takes longer than `timing.probe_timeout` is given \
up and counts as a read that failed, which is recorded once and leaves \
the state as it was; a resource that was never read is shown as not read, \
not as ok. The commands a rule lists in `on_alert` run as the user the \
daemon runs as, from the daemon, one alert's commands at a time; an \
alert that comes while another's commands still run waits and is run \
when they are over (unless it has cleared meanwhile). An alert at a \
`critical` level does not wait: it stops the running order of a schedule \
or of a lower level (SIGTERM, then SIGKILL after `timing.signal_grace`), \
which is recorded as `reaction_preempted`, and runs next. A `clean` that a \
critical disk alert asks for runs even while builds run: it holds the \
workspaces nothing uses and goes on around the others. They come only \
from your own settings file, never from a repository.

It runs the `[[health.schedule]]` entries of the settings, each every \
`every` seconds or daily at its `at`: commands, `{{ do = \"clean\" }}`, `{{ do = \"worktrees\" }}` and `{{ do = \"census\" }}` \
(the census walks the disk and only records what no holding of the ledger accounts for). \
It also runs, for each event of the daemon that a `[[notify.push]]` rule \
names, that rule's command (every `notify.every` seconds, one at a time; \
the command reads the event with `lanectl log --watch-seq`); with no rule \
written it does nothing of this.

It serves HTTP on `daemon.listen` (by default `127.0.0.1:0`, a port the \
system picks; only a loopback address is accepted, and there is no access \
control: any local process can read it) and writes the address it got to \
`daemon.addr` in the state directory before its first round. `lanectl \
status` asks it there. `GET /status` answers the JSON of `lanectl \
status`; `GET /schema` lists the endpoints and the JSON Schema of their \
answers. A daemon that cannot listen there does not start and exits \
{lanectl}.

SIGINT, SIGTERM or SIGHUP ends the daemon with exit code {ok}, and \
`lanectl status` shows whether it runs. A command that is running then \
is sent SIGTERM and killed when `timing.signal_grace` has passed. A \
cleaning that is still running then (a disk alert's `{{ do = \"clean\" }}`) \
is given up after the same time, with a note on stderr; the workspace it \
holds is released by itself. The server stops after the loops have ended, \
and `daemon.addr` is removed.",
        ok = EXIT_OK,
        lanectl = EXIT_LANECTL,
    )
}

/// The long help of `clean`.
pub fn clean() -> String {
    format!(
        "\
Remove the build output of workspaces nobody is using.

Removes only the directories a recipe names as output (`target` beside a \
`Cargo.toml`, `build` and `.gradle` of Gradle, `bin` and `obj` of .NET, \
and what a recipe's `artifacts` setting lists), only beside the marker \
file that recipe names, in the workspace or in a directory below it where \
the marker stands, and only from workspaces that have been idle for \
`cleanup.idle_after`: the workspaces lanectl has run a job in, and the \
git work trees (a directory with a `.git`) under the directories \
`cleanup.roots` lists, which is empty unless you write it. When \
`cleanup.roots` is set, a workspace a job ran in that is not at or under \
one of them is not looked into and is reported as outside the roots; \
one under a root that could not be read is reported as such. \
A place the operating system protects (`Desktop` and `Documents` in the home, \
the mail and the photos under `Library` in the home, and the like) is never \
entered: it is left out by rule, and a root may not be or lie in one. \
`node_modules`, source files and the workspace itself are never removed. \
A workspace with a lease or a waiting job, or in which (or in one that \
overlaps it) a build or its daemon runs, is left alone, and so is a \
directory that is a link, on another volume, or lacks a valid \
CACHEDIR.TAG when the recipe asks for one. While a workspace is cleaned, \
jobs for it wait.

A workspace is idle when its last job, and the time the build output of \
a recipe with `output_clock = \"trusted\"` (the built-in cargo recipe) was \
last written, are both older than that. A work tree no job of lanectl \
was run in is left alone unless every build system found in it is \
trusted, because nothing else says it is not in use. A keep on a \
directory inside a workspace is gone around: the rest of the workspace \
is cleaned, and so is it around another work tree inside it.

With the default `cleanup.mode = \"dry_run\"` nothing is removed: the \
command prints what it would remove, and which workspaces it keeps and \
why. To remove, set `cleanup.mode = \"on\"` in the settings file. \
`--dry-run` shows what would be removed without removing it when the \
mode is `on`; `cleanup.mode = \"off\"` does nothing. The command line can \
not turn the mode up.

A recipe, or the work trees under a directory, can be cleaned by a \
program you name in the settings file instead (`clean.tool`, \
`[[cleanup.targets]]`): it is run under the same hold, once for the \
workspace or once for each place, never in a directory that holds a \
keep or another work tree, and `--dry-run` says which program with which \
arguments would run and starts nothing. The work of one workspace has a \
time budget (`cleanup.work_budget`). After the workspaces, each sweep \
of `[[cleanup.sweeps]]` (a program for what belongs to no workspace, or \
entries lanectl removes itself: `remove`, `empty`) runs \
only when no build runs anywhere on the machine and every workspace \
lanectl knows could be held, and a job for any of them waits while it \
runs; the output says why a sweep did not run. The first SIGINT, SIGTERM \
or SIGHUP \
cancels the cleaning: it finishes the directory it is removing or asks \
the tool to end, releases every hold, starts no other workspace or sweep \
and exits {signal} plus the signal number.

Between the workspaces and the sweeps, each `work_copy` of `[[holdings]]` \
is removed whole (its `root`, which is the copy itself, and everything in \
it) once its owner has ended and its `grace` has passed. A `job` owner has \
ended when none of the jobs lanectl ran in the root, or in a workspace \
inside it, is open; a `session:NAME` owner when no job of that name is \
open, which is an approximation, because lanectl holds no process of a \
session. A copy is left alone when a keep covers it or lies inside it, a \
process works inside it, another work tree (a `.git` below its root) is \
inside it, its root is not a directory (a link, or not there) or overlaps \
the root of another holding, your home, or lanectl's settings or state, it \
is not on the volume a disk alert is about, a job holds or waits for it, or \
when any of that could not be read. It is held in the queue while it is \
removed, what changes fast is read again under the hold, and `--dry-run` \
says which copies would be removed and holds and removes nothing. A removal \
is recorded as `work_copy_removed`.

The daemon runs it, with the daemon's settings: an edit to the settings \
file applies once `lanectl service install` has started the daemon again.

Exits {ok} when it ran, also when nothing was removed or a tool failed, \
and {lanectl} when lanectl itself failed.",
        ok = EXIT_OK,
        lanectl = EXIT_LANECTL,
        signal = EXIT_SIGNAL_BASE,
    )
}

/// The long help of `keep`.
pub fn keep() -> String {
    format!(
        "\
Keep the build output of a workspace: `clean` never removes it.

Say it for a workspace whose build output must stay (a checkout you are \
about to build in, a target directory you reuse). `clean` leaves a \
workspace alone when a keep names it or a directory that contains it. \
A keep that names a directory inside a workspace leaves only that \
directory alone: the rest of the workspace is cleaned around it, and an \
output directory that holds it is not removed. The directory need not \
exist yet. A keep lasts until you take it back with `lanectl unkeep`, \
until `--until`, or, with `--idle SECS`, until the directory has gone \
that many seconds without work of lanectl in it (a job or a lease in a \
workspace the keep covers): the daemon then removes it. `--until` and \
`--idle` cannot be given together.

`DIR` is made absolute against the current directory. A keep is one \
word of one owner about one directory: the same owner keeping the same \
directory again replaces its own keep (a new `--until` or `--idle`, and \
for an idle keep a new start of its count), and another owner's keep of \
it stands beside it. `--owner` names the owner and is \
`user` when left out, the same name `unkeep` uses, so `lanectl unkeep \
DIR` takes back what `lanectl keep DIR` said. The keeps in force are \
listed by `lanectl status`; `cleanup.keep` in the settings file names \
directories that are always kept.

Exits {ok} when the keep was declared, and {lanectl} when lanectl itself failed \
(also for an `--until` that is already past).",
        ok = EXIT_OK,
        lanectl = EXIT_LANECTL,
    )
}

/// The long help of `unkeep`.
pub fn unkeep() -> String {
    format!(
        "\
Take back a keep: `clean` may remove the build output again.

Removes only the keep of the owner (`--owner`, `user` when left out) on \
the directory, which is the one `lanectl keep` made. It says which \
other keeps still name the directory (another owner's, or a line of \
`cleanup.keep`), because those still stand. Taking back a keep that \
does not exist is a success, and it says so.

Exits {ok} when it ran, also when there was no keep to remove, and {lanectl} when \
lanectl itself failed.",
        ok = EXIT_OK,
        lanectl = EXIT_LANECTL,
    )
}

/// The long help of `service`.
pub fn service() -> String {
    format!(
        "\
Keep the daemon running: register it with launchd (macOS) or systemd \
(Linux).

`service install` makes `lanectl daemon` a service of your own user: \
a LaunchAgent (`$HOME/Library/LaunchAgents/local.lanectl.daemon.plist`) on \
macOS, a `--user` unit (`$XDG_CONFIG_HOME/systemd/user/lanectl.service`) \
on Linux. It starts at once and at every login, is started again only \
after it failed (not after a clean stop, or when another daemon already \
runs), and writes its output to `daemon.log` in the state directory. \
Nothing needs root, and nothing outside your home directory and the \
state directory is written (`daemon.log` goes in the state directory, \
which is under your home unless `LANECTL_STATE_DIR` says otherwise).

The service gets the places in effect when you install it \
(`LANECTL_STATE_DIR`, and `LANECTL_CONFIG` or `XDG_CONFIG_HOME`) and your \
`PATH`, which the commands of a health rule are found through. Other \
`LANECTL_*` variables are not carried: write a setting in the settings \
file. It runs the `lanectl` that you installed it with, so run `service \
install` again after you move or upgrade lanectl, or change one of those; \
`service status` says when the definition is out of date. Installing \
again is always safe: it replaces the definition and starts the service \
again.

`--print` (on `install` and `uninstall`) writes nothing and runs \
nothing: it prints the file, its content and the commands that would \
run.

Exits {ok} when the command ran: also for `--print`, for an `uninstall` \
with nothing installed and for a `status` of a service that is not \
installed or not running. Exits {lanectl} when lanectl itself failed: an \
unknown home directory, a platform without launchd or systemd, a file \
that cannot be written, or the manager's own command failing (its exit \
status and message are printed).",
        ok = EXIT_OK,
        lanectl = EXIT_LANECTL,
    )
}

/// The help of `inbox --all`: how many notes it lists comes from [`ALL_LIMIT`],
/// so the number is written once.
pub fn all() -> String {
    format!("Print the newest {ALL_LIMIT} notes, read or not, and mark none read")
}

/// The help of `history --since`.
pub fn history_since() -> String {
    format!(
        "How far back to look for jobs that ended, as a length: `90s`, `15m`, \
`2h` or `3d`. The default is {}",
        length(DEFAULT_BACK),
    )
}

/// The help of `history --limit`.
pub fn history_limit() -> String {
    format!(
        "At most this many jobs that ended, the newest first: 1 to {}. The \
default is {}",
        RecordLimit::MAX,
        RecordLimit::DEFAULT,
    )
}

/// The help of `log --since`.
pub fn log_since() -> String {
    format!(
        "How far back to look, as a length: `90s`, `15m`, `2h` or `3d`. The \
default is {}",
        length(DEFAULT_BACK),
    )
}

/// The help of `log --limit`.
pub fn log_limit() -> String {
    format!(
        "At most this many events, the newest first: 1 to {}. The default is {}",
        RecordLimit::MAX,
        RecordLimit::DEFAULT,
    )
}

/// The help of `--priority`.
pub fn priority() -> String {
    format!(
        "How urgent the request is, from {} to {}; a higher value goes first. \
The default comes from the settings",
        Priority::MIN.get(),
        Priority::MAX.get(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_is_told_in_the_largest_unit_that_divides_it() {
        for (secs, words) in [
            (1, "1 second"),
            (90, "90 seconds"),
            (60, "1 minute"),
            (24 * 3600, "24 hours"),
            (7 * 86_400, "7 days"),
            (25 * 3600, "25 hours"),
            (0, "0 seconds"),
        ] {
            assert_eq!(length(Span::from_secs(secs)), words, "{secs} seconds");
        }
    }
}
