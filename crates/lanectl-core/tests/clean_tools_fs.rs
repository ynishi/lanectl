//! The clean tools adapter against real processes, which are only children of
//! this test: small shell scripts the test writes into its own temporary
//! directory and runs with `/bin/sh`.
//!
//! The scripts are run through the shell, as `sh <script>`, so that a script
//! that was just written is never executed itself. Nothing here names a
//! program, a directory or a process that the test did not make, and the only
//! signals sent are to the process groups of those children.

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
use std::time::Duration;

use lanectl_core::app::ports::{CleanTools, RunnerError, RunningChild};
use lanectl_core::domain::cleanup::{PlaceDir, ToolEnd};
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::domain::job::{ChildExit, CommandLine, Signal, SpawnFailure};
use lanectl_core::infra::clean_tools::ToolChild;
use lanectl_core::infra::cleaner_fs::FsCleaner;
use nix::sys::signal::{Signal as OsSignal, killpg};
use nix::unistd::{Pid, getpgid};
use tempfile::TempDir;

/// A temporary directory with a workspace in it, a place below that, and the
/// scripts the test writes.
struct Area {
    _root: TempDir,
    workspace: PathBuf,
}

impl Area {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = fs::canonicalize(root.path()).unwrap().join("ws");
        fs::create_dir_all(workspace.join("web")).unwrap();
        Self {
            _root: root,
            workspace,
        }
    }

    fn key(&self) -> WorkspaceKey {
        WorkspaceKey::new(self.workspace.to_str().unwrap()).unwrap()
    }

    /// A shell script with this body, outside the workspace.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.workspace.parent().unwrap().join(name);
        fs::write(&path, body).unwrap();
        path
    }

    /// A file the scripts write to, outside the workspace.
    fn out(&self, name: &str) -> PathBuf {
        self.workspace.parent().unwrap().join(name)
    }

    /// `sh <script> <args>` started in the place.
    async fn start(
        &self,
        script: &Path,
        args: &[&str],
        place: &PlaceDir,
    ) -> Result<ToolChild, RunnerError> {
        let mut all = vec![script.to_str().unwrap().to_owned()];
        all.extend(args.iter().map(|arg| (*arg).to_owned()));
        FsCleaner
            .start(&CommandLine::new("/bin/sh", all), &self.key(), place)
            .await
    }
}

/// Kills the group of a child the test started, whatever happens to the test.
struct GroupGuard(u32);

impl Drop for GroupGuard {
    fn drop(&mut self) {
        let _ = killpg(
            Pid::from_raw(i32::try_from(self.0).unwrap()),
            OsSignal::SIGKILL,
        );
    }
}

async fn eventually(what: &str, done: impl Fn() -> bool) {
    for _ in 0..400 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

#[tokio::test]
async fn a_tool_starts_in_its_own_process_group_in_the_place_with_the_arguments_it_was_given() {
    let area = Area::new();
    let out = area.out("seen.txt");
    let script = area.script(
        "pwd.sh",
        "pwd -P > \"$1\"\nshift\nfor a in \"$@\"; do echo \"arg:$a\" >> \"$0.args\"; done\n",
    );
    let place = PlaceDir::new("web").unwrap();

    let child = area
        .start(&script, &[out.to_str().unwrap(), "--dir", "/x/y"], &place)
        .await
        .unwrap();
    let group = getpgid(Some(Pid::from_raw(i32::try_from(child.pid()).unwrap()))).unwrap();
    let exit = child.wait().await.unwrap();

    assert_eq!(
        group.as_raw(),
        i32::try_from(child.pid()).unwrap(),
        "it leads a group of its own"
    );
    assert_eq!(exit, ChildExit::Exited(0));
    assert_eq!(
        text(&out).trim(),
        area.workspace.join("web").to_str().unwrap()
    );
    assert_eq!(
        text(&PathBuf::from(format!("{}.args", script.display()))),
        "arg:--dir\narg:/x/y\n"
    );
}

#[tokio::test]
async fn a_tool_started_for_the_workspace_itself_starts_in_the_workspace() {
    let area = Area::new();
    let out = area.out("where.txt");
    let script = area.script("pwd.sh", "pwd -P > \"$1\"\n");

    let child = area
        .start(&script, &[out.to_str().unwrap()], &PlaceDir::root())
        .await
        .unwrap();
    child.wait().await.unwrap();

    assert_eq!(text(&out).trim(), area.workspace.to_str().unwrap());
}

#[tokio::test]
async fn an_exit_code_and_a_signal_that_ended_the_tool_are_told_apart() {
    let area = Area::new();
    let coded = area.script("code.sh", "exit 7\n");
    let signalled = area.script("signal.sh", "kill -KILL $$\n");

    let first = area.start(&coded, &[], &PlaceDir::root()).await.unwrap();
    let second = area
        .start(&signalled, &[], &PlaceDir::root())
        .await
        .unwrap();

    assert_eq!(first.wait().await.unwrap(), ChildExit::Exited(7));
    let ended = second.wait().await.unwrap();
    assert!(
        matches!(ended, ChildExit::Signaled(signal) if signal.get() == 9),
        "{ended:?}"
    );
}

#[tokio::test]
async fn a_program_that_does_not_exist_or_cannot_be_run_is_not_started() {
    let area = Area::new();
    let missing = CommandLine::new(
        area.out("no-such-tool").to_str().unwrap().to_owned(),
        Vec::new(),
    );
    let started = FsCleaner
        .start(&missing, &area.key(), &PlaceDir::root())
        .await;
    let error = started.expect_err("it was not started");
    assert!(matches!(error, RunnerError::NotFound(_)), "{error:?}");
    assert_eq!(error.spawn_failure(), SpawnFailure::NotFound);

    let plain = area.script("plain.sh", "exit 0\n");
    let not_run = CommandLine::new(plain.to_str().unwrap().to_owned(), Vec::new());
    let error = FsCleaner
        .start(&not_run, &area.key(), &PlaceDir::root())
        .await
        .expect_err("a file without the execute permission is not started");
    assert_eq!(error.spawn_failure(), SpawnFailure::NotExecutable);
}

#[tokio::test]
async fn a_directory_that_is_gone_is_told_apart_from_a_program_that_was_not_found() {
    let area = Area::new();
    let plain = area.script("plain.sh", "exit 0\n");

    // The place disappeared since the places were searched.
    let gone = PlaceDir::new("nowhere").unwrap();
    let error = area
        .start(&plain, &[], &gone)
        .await
        .expect_err("a place that is not there is not a directory to start in");
    assert!(matches!(error, RunnerError::DirectoryGone(_)), "{error:?}");
    assert_eq!(error.tool_end(), ToolEnd::DirectoryGone);

    // So did the workspace.
    fs::remove_dir_all(area.workspace.join("web")).unwrap();
    let error = area
        .start(&plain, &[], &PlaceDir::new("web").unwrap())
        .await
        .expect_err("a place that was removed");
    assert_eq!(error.tool_end(), ToolEnd::DirectoryGone);
    fs::remove_dir(&area.workspace).unwrap();
    let error = area
        .start(&plain, &[], &PlaceDir::root())
        .await
        .expect_err("a workspace that was removed");
    assert_eq!(error.tool_end(), ToolEnd::DirectoryGone);

    // A place that became a file is not a directory to start in either.
    let area = Area::new();
    fs::remove_dir(area.workspace.join("web")).unwrap();
    fs::write(area.workspace.join("web"), "not a directory").unwrap();
    let error = area
        .start(&plain_in(&area), &[], &PlaceDir::new("web").unwrap())
        .await
        .expect_err("a file is not a directory");
    assert!(matches!(error, RunnerError::DirectoryGone(_)), "{error:?}");

    // The program that is not there is still that, when the directory is.
    let area = Area::new();
    let missing = CommandLine::new(
        area.out("no-such-tool").to_str().unwrap().to_owned(),
        Vec::new(),
    );
    let error = FsCleaner
        .start(&missing, &area.key(), &PlaceDir::new("web").unwrap())
        .await
        .expect_err("the program does not exist");
    assert!(matches!(error, RunnerError::NotFound(_)), "{error:?}");
    assert_eq!(
        error.tool_end(),
        ToolEnd::NotStarted(SpawnFailure::NotFound)
    );
}

/// A script that exits at once, made in the area.
fn plain_in(area: &Area) -> PathBuf {
    area.script("plain.sh", "exit 0\n")
}

#[tokio::test]
async fn a_directory_that_cannot_be_looked_at_is_not_said_to_be_gone() {
    if nix::unistd::geteuid().is_root() {
        // A directory that cannot be looked at cannot be made for root.
        return;
    }
    let area = Area::new();
    let plain = plain_in(&area);
    fs::set_permissions(&area.workspace, fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = Restore(area.workspace.clone());

    let error = area
        .start(&plain, &[], &PlaceDir::new("web").unwrap())
        .await
        .expect_err("it cannot be looked at");

    assert!(
        matches!(error, RunnerError::Spawn(_)),
        "not looked at is not gone: {error:?}"
    );
    assert_eq!(error.tool_end(), ToolEnd::NotStarted(SpawnFailure::Other));
}

/// Gives a directory its permissions back, so that the temporary directory can
/// be removed.
struct Restore(PathBuf);

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

#[tokio::test]
async fn asking_the_group_to_end_reaches_what_the_tool_started_and_a_kill_ends_what_ignores_it() {
    let area = Area::new();
    let pids = area.out("pids.txt");
    // The shell and its `sleep` both ignore SIGTERM (an ignored signal is
    // inherited), so only the kill ends them.
    let stubborn = area.script(
        "stubborn.sh",
        "trap '' TERM\nsleep 30 &\necho $! > \"$1\"\nwait\n",
    );
    let child = area
        .start(&stubborn, &[pids.to_str().unwrap()], &PlaceDir::root())
        .await
        .unwrap();
    let _guard = GroupGuard(child.pid());
    eventually("the grandchild", || {
        text(&pids).trim().parse::<u32>().is_ok()
    })
    .await;
    let grandchild: u32 = text(&pids).trim().parse().unwrap();

    child.signal(Signal::Terminate).unwrap();
    let waited = tokio::time::timeout(Duration::from_millis(300), child.wait()).await;
    assert!(waited.is_err(), "a tool that ignores the request goes on");

    child.kill().unwrap();
    let ended = child.wait().await.unwrap();
    assert!(
        matches!(ended, ChildExit::Signaled(signal) if signal.get() == 9),
        "{ended:?}"
    );
    eventually("the grandchild to be gone", || !alive(grandchild)).await;
}

#[tokio::test]
async fn asking_the_group_to_end_reaches_the_processes_the_tool_started_too() {
    let area = Area::new();
    let pids = area.out("pids.txt");
    let script = area.script("child.sh", "sleep 30 &\necho $! > \"$1\"\nwait\n");
    let child = area
        .start(&script, &[pids.to_str().unwrap()], &PlaceDir::root())
        .await
        .unwrap();
    let _guard = GroupGuard(child.pid());
    eventually("the grandchild", || {
        text(&pids).trim().parse::<u32>().is_ok()
    })
    .await;
    let grandchild: u32 = text(&pids).trim().parse().unwrap();
    assert!(alive(grandchild));

    child.signal(Signal::Terminate).unwrap();
    let ended = child.wait().await.unwrap();

    assert!(
        matches!(ended, ChildExit::Signaled(signal) if signal.get() == 15),
        "{ended:?}"
    );
    eventually("the grandchild to be gone", || !alive(grandchild)).await;
}

/// Whether the process `pid` exists, asked of `ps`, which sends it nothing.
fn alive(pid: u32) -> bool {
    std::process::Command::new("ps")
        .args(["-p", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Whether the process `pid` runs: it exists and is not a zombie that is only
/// waiting to be reaped. Asked of `ps`, which sends it nothing.
fn running(pid: u32) -> bool {
    let shown = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    !shown.is_empty() && !shown.starts_with('Z')
}

#[tokio::test]
async fn a_handle_that_is_dropped_while_the_tool_runs_kills_its_group_even_when_the_tool_ignores_the_request_to_end()
 {
    let area = Area::new();
    let pids = area.out("pids.txt");
    // The shell and its `sleep` both ignore SIGTERM (an ignored signal is
    // inherited), so only a kill ends them: this is a tool that does not heed
    // the request to end that a stop of the daemon makes of it.
    let stubborn = area.script(
        "stubborn.sh",
        "trap '' TERM\nsleep 30 &\necho $! > \"$1\"\nwhile :; do sleep 0.05; done\n",
    );
    let child = area
        .start(&stubborn, &[pids.to_str().unwrap()], &PlaceDir::root())
        .await
        .unwrap();
    let leader = child.pid();
    let _guard = GroupGuard(leader);
    eventually("the grandchild", || {
        text(&pids).trim().parse::<u32>().is_ok()
    })
    .await;
    let grandchild: u32 = text(&pids).trim().parse().unwrap();
    child.signal(Signal::Terminate).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        running(leader) && running(grandchild),
        "the tool ignored the request to end"
    );

    drop(child);

    eventually("the tool to be gone", || !running(leader)).await;
    eventually("what it started to be gone", || !running(grandchild)).await;
}

#[tokio::test]
async fn a_handle_that_is_dropped_kills_the_group_once_and_does_not_wait() {
    let area = Area::new();
    let log = area.out("log.txt");
    // The tool does not wait for anything either: it runs until it is killed.
    let script = area.script(
        "run.sh",
        "echo ready >> \"$1\"\nwhile :; do sleep 0.05; done\n",
    );
    let child = area
        .start(&script, &[log.to_str().unwrap()], &PlaceDir::root())
        .await
        .unwrap();
    let leader = child.pid();
    let _guard = GroupGuard(leader);
    eventually("the tool to be ready", || text(&log).contains("ready")).await;

    let began = std::time::Instant::now();
    drop(child);

    assert!(
        began.elapsed() < Duration::from_secs(1),
        "the drop is one system call and waits for nothing"
    );
    eventually("the tool to be gone", || !running(leader)).await;
}

#[tokio::test]
async fn a_handle_whose_tool_was_waited_for_signals_nothing_when_it_is_dropped() {
    let area = Area::new();
    let script = area.script("quick.sh", "exit 0\n");
    let child = area.start(&script, &[], &PlaceDir::root()).await.unwrap();
    let pid = child.pid();

    child.wait().await.unwrap();
    // Dropping must not signal the group whose id the system may now give to
    // another: the leader was reaped, so the handle knows the end and sends
    // nothing. What can be seen of that here is that the tool is gone and the
    // drop does nothing to anything else.
    drop(child);

    assert!(!alive(pid));
}
