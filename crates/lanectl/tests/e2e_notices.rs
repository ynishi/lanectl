//! Telling an owner that a worktree it worked in was removed, as a user meets
//! it: the note in `lanectl inbox`, the last line of a command that names its
//! owner, and the command the daemon runs for a `[[notify.push]]` rule.
//!
//! Every repository is made inside the sandbox's temporary directory, and every
//! git command of the test runs with a directory of the sandbox as its
//! repository, through a wrapper that fixes the git configuration. The grace of
//! the project is a third of a second, and the daemon's rounds are short.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use lanectl_test_support::{Sandbox, busy, wait_until};
use serde_json::{Value, json};

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// The sandbox, the repository in it, and the worktrees made.
struct World {
    sandbox: Sandbox,
    root: PathBuf,
    wrapper: PathBuf,
}

impl World {
    fn main(&self) -> PathBuf {
        self.root.join("main")
    }

    fn tree(&self, name: &str) -> PathBuf {
        self.root.join("trees").join(name)
    }

    fn git(&self, dir: &Path, args: &[&str]) {
        assert!(dir.starts_with(&self.root));
        let mut command = Command::new(&self.wrapper);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        let output = busy::output(command.args(args).current_dir(dir)).unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn add(&self, name: &str) -> PathBuf {
        let path = self.tree(name);
        self.git(
            &self.main(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &format!("feat/{name}"),
                path.to_str().unwrap(),
            ],
        );
        path
    }

    /// The settings file: the sandbox's, a project of this repository that
    /// removes a worktree a third of a second after it was left alone, and
    /// `extra` (the `[notify]` tables a test wants).
    fn write_settings(&self, extra: &str) {
        let config = self.sandbox.path().join("config.toml");
        let base = fs::read_to_string(&config).unwrap();
        fs::write(
            config,
            format!(
                "{base}\n[worktrees]\ngit = {wrapper:?}\n\
                 [worktrees.projects.demo]\nrepo = {repo:?}\nmode = \"on\"\n\
                 grace = 0.3\npushed = false\nmerged = true\nmain_branch = \"main\"\n\
                 {extra}\n",
                wrapper = self.wrapper.to_str().unwrap(),
                repo = self.main().to_str().unwrap(),
            ),
        )
        .unwrap();
    }

    /// Removes every worktree that nothing uses, once it has been left alone
    /// for the grace.
    fn remove_unused(&self) {
        std::thread::sleep(Duration::from_millis(500));
        let ran = self.sandbox.lanectl(&["worktrees"]);
        assert_eq!(ran.code, 0, "{ran:?}");
        assert!(
            ran.stdout.contains(r#""verdict":"Removed""#),
            "{}",
            ran.stdout
        );
    }

    /// A `run` of `owner` in `tree`, which ends at once.
    fn run_in(&self, owner: &str, tree: &Path) {
        let ran = self.sandbox.lanectl(&[
            "run",
            "--owner",
            owner,
            "--workspace",
            tree.to_str().unwrap(),
            "--",
            "true",
        ]);
        assert_eq!(ran.code, 0, "{ran:?}");
    }
}

fn world() -> World {
    let sandbox = Sandbox::new(LANECTL);
    let root = fs::canonicalize(sandbox.path()).unwrap().join("repos");
    fs::create_dir(&root).unwrap();
    let wrapper = root.join("git-wrapper");
    fs::write(
        &wrapper,
        "#!/bin/sh\nexport GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null\n\
         export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com\n\
         export GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com\n\
         exec /usr/bin/git \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let world = World {
        sandbox,
        root,
        wrapper,
    };
    fs::create_dir(world.main()).unwrap();
    world.git(&world.main(), &["init", "-q", "-b", "main"]);
    fs::write(world.main().join("file.txt"), "one\n").unwrap();
    world.git(&world.main(), &["add", "file.txt"]);
    world.git(&world.main(), &["commit", "-q", "-m", "first"]);
    world
}

fn json(text: &str) -> Value {
    serde_json::from_str(text.trim()).unwrap()
}

fn send_term(pid: u32) {
    let sent = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
    assert!(sent.success(), "kill -TERM {pid}");
}

#[test]
fn an_owner_that_worked_in_a_removed_worktree_reads_a_note_once_and_is_told_at_the_end_of_its_commands()
 {
    let w = world();
    let tree = w.add("a");
    w.write_settings("");
    let _daemon = w.sandbox.start_daemon();
    w.run_in("agent-a", &tree);
    w.remove_unused();

    // The owner that was told, and one that was not, end the same way, and only
    // the first has the line on stderr.
    let told = w
        .sandbox
        .lanectl(&["run", "--owner", "agent-a", "--", "true"]);
    let other = w
        .sandbox
        .lanectl(&["run", "--owner", "agent-b", "--", "true"]);
    assert_eq!((told.code, &told.stdout), (other.code, &other.stdout));
    assert_eq!(
        told.notes().last(),
        Some(&json!({"unread": {"owner": "agent-a", "count": 1}})),
        "{told:?}"
    );
    assert!(!other.stderr.contains("unread"), "{other:?}");
    // The name lanectl gives a run is not told, and nothing was marked read.
    let unnamed = w.sandbox.lanectl(&["run", "--", "true"]);
    assert!(!unnamed.stderr.contains("unread"), "{unnamed:?}");

    let peek = w.sandbox.json(&["inbox", "--owner", "agent-a", "--peek"]);
    assert_eq!(peek["owner"], "agent-a");
    let letters = peek["letters"].as_array().unwrap();
    assert_eq!(letters.len(), 1, "{peek}");
    let event = &letters[0]["about"][1];
    assert_eq!(event["type"], "worktree_removed", "{peek}");
    assert_eq!(event["project"], "demo", "{peek}");
    assert_eq!(event["path"], tree.to_str().unwrap(), "{peek}");
    assert_eq!(event["branch"], "feat/a", "{peek}");
    assert_eq!(letters[0]["read"], "Unread", "{peek}");

    let read = w.sandbox.json(&["inbox", "--owner", "agent-a"]);
    assert_eq!(read["letters"][0]["id"], letters[0]["id"]);
    let again = w.sandbox.json(&["inbox", "--owner", "agent-a"]);
    assert_eq!(again["letters"], json!([]));
    let quiet = w
        .sandbox
        .lanectl(&["run", "--owner", "agent-a", "--", "true"]);
    assert!(!quiet.stderr.contains("unread"), "{quiet:?}");

    // `--all` lists what was read, and says when.
    let all = w.sandbox.json(&["inbox", "--owner", "agent-a", "--all"]);
    assert_eq!(all["owner"], "agent-a");
    assert_eq!(all["letters"].as_array().unwrap().len(), 1, "{all}");
    assert!(all["letters"][0]["read"]["ReadAt"].is_i64(), "{all}");
}

/// The events of `log` with `args`, the watch events only.
fn watch_events(sandbox: &Sandbox, args: &[&str]) -> Vec<Value> {
    let mut all = vec!["log"];
    all.extend_from_slice(args);
    sandbox.json(&all)["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line.get("Watch").cloned())
        .collect()
}

#[test]
fn the_command_of_a_push_rule_is_run_for_the_event_with_no_lanectl_on_its_path() {
    let w = world();
    let tree = w.add("a");
    let pushed = w.root.join("pushed.jsonl");
    let script = w.root.join("notify.sh");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\n\"$LANECTL_PUSH_EXE\" log --watch-seq \"$LANECTL_PUSH_SEQ\" >> {pushed:?}\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    w.write_settings(&format!(
        "[notify]\nevery = 0.2\n[[notify.push]]\nname = \"tell\"\nkinds = [\"worktree_removed\"]\n\
         argv = [{script:?}]\ntimeout = 10\n"
    ));

    // A path with no lanectl on it: the command finds the program only through
    // `LANECTL_PUSH_EXE`.
    let mut command = w.sandbox.command(&["daemon"]);
    command.env("PATH", "/usr/bin:/bin");
    let daemon = w.sandbox.spawn(command);
    w.sandbox.wait_until_daemon_runs();
    w.run_in("agent-a", &tree);
    w.remove_unused();
    wait_until("the event to be pushed", || {
        fs::read_to_string(&pushed).is_ok_and(|text| text.contains("worktree_removed"))
    });
    // `log` asks the daemon, so it is read while the daemon runs.
    assert_eq!(
        watch_events(&w.sandbox, &["--kind", "push_failed"]),
        Vec::<Value>::new()
    );
    send_term(daemon.id());
    assert_eq!(daemon.finish().code, 0);

    let text = fs::read_to_string(&pushed).unwrap();
    let line = json(text.lines().next().unwrap());
    let event = &line["lines"][0]["Watch"];
    assert_eq!(event["event"]["type"], "worktree_removed", "{line}");
    assert_eq!(event["to"], json!(["agent-a"]));
    assert_eq!(text.lines().count(), 1, "{text}");
}

#[test]
fn a_push_that_a_stop_cut_short_is_not_a_failure_and_the_next_daemon_delivers_it() {
    let w = world();
    let tree = w.add("a");
    let started = w.root.join("started.log");
    let delivered = w.root.join("delivered.log");
    let block = w.root.join("block");
    let script = w.root.join("notify.sh");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$LANECTL_PUSH_SEQ\" >> {started:?}\n\
             if [ -e {block:?} ]; then sleep 30; fi\necho \"$LANECTL_PUSH_SEQ\" >> {delivered:?}\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    w.write_settings(&format!(
        "[notify]\nevery = 0.2\n[[notify.push]]\nname = \"tell\"\nkinds = [\"worktree_removed\"]\n\
         argv = [{script:?}]\ntimeout = 20\n"
    ));
    fs::write(&block, "").unwrap();

    let first = w.sandbox.start(&["daemon"]);
    w.sandbox.wait_until_daemon_runs();
    w.run_in("agent-a", &tree);
    w.remove_unused();
    wait_until("the command to start", || fs::metadata(&started).is_ok());
    send_term(first.id());
    assert_eq!(first.finish().code, 0);

    assert!(
        fs::metadata(&delivered).is_err(),
        "the command was cut short"
    );

    fs::remove_file(&block).unwrap();
    // `log` asks the daemon: what the first daemon recorded at its stop is read
    // from the second.
    let second = w.sandbox.start_daemon();
    assert_eq!(
        watch_events(&w.sandbox, &["--kind", "push_failed"]),
        Vec::<Value>::new(),
        "a stop is not a failure"
    );
    wait_until("the event to be delivered", || {
        fs::metadata(&delivered).is_ok()
    });
    assert_eq!(
        watch_events(&w.sandbox, &["--kind", "push_failed"]),
        Vec::<Value>::new()
    );
    send_term(second.id());
    assert_eq!(second.finish().code, 0);
    let seqs: Vec<String> = fs::read_to_string(&started)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(seqs.len(), 2, "{seqs:?}");
    assert_eq!(seqs[0], seqs[1], "the same event was run again");
}

#[test]
fn log_watch_seq_names_one_event_and_a_place_with_no_event_is_a_refusal() {
    let w = world();
    let tree = w.add("a");
    w.write_settings("");
    let _daemon = w.sandbox.start_daemon();
    w.run_in("agent-a", &tree);
    w.remove_unused();
    let removed = watch_events(&w.sandbox, &["--kind", "worktree_removed"]);
    let seq = removed[0]["seq"].as_i64().unwrap();

    let one = watch_events(&w.sandbox, &["--watch-seq", &seq.to_string()]);
    assert_eq!(one.len(), 1, "{one:?}");
    assert_eq!(one[0]["seq"], seq);
    assert_eq!(one[0]["to"], json!(["agent-a"]));

    let none = w.sandbox.lanectl(&["log", "--watch-seq", "99999"]);
    assert_eq!(none.code, 1, "{none:?}");
    assert_eq!(none.json(), json!(99999), "{none:?}");

    // It is not a filter: the others do not go with it.
    for other in [
        &["--since", "1h"][..],
        &["--kind", "worktree_removed"],
        &["--limit", "5"],
    ] {
        let mut args = vec!["log", "--watch-seq", "1"];
        args.extend_from_slice(other);
        let refused = w.sandbox.lanectl(&args);
        assert_ne!(refused.code, 0, "{args:?}");
        assert_eq!(refused.stdout, "");
    }
}
