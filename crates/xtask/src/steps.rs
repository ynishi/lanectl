//! The parts every gate is made of: the arguments of each cargo step, one
//! function each, and what the isolated arms share.
//!
//! A platform arm only wraps these in the command that isolates them (docker,
//! sudo); it never spells a cargo argument itself.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use lanectl_test_support::isolation::{
    CANARY_EXPECT_VAR, CanaryExpect, FOREIGN_MARKER_VAR, Isolation, LANECTL_BIN_VAR,
};
use lanectl_test_support::marker::marker;
use serde_json::Value;

use crate::run::{Step, Stop, capture, fail, run};

/// The commit of whyshelf the books are checked with. CI installs this one,
/// and CONTRIBUTING.md says how to install it by hand. This is the only place
/// the commit is written: `xtask whyshelf-rev` prints it.
pub const WHYSHELF_REV: &str = "db315b7c1b4ec67000217036785f34c83ee72a44";

/// The package of the tests that need an isolated machine.
const MACHINE_PACKAGE: &str = "lanectl-machine-tests";

/// The test of the machine package that checks the isolation.
pub const CANARY_TEST: &str = "isolation_canary";

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

/// `cargo clippy` over the whole workspace, warnings denied.
pub fn clippy_args() -> Vec<String> {
    strings(&[
        "clippy",
        "--workspace",
        "--all-targets",
        "--locked",
        "--",
        "-D",
        "warnings",
    ])
}

/// `cargo test` of every test that gives the same result wherever it is run:
/// the whole workspace but the package of the machine tests.
pub fn hermetic_test_args() -> Vec<String> {
    strings(&[
        "test",
        "--workspace",
        "--exclude",
        MACHINE_PACKAGE,
        "--locked",
    ])
}

/// `cargo test` of the machine tests, all of them, the canary too.
pub fn machine_test_args() -> Vec<String> {
    strings(&["test", "--locked", "-p", MACHINE_PACKAGE])
}

/// `cargo test` of the canary of the isolation only.
pub fn canary_args() -> Vec<String> {
    let mut args = machine_test_args();
    args.extend(strings(&["--test", CANARY_TEST]));
    args
}

/// Builds the machine tests without running them and reports each program.
pub fn machine_build_args() -> Vec<String> {
    let mut args = machine_test_args();
    args.extend(strings(&["--no-run", "--message-format=json"]));
    args
}

/// Builds the `lanectl` program the machine tests run.
pub fn lanectl_build_args() -> Vec<String> {
    strings(&["build", "--locked", "-p", "lanectl"])
}

/// `args` with the place cargo puts its build output given as an argument
/// (before a `--`, where one is). It is never given as the variable
/// `CARGO_TARGET_DIR`: the tests run cargo in projects of their own, and they
/// would inherit it.
pub fn with_target_dir(mut args: Vec<String>, dir: &str) -> Vec<String> {
    let at = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    args.splice(at..at, ["--target-dir".to_owned(), dir.to_owned()]);
    args
}

/// A `cargo` command at `root` with `args`.
pub fn cargo(root: &Path, args: &[String]) -> Command {
    let mut command = Command::new("cargo");
    command.args(args).current_dir(root);
    command
}

/// The directory cargo builds into at `root`.
pub fn target_dir(root: &Path) -> Step<PathBuf> {
    let text = capture(&mut cargo(
        root,
        &strings(&["metadata", "--format-version", "1", "--no-deps", "--locked"]),
    ))?;
    let value: Value = serde_json::from_str(&text).or_else(|error| {
        fail(format!(
            "the output of cargo metadata cannot be read: {error}"
        ))
    })?;
    match value.get("target_directory").and_then(Value::as_str) {
        Some(dir) => Ok(PathBuf::from(dir)),
        None => fail("cargo metadata has no target_directory"),
    }
}

/// Builds `lanectl` on this machine and gives its path.
pub fn host_lanectl(root: &Path) -> Step<PathBuf> {
    run(&mut cargo(root, &lanectl_build_args()))?;
    Ok(target_dir(root)?.join("debug").join("lanectl"))
}

/// The test programs of a `cargo test --no-run --message-format=json`: the
/// name of each target and the file cargo made for it. Every line of that
/// output is a message of cargo, so a line that is not one fails: a program
/// left out silently would be a gate that passes without running it.
pub fn parse_executables(output: &str) -> Step<Vec<(String, PathBuf)>> {
    let messages = output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<Value>(line).map_err(|error| {
                Stop::Fail(format!(
                    "cargo printed a line that is not JSON ({error}): {line}"
                ))
            })
        })
        .collect::<Step<Vec<Value>>>()?;
    Ok(messages
        .into_iter()
        .filter(|message| {
            message
                .get("reason")
                .is_some_and(|reason| reason == "compiler-artifact")
        })
        .filter(|message| {
            message
                .pointer("/target/kind")
                .and_then(Value::as_array)
                .is_some_and(|kinds| kinds.iter().any(|kind| kind == "test"))
        })
        .filter_map(|message| {
            let name = message.pointer("/target/name")?.as_str()?;
            let file = message.get("executable")?.as_str()?;
            Some((name.to_owned(), PathBuf::from(file)))
        })
        .collect())
}

/// Builds the machine tests and gives their programs; there must be some.
pub fn machine_executables(root: &Path) -> Step<Vec<(String, PathBuf)>> {
    let output = capture(&mut cargo(root, &machine_build_args()))?;
    let executables = parse_executables(&output)?;
    if executables.is_empty() {
        return fail("no program of the machine tests was built");
    }
    Ok(executables)
}

/// The variables of a run in an isolation: which isolation, which direction
/// the canary expects, the marker of the process of another user, and the
/// `lanectl` program. The names come from the types of `lanectl-test-support`.
pub fn run_env(
    isolation: Option<Isolation>,
    expect: CanaryExpect,
    foreign_marker: &str,
    lanectl: &Path,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = Vec::new();
    if let Some(isolation) = isolation {
        env.extend(
            isolation
                .as_env()
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value)),
        );
    }
    env.extend(
        expect
            .as_env()
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value)),
    );
    env.push((FOREIGN_MARKER_VAR.to_owned(), foreign_marker.to_owned()));
    env.push((LANECTL_BIN_VAR.to_owned(), lanectl.display().to_string()));
    env
}

/// A `sleep` whose argument is the foreign marker: the process of another user
/// the canary looks for. It is killed when this value is dropped.
pub struct ForeignProcess {
    child: Child,
    marker: String,
}

impl ForeignProcess {
    /// Starts it. The marker is a number of seconds that is well over the time
    /// of one verification, so it does not end before the checks do.
    pub fn start() -> Step<ForeignProcess> {
        let marker = marker(900);
        let child = Command::new("sleep")
            .arg(&marker)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| Stop::Fail(format!("sleep could not be started: {error}")))?;
        Ok(ForeignProcess { child, marker })
    }

    /// The marker the process carries.
    pub fn marker(&self) -> &str {
        &self.marker
    }
}

impl Drop for ForeignProcess {
    fn drop(&mut self) {
        // Best effort: it may already be gone.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs the canary outside any isolation, as this user: it must see the process
/// of `foreign`, which shows the canary can see anything at all.
pub fn canary_visible(root: &Path, foreign: &ForeignProcess, lanectl: &Path) -> Step {
    let mut command = cargo(root, &canary_args());
    for (name, value) in run_env(None, CanaryExpect::Visible, foreign.marker(), lanectl) {
        command.env(name, value);
    }
    run(&mut command).or_else(|stop| match stop {
        Stop::Fail(why) => fail(format!(
            "the canary does not hold outside the isolation ({CANARY_EXPECT_VAR}=visible): {why}"
        )),
        other => Err(other),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_dir_goes_before_the_double_dash() {
        let args = with_target_dir(clippy_args(), "/t");
        let at = args.iter().position(|arg| arg == "--target-dir").unwrap();
        let dashes = args.iter().position(|arg| arg == "--").unwrap();
        assert_eq!(args[at + 1], "/t");
        assert!(at < dashes, "{args:?}");
    }

    #[test]
    fn the_target_dir_goes_last_when_there_is_no_double_dash() {
        let args = with_target_dir(hermetic_test_args(), "/t");
        assert_eq!(&args[args.len() - 2..], ["--target-dir", "/t"]);
    }

    #[test]
    fn every_cargo_step_is_locked() {
        for args in [
            clippy_args(),
            hermetic_test_args(),
            machine_test_args(),
            canary_args(),
            machine_build_args(),
            lanectl_build_args(),
        ] {
            assert!(args.iter().any(|arg| arg == "--locked"), "{args:?}");
        }
    }

    #[test]
    fn the_hermetic_tests_leave_out_the_machine_tests_and_the_machine_tests_are_only_those() {
        let hermetic = hermetic_test_args();
        let at = hermetic.iter().position(|arg| arg == "--exclude").unwrap();
        assert_eq!(hermetic[at + 1], MACHINE_PACKAGE);
        assert!(machine_test_args().contains(&MACHINE_PACKAGE.to_owned()));
        assert!(!machine_test_args().contains(&"--workspace".to_owned()));
    }

    #[test]
    fn the_test_programs_are_read_from_the_messages_of_cargo() {
        let output = r#"{"reason":"compiler-artifact","target":{"kind":["lib"],"name":"lanectl_machine_tests"},"executable":null}
{"reason":"compiler-artifact","target":{"kind":["test"],"name":"e2e_clean_sweeps"},"executable":"/t/debug/deps/e2e_clean_sweeps-abc"}
{"reason":"compiler-artifact","target":{"kind":["test"],"name":"isolation_canary"},"executable":"/t/debug/deps/isolation_canary-def"}
{"reason":"build-finished","success":true}"#;
        assert_eq!(
            parse_executables(output).unwrap(),
            [
                (
                    "e2e_clean_sweeps".to_owned(),
                    PathBuf::from("/t/debug/deps/e2e_clean_sweeps-abc")
                ),
                (
                    "isolation_canary".to_owned(),
                    PathBuf::from("/t/debug/deps/isolation_canary-def")
                ),
            ]
        );
    }

    #[test]
    fn a_line_of_cargo_that_is_not_json_fails_instead_of_being_dropped() {
        let output = r#"{"reason":"compiler-artifact","target":{"kind":["test"],"name":"isolation_canary"},"executable":"/t/debug/deps/isolation_canary-def"}
not json at all"#;
        assert!(matches!(
            parse_executables(output),
            Err(Stop::Fail(why)) if why.contains("not JSON")
        ));
    }

    #[test]
    fn the_variables_of_a_run_are_spelled_by_the_types_of_the_test_support() {
        let env = run_env(
            Some(Isolation::OsUser),
            CanaryExpect::Hidden,
            "91.5",
            Path::new("/x/lanectl"),
        );
        let names: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "E2E_ISOLATION",
                "E2E_CANARY_EXPECT",
                "E2E_FOREIGN_MARKER",
                "E2E_LANECTL_BIN"
            ]
        );
        assert_eq!(env[0].1, "os-user");
        assert_eq!(env[1].1, "hidden");
    }

    #[test]
    fn a_run_outside_the_isolation_does_not_name_an_isolation() {
        let env = run_env(None, CanaryExpect::Visible, "91.5", Path::new("/x/lanectl"));
        assert!(env.iter().all(|(name, _)| name != "E2E_ISOLATION"));
        assert_eq!(env[0].1, "visible");
    }

    #[test]
    fn the_foreign_process_lives_for_longer_than_a_verification() {
        let foreign = ForeignProcess::start().unwrap();
        let seconds: f64 = foreign.marker().parse().unwrap();
        assert!(seconds >= 900.0, "{seconds}");
    }
}
