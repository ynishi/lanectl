//! `lanectl worktrees` as a user runs it, on a real repository made in the
//! sandbox's temporary directory: what it says in a dry run, what it removes
//! with the mode `on`, and what it leaves alone (a worktree that holds another
//! work tree, one with a change, one a keep covers), and that the branch is
//! never removed.
//!
//! Every repository is made inside the sandbox, and every git command of the
//! test runs with a directory of the sandbox as its repository. The settings
//! name a wrapper of git that fixes the git configuration, so the test does
//! not depend on the user's. The grace of the project is one second, and the
//! test waits for it for real.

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

use lanectl_test_support::{Sandbox, busy};
use serde_json::Value;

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

    /// Runs git in `dir` (a directory of the sandbox) with the fixed
    /// configuration, without any variable that starts with `GIT_`.
    fn git(&self, dir: &Path, args: &[&str]) -> String {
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
        String::from_utf8_lossy(&output.stdout).into_owned()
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

    /// The settings file: the sandbox's, then a project of this repository in
    /// `mode`, that asks for `merged` and not `pushed` (the repository has no
    /// remote) and leaves a worktree alone for one second only. `worktrees`
    /// runs with the daemon's settings, so the daemon is restarted after it.
    fn write_settings(&mut self, mode: &str) {
        let config = self.sandbox.path().join("config.toml");
        let base = fs::read_to_string(&config).unwrap();
        let base = base.split("\n[worktrees]").next().unwrap().to_owned();
        fs::write(
            config,
            format!(
                "{base}\n[worktrees]\ngit = {wrapper:?}\n\
                 [worktrees.projects.demo]\nrepo = {repo:?}\nmode = {mode:?}\n\
                 grace = 1\npushed = false\nmerged = true\nmain_branch = \"main\"\n",
                wrapper = self.wrapper.to_str().unwrap(),
                repo = self.main().to_str().unwrap(),
            ),
        )
        .unwrap();
        self.sandbox.restart_daemon();
    }
}

fn world() -> World {
    let sandbox = Sandbox::new(LANECTL).served();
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
    // The work tree inside another is not a change of it.
    fs::write(
        world.main().join(".git").join("info").join("exclude"),
        "nested/\n",
    )
    .unwrap();
    world
}

fn json(text: &str) -> Value {
    serde_json::from_str(text.trim()).unwrap()
}

#[test]
fn it_says_what_it_would_remove_removes_what_nothing_keeps_and_leaves_the_branch() {
    let mut w = world();
    let clean = w.add("clean");
    let holds = w.add("holds");
    let dirty = w.add("dirty");
    let kept = w.add("kept");
    // Another work tree inside `holds`: a repository of its own.
    let nested = holds.join("nested");
    fs::create_dir(&nested).unwrap();
    w.git(&holds, &["init", "-q", "-b", "main", "nested"]);
    fs::write(dirty.join("file.txt"), "changed\n").unwrap();
    let keep = w.sandbox.lanectl(&["keep", kept.to_str().unwrap()]);
    assert_eq!(keep.code, 0, "{keep:?}");
    w.write_settings("on");
    std::thread::sleep(Duration::from_millis(2_200));

    // A dry run: what it would remove, and why each other is left.
    let dry = w.sandbox.lanectl(&["worktrees", "--dry-run"]);
    assert_eq!(dry.code, 0, "{dry:?}");
    assert!(dry.stdout.contains("project demo ("), "{}", dry.stdout);
    let clean_shown = clean.to_str().unwrap();
    assert!(
        dry.stdout
            .contains(&format!("would remove {clean_shown} (branch feat/clean)")),
        "{}",
        dry.stdout
    );
    assert!(
        dry.stdout.contains(&format!(
            "kept {}: another work tree is inside it",
            holds.display()
        )),
        "{}",
        dry.stdout
    );
    assert!(
        dry.stdout.contains(&format!(
            "kept {}: it has changes or files git does not track",
            dirty.display()
        )),
        "{}",
        dry.stdout
    );
    assert!(
        dry.stdout.contains(&format!(
            "kept {}: a keep of \"user\" covers it",
            kept.display()
        )),
        "{}",
        dry.stdout
    );
    assert!(
        dry.stdout.contains("it is the main checkout"),
        "{}",
        dry.stdout
    );
    assert!(
        dry.stdout.contains("would remove 1 worktree"),
        "{}",
        dry.stdout
    );
    for path in [&clean, &holds, &dirty, &kept] {
        assert!(path.exists(), "a dry run removes nothing: {path:?}");
    }

    // The same in JSON, from typed values.
    let as_json = w.sandbox.lanectl(&["--json", "worktrees", "--dry-run"]);
    assert_eq!(as_json.code, 0, "{as_json:?}");
    let report = json(&as_json.stdout);
    assert_eq!(report["outcome"], "worktrees");
    let worktrees = report["projects"][0]["worktrees"].as_array().unwrap();
    let verdict = |path: &Path| {
        worktrees
            .iter()
            .find(|entry| entry["path"] == path.to_str().unwrap())
            .map(|entry| entry["verdict"].as_str().unwrap().to_owned())
    };
    assert_eq!(verdict(&clean).as_deref(), Some("would_remove"));
    assert_eq!(verdict(&holds).as_deref(), Some("kept"));

    // With the mode on it removes the clean one and nothing else.
    let real = w.sandbox.lanectl(&["worktrees"]);
    assert_eq!(real.code, 0, "{real:?}");
    assert!(
        real.stdout
            .contains(&format!("removed {clean_shown} (branch feat/clean)")),
        "{}",
        real.stdout
    );
    assert!(
        real.stdout.contains("removed 1 worktree"),
        "{}",
        real.stdout
    );
    assert!(!clean.exists(), "the clean worktree is gone");
    for path in [&holds, &dirty, &kept, &nested] {
        assert!(path.exists(), "{path:?} stays");
    }
    let branches = w.git(&w.main(), &["branch", "--list", "feat/clean"]);
    assert!(branches.contains("feat/clean"), "the branch stays");

    // The removal is in the record, and a second run has nothing to remove.
    let log = w.sandbox.lanectl(&["log", "--kind", "worktree_removed"]);
    assert_eq!(log.code, 0, "{log:?}");
    assert!(log.stdout.contains("worktree_removed"), "{}", log.stdout);
    assert!(log.stdout.contains(clean_shown), "{}", log.stdout);
    let again = w.sandbox.lanectl(&["worktrees"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert!(
        again.stdout.contains("nothing to remove"),
        "{}",
        again.stdout
    );
}

#[test]
fn a_project_in_the_default_mode_only_says_what_it_would_remove() {
    let mut w = world();
    let clean = w.add("clean");
    w.write_settings("dry_run");
    std::thread::sleep(Duration::from_millis(2_200));

    let ran = w.sandbox.lanectl(&["worktrees"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(ran.stdout.contains("mode dry_run"), "{}", ran.stdout);
    assert!(ran.stdout.contains("would remove"), "{}", ran.stdout);
    assert!(clean.exists());
}

#[test]
fn a_worktree_newer_than_its_grace_is_kept_and_says_until_when() {
    let mut w = world();
    let fresh = w.add("fresh");
    w.write_settings("on");
    w.sandbox
        .edit_config(|text| text.replace("\ngrace = 1\n", "\ngrace = 3600\n"));
    w.sandbox.restart_daemon();

    let ran = w.sandbox.lanectl(&["worktrees"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stdout.contains(&format!(
            "kept {}: made too recently, kept until ",
            fresh.display()
        )),
        "{}",
        ran.stdout
    );
    assert!(fresh.exists());
}

#[test]
fn a_name_the_settings_do_not_have_fails_and_a_settings_file_without_a_project_says_so() {
    let mut w = world();
    let none = w.sandbox.lanectl(&["worktrees"]);
    assert_eq!(none.code, 0, "{none:?}");
    assert!(
        none.stdout.contains("no project is written"),
        "{}",
        none.stdout
    );

    w.write_settings("on");
    let named = w.sandbox.lanectl(&["worktrees", "--project", "nope"]);
    assert_eq!(named.code, 125, "{named:?}");
    assert!(named.stderr.contains("nope"), "{}", named.stderr);
}
