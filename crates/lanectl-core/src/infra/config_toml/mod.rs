//! Reading the settings file and the `LANECTL_*` environment into two layers
//! of [`PartialSettings`], and deciding where the settings file and the state
//! live.
//!
//! ```text
//!   Environment::from_process() ─┬─> Locations::resolve(env)      (the same rule on every platform)
//!                                │        config file: LANECTL_CONFIG
//!                                │                     > $XDG_CONFIG_HOME/lanectl/config.toml
//!                                │                     > $HOME/.config/lanectl/config.toml
//!                                │        state dir:   LANECTL_STATE_DIR
//!                                │                     > $XDG_STATE_HOME/lanectl
//!                                │                     > $HOME/.local/state/lanectl
//!                                │        none set ──> LocationError
//!                                ▼
//!   read_input(env, locations) ──> RunInput { file: Option<text>, env: [LANECTL_* pairs] }
//!                                       │  (the one place that reads the file, and warns of a variable it does not know)
//!   layers_from_input(&input)  ──> Layers { file, env }  ──> Settings::layered(file, env, args)
//!        file: TOML ──serde DTO──> PartialSettings          (a missing file is an empty layer)
//!        env:  LANECTL_* strings ──> PartialSettings
//!   read_layers(env, locations) = read_input, then layers_from_input
//! ```
//!
//! What the layers are made from is a value, [`RunInput`], so the reading and
//! the parsing are apart and the parsing, [`layers_from_input`], is a pure
//! function: the text of the file, byte for byte, and the variables that start
//! with `LANECTL_`, which are the ones that can matter (see
//! [`Environment::settings_part`]).
//!
//! Only the shape is read here: a value that parses but is out of range (a
//! zero length, a capacity of 0, a lane kind that is not local) is passed on,
//! and [`Settings::layered`](crate::app::settings::Settings::layered) refuses
//! it, so the range checks live in one place. Nothing in the current directory
//! or a repository is read: a settings file inside a repository would let
//! whoever writes the repository change how this machine's lanes work.
//!
//! # The settings file
//!
//! TOML. Every table and key is optional; a key that is not listed here is an
//! error, so a misspelt key does not silently do nothing.
//!
//! ```toml
//! [defaults]
//! class = "build"          # the class of a job no recipe or argument names
//! priority = 0             # -128 to 127, higher goes first
//!
//! [timing]                 # lengths of time in seconds; a fraction is allowed
//! heartbeat_interval = 10  # how often a running `run` renews its lease
//! heartbeat_within = 60    # how long a lease's heartbeat may stay silent before it can expire (default of a lease with no --ttl)
//! poll_interval = 2        # how often a waiting job looks for a free slot
//! waiter_stale_after = 30  # how long a wait may go unseen before it is dropped from the line
//! wait_timeout = 3600      # how long `run`, `acquire --wait` and `wait` wait by default
//! signal_grace = 10        # how long a child or command has to end after SIGTERM before it is killed
//! daemon_tick = 60
//! guard_tick = 5           # how often the daemon looks for builds outside a lease
//! probe_timeout = 10       # how long the health check waits for one read of a resource
//! wait_notice_every = 60   # how often a wait with nothing new to say says it still waits
//! burst_settle = 60        # how long after a slot above a capacity the next one waits
//!
//! [lanes.local]
//! kind = "local"           # only local is accepted; a lane of another kind is refused
//! capacity = { build = 1, test = 4 }
//! burst = { build = 2 }    # optional: up to this many while the memory pressure is normal; at least the capacity
//!
//! [recipes.cargo]
//! detect = ["Cargo.toml"]  # marker file names; `*` matches any run of characters
//! class = "build"
//! env = { CARGO_BUILD_JOBS = "4" }
//! # The commands that are this recipe's heavy work (the guard judges them and
//! # they need a lease), its light work (they write build output and need no
//! # lease: the guard leaves them alone, a cleaning counts them as a writer), and
//! # its build daemons. A list written here replaces the whole built-in list of
//! # the recipe in that layer, and `heavy_add` and `light_add` add to the list
//! # as it stands (the built-in one, or the one a `heavy` or `light` of the
//! # same layer wrote). A pattern is `program` (the program names), `any_arg`
//! # (one of these must be among the arguments), `no_arg` (none may be),
//! # `lead` (the first word of the arguments, the subcommand, must be one of
//! # these) and `script` (the file name of that first word, for a program that
//! # runs a script, must be one of these). The first word skips what starts
//! # with `-` or `+`, and, for an option listed in `value_flags`, the value after
//! # it. `value_flags` is one list for the recipe; the list of the last layer
//! # that writes it is the one used.
//! heavy = [{ program = ["cargo"], lead = ["build", "test"] }]
//! light = [{ program = ["cargo"], lead = ["check", "clippy"] }]
//! heavy_add = [{ program = ["just"], any_arg = ["build"] }]
//! value_flags = ["-C", "--config", "--color", "-Z"]
//! daemons = []
//! # The directories this recipe's build writes output to, which `lanectl clean`
//! # may remove; a list written here replaces the whole built-in list. A directory
//! # is one name (no separator), removed only when a file matching one of `beside`
//! # stands beside it, and, with `cachedir_tag`, only when it holds a valid
//! # CACHEDIR.TAG. `cachedir_tag` is false when left out.
//! artifacts = [{ dir = "target", beside = ["Cargo.toml"], cachedir_tag = true }]
//! # Whether the time those directories were last written is taken to show that
//! # a build ran, so that a cleaning counts it as a use of the workspace:
//! # "trusted" or "untrusted" (the default, and what a layer that writes
//! # `artifacts` without it gets). The built-in cargo recipe is "trusted"; gradle
//! # and dotnet were not measured, so they are "untrusted".
//! output_clock = "trusted"
//!
//! # `artifacts` is another name for `clean.dirs`. A recipe's output is taken away
//! # by directory rules or by a tool, not both: a layer that writes either replaces
//! # the whole means of the layers below it. A tool is an absolute program, its
//! # arguments, and a scope: "workspace" (run once, the arguments hold `{workspace}`)
//! # or "place" (run for each place the recipe was found at, the arguments hold
//! # `{place}`). A recipe cleaned by a tool has no `output_clock`.
//! [recipes.node.clean]
//! tool = { program = "/opt/tools/bin/cleaner", args = ["--clean", "{workspace}"], scope = "workspace" }
//!
//! [guard]
//! mode = "shadow"          # off | shadow | enforce; only "enforce" stops a process
//! confirm_after = 15       # seconds outside a lease before a build is flagged; at least 2 x guard_tick
//!                          # (not written: 15 s, or twice the guard tick when that is longer)
//! stop_grace = 10          # seconds a build asked to stop has to end before it is forced to (enforce only)
//! exempt_ancestors = [{ program = ["rust-analyzer"] }]   # builds below these are left alone
//! stop_scope = "process"   # process | tree; tree also stops what runs below a build that is stopped (enforce only)
//!
//! [health]
//! repeat_after = 900       # seconds; a shortage that goes on is reported again this often
//!
//! # Variables the commands of every alert get, laid over the environment of the daemon.
//! [health.env]
//! LANG = "en_US.UTF-8"
//! PATH = "/opt/tools/bin:/usr/bin:/bin"   # also where the program of a command is looked up
//!
//! # A resource is watched only when its table is written; by default none is.
//! [health.disk]
//! path = "/"               # required, absolute: the volume that holds it is watched
//! below = "10GiB"          # short when the free space is below this
//! recover_above = "12GiB"  # recovered when it is above this (at least `below`)
//! hold = 60                # seconds it must stay short before it is reported; 0 reports at once
//! on_alert = [
//!   { do = "command", argv = ["notify-send", "disk is low"] },
//!   { do = "command", argv = ["/opt/tools/bin/free-disk"], when = "quiet", min_interval = 3600, timeout = 1800 },
//!   { do = "clean", when = "quiet" },
//! ]
//!
//! # Reactions that run on a schedule, with or without a rule above. Every key but `when` is required,
//! # and so is one of `every` and `at`.
//! [[health.schedule]]
//! name = "free-disk"       # unique; no `:` or `/`, and no control character
//! every = 21600            # seconds, longer than zero; or `at`, not both
//! # at = "03:00+09:00"     # daily at this time of day instead of `every`: HH:MM, then Z or +HH:MM or -HH:MM (the offset is required)
//! when = "quiet"           # always (the default) | quiet, for the whole schedule
//! timeout = 1800           # seconds, longer than zero: how long each reaction below may run
//! run = [
//!   { do = "command", argv = ["/opt/tools/bin/free-disk"] },
//!   { do = "clean" },      # every volume, as `lanectl clean` does
//! ]
//!
//! [cleanup]                # build output removed from workspaces lanectl has run jobs in, and from work trees under the roots
//! mode = "dry_run"         # off | dry_run | on; with the default nothing is removed
//! idle_after = 1800        # seconds a workspace must have gone unused (0 is allowed)
//! max_hold = 1800          # seconds a workspace is held for a cleaning at most (at least 1)
//! keep = ["/work/main"]    # absolute paths whose build output is never removed (none by default)
//! roots = ["/work"]        # absolute directories to look for git work trees under (none by default)
//! work_budget = 900        # seconds the work of one workspace may take once held (not written: half of max_hold; with timing.signal_grace, shorter than max_hold)
//! sweep_budget = 900       # seconds a sweep may take once every workspace is held for it (the same default and limit)
//!
//! # The work trees at or below `under` are cleaned by this tool and not by their recipes' means.
//! [[cleanup.targets]]
//! under = "/work/big"
//! tool = { program = "/opt/tools/bin/cleaner", args = ["--clean", "{workspace}"], scope = "workspace" }
//!
//! # A program for what belongs to no workspace; it runs only when no build runs anywhere.
//! [[cleanup.sweeps]]
//! name = "caches"
//! program = "/opt/tools/bin/free-caches"
//! args = []
//! frees = "/"              # required, absolute: the volume it frees space on, and where it starts
//! blocked_by = ["gradle"]  # recipes whose heavy processes stop it (not written: every recipe)
//!
//! # A sweep that only removes is not a program: lanectl removes what is named itself, under the same
//! # hold, without following a link or leaving the volume. Write `remove` (paths relative to `frees`) ...
//! [[cleanup.sweeps]]
//! name = "gradle-caches"
//! remove = ["8.12/transforms", "build-cache-1"]
//! frees = "/Users/me/.gradle/caches"
//!
//! # ... or `empty = true` for everything in `frees`, but not `frees` itself.
//! [[cleanup.sweeps]]
//! name = "go-build"
//! empty = true
//! frees = "/Users/me/Library/Caches/go-build"
//!
//! # A sweep with `{volume}` in an argument runs once for each volume a container store names, and
//! # only then; it is named by that holding and by no other.
//! [[cleanup.sweeps]]
//! name = "docker-volumes"
//! program = "/usr/local/bin/docker"
//! args = ["volume", "rm", "{volume}"]
//! frees = "/Users/me/Library/Containers/com.docker.docker/Data"
//!
//! # What holds disk space, one entry for each holder. Nothing is held unless written.
//! [[holdings]]
//! name = "claude-transcripts"   # required, used once
//! kind = "transcript"           # required: build_output | work_copy | transcript | cache | container_store | log
//! root = "/Users/me/.claude/projects"   # required, absolute
//! warn_above = { high = "30GiB", low = "20GiB" }   # transcript and log: warned above `high`, until at or under `low`
//!
//! [[holdings]]
//! name = "gradle-cache"
//! kind = "cache"
//! root = "/Users/me/.gradle/caches"
//! sweep = "gradle-caches"       # cache and container_store: the `[[cleanup.sweeps]]` entry that reclaims it, named by this holding alone
//! reclaim_when = { above = { high = "15GiB", low = "8GiB" } }   # or { idle_for = 604800 } (seconds); exactly one of the two
//!
//! [[holdings]]
//! name = "docker"
//! kind = "container_store"
//! root = "/Users/me/Library/Containers/com.docker.docker/Data/vms/0/data"   # the engine's disk image, for the census
//! engine = "/usr/local/bin/docker"      # container_store: absolute; asked which volumes are in use
//! volumes = ["lanectl-verify-target"]   # container_store: the only volumes that are removed, each once
//! sweep = "docker-volumes"
//! reclaim_when = { idle_for = 86400 }
//!
//! [[holdings]]
//! name = "agent-copy"
//! kind = "work_copy"
//! root = "/work/copies/agent-1"   # work_copy: the copy itself, which is removed whole (not a directory of copies)
//! owner = "session:agent-1"     # work_copy: "job", or "session:" and the name of the session
//! grace = 600                   # work_copy: seconds, longer than zero, left alone this long after the owner ended
//!
//! # The census walks these directories for what no holding accounts for. It runs only when a
//! # schedule says `{ do = "census" }` (or a disk alert's `on_alert`). It only reads. All four keys are required.
//! [census]
//! scan = ["/Users/me"]      # absolute directories
//! top = 30                  # 1 to 1000 directories listed
//! min_size = "2GiB"         # what remains of a directory below this is not reported
//! min_growth = "1GiB"       # a reported directory is reported again when it grew this much
//!
//! [health.memory]          # the memory available to programs
//! below = "2GiB"
//! recover_above = "3GiB"
//!
//! [health.swap]            # the swap in use: short ABOVE `above`, recovered BELOW `recover_below`
//! above = "8GiB"
//! recover_below = "6GiB"   # at most `above`
//!
//! # A second, more serious level of a rule. Written only for a rule that is written, in the table
//! # inside it; the limits are named as the rule's own are, and must lie past the rule's (`below`
//! # lower, `recover_above` not higher; for swap `above` higher, `recover_below` not lower).
//! [health.disk.critical]
//! below = "5GiB"
//! recover_above = "6GiB"
//! hold = 0                 # not written: the rule's own `hold`
//! on_alert = [{ do = "clean" }]
//!
//! [health.swap.critical]
//! above = "16GiB"
//! recover_below = "12GiB"
//!
//! # Another disk, watched under the name `disk:data`: the fields of `[health.disk]`, and its own
//! # `critical` table. Its `path` must not be the path of another disk's.
//! [health.disks.data]
//! path = "/Volumes/data"
//! below = "50GiB"
//! recover_above = "55GiB"
//!
//! # The memory pressure, as the operating system itself reports it: normal, elevated or critical.
//! # This is the load of the machine; [health.memory] and [health.swap] are capacity. The table has
//! # no limits (a `below` or an `above` here is refused): the first level alerts when the pressure
//! # is elevated, `critical` when it is critical, and each recovers when the pressure is below its
//! # stage. Only `hold` and `on_alert` are written; the `critical` table's `hold` is this table's
//! # unless written. A burst of a lane is given only while the pressure is normal; when some lane
//! # has a burst and this table is not written, the pressure is watched with the default `hold`
//! # and no `on_alert`. Where the pressure cannot be read (a Linux kernel without PSI, another
//! # system), the burst stays closed.
//! [health.pressure]
//! hold = 30
//! on_alert = [{ do = "command", argv = ["notify-send", "memory pressure"] }]
//!
//! [health.pressure.critical]
//! hold = 0
//!
//! # The limits of memory may be shares of the total instead of sizes ("15%": a whole number from 0
//! # to 100 and a percent sign), all of one unit in the rule. No other limit takes a share.
//! # [health.memory]
//! # below = "15%"
//! # recover_above = "20%"
//!
//! # The resident memory of the processes that `match`, summed, watched under the name
//! # `processes:java`. The name follows the rule of a disk's. A `match` entry takes `program`,
//! # `any_arg` and `no_arg` and nothing else; `older_than` (seconds, longer than zero) and
//! # `larger_than` (a size, above zero) are optional and leave out the young and the small
//! # processes. A group alerts with commands only, and may have a `critical` table as swap does.
//! [health.processes.java]
//! match = [{ program = ["java"] }]
//! above = "16GiB"
//! recover_below = "14GiB"
//! on_alert = [{ do = "command", argv = ["notify-send", "java is large"] }]
//!
//! # The git worktrees of a repository that are no longer used, removed by `lanectl worktrees`
//! # (or by a schedule's `{ do = "worktrees" }`). Nothing is removed unless a project is written
//! # with `mode = "on"`.
//! [worktrees]
//! git = "/usr/bin/git"     # an absolute path; this is the default. On macOS it is a stub that
//!                          # offers to install the developer tools when they are not installed.
//!
//! [worktrees.projects.webapp]   # the name follows the rule of a disk's
//! repo = "/abs/path/to/repo"   # required, absolute: the repository whose worktrees it looks at
//! mode = "dry_run"             # off | dry_run | on; the default is dry_run
//! grace = 900                  # seconds, longer than zero: left alone this long after it was made
//! pushed = true                # every commit reachable from HEAD is on a remote (the default)
//! merged = false               # HEAD is in main_branch (the default is not to look)
//! # idle = 86400               # seconds, longer than zero: not touched for this long (not looked at unless written)
//! # main_branch = "main"       # what `merged` compares with; the branch of the main checkout unless written
//!
//! # Telling the owners who worked in a place that was removed, and the commands the daemon
//! # runs for events of its record. Nothing is pushed unless a rule is written.
//! [notify]
//! lookback = 604800            # seconds, longer than zero: an owner whose last job in a removed place
//!                              # is no longer ago than this gets a note (7 days)
//! every = 5                    # seconds, longer than zero: how long the push loop sleeps between rounds
//!
//! [[notify.push]]
//! name = "tell-agents"                    # used once; the record says which rule failed by it
//! kinds = ["worktree_removed"]            # one or more kinds of event of the daemon (`log --help`)
//! argv = ["/abs/path/to/notify-agent"]    # an absolute program, and its arguments
//! timeout = 30                            # seconds, longer than zero; 30 unless written
//!
//! # How commands reach the daemon: the address of its local server.
//! [daemon]
//! listen = "127.0.0.1:0"       # 127.0.0.1:PORT or [::1]:PORT, nothing else; port 0 (the default)
//!                              # lets the system choose a free one
//! ```
//!
//! Each key is the dotted key `config show` prints: `lanes.local.capacity.build`
//! is `capacity.build` of `[lanes.local]`.
//!
//! A limit that could never be passed on the way back is refused naming its key: the `recover_below`
//! of swap or of a group at nothing, and a `recover_above` at 100% (or the largest size). A rule
//! whose limits are a size and a share, or whose levels are not of one unit, is refused too.
//!
//! A size is a whole number of bytes, or a whole number with the unit `KiB`,
//! `MiB`, `GiB` or `TiB` (1 KiB is 1024 bytes). `on_alert` lists what an alert
//! does, in order. `{ do = "command", argv = [..] }` runs a command: the first
//! word of `argv` is the program and the rest are its arguments; it runs as the
//! user the daemon runs as, in the directory the daemon was started in, and is
//! not run through a shell. `{ do = "clean" }` (the disk's rule only; memory and
//! swap refuse it, naming the key) cleans the workspaces on the volume that ran
//! short, as `lanectl clean` does (and runs the sweeps whose `frees` is on that
//! volume, when nothing stops them), and takes no `argv`; what it does still
//! depends on `cleanup.mode`, which removes nothing unless it is `on`. Leaving
//! `on_alert` out records the alert and does nothing else. A rule is written in
//! the settings file.
//!
//! A rule has one level, or two when it has a `critical` table. While the
//! critical level is alerting the first level says nothing and runs nothing;
//! when the critical level ends and the shortage goes on, the first level alerts
//! at once if its `hold` has passed. A `critical` table without the rule around
//! it, a critical limit that is not past the rule's own, two disks with the same
//! `path` and a disk name with a `:` or a `/` in it are refused naming the key
//! (`health.disk.critical.below`, `health.disks.data.path`). `repeat_after` is
//! one value for every level.
//!
//! An `on_alert` entry may say under which terms it runs. `when` is `"always"`
//! (the default) or `"quiet"`: a `quiet` entry runs only when no lease is
//! active, no job waits, no cleaning holds a workspace and no build runs
//! anywhere on the machine (a machine on which that cannot be told is not
//! quiet). `min_interval` is a number of seconds, longer than zero: the entry is
//! not started again within that time of the last time it was started or tried
//! to be, even when its program could not start. An entry that is left out of an
//! alert for either reason is recorded once (`reaction_skipped`) for as long as
//! the reason stays of the same kind. An entry with neither runs at every alert
//! as it always did. Two entries with terms in one list that do the same (the
//! same `argv`, or two `clean`) are refused naming the second, because each
//! entry with terms keeps its record under what it does; entries without terms
//! keep none, and the same one may be written twice.
//!
//! An `on_alert` entry may also carry `timeout = <seconds>`, longer than zero:
//! how long the entry may run. It is not a term: an entry with only a
//! `timeout` still reads no fact and keeps no record. A command that is still
//! running then is sent SIGTERM and killed after `timing.signal_grace`, as a
//! stop of the daemon does; a cleaning is cancelled and waited for.
//!
//! `[[health.schedule]]` lists reactions that run every `every` seconds, or
//! daily at the time of day `at` says, by themselves: a schedule needs no rule,
//! and runs while the daemon runs. It has one of `every` and `at`. With
//! `every` it is first due `every` seconds after a daemon first saw it, and
//! then `every` seconds after it was last started. With `at` (`HH:MM`, then
//! `Z`, `+HH:MM` or `-HH:MM`; the offset is required, and lanectl reads no
//! time zone) it is due at the first such time of day after the time it was
//! last started, or else first seen. A restart does not move either, and a
//! schedule that fell due while the daemon was not running runs once when it
//! starts, not once for each time it missed. `when = "quiet"` is asked once for
//! the whole schedule, as for an `on_alert` entry; a schedule that is not quiet
//! is left out as a whole (recorded once, as for an entry) and stays due. If it
//! runs, every reaction of `run` runs in turn, each for at most `timeout`
//! seconds, whether the one before succeeded or not. `{ do = "clean" }` in a
//! `run` cleans every volume, as `lanectl clean` does, unlike the disk's, which
//! cleans the volume that ran short; a `run` entry has no terms and no
//! `timeout` of its own. A schedule is written in the settings file, and its
//! `name` is refused when it is empty or holds `:`, `/` or a control character,
//! or is used twice. An alert is handed on before a schedule: in a round in
//! which an alert has an order, a schedule waits for the next one, and
//! schedules that are due together run one a round, the one due longest
//! first. A
//! schedule's `timeout` should be shorter than the longest an alert may be
//! late (an alert that comes while a schedule runs is skipped as `busy`, as
//! while another alert runs); that does not hold for a `run` that has a
//! `clean` in it, whose time can pass `timeout` by the time a removal that
//! has started takes to return.
//!
//! `{ do = "worktrees" }` in a `run` removes the unused worktrees of every project, as
//! `lanectl worktrees` does, each in its own mode; `{ do = "worktrees", project = "webapp" }`
//! only those of that project, which must be in `[worktrees.projects]` (a `project` that is not
//! is refused naming its key). It takes no `argv`, and an `on_alert` list refuses it (the
//! disk's too, naming its key): only a schedule runs it. A time limit cancels the run, which
//! finishes the worktree it is removing and starts no other.
//!
//! `[worktrees]` and `[worktrees.projects.<name>]` are written in the settings file, and merged by
//! project name and by field. `git` and every `repo` must be absolute, and two projects may not
//! name the same `repo` text (two spellings that reach one repository are found when it runs:
//! the later project is not run). `grace` and `idle` are longer than zero, and a project that
//! asks for none of `pushed`, `merged` and `idle` is refused naming the project's table. A worktree
//! is never removed, whatever the terms say, when it is the main checkout, locked or prunable,
//! holds another work tree, has a change or an untracked file, a git operation in progress, a
//! submodule or a commit no branch, tag or remote reaches, is covered by a keep, has a process
//! working inside it, is in use by a lease, a waiting job or a hold, or when anything of that
//! could not be read. Files git ignores (build output) go with the worktree; the branch stays.
//!
//! `[notify]` and `[[notify.push]]` are written in the settings file, and
//! `notify.push` is replaced as a whole by the layer that writes it. A rule that lacks a `name`,
//! `kinds` or `argv`, names a kind that no event has, or has another key is refused naming its key
//! (`notify.push[0].kinds`); so is, in the settings, a name an earlier entry has, no kind, a kind of
//! an event of a job or one that cannot be pushed (`daemon_started`, `daemon_stopped`,
//! `push_failed`), a program that is not an absolute path, and a length of zero. A command is run for
//! an event with the variables `LANECTL_PUSH_SEQ`, `LANECTL_PUSH_KIND` and `LANECTL_PUSH_EXE` added
//! to the daemon's environment (see the `push` module of the use cases), and reads the event with
//! `"$LANECTL_PUSH_EXE" log --watch-seq "$LANECTL_PUSH_SEQ"`, for example from a script:
//!
//! ```sh
//! #!/bin/sh
//! "$LANECTL_PUSH_EXE" log --watch-seq "$LANECTL_PUSH_SEQ" >> /abs/path/to/pushed.jsonl
//! ```
//!
//! `daemon.listen` is the address the daemon's local server listens on,
//! `127.0.0.1:0` unless written, in the file or as `LANECTL_DAEMON_LISTEN`.
//! Its host is `127.0.0.1` or `[::1]` and nothing else: the server has no access
//! control, so a host name, a wildcard and any other address are refused naming
//! the key (the rule is [`ListenAddr`](crate::domain::listen::ListenAddr)'s).
//! With port 0 the system chooses a free port; either way the daemon writes the
//! address it got to `daemon.addr` in the state directory, where the commands
//! read it ([`daemon_addr`](crate::infra::daemon_addr)).
//!
//! `[health.env]` names variables for the commands of every alert: they are laid
//! over the environment of the daemon, a name already there is replaced, and the
//! names are the ones a recipe's `env` accepts. A `PATH` written there is also
//! the `PATH` the program of a command is looked up in. The variables reach the
//! commands only: the tools a `{ do = "clean" }` runs are the ones of the
//! cleanup settings and start in the environment of the daemon.
//!
//! `cleanup.mode` is the upper limit of what a cleaning may do: `off` does
//! nothing, `dry_run` (the default) says what would be removed, `on` removes it;
//! `lanectl clean --dry-run` narrows `on` to `dry_run` for one run. A
//! cleaning looks only at workspaces lanectl has run a job in and at the git
//! work trees under `cleanup.roots`, and removes only the `artifacts` a recipe
//! names.
//!
//! `cleanup.roots` lists directories whose git work trees a cleaning looks for:
//! a work tree is a directory that directly holds an entry called `.git`
//! (a directory, or the file a linked work tree has), found at the root itself
//! or below it, and one nested in another (a `<repo>/trees/<name>`) too.
//! A path must be absolute (a relative one is refused, naming `cleanup.roots`)
//! and valid UTF-8. The list is empty by default, so nothing is looked for. It
//! is written in the user's own settings file (a settings file in a repository
//! is never read); the layer that writes it replaces the whole list below it.
//!
//! `cleanup.keep` lists places whose build output is never removed. A path must
//! be absolute (a relative one is refused, naming `cleanup.keep`) and valid
//! UTF-8; it may be a workspace, a directory that contains workspaces, or a
//! directory inside one (the rest of the workspace is then cleaned around it).
//! A path that does not exist is not an error: it covers no workspace until it
//! does. The list is written in the settings file; the layer that writes it
//! replaces the whole list below it. `lanectl keep` and `lanectl unkeep`
//! declare and take back keeps that are stored, beside these.
//!
//! A tool, in a recipe's `clean.tool` or in a `[[cleanup.targets]]` entry, names
//! an absolute `program` (a bare name, which `PATH` would resolve differently for
//! the daemon and for a shell, and a relative path are refused naming
//! `<key>.program`), its `args`, and a `scope`: `"workspace"` runs it once and its
//! `args` must hold `{workspace}`, `"place"` runs it for each place and its `args`
//! must hold `{place}`; the marker of the other scope is refused (naming
//! `<key>.args`). A tool's settings are read from the user's own settings file,
//! never a repository, and are checked when the layers are put together. A
//! `[[cleanup.targets]]` `under` is an absolute directory written once; the
//! deepest one that holds a workspace wins.
//!
//! A sweep, a `[[cleanup.sweeps]]` entry, names a `name` (used once), exactly one
//! of an absolute `program` (with its `args`: no `{workspace}` or `{place}`, it
//! is given no directory), `remove` (relative paths of plain names in `frees`,
//! none twice or inside another, which lanectl removes itself) and `empty = true`
//! (everything in `frees`, which lanectl removes itself; `false` is refused),
//! `frees` (the absolute directory of the volume it frees space on: required,
//! where a program starts and what `remove` and `empty` are relative to) and,
//! optionally, `blocked_by`, the recipes whose heavy processes stop it (every
//! recipe when left out; a name that is no recipe is refused naming
//! `cleanup.sweeps[N].blocked_by`). A program that is missing, or two of the
//! three written, is refused naming `cleanup.sweeps[N]`; a bad `remove` entry
//! naming `cleanup.sweeps[N].remove[M]`. A sweep runs only when no build runs
//! anywhere and every known workspace could be held. The file reader checks the
//! shape only (a `name` and `frees`); which one of the three is written is the
//! layering's check. It is read from the user's own settings file, never a
//! repository.
//!
//! A holding, a `[[holdings]]` entry, and `[census]` are read from the user's own
//! settings file only: neither a `LANECTL_*` variable nor a repository can add
//! one. The file reader checks the shape (a `name`, `kind` and `root` are
//! required, an owner, a size and a volume are spelt as above, and
//! `reclaim_when` has `above` or `idle_for`, not both) and each refusal names its
//! key (`holdings[1].reclaim_when.idle_for`); which kind takes which field, that
//! a cap's `high` is above its `low`, that a root and an engine are absolute, and
//! which sweep a holding may name are checked when the layers are put together.
//! A layer that writes `[[holdings]]` or `[census]` replaces the whole list or
//! table of the layers below it.
//!
//! A recipe's `output_clock` is `"trusted"` or `"untrusted"` (the default). A
//! cleaning counts the time a trusted recipe's `artifacts` were last written as
//! a use of the workspace (a person may build there without lanectl), and does
//! not read the time of an untrusted one; a work tree that no job of lanectl was
//! run in, and that has a recipe found in it that is untrusted, is then not
//! cleaned, because nothing says it is not in use. A layer that writes a
//! recipe's `artifacts` makes its clock `untrusted` again unless the same layer
//! writes it.
//!
//! A process pattern, `{ program = [..], any_arg = [..], no_arg = [..] }`,
//! names the programs it accepts (at least one; the name of the program, not
//! its path), arguments of which at least one must be present (none listed
//! means no requirement) and arguments none of which may be present. Names are
//! compared whole and with case; there is no wildcard.
//!
//! # The environment
//!
//! A variable named `LANECTL_` followed by a key in capitals, with `.` as `_`,
//! sets that key. An empty value is the same as an unset one. Which keys can
//! be set by a variable, and the name of each variable, are what
//! [`environment_settings`] returns; `lanectl config show --help` lists them.
//! Two more variables choose places rather than settings: `LANECTL_CONFIG`
//! (the settings file) and `LANECTL_STATE_DIR` (the directory of the store).
//! Any other `LANECTL_*` variable is ignored with a warning.
//!
//! # Invariants
//!
//! - A key the file or the environment does not write is absent from its
//!   layer, never filled with a default.
//! - The places are decided by [`Locations::resolve`], a pure function of the
//!   environment, so a test passes one in.
//!   [`read_input`] reads the environment only through the [`Environment`]
//!   it is given.
//! - [`layers_from_input`] is a pure function of its input: it reads no file and
//!   no process variable, and warns of nothing. The layers read from a file and
//!   an environment are equal to the layers built from the same text and the
//!   same variables given as a [`RunInput`].
//! - A variable counts for the layers only if its name starts with `LANECTL_`:
//!   [`Environment::settings_part`] keeps exactly those.
//! - A settings file at the place found by default may be missing; that is an
//!   empty layer. A file named by `LANECTL_CONFIG` must exist.
//!
//! # Errors
//!
//! [`ConfigReadError::Read`]: the settings file exists but cannot be read
//! (permissions, a directory in its place), or the file `LANECTL_CONFIG`
//! names is missing. [`ConfigReadError::Parse`]: the file is not valid TOML,
//! has a key or a value of the wrong shape, or a `LANECTL_*` variable holds a
//! value of the wrong shape; the origin names the file or the variable and the
//! source names the key. Fix the value there (a `guard.mode` that is not `off`,
//! `shadow` or `enforce` is refused this way, naming the modes, as is a
//! `guard.stop_scope` that is not `process` or `tree`; so is a size with a
//! unit that is not `KiB`, `MiB`, `GiB` or `TiB`, an `on_alert` entry whose
//! `do` is not `command` (or `clean`, for the disk), a `clean` that has an
//! `argv`, a command whose `argv` is empty, a `[[health.schedule]]` entry
//! without its `name`, `timeout` or `run`, with neither `every` nor `at` or
//! with both, with an `at` that is not a time of day with its offset, or
//! whose `run` entry's `do` is not `command` or `clean`, a `cleanup.mode` that is not
//! `off`, `dry_run` or `on`, an `output_clock` that is not `trusted` or
//! `untrusted`, an `artifacts` entry whose `dir` is not one
//! name or whose `beside` is empty, and a `daemon.listen` whose host is not
//! 127.0.0.1 or ::1). [`LocationError`]: neither the
//! `LANECTL_*` variable, the XDG variable nor `HOME` places a file; set one.

mod env;
mod file;
mod locations;
mod values;

#[cfg(test)]
mod holding_tests;
#[cfg(test)]
mod sweep_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tool_tests;
#[cfg(test)]
mod watch_tests;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::app::ports::SourceError;
use crate::app::settings::PartialSettings;
use crate::app::{FileInput, RunInput};

pub use env::{EnvSetting, Environment, environment_settings};
pub use locations::{ConfigFile, LocationError, Locations};

/// Where a settings value was read from, for messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigOrigin {
    /// The settings file at this path.
    File(PathBuf),
    /// The environment variable of this name.
    Env(String),
}

impl fmt::Display for ConfigOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => write!(f, "the settings file {}", path.display()),
            Self::Env(name) => write!(f, "the environment variable {name}"),
        }
    }
}

/// Why the settings file or the environment could not be read.
#[derive(Debug, Error)]
pub enum ConfigReadError {
    /// The settings file could not be read.
    #[error("the settings file {path} could not be read")]
    Read {
        /// The file.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },
    /// A file or a variable holds something of the wrong shape.
    #[error("{origin} could not be parsed")]
    Parse {
        /// The file or the variable.
        origin: ConfigOrigin,
        /// What is wrong, and with which key.
        #[source]
        source: SourceError,
    },
}

/// The two layers this module reads, weakest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layers {
    /// What the settings file wrote.
    pub file: PartialSettings,
    /// What the `LANECTL_*` environment wrote.
    pub env: PartialSettings,
}

/// Reads what the layers of the settings are made from: the text of the
/// settings file `locations` names (`None` when a file that need not be there is
/// not), and the variables of `env` that start with `LANECTL_`. A variable that
/// starts so and is not one lanectl reads is warned about here, once, and
/// nowhere else.
///
/// # Errors
///
/// [`ConfigReadError::Read`] when the file cannot be read.
pub async fn read_input(
    env: &Environment,
    locations: &Locations,
) -> Result<RunInput, ConfigReadError> {
    let file = read_file(&locations.config_file).await?;
    env::warn_unknown(env);
    Ok(RunInput {
        file,
        env: env.settings_part(),
    })
}

/// The layers `input` holds: the file parsed, and the variables read. It reads
/// nothing and warns of nothing, so the same input gives the same layers
/// whenever and wherever it is read.
///
/// # Errors
///
/// [`ConfigReadError::Parse`] when the file or a variable holds a value of the
/// wrong shape.
pub fn layers_from_input(input: &RunInput) -> Result<Layers, ConfigReadError> {
    let file = match &input.file {
        Some(file) => file::parse(&file.text, Path::new(&file.shown))?,
        None => PartialSettings::default(),
    };
    let env = Environment::from_pairs(input.env.iter().cloned());
    Ok(Layers {
        file,
        env: env::layer(&env)?,
    })
}

/// Reads the settings file `locations` names and the settings in `env`.
///
/// # Errors
///
/// [`ConfigReadError`] when the file cannot be read or either layer holds a
/// value of the wrong shape.
pub async fn read_layers(
    env: &Environment,
    locations: &Locations,
) -> Result<Layers, ConfigReadError> {
    layers_from_input(&read_input(env, locations).await?)
}

/// Reads the file on the blocking pool.
async fn read_text(path: PathBuf) -> io::Result<String> {
    tokio::task::spawn_blocking(move || {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking)"
        std::fs::read_to_string(path)
    })
    .await
    .map_err(io::Error::other)?
}

/// The text of the settings file, by the path it is shown by, or `None` when
/// there is no file and none is required.
async fn read_file(config: &ConfigFile) -> Result<Option<FileInput>, ConfigReadError> {
    match read_text(config.path.clone()).await {
        Ok(text) => Ok(Some(FileInput {
            shown: config.path.display().to_string(),
            text,
        })),
        Err(error) if error.kind() == io::ErrorKind::NotFound && !config.required => Ok(None),
        Err(source) => Err(ConfigReadError::Read {
            path: config.path.clone(),
            source,
        }),
    }
}
