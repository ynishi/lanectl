//! The gate of Linux: the checks run in a container, as a user that is not
//! root, in a process namespace of its own.
//!
//! The image is `ci/linux.Dockerfile`; the user and the two places of the
//! volumes are spelt here and given to it as build arguments. `--init` is there because a container's
//! first process does not reap children, and a test that stops a process and
//! waits for it to be gone would wait for ever. The place cargo builds into is
//! given as an argument (`--target-dir`), never as `CARGO_TARGET_DIR`.

use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::time::Duration;

use lanectl_test_support::isolation::{CanaryExpect, Isolation};

use crate::run::{Step, Stop, capture, fail, finishes_within, run};
use crate::steps::{
    ForeignProcess, canary_args, canary_visible, cargo, clippy_args, hermetic_test_args,
    host_lanectl, lanectl_build_args, machine_build_args, machine_test_args, run_env,
    with_target_dir,
};

/// The image made from `ci/linux.Dockerfile`.
const IMAGE: &str = "lanectl-verify";
/// The user of the image. It is not root.
const USER: &str = "verify";
/// The volume of the build output, owned by the user of the image.
const TARGET_VOLUME: &str = "lanectl-verify-target";
/// Where the build output is, in the container.
const TARGET_DIR: &str = "/home/verify/target";
/// The volume of the cargo registry.
const CARGO_VOLUME: &str = "lanectl-verify-cargo";
/// Where the cargo registry is, in the container (`CARGO_HOME` of the image).
const CARGO_DIR: &str = "/home/verify/cargo";
/// The build output a volume may hold. Over it, the volume is removed at the
/// end of the verification, and the next one starts cold.
const VOLUME_LIMIT_KIB: u64 = 15 * 1024 * 1024;
/// How long `docker info` may take before docker is taken to be not running.
const DOCKER_INFO_LIMIT: Duration = Duration::from_secs(20);

/// Runs the gate.
pub fn verify(root: &Path) -> Step {
    docker_ready()?;
    run(Command::new("docker").args(build_args()).current_dir(root))?;
    not_root(&capture(&mut docker(root, &[], &["id", "-u"]))?)?;
    let result = checks(root);
    let trimmed = trim_volume(root);
    result.and(trimmed)
}

/// The arguments of `docker build`: the image, and the user and the places of
/// the volumes that the Dockerfile makes.
fn build_args() -> Vec<String> {
    let mut args: Vec<String> = ["build", "-f", "ci/linux.Dockerfile", "-t", IMAGE]
        .map(str::to_owned)
        .into();
    for (name, value) in [
        ("USER_NAME", USER),
        ("CARGO_DIR", CARGO_DIR),
        ("TARGET_DIR", TARGET_DIR),
    ] {
        args.push("--build-arg".to_owned());
        args.push(format!("{name}={value}"));
    }
    args.push("ci".to_owned());
    args
}

/// The checks, in order. The canary goes first, in both directions, and the
/// machine tests are not run when it fails.
fn checks(root: &Path) -> Step {
    let in_container = |args: Vec<String>| -> Vec<String> {
        let mut command = vec!["cargo".to_owned()];
        command.extend(with_target_dir(args, TARGET_DIR));
        command
    };
    run_in(root, &[], in_container(clippy_args()))?;
    run_in(root, &[], in_container(hermetic_test_args()))?;
    run_in(root, &[], in_container(lanectl_build_args()))?;

    // The machine tests are built on this machine too: the canary is run here
    // first, outside the isolation, where it must see the foreign process.
    let host = host_lanectl(root)?;
    capture(&mut cargo(root, &machine_build_args()))?;
    let foreign = ForeignProcess::start()?;
    canary_visible(root, &foreign, &host)?;

    let lanectl = format!("{TARGET_DIR}/debug/lanectl");
    let env = run_env(
        Some(Isolation::Container),
        CanaryExpect::Hidden,
        foreign.marker(),
        Path::new(&lanectl),
    );
    run_in(root, &env, in_container(canary_args()))?;
    run_in(root, &env, in_container(machine_test_args()))
}

/// `docker run` of `command` in the image, with `env`.
///
/// The source is mounted read only at the path it has on this machine, not at
/// one fixed path: the build volume is shared by every work tree, and cargo
/// tells a changed source file by its time, so two work trees mounted at one
/// path would share the fingerprints of their packages, and a build of one
/// would be taken for a build of the other.
fn docker(root: &Path, env: &[(String, String)], command: &[&str]) -> Command {
    let mut docker = Command::new("docker");
    docker.args(["run", "--rm", "--init", "--user", USER]);
    let source = root.display();
    docker.arg("-v").arg(format!("{source}:{source}:ro"));
    docker
        .arg("-v")
        .arg(format!("{TARGET_VOLUME}:{TARGET_DIR}"));
    docker.arg("-v").arg(format!("{CARGO_VOLUME}:{CARGO_DIR}"));
    docker.arg("-w").arg(root);
    for (name, value) in env {
        docker.arg("-e").arg(format!("{name}={value}"));
    }
    docker.arg(IMAGE).args(command);
    docker
}

fn run_in(root: &Path, env: &[(String, String)], command: Vec<String>) -> Step {
    let command: Vec<&str> = command.iter().map(String::as_str).collect();
    run(&mut docker(root, env, &command))
}

/// What docker being ready is: `docker info` came back, in time and well.
fn readiness(info: io::Result<Option<ExitStatus>>) -> Step {
    match info {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(Stop::NotRun("docker is not installed".to_owned()))
        }
        Err(error) => Err(Stop::NotRun(format!(
            "docker could not be started: {error}"
        ))),
        Ok(None) => Err(Stop::NotRun(
            "docker info did not answer within 20 seconds".to_owned(),
        )),
        Ok(Some(status)) if !status.success() => Err(Stop::NotRun(format!(
            "docker is not running (docker info: {status})"
        ))),
        Ok(Some(_)) => Ok(()),
    }
}

fn docker_ready() -> Step {
    readiness(finishes_within(
        Command::new("docker").arg("info"),
        DOCKER_INFO_LIMIT,
    ))
}

/// The user in the container must not be root: some tests return early as
/// root, and would pass without testing anything.
fn not_root(id_output: &str) -> Step {
    match id_output.trim() {
        "0" => fail("the container runs as root (id -u is 0)"),
        text if text.parse::<u32>().is_ok() => Ok(()),
        text => fail(format!("id -u in the container is not a number: {text:?}")),
    }
}

/// The size in KiB from the output of `du -sk`.
fn parse_du(output: &str) -> Option<u64> {
    output.split_whitespace().next()?.parse().ok()
}

/// Whether a volume of `kib` KiB is over the limit.
fn over_limit(kib: u64) -> bool {
    kib > VOLUME_LIMIT_KIB
}

/// Says how big the build output has become, and removes the volume when it is
/// over the limit.
fn trim_volume(root: &Path) -> Step {
    let output = capture(&mut docker(root, &[], &["du", "-sk", TARGET_DIR]))?;
    let Some(kib) = parse_du(&output) else {
        return fail(format!("the output of du cannot be read: {output:?}"));
    };
    eprintln!("build volume {TARGET_VOLUME}: {} MiB", kib / 1024);
    if over_limit(kib) {
        eprintln!("the volume is over the limit and is removed (the next run starts cold)");
        run(Command::new("docker").args(["volume", "rm", "-f", TARGET_VOLUME]))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;

    use super::*;

    #[test]
    fn the_image_is_built_with_the_user_and_places_spelt_here() {
        let args = build_args();
        for wanted in [
            format!("USER_NAME={USER}"),
            format!("CARGO_DIR={CARGO_DIR}"),
            format!("TARGET_DIR={TARGET_DIR}"),
        ] {
            assert!(args.contains(&wanted), "{wanted}");
        }
        assert_eq!(args.last().map(String::as_str), Some("ci"));
    }

    fn status(code: i32) -> ExitStatus {
        ExitStatus::from_raw(code << 8)
    }

    #[test]
    fn no_docker_is_not_run() {
        let error = io::Error::from(io::ErrorKind::NotFound);
        assert_eq!(
            readiness(Err(error)),
            Err(Stop::NotRun("docker is not installed".to_owned()))
        );
    }

    #[test]
    fn a_docker_that_does_not_answer_in_time_is_not_run() {
        assert!(
            matches!(readiness(Ok(None)), Err(Stop::NotRun(why)) if why.contains("20 seconds"))
        );
    }

    #[test]
    fn a_docker_that_answers_with_an_error_is_not_run() {
        assert!(matches!(
            readiness(Ok(Some(status(1)))),
            Err(Stop::NotRun(_))
        ));
    }

    #[test]
    fn a_docker_that_answers_is_ready() {
        assert_eq!(readiness(Ok(Some(status(0)))), Ok(()));
    }

    #[test]
    fn root_in_the_container_is_a_failure() {
        assert!(matches!(not_root("0\n"), Err(Stop::Fail(_))));
        assert!(matches!(not_root(""), Err(Stop::Fail(_))));
        assert!(matches!(not_root("verify"), Err(Stop::Fail(_))));
        assert_eq!(not_root("1000\n"), Ok(()));
    }

    #[test]
    fn the_size_is_the_first_field_of_du() {
        assert_eq!(parse_du("12345\t/home/verify/target\n"), Some(12345));
        assert_eq!(parse_du(""), None);
        assert_eq!(parse_du("x\t/y"), None);
    }

    #[test]
    fn a_volume_is_over_the_limit_above_fifteen_gigabytes() {
        assert!(!over_limit(15 * 1024 * 1024));
        assert!(over_limit(15 * 1024 * 1024 + 1));
    }

    #[test]
    fn the_container_is_started_with_init_as_the_user_of_the_image_and_the_source_read_only() {
        let command = docker(
            Path::new("/src"),
            &[("A".to_owned(), "b".to_owned())],
            &["id"],
        );
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--init".to_owned()), "{args:?}");
        let user = args.iter().position(|arg| arg == "--user").unwrap();
        assert_eq!(args[user + 1], USER);
        assert!(args.contains(&"/src:/src:ro".to_owned()), "{args:?}");
        let workdir = args.iter().position(|arg| arg == "-w").unwrap();
        assert_eq!(args[workdir + 1], "/src");
        assert!(args.contains(&"A=b".to_owned()), "{args:?}");
        assert!(
            !args.iter().any(|arg| arg.contains("CARGO_TARGET_DIR")),
            "{args:?}"
        );
    }
}
