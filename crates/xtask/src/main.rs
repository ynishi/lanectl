//! The verification of lanectl: what is checked, where, and whether a tree is
//! green.
//!
//! ```text
//!   Gate::ALL = Common, Platform(each of Platform::ALL)
//!
//!   xtask verify <gate>  ──>  target/verify/<gate>.json   { gate, Pass | Fail | NotRun, tree }
//!        Common : fmt, rustdoc, deny, books
//!        linux  : docker, as a user that is not root
//!        macos  : a user of its own (setup-macos), on a macOS host
//!   xtask green          ──>  reads every file, one line per gate, exit 0 only when all pass
//!   xtask check          ──>  clears target/verify, verifies every gate, then green
//!   xtask gates --matrix ──>  the jobs CI runs: one for each gate
//! ```
//!
//! The one place a tree is called green is [`green::green`]: the check by hand
//! and CI both call it, so a gate that is left out, not run or out of date is
//! never green in one place and not in the other. A verdict says which work
//! tree it was made for ([`tree::TreeId`]), and one made for another tree is
//! not used.
//!
//! # Dependencies
//!
//! - `xtask` depends on `lanectl-core` for `Platform`, so the platforms are the
//!   ones of the table in its `build.rs` and are not listed again here.
//! - `xtask` depends on `lanectl-test-support` for the names of the variables of
//!   the isolation, so a writer and the readers of them cannot spell them
//!   differently.
//! - `xtask` depends on `serde` and `serde_json` to write and read a verdict
//!   with one type.
//! - No product crate depends on `xtask`: it is the tool that verifies them, and
//!   is kept apart from the code it verifies and from the code of the tests.

mod common;
mod gate;
mod green;
mod linux;
mod macos;
mod run;
mod setup_macos;
mod steps;
mod tree;
mod verdict;

use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use lanectl_core::infra::platform::Platform;

use gate::Gate;
use run::Stop;
use verdict::{Outcome, Verdict};

const USAGE: &str = "\
usage: xtask <command>

  verify <gate>      verify one gate and write its verdict (common, macos, linux)
  green              say whether every gate passed on this work tree
  check              clear the verdicts, verify every gate, then green
  gates --matrix     the gates as the JSON CI makes its jobs from
  test-hermetic [args..]
                     cargo test of every test that gives the same result anywhere
  setup-macos [--undo]
                     print the steps that make the user of the macOS gate (for sudo sh)
  whyshelf-rev       print the commit of whyshelf the books are checked with
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["verify", name] => verify_command(name),
        ["green"] => green_command(),
        ["check"] => check_command(),
        ["gates", "--matrix"] => matrix_command(),
        ["test-hermetic", rest @ ..] => test_hermetic_command(rest),
        ["setup-macos"] => print_script(false),
        ["setup-macos", "--undo"] => print_script(true),
        ["whyshelf-rev"] => {
            println!("{}", steps::WHYSHELF_REV);
            ExitCode::SUCCESS
        }
        _ => {
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// The root of the work tree this runs in.
fn root() -> Result<PathBuf, String> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .map_err(|error| format!("git could not be started: {error}"))?;
    if !output.status.success() {
        return Err("run this inside a git work tree".to_owned());
    }
    Ok(PathBuf::from(
        String::from_utf8_lossy(&output.stdout).trim(),
    ))
}

fn with_root(then: impl FnOnce(PathBuf) -> ExitCode) -> ExitCode {
    match root() {
        Ok(root) => then(root),
        Err(why) => {
            eprintln!("xtask: {why}");
            ExitCode::FAILURE
        }
    }
}

/// Verifies `gate`, writes its verdict and says what it found.
fn verify_and_write(root: &std::path::Path, gate: Gate) -> Verdict {
    let verdict = verify(root, gate);
    match &verdict.outcome {
        Outcome::Pass => println!("pass     {gate}"),
        Outcome::Fail(why) => println!("FAIL     {gate}: {why}"),
        Outcome::NotRun(why) => println!("not run  {gate}: {why}"),
    }
    if let Err(why) = verdict::write(root, &verdict) {
        eprintln!("xtask: the verdict cannot be written: {why}");
    }
    verdict
}

/// The verification of one gate. The matches are exhaustive: a platform added
/// to the table of `build.rs` does not compile until it says here how it is
/// verified.
fn verify(root: &std::path::Path, gate: Gate) -> Verdict {
    verdict::measure(
        gate,
        || tree::TreeId::of(root),
        || {
            let step = match gate {
                Gate::Common => common::verify(root),
                Gate::Platform(platform) => match platform {
                    Platform::Linux => linux::verify(root),
                    Platform::Macos => macos::verify(root),
                },
            };
            Outcome::from(step)
        },
    )
}

fn verify_command(name: &str) -> ExitCode {
    let Some(gate) = Gate::from_name(name) else {
        let names: Vec<&str> = Gate::ALL.iter().map(|gate| gate.name()).collect();
        eprintln!(
            "xtask: there is no gate {name:?} (one of {})",
            names.join(", ")
        );
        return ExitCode::from(2);
    };
    with_root(|root| {
        let verdict = verify_and_write(&root, gate);
        // A gate that could not be run is not a failure of this command; `green`
        // is what refuses it.
        match verdict.outcome {
            Outcome::Fail(_) => ExitCode::FAILURE,
            Outcome::Pass | Outcome::NotRun(_) => ExitCode::SUCCESS,
        }
    })
}

fn green_command() -> ExitCode {
    with_root(|root| match green::green_of(&root) {
        Ok(green) => {
            print!("{}", green.report());
            if green.is_green() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(why) => {
            eprintln!("xtask: the id of the work tree cannot be taken: {why}");
            ExitCode::FAILURE
        }
    })
}

fn check_command() -> ExitCode {
    with_root(|root| {
        // The verdicts of an earlier run are not evidence of this one.
        match fs::remove_dir_all(verdict::dir(&root)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                eprintln!("xtask: the earlier verdicts cannot be removed: {error}");
                return ExitCode::FAILURE;
            }
        }
        for gate in Gate::ALL {
            verify_and_write(&root, gate);
        }
        println!();
        match green::green_of(&root) {
            Ok(green) => {
                print!("{}", green.report());
                if green.is_green() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(why) => {
                eprintln!("xtask: the id of the work tree cannot be taken: {why}");
                ExitCode::FAILURE
            }
        }
    })
}

fn matrix_command() -> ExitCode {
    match serde_json::to_string(&gate::matrix()) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("xtask: the matrix cannot be written: {error}");
            ExitCode::FAILURE
        }
    }
}

fn test_hermetic_command(rest: &[&str]) -> ExitCode {
    with_root(|root| {
        let mut args = steps::hermetic_test_args();
        args.extend(rest.iter().map(|arg| (*arg).to_owned()));
        match run::run(&mut steps::cargo(&root, &args)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(Stop::Fail(why) | Stop::NotRun(why)) => {
                eprintln!("xtask: {why}");
                ExitCode::FAILURE
            }
        }
    })
}

fn print_script(undo: bool) -> ExitCode {
    print!("{}", setup_macos::script(undo));
    ExitCode::SUCCESS
}
