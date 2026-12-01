//! The long help texts, with every number they state read from where the
//! number is decided.
//!
//! A help text says a default or a limit in words, so the number in it is
//! taken from the core's constant (or from `Timing::default()`) and handed to
//! `format!` by name. This module decides no value: it reads them, and a
//! default that changes there changes here with it. A text is written as clap's
//! derive writes a doc comment: a paragraph is one line of words, paragraphs are
//! apart by an empty line, and a short text has no full stop at its end.

use lanectl::app::settings::{
    DEFAULT_CONFIRM_AFTER, DEFAULT_GRACE, DEFAULT_LOOKBACK, DEFAULT_PUSH_TIMEOUT, Timing,
};
use lanectl::app::{ALL_LIMIT, ROUND_EVENTS};
use lanectl::domain::history::{DEFAULT_BACK, RecordLimit};
use lanectl::domain::job::Priority;
use lanectl::domain::time::Span;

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
  quiet command is not a stuck one. 124 means the wait for a slot ran out
  and the command did not run: `lanectl status` shows who holds the slot; try
  again later. 3 means no slot can come by waiting (no lane runs the class):
  do not retry, change the class. 125 means lanectl itself failed: read its message, do not retry
  blindly.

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
  prints one line for each (how long it waited and ran, and how it ended).
  Exit 0 means it watched them and they ended, whatever their own result (the
  line says it). 2 means there was nothing to watch, because the job had ended
  already (stderr says so; the line is printed); 1 means no record of what was
  named; 124 the time ran out (`--wait-timeout SECS`, {wait_timeout} seconds by default,
  or `none`); 128+n a signal. A job whose process is gone counts as ended.
  `wait --owner NAME` may see an old job of the same name when a name is used
  again; name what you wait for by `--job` or `--lease` when you can.

  `lanectl history` lists the jobs (those that have not ended, and the newest
  that have, with how long each waited and ran) and `lanectl log` lists the
  events of jobs and of the daemon, oldest first; `--since 2h`, `--limit N`
  and `--json` narrow and shape both.

  When a git worktree you worked in is removed, you are told. Name yourself
  with `--owner NAME` on `run` (or `acquire`, or `keep`), the same name every
  time; a command that names an owner ends with a line on stderr when that
  owner has notes it did not read:

      lanectl: 1 unread note for agent-a; read them with: lanectl inbox --owner agent-a

  `lanectl inbox --owner NAME` prints the notes, oldest first, and marks them
  read (`--peek` does not mark them, `--all` lists the newest {all_limit} whether read or
  not). The name lanectl gives a `run` with no `--owner` is never told.

  Builds started without `lanectl run` are recorded by the daemon and shown by
  `lanectl status`, which also shows a disk, memory or swap that the daemon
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

  The daemon is not started by the commands above. A person runs it once to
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
    )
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
  Each line `config show` prints is a key of the file. For example
  `lanes.local.capacity.build = 2` is written as

      [lanes.local]
      capacity = {{ build = 2 }}            # two builds at a time

      [timing]
      wait_timeout = 600                  # seconds
      probe_timeout = 10                  # seconds the daemon waits for one read of disk, memory or swap
      wait_notice_every = 60              # seconds between \"still waiting\" lines of a wait that has nothing new to say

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

      [health.memory]                     # short BELOW `below`; a size or a share of the total, one unit for the rule
      below = \"15%\"                       # a whole number 0 to 100 and a percent sign (only memory takes one)
      recover_above = \"20%\"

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
      work_budget = 900                   # seconds the work of one workspace may take once held (default: half of max_hold)
      sweep_budget = 900                  # seconds a sweep may take once every workspace is held (default: half of max_hold)

      [[cleanup.targets]]                 # the work trees at or below `under` are cleaned by this tool instead
      under = \"/work/big\"
      tool = {{ program = \"/opt/tools/bin/cleaner\", args = [\"--clean\", \"{{workspace}}\"], scope = \"workspace\" }}

      [[cleanup.sweeps]]                  # a program for what belongs to no workspace; runs only when no build runs anywhere
      name = \"caches\"
      program = \"/opt/tools/bin/free-caches\"   # absolute path
      args = []                           # no {{workspace}} or {{place}}: a sweep is given no directory
      frees = \"/\"                         # absolute; the volume it frees space on, and where it starts
      blocked_by = [\"gradle\"]             # recipes whose heavy processes stop it (default: every recipe)

      [recipes.cargo]                     # the directories a recipe's build writes output to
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

  This example does not list every key. A key that is not here is in the output of
  `config show` and in the crate documentation; so are the tables `[defaults]`,
  `[[health.schedule]]`, `[worktrees.projects.NAME]` and `[[notify.push]]`.

  [health.memory] has `below` and `recover_above` like the disk, and
  [health.memory.critical], [health.swap.critical] and
  [health.processes.<name>.critical] are written as the disk's. A limit that
  could never be passed on the way back (swap or a group recovering below 0, a
  rule short below that recovers at 100%) is refused. `on_alert`
  commands run as you, from the daemon, and come only from this file. The
  disk's `on_alert` also takes `{{ do = \"clean\" }}`, which cleans the workspaces on
  the volume that ran short; memory and swap refuse it. The directories a
  cleaning may remove are only the `artifacts` of recipes, which come only from
  this file as well. `cleanup.keep` and `cleanup.roots` are lists, so they are
  set in this file only; `lanectl keep` declares the same kind of keep from the
  command line. `cleanup.roots` is where `lanectl clean` looks for work trees
  that no job was run in: nothing is looked for until you write it. A recipe's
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
  of them waits, for at most `cleanup.sweep_budget`. A keep does not stop it.
  It is not a tool of a workspace: it is given no directory (`{{workspace}}` and
  `{{place}}` are refused), its program is an absolute path, `frees` is the
  absolute directory of the volume it frees space on (a disk alert runs only the
  sweeps whose `frees` is on the volume that ran short) and is where it starts,
  and its name is used once. What it removes, and whether it stops build
  daemons, is its own: that is your choice. A name in `blocked_by` that is no
  recipe is refused. Without a sweep nothing of this happens.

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
      \"$LANECTL_PUSH_EXE\" log --watch-seq \"$LANECTL_PUSH_SEQ\" --json >> /abs/path/to/pushed.jsonl

  A command that cannot be started, ends with a status other than 0 or runs
  past its `timeout` is not run again for that event: `push_failed` is
  recorded (`lanectl log --kind push_failed`). The events that were recorded
  before the daemon first ran with a rule are not pushed; a stop of the daemon
  that cuts a command short leaves its event to be pushed again by the next
  daemon. A rule that names `daemon_started`, `daemon_stopped`, `push_failed` or
  a kind of event of a job is refused. These keys come only from this file.

  A key that does not exist is an error, so a misspelt key is reported.

The environment:
  A key under `defaults` or `timing`, and `guard.mode`, `guard.confirm_after`,
  `guard.stop_grace`, `guard.stop_scope`, `health.repeat_after`, `cleanup.mode`,
  `cleanup.idle_after`, `cleanup.max_hold`, `cleanup.work_budget` and
  `cleanup.sweep_budget`, can also be set by a variable: LANECTL_ and the
  key in capitals with `.` as `_`, so `timing.wait_timeout` is
  LANECTL_TIMING_WAIT_TIMEOUT. The command line wins over the environment, and
  the environment over the file. The rules of `health`, the lists of `cleanup`
  (`keep`, `roots`, `targets`, `sweeps`), `[worktrees]` and `[notify]` have
  structure and are set in the file only.",
        confirm_after = DEFAULT_CONFIRM_AFTER.as_secs(),
        lookback_secs = DEFAULT_LOOKBACK.as_secs(),
        lookback = length(DEFAULT_LOOKBACK),
        push_timeout = DEFAULT_PUSH_TIMEOUT.as_secs(),
        round_events = ROUND_EVENTS,
    )
}

/// The long help of `run`.
pub fn run() -> String {
    format!(
        "\
Take a slot, run a command in it, and give the slot back.

Waits in line when no slot is free. The command's own output goes to \
this process's stdout and stderr.

While it waits, stderr says why, one `lanectl: ...` line at a time: when \
the wait begins, when the reason changes or another job takes the slot, \
and every `timing.wait_notice_every` seconds ({notice_every} by default) while \
nothing changes; a slot that came after a wait says `got a slot after` \
and how long it took, and one that was free at once says nothing. The \
wait ends after `--wait-timeout` seconds \
(`timing.wait_timeout` by default); the command does not run then. \
`--wait-timeout none` never gives up because of time: the wait ends when \
the slot comes, on a signal, or when no slot can come by waiting.

Called from inside a command that `lanectl run` or `acquire --pid` \
started, for a slot of the same class, it takes no slot of its own: the \
command runs in the slot above it, and one line on stderr says so.

Exit codes: the command's own; 124 the wait ran out; 3 no slot can come \
by waiting, because no lane runs the class (the command did not run, and a \
command of yours may also exit 3); \
125 lanectl itself failed or the place in the line was lost; 126 and 127 \
the command could not be started; 128+n ended by signal n.",
        notice_every = Timing::default().wait_notice_every().as_secs(),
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
far with a `+`. `--owner` and `--workspace` narrow the list. The last \
line says how many jobs were listed and when the oldest was queued.

It reads the record and writes nothing; a job is shown as the record \
holds it, so one whose process is gone shows as running until a command \
that writes (or the daemon) reclaims it. With `--json` the same, as one \
object.

Exit codes: 0 it listed (also nothing); 125 lanectl itself failed.",
        back = length(DEFAULT_BACK),
        limit = RecordLimit::DEFAULT,
        max = RecordLimit::MAX,
    )
}

/// The long help of `log`.
pub fn log() -> String {
    format!(
        "\
List what happened, oldest first: the events of jobs and of the daemon.

One line for each event: its time, `job` and the job's id (or `watch` \
for an event of the daemon, which belongs to no job), its kind and what \
it says. The newest `--limit` events within `--since` of now are shown \
({limit} and {back} by default). `--kind` keeps only that kind of event \
(repeat it for several; `lanectl log --help` lists the names), and \
`--job` keeps the events of one job, and none of the daemon's.

`--watch-seq N` shows the one event of the daemon that is at place N \
of the record, whenever it happened: it is the way a command that the \
daemon runs for a `[[notify.push]]` rule reads the event it was run for \
(`\"$LANECTL_PUSH_EXE\" log --watch-seq \"$LANECTL_PUSH_SEQ\" --json`). It \
cannot be given with `--since`, `--kind`, `--job` or `--limit`. With \
`--json` every event of the daemon carries its place (`seq`) and the \
owners whose inbox holds a note about it (`to`, empty when none does).

Exit codes: 0 it listed (also nothing); 1 `--watch-seq` names a place \
where there is no event; 125 lanectl itself failed.",
        limit = RecordLimit::DEFAULT,
        back = length(DEFAULT_BACK),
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

It prints the unread notes, oldest first, one line each (the time, the kind of \
event and what it says, as `log` does), and marks them read in the same \
transaction, so two commands that run at once do not both read a note. `--peek` \
prints them and marks nothing. `--all` prints the newest {ALL_LIMIT} notes, read \
or not, and marks nothing. With no note it says `no notes for NAME`. With \
`--json` the same, as one object whose notes are the events `log --json` shows, \
with `read_at_micros` (null for a note that was unread when it was listed).

A command that names an owner (`run --owner`, `acquire`, `wait --owner`, \
`keep --owner`, `unkeep --owner`) ends with one line on stderr that says how \
many notes that owner has not read; it marks none.

Exits 0 (also when there is no note), and 125 when lanectl itself failed.",
        lookback = length(DEFAULT_LOOKBACK),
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
the git program (`/usr/bin/git` unless written; on macOS that is a stub \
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

The output has one line for each worktree, with the reason in words. \
`--project` looks at one project. The command runs once and by hand; \
nothing runs by itself unless a schedule is written with `{{ do = \
\"worktrees\" }}` (or `{{ do = \"worktrees\", project = \"NAME\" }}`). The first \
SIGINT, SIGTERM or SIGHUP cancels the run: it finishes the worktree it is \
removing, releases every hold, starts no other and exits 128 plus the \
signal number.

Exits 0 when it ran, also when nothing was removed or git refused a \
worktree, and 125 when lanectl itself failed.",
        grace = DEFAULT_GRACE.as_secs(),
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
