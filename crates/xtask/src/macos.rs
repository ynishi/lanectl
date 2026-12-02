//! The gate of macOS: the machine tests run as a user of their own
//! (`xtask setup-macos`), which cannot see the processes of other users.
//!
//! The programs of the tests are built here, as the person who verifies, and
//! copied into a directory of one run under `/Users/Shared/lanectl-e2e`, with
//! the variables in a file `env` there: `sudo` clears the environment, and no
//! `env_keep` is written in sudoers. The user then starts `run`, which reads
//! that file and starts the programs.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use lanectl_core::infra::platform::{CURRENT, Platform, Target};
use lanectl_test_support::isolation::{CanaryExpect, Isolation};

use crate::run::{Step, Stop, fail, run};
use crate::setup_macos::{BASE_DIR, RUN_SCRIPT, USER};
use crate::steps::{
    CANARY_TEST, ForeignProcess, canary_visible, cargo, clippy_args, hermetic_test_args,
    host_lanectl, machine_executables, run_env,
};

/// Runs the gate.
pub fn verify(root: &Path) -> Step {
    on_macos(CURRENT)?;
    installed_run(fs::read_to_string(Path::new(BASE_DIR).join("run")))?;

    run(&mut cargo(root, &clippy_args()))?;
    run(&mut cargo(root, &hermetic_test_args()))?;

    let lanectl = host_lanectl(root)?;
    let programs = machine_executables(root)?;
    let foreign = ForeignProcess::start()?;
    canary_visible(root, &foreign, &lanectl)?;

    // The canary first, alone: when it fails the machine tests are not run.
    let canary: Vec<(String, PathBuf)> = programs
        .iter()
        .filter(|(name, _)| name == CANARY_TEST)
        .cloned()
        .collect();
    if canary.is_empty() {
        return fail(format!("no program of {CANARY_TEST} was built"));
    }
    let id = format!("run-{}", std::process::id());
    isolated(&format!("{id}-canary"), &canary, &lanectl, &foreign)?;
    isolated(&id, &programs, &lanectl, &foreign)
}

/// The gate runs on a macOS host only.
fn on_macos(target: Target) -> Step {
    match target {
        Target::Supported(Platform::Macos) => Ok(()),
        Target::Supported(_) | Target::Unsupported => {
            Err(Stop::NotRun("a macOS host is needed".to_owned()))
        }
    }
}

/// The `run` that is installed is the one of this repository.
fn installed_run(installed: io::Result<String>) -> Step {
    match installed {
        Ok(text) if text == RUN_SCRIPT => Ok(()),
        Ok(_) => fail("setup is out of date: run xtask setup-macos"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fail("setup is missing: run xtask setup-macos")
        }
        Err(error) => fail(format!("the installed run cannot be read: {error}")),
    }
}

/// The lines of the file `run` reads.
fn env_file(env: &[(String, String)]) -> String {
    env.iter()
        .map(|(name, value)| format!("{name}={value}\n"))
        .collect()
}

/// The directory of one run. It is removed when the value is dropped.
struct RunDir(PathBuf);

impl Drop for RunDir {
    fn drop(&mut self) {
        // Best effort: it is a scratch directory.
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn io_fail<T>(what: &str, result: io::Result<T>) -> Step<T> {
    result.map_err(|error| Stop::Fail(format!("{what}: {error}")))
}

/// Makes the directory of a run named `name` with `programs` and the
/// `lanectl` program in it, and the variables of an isolated run.
fn stage(
    name: &str,
    programs: &[(String, PathBuf)],
    lanectl: &Path,
    foreign: &ForeignProcess,
) -> Step<RunDir> {
    let path = Path::new(BASE_DIR).join(name);
    let _ = fs::remove_dir_all(&path);
    io_fail(
        "cannot make the directory of the run",
        fs::create_dir(&path),
    )?;
    let dir = RunDir(path);
    io_fail(
        "cannot set the mode of the directory of the run",
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)),
    )?;
    let tests = dir.0.join("tests");
    io_fail("cannot make the tests directory", fs::create_dir(&tests))?;
    io_fail(
        "cannot set the mode of the tests directory",
        fs::set_permissions(&tests, fs::Permissions::from_mode(0o755)),
    )?;

    let staged_lanectl = dir.0.join("lanectl");
    copy_program(lanectl, &staged_lanectl)?;
    for (program, from) in programs {
        copy_program(from, &tests.join(program))?;
    }

    let env = run_env(
        Some(Isolation::OsUser),
        CanaryExpect::Hidden,
        foreign.marker(),
        &staged_lanectl,
    );
    let file = dir.0.join("env");
    io_fail("cannot write env", fs::write(&file, env_file(&env)))?;
    io_fail(
        "cannot set the mode of env",
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)),
    )?;
    Ok(dir)
}

fn copy_program(from: &Path, to: &Path) -> Step {
    io_fail(
        &format!("cannot copy {}", from.display()),
        fs::copy(from, to),
    )?;
    io_fail(
        &format!("cannot set the mode of {}", to.display()),
        fs::set_permissions(to, fs::Permissions::from_mode(0o755)),
    )
}

/// Runs `programs` as the isolated user, in a run directory named `name`.
fn isolated(
    name: &str,
    programs: &[(String, PathBuf)],
    lanectl: &Path,
    foreign: &ForeignProcess,
) -> Step {
    let dir = stage(name, programs, lanectl, foreign)?;
    run(Command::new("sudo")
        .args(["-n", "-u", USER])
        .arg(Path::new(BASE_DIR).join("run"))
        .arg(&dir.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_that_is_the_repository_s_is_installed() {
        assert_eq!(installed_run(Ok(RUN_SCRIPT.to_owned())), Ok(()));
    }

    #[test]
    fn a_run_that_differs_is_out_of_date() {
        let older = format!("{RUN_SCRIPT}# an older one\n");
        assert_eq!(
            installed_run(Ok(older)),
            Err(Stop::Fail(
                "setup is out of date: run xtask setup-macos".to_owned()
            ))
        );
    }

    #[test]
    fn a_run_that_is_not_there_is_a_failure_that_names_the_setup() {
        let error = io::Error::from(io::ErrorKind::NotFound);
        assert!(matches!(
            installed_run(Err(error)),
            Err(Stop::Fail(why)) if why.contains("xtask setup-macos")
        ));
    }

    #[test]
    fn a_host_that_is_not_macos_is_not_run() {
        assert_eq!(on_macos(Target::Supported(Platform::Macos)), Ok(()));
        assert_eq!(
            on_macos(Target::Supported(Platform::Linux)),
            Err(Stop::NotRun("a macOS host is needed".to_owned()))
        );
        assert!(matches!(
            on_macos(Target::Unsupported),
            Err(Stop::NotRun(_))
        ));
    }

    #[test]
    fn the_env_file_has_one_key_and_value_on_each_line() {
        let env = vec![
            ("A".to_owned(), "1".to_owned()),
            ("B".to_owned(), "x=y".to_owned()),
        ];
        assert_eq!(env_file(&env), "A=1\nB=x=y\n");
    }
}
