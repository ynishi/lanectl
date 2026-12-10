//! Telling the user of an event of the daemon, as a user meets it: the command
//! the daemon runs for a `[[notify.push]]` rule, and `log --watch-seq`, which
//! that command reads the event with.
//!
//! Every directory is made inside the sandbox's temporary directory. The
//! event is the removal of a `target` by `lanectl clean --critical`: the scope
//! of `[space]` is the sandbox (by its real path), allowing only the
//! directories named `target`, and `recover_above` is far above any disk, so
//! the need is never met. The daemon's rounds are short.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use lanectl_test_support::{Sandbox, wait_until};
use serde_json::{Value, json};

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// The sandbox and the real path of its directory.
struct World {
    sandbox: Sandbox,
    root: PathBuf,
}

impl World {
    /// The settings file: the sandbox's, a `[space]` over the sandbox, and
    /// `extra` (the `[notify]` tables a test wants).
    fn write_settings(&self, extra: &str) {
        let config = self.sandbox.path().join("config.toml");
        let base = fs::read_to_string(&config).unwrap();
        fs::write(
            config,
            format!(
                "{base}\n[space]\nroot = {root:?}\nallow = [\"name:target\"]\n\
                 recover_above = \"1000TiB\"\n{extra}\n",
                root = self.root.to_str().unwrap(),
            ),
        )
        .unwrap();
    }

    /// A project with a `Cargo.toml` and a `target`, which a critical reclaim
    /// removes; its path.
    fn project(&self) -> PathBuf {
        let project = self.root.join("project");
        fs::create_dir_all(project.join("target").join("debug")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        fs::write(
            project.join("target").join("debug").join("x.bin"),
            vec![7_u8; 1000],
        )
        .unwrap();
        project
    }

    /// Removes the `target` of the project, as a critical reclaim.
    fn reclaim(&self) {
        let ran = self.sandbox.lanectl(&["clean", "--critical"]);
        assert_eq!(ran.code, 0, "{ran:?}");
        assert!(ran.stdout.contains("reclaimed"), "{}", ran.stdout);
    }
}

fn world() -> World {
    let sandbox = Sandbox::new(LANECTL);
    let root = fs::canonicalize(sandbox.path()).unwrap();
    World { sandbox, root }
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
    let project = w.project();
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
        "[notify]\nevery = 0.2\n[[notify.push]]\nname = \"tell\"\nkinds = [\"space_removed\"]\n\
         argv = [{script:?}]\ntimeout = 10\n"
    ));

    // A path with no lanectl on it: the command finds the program only through
    // `LANECTL_PUSH_EXE`.
    let mut command = w.sandbox.command(&["daemon"]);
    command.env("PATH", "/usr/bin:/bin");
    let daemon = w.sandbox.spawn(command);
    w.sandbox.wait_until_daemon_runs();
    w.reclaim();
    wait_until("the event to be pushed", || {
        fs::read_to_string(&pushed).is_ok_and(|text| text.contains("space_removed"))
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
    assert_eq!(event["event"]["type"], "space_removed", "{line}");
    assert_eq!(
        event["event"]["location"],
        project.join("target").to_str().unwrap(),
        "{line}"
    );
    assert_eq!(text.lines().count(), 1, "{text}");
}

#[test]
fn a_push_that_a_stop_cut_short_is_not_a_failure_and_the_next_daemon_delivers_it() {
    let w = world();
    w.project();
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
        "[notify]\nevery = 0.2\n[[notify.push]]\nname = \"tell\"\nkinds = [\"space_removed\"]\n\
         argv = [{script:?}]\ntimeout = 20\n"
    ));
    fs::write(&block, "").unwrap();

    let first = w.sandbox.start(&["daemon"]);
    w.sandbox.wait_until_daemon_runs();
    w.reclaim();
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
    w.project();
    w.write_settings("");
    let _daemon = w.sandbox.start_daemon();
    w.reclaim();
    let removed = watch_events(&w.sandbox, &["--kind", "space_removed"]);
    let seq = removed[0]["seq"].as_i64().unwrap();

    let one = watch_events(&w.sandbox, &["--watch-seq", &seq.to_string()]);
    assert_eq!(one.len(), 1, "{one:?}");
    assert_eq!(one[0]["seq"], seq);
    assert_eq!(one[0]["event"]["type"], "space_removed", "{one:?}");
    assert_eq!(one[0].get("to"), None, "no owner is told: {one:?}");

    let none = w.sandbox.lanectl(&["log", "--watch-seq", "99999"]);
    assert_eq!(none.code, 1, "{none:?}");
    assert_eq!(none.json(), json!(99999), "{none:?}");

    // It is not a filter: the others do not go with it.
    for other in [
        &["--since", "1h"][..],
        &["--kind", "space_removed"],
        &["--limit", "5"],
    ] {
        let mut args = vec!["log", "--watch-seq", "1"];
        args.extend_from_slice(other);
        let refused = w.sandbox.lanectl(&args);
        assert_ne!(refused.code, 0, "{args:?}");
        assert_eq!(refused.stdout, "");
    }
}
