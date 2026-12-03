//! The output clock reader, on a real file system, and the measurement that
//! settled which build output may be trusted to show a build.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lanectl_core::app::ports::OutputClockReader;
use lanectl_core::domain::cleanup::{ArtifactDir, OutputSeen, PlaceDir};
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::domain::time::Timestamp;
use lanectl_core::infra::cleaner_fs::FsCleaner;
use lanectl_core::infra::output_clock_fs::OUTPUT_CLOCK_DEPTH;

/// The newest modification time of the entries of `top` down to `depth`
/// levels below it (`0` is `top` itself), links not followed.
fn newest_down_to(top: &Path, depth: usize) -> SystemTime {
    let mut newest = fs::symlink_metadata(top).unwrap().modified().unwrap();
    let mut level = vec![top.to_path_buf()];
    for _ in 0..depth {
        let mut next = Vec::new();
        for dir in &level {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries {
                let entry = entry.unwrap();
                let meta = fs::symlink_metadata(entry.path()).unwrap();
                newest = newest.max(meta.modified().unwrap());
                if meta.is_dir() {
                    next.push(entry.path());
                }
            }
        }
        level = next;
    }
    newest
}

/// Every entry of `top` down to `depth` whose time is later than `since`, as
/// paths relative to `top`, with the depth of each.
fn newer_than(top: &Path, depth: usize, since: SystemTime) -> Vec<(usize, PathBuf)> {
    let mut found = Vec::new();
    let mut level = vec![(top.to_path_buf(), 0_usize)];
    while let Some((dir, at)) = level.pop() {
        if at >= depth {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let entry = entry.unwrap();
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            if meta.modified().unwrap() > since {
                found.push((
                    at + 1,
                    entry.path().strip_prefix(top).unwrap().to_path_buf(),
                ));
            }
            if meta.is_dir() {
                level.push((entry.path(), at + 1));
            }
        }
    }
    found.sort();
    found
}

/// The cargo that runs these tests when cargo runs them (the `CARGO` variable it
/// sets), so that the toolchain is the same, and the one on `PATH` otherwise.
fn cargo_program() -> std::ffi::OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

fn cargo_available() -> bool {
    Command::new(cargo_program())
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn cargo(project: &Path, args: &[&str]) {
    let out = Command::new(cargo_program())
        .args(args)
        .current_dir(project)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env("CARGO_TERM_COLOR", "never")
        .arg("--offline")
        .arg("--target-dir")
        .arg(project.join("target"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cargo {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Longer than the coarsest time stamp of a file system in use (one second),
/// so that a change made after a pause is later than everything before it.
fn pause() {
    std::thread::sleep(Duration::from_millis(1100));
}

/// A tiny package `tiny` that depends on a path package `dep`, in a fresh
/// temporary directory. Returns the directory (to keep it alive) and the
/// package.
fn tiny_project() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(root.path()).unwrap();
    let project = base.join("tiny");
    let dep = base.join("dep");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep = { path = \"../dep\" }\n",
    )
    .unwrap();
    fs::write(
        dep.join("Cargo.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        dep.join("src").join("lib.rs"),
        "pub fn one() -> u32 { 1 }\n",
    )
    .unwrap();
    fs::write(
        project.join("src").join("main.rs"),
        "fn main() { println!(\"{}\", dep::one()); }\n",
    )
    .unwrap();
    (root, project)
}

/// What a cargo command did to the entries of `target`: the newest time among
/// the entries down to each depth, and whether it is later than `started`.
struct Stage {
    name: String,
    /// `advanced[d]`: the newest time of the entries down to depth `d` is later
    /// than the start of the stage.
    advanced: Vec<bool>,
    changed: Vec<(usize, PathBuf)>,
    /// What the reader says of `target` after the command: the time it gives
    /// is later than the start of the command.
    reader_saw_it: bool,
}

const DEPTHS: usize = 4;

/// The microseconds since the epoch of `time`.
fn micros(time: SystemTime) -> i64 {
    i64::try_from(time.duration_since(UNIX_EPOCH).unwrap().as_micros()).unwrap()
}

/// What the reader says of the `target` of the package at `project`.
fn read_target(project: &Path) -> OutputSeen {
    let key = WorkspaceKey::new(project.to_str().unwrap()).unwrap();
    let outputs = [(PlaceDir::root(), ArtifactDir::new("target").unwrap())];
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(FsCleaner.written(&key, &outputs))
}

/// Runs `args` in `project`, `edit` first when given (after a pause), and
/// reports what changed under its `target`.
fn stage(project: &Path, name: &str, edit: Option<&dyn Fn()>, args: &[&str]) -> Stage {
    pause();
    if let Some(edit) = edit {
        edit();
        pause();
    }
    let started = SystemTime::now();
    cargo(project, args);
    let target = project.join("target");
    let reader_saw_it = match read_target(project) {
        OutputSeen::Written(time) => time.as_micros() > micros(started),
        other => panic!("the reader said {other:?} of a target that was just built"),
    };
    Stage {
        name: name.to_owned(),
        advanced: (0..=DEPTHS)
            .map(|depth| newest_down_to(&target, depth) > started)
            .collect(),
        changed: newer_than(&target, 3, started),
        reader_saw_it,
    }
}

/// Measures what a rebuild changes under `target` for the cargo commands a
/// person or an editor runs, with the source changed before each, as the
/// build of a project that is being worked on goes.
fn measure() -> Vec<Stage> {
    let (_root, project) = tiny_project();
    let main = project.join("src").join("main.rs");
    let dep = project.join("..").join("dep").join("src").join("lib.rs");
    let version = std::cell::Cell::new(0_u32);
    let touch_main = || {
        version.set(version.get() + 1);
        fs::write(
            &main,
            format!(
                "fn main() {{ println!(\"{{}} {}\", dep::one()); }}\n",
                version.get()
            ),
        )
        .unwrap();
    };
    let mut stages = Vec::new();
    stages.push(stage(&project, "build, the first", None, &["build"]));
    stages.push(stage(
        &project,
        "build, the source changed",
        Some(&touch_main),
        &["build"],
    ));
    stages.push(stage(
        &project,
        "build, a dependency changed",
        Some(&|| {
            fs::write(&dep, "pub fn one() -> u32 { 11 }\n").unwrap();
        }),
        &["build"],
    ));
    stages.push(stage(&project, "build, nothing changed", None, &["build"]));
    stages.push(stage(
        &project,
        "check, the first",
        Some(&touch_main),
        &["check"],
    ));
    stages.push(stage(
        &project,
        "check, the source changed",
        Some(&touch_main),
        &["check"],
    ));
    stages.push(stage(
        &project,
        "test --no-run, the first",
        Some(&touch_main),
        &["test", "--no-run"],
    ));
    stages.push(stage(
        &project,
        "test --no-run, the source changed",
        Some(&touch_main),
        &["test", "--no-run"],
    ));
    stages.push(stage(
        &project,
        "build --release, the first",
        Some(&touch_main),
        &["build", "--release"],
    ));
    stages
}

#[test]
fn a_cargo_build_advances_the_newest_time_under_target_at_depth_two_whatever_the_command() {
    if !cargo_available() {
        eprintln!("cargo is not on PATH: the measurement is skipped");
        return;
    }
    let stages = measure();
    let mut report = String::new();
    for stage in &stages {
        report.push_str(&format!(
            "{:<38} newest time advanced down to depth 0..={DEPTHS}: {:?}\n",
            stage.name, stage.advanced
        ));
    }
    eprintln!("{report}");
    // The premise of the rule the reader follows: after any command that built
    // something (every stage but "nothing changed"), the newest time of the
    // entries down to depth 2 is later than the start of the command.
    // A build with nothing to do is not among them: what it changes depends on
    // the system (see the end of this test).
    for stage in stages
        .iter()
        .filter(|stage| !stage.name.contains("nothing changed"))
    {
        assert!(stage.advanced[2], "{report}\n{}", stage.name);
        // And the reader, which follows that rule, shows the build.
        assert!(
            stage.reader_saw_it,
            "{report}\nthe reader missed: {}",
            stage.name
        );
    }
    assert_eq!(OUTPUT_CLOCK_DEPTH, 2, "the rule the measurement settled");
    // And it is not enough to look less deep: the time of `target` itself does
    // not move when a build only changes what is inside `debug`, and the time
    // of `debug` does not move for a `cargo check` or `cargo test --no-run` that
    // changes what is inside `deps`.
    let shallow = |name: &str| {
        stages
            .iter()
            .find(|stage| stage.name == name)
            .unwrap_or_else(|| panic!("{name}"))
    };
    assert!(
        !shallow("build, the source changed").advanced[0],
        "{report}"
    );
    assert!(
        !shallow("check, the source changed").advanced[1],
        "{report}"
    );
    assert!(
        !shallow("test --no-run, the source changed").advanced[1],
        "{report}"
    );
    // A build with nothing to do built nothing. On macOS it touches the output
    // directory of the profile (depth 1), on Linux it changes no time at any
    // depth, so no rule of times can see it there. It is only reported.
    let idle = shallow("build, nothing changed");
    eprintln!("nothing changed: {:?} {:?}", idle.advanced, idle.changed);
}

// ── the reader, on trees made by hand ──────────────────────────────────────

/// A temporary directory with the workspace `ws` in it.
struct Area {
    _guard: tempfile::TempDir,
    workspace: PathBuf,
}

impl Area {
    fn new() -> Self {
        let guard = tempfile::tempdir().unwrap();
        let workspace = fs::canonicalize(guard.path()).unwrap().join("ws");
        fs::create_dir(&workspace).unwrap();
        Self {
            _guard: guard,
            workspace,
        }
    }

    fn key(&self) -> WorkspaceKey {
        WorkspaceKey::new(self.workspace.to_str().unwrap()).unwrap()
    }

    fn file(&self, relative: &str) -> PathBuf {
        let path = self.workspace.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "x").unwrap();
        path
    }

    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.workspace.join(relative);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

/// Sets the modification time of a file or a directory to `secs` after the
/// epoch.
fn stamp(path: &Path, secs: u64) {
    let time = UNIX_EPOCH + Duration::from_secs(secs);
    fs::File::open(path).unwrap().set_modified(time).unwrap();
}

fn at_secs(secs: i64) -> Timestamp {
    Timestamp::from_micros(secs * 1_000_000)
}

fn output(place: &str, dir: &str) -> (PlaceDir, ArtifactDir) {
    (
        PlaceDir::new(place).unwrap(),
        ArtifactDir::new(dir).unwrap(),
    )
}

async fn written(area: &Area, outputs: &[(PlaceDir, ArtifactDir)]) -> OutputSeen {
    FsCleaner.written(&area.key(), outputs).await
}

#[tokio::test]
async fn the_time_is_the_newest_of_the_directory_its_entries_and_their_entries_and_no_deeper() {
    let area = Area::new();
    area.file("target/top.json");
    area.file("target/debug/deps/lib.rlib");
    area.file("target/debug/deps/inner/deepest.o");
    // Depth 0, 1, 2 and 3 below `target`: only the first three count.
    stamp(
        &area.workspace.join("target/debug/deps/inner/deepest.o"),
        9_000,
    );
    stamp(&area.workspace.join("target/debug/deps/inner"), 8_000);
    stamp(&area.workspace.join("target/debug/deps/lib.rlib"), 3_000);
    stamp(&area.workspace.join("target/debug/deps"), 2_500);
    stamp(&area.workspace.join("target/debug"), 2_000);
    stamp(&area.workspace.join("target/top.json"), 1_500);
    stamp(&area.workspace.join("target"), 1_000);

    let seen = written(&area, &[output("", "target")]).await;

    // `lib.rlib` is at depth 3 below `target`, so the newest that counts is
    // `deps` at depth 2 (`target/debug/deps`).
    assert_eq!(OUTPUT_CLOCK_DEPTH, 2);
    assert_eq!(seen, OutputSeen::Written(at_secs(2_500)));
}

#[tokio::test]
async fn the_time_of_the_directory_itself_counts_when_it_is_the_newest() {
    let area = Area::new();
    area.file("target/debug/a");
    stamp(&area.workspace.join("target/debug/a"), 10);
    stamp(&area.workspace.join("target/debug"), 20);
    stamp(&area.workspace.join("target"), 5_000);

    let seen = written(&area, &[output("", "target")]).await;

    assert_eq!(seen, OutputSeen::Written(at_secs(5_000)));
}

#[tokio::test]
async fn the_newest_of_several_outputs_of_several_places_is_the_time() {
    let area = Area::new();
    area.dir("target");
    area.dir("crates/a/target");
    area.dir("crates/b/target");
    stamp(&area.workspace.join("target"), 100);
    stamp(&area.workspace.join("crates/a/target"), 700);
    stamp(&area.workspace.join("crates/b/target"), 300);

    let seen = written(
        &area,
        &[
            output("", "target"),
            output("crates/a", "target"),
            output("crates/b", "target"),
        ],
    )
    .await;

    assert_eq!(seen, OutputSeen::Written(at_secs(700)));
}

#[tokio::test]
async fn no_output_directory_is_no_output_and_so_is_nothing_asked_for() {
    let area = Area::new();
    area.dir("src");

    assert_eq!(
        written(&area, &[output("", "target"), output("crates/a", "target")]).await,
        OutputSeen::NoOutput
    );
    assert_eq!(written(&area, &[]).await, OutputSeen::NoOutput);
}

#[tokio::test]
async fn a_link_or_a_file_in_place_of_the_output_is_no_output_and_is_not_followed() {
    let area = Area::new();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::write(elsewhere.path().join("new"), "x").unwrap();
    symlink(elsewhere.path(), area.workspace.join("target")).unwrap();
    area.file("build");

    let seen = written(&area, &[output("", "target"), output("", "build")]).await;

    assert_eq!(seen, OutputSeen::NoOutput);
}

#[tokio::test]
async fn a_link_inside_the_output_is_not_followed_so_what_it_points_to_does_not_count() {
    let area = Area::new();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("fresh"), "x").unwrap();
    area.dir("target/debug");
    symlink(outside.path(), area.workspace.join("target/debug/link")).unwrap();
    stamp(&area.workspace.join("target/debug"), 400);
    stamp(&area.workspace.join("target"), 300);
    // The time of the link itself is its own (the link is not opened).
    let link_time = fs::symlink_metadata(area.workspace.join("target/debug/link"))
        .unwrap()
        .modified()
        .unwrap();

    let seen = written(&area, &[output("", "target")]).await;

    let OutputSeen::Written(time) = seen else {
        panic!("{seen:?}")
    };
    assert_eq!(time.as_micros(), micros(link_time).max(400_000_000));
}

#[tokio::test]
async fn an_output_that_cannot_be_read_is_unreadable_and_never_no_output() {
    let area = Area::new();
    area.dir("target");
    let locked = area.dir("crates/a/target");
    area.file("crates/a/target/debug/x");
    stamp(&area.workspace.join("target"), 100);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let readable_anyway = fs::read_dir(&locked).is_ok();

    let seen = written(&area, &[output("", "target"), output("crates/a", "target")]).await;

    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if readable_anyway {
        return;
    }
    assert_eq!(seen, OutputSeen::Unreadable);
}

#[tokio::test]
async fn a_workspace_that_is_gone_has_no_output_and_one_that_is_not_where_its_key_says_is_unreadable()
 {
    let area = Area::new();
    let gone = WorkspaceKey::new(
        area.workspace
            .parent()
            .unwrap()
            .join("gone")
            .to_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        FsCleaner.written(&gone, &[output("", "target")]).await,
        OutputSeen::NoOutput
    );

    let alias = area.workspace.parent().unwrap().join("alias");
    symlink(&area.workspace, &alias).unwrap();
    let moved = WorkspaceKey::new(alias.to_str().unwrap()).unwrap();
    assert_eq!(
        FsCleaner.written(&moved, &[output("", "target")]).await,
        OutputSeen::Unreadable
    );
}

#[tokio::test]
async fn a_place_below_a_link_is_not_read() {
    let area = Area::new();
    let real = area.dir("real/target");
    stamp(&real, 123);
    symlink(area.workspace.join("real"), area.workspace.join("alias")).unwrap();

    let seen = written(&area, &[output("alias", "target")]).await;

    assert_eq!(seen, OutputSeen::Unreadable);
}
