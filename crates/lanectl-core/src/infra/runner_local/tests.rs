//! Real children in a temporary directory.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;

use super::*;

fn line(program: &str, args: &[&str]) -> CommandLine {
    CommandLine::new(program, args.iter().map(|arg| (*arg).to_owned()).collect())
}

fn here() -> (tempfile::TempDir, WorkspaceLocation) {
    let dir = tempfile::tempdir().unwrap();
    let location = WorkspaceLocation::new(dir.path().to_path_buf());
    (dir, location)
}

async fn run(program: &str, args: &[&str]) -> Result<ChildExit, RunnerError> {
    let (_dir, workspace) = here();
    let child = LocalRunner
        .spawn(&line(program, args), &workspace, &BTreeMap::new())
        .await?;
    child.wait().await
}

fn signaled(number: u8) -> ChildExit {
    ChildExit::Signaled(TerminationSignal::new(number).unwrap())
}

#[tokio::test]
async fn true_and_false_end_with_their_codes() {
    assert_eq!(run("true", &[]).await.unwrap(), ChildExit::Exited(0));
    assert_eq!(run("false", &[]).await.unwrap(), ChildExit::Exited(1));
}

#[tokio::test]
async fn a_program_that_does_not_exist_is_not_found() {
    let result = run("lanectl-test-no-such-program", &[]).await;
    assert!(
        matches!(result, Err(RunnerError::NotFound(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_file_without_the_execute_permission_is_not_executable() {
    let (dir, workspace) = here();
    let script = dir.path().join("script.sh");
    tokio::fs::write(&script, "#!/bin/sh\nexit 0\n")
        .await
        .unwrap();
    tokio::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644))
        .await
        .unwrap();
    let program = script.to_str().unwrap();
    let result = LocalRunner
        .spawn(&line(program, &[]), &workspace, &BTreeMap::new())
        .await;
    assert!(
        matches!(result, Err(RunnerError::NotExecutable(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn terminate_and_kill_reach_the_child_and_end_it_by_that_signal() {
    let (_dir, workspace) = here();
    let sleeping = line("sleep", &["30"]);
    let child = LocalRunner
        .spawn(&sleeping, &workspace, &BTreeMap::new())
        .await
        .unwrap();
    child.signal(Signal::Terminate).unwrap();
    assert_eq!(child.wait().await.unwrap(), signaled(15));

    let child = LocalRunner
        .spawn(&sleeping, &workspace, &BTreeMap::new())
        .await
        .unwrap();
    child.kill().unwrap();
    assert_eq!(child.wait().await.unwrap(), signaled(9));
}

#[tokio::test]
async fn the_child_leads_its_own_process_group() {
    let (_dir, workspace) = here();
    let child = LocalRunner
        .spawn(&line("sleep", &["30"]), &workspace, &BTreeMap::new())
        .await
        .unwrap();
    let pid = Pid::from_raw(i32::try_from(child.pid()).unwrap());
    let group = nix::unistd::getpgid(Some(pid)).unwrap();
    let own_group = nix::unistd::getpgid(None).unwrap();
    child.kill().unwrap();
    child.wait().await.unwrap();
    assert_eq!(group, pid);
    assert_ne!(group, own_group);
}

#[tokio::test]
async fn wait_returns_the_same_answer_every_time_even_after_a_dropped_call() {
    let (_dir, workspace) = here();
    let child = LocalRunner
        .spawn(
            &line("sh", &["-c", "sleep 0.1; exit 3"]),
            &workspace,
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    let early = tokio::time::timeout(std::time::Duration::from_millis(10), child.wait()).await;
    assert!(early.is_err(), "the child should still run");
    assert_eq!(child.wait().await.unwrap(), ChildExit::Exited(3));
    assert_eq!(child.wait().await.unwrap(), ChildExit::Exited(3));
}

#[tokio::test]
async fn the_environment_and_the_directory_reach_the_child() {
    let (dir, workspace) = here();
    let real_dir = tokio::fs::canonicalize(dir.path()).await.unwrap();
    let mut env = BTreeMap::new();
    env.insert(
        EnvName::new("LANECTL_TEST_VALUE").unwrap(),
        "lane 7".to_owned(),
    );
    let check = line(
        "sh",
        &[
            "-c",
            "[ \"$LANECTL_TEST_VALUE\" = 'lane 7' ] || exit 10; [ \"$(pwd -P)\" = \"$1\" ] || exit 11",
            "sh",
            real_dir.to_str().unwrap(),
        ],
    );
    let child = LocalRunner.spawn(&check, &workspace, &env).await.unwrap();
    assert_eq!(child.wait().await.unwrap(), ChildExit::Exited(0));
    let without = LocalRunner
        .spawn(&check, &workspace, &BTreeMap::new())
        .await
        .unwrap();
    assert_eq!(without.wait().await.unwrap(), ChildExit::Exited(10));
}
