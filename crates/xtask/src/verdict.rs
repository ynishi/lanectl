//! The verdict of a gate: one type that is written and read.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::gate::Gate;
use crate::run::Stop;
use crate::tree::TreeId;

/// What a verification found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// Every check of the gate passed.
    Pass,
    /// A check ran and failed; the text says which.
    Fail(String),
    /// The gate could not be run here; the text says why. Nothing is known.
    NotRun(String),
}

impl From<Result<(), Stop>> for Outcome {
    fn from(step: Result<(), Stop>) -> Outcome {
        match step {
            Ok(()) => Outcome::Pass,
            Err(Stop::Fail(why)) => Outcome::Fail(why),
            Err(Stop::NotRun(why)) => Outcome::NotRun(why),
        }
    }
}

/// The verdict of one gate on one work tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    /// The gate that was verified.
    pub gate: Gate,
    /// What was found.
    pub outcome: Outcome,
    /// The work tree at the start of the verification.
    pub tree: TreeId,
}

/// Why a verdict could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// There is no file: the gate was not verified.
    Missing,
    /// There is a file that is not the verdict of the gate.
    Unreadable(String),
}

/// The directory the verdicts are in.
pub fn dir(root: &Path) -> PathBuf {
    root.join("target").join("verify")
}

/// The file of the verdict of `gate`.
pub fn path(root: &Path, gate: Gate) -> PathBuf {
    dir(root).join(format!("{}.json", gate.name()))
}

/// Writes `verdict` where the verdict of its gate is read from.
pub fn write(root: &Path, verdict: &Verdict) -> Result<(), String> {
    let file = path(root, verdict.gate);
    fs::create_dir_all(dir(root))
        .map_err(|error| format!("cannot make {}: {error}", dir(root).display()))?;
    let text = serde_json::to_string_pretty(verdict).map_err(|error| error.to_string())?;
    fs::write(&file, text).map_err(|error| format!("cannot write {}: {error}", file.display()))
}

/// Reads the verdict of `gate`.
pub fn read(root: &Path, gate: Gate) -> Result<Verdict, ReadError> {
    let file = path(root, gate);
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(ReadError::Missing),
        Err(error) => {
            return Err(ReadError::Unreadable(format!(
                "{}: {error}",
                file.display()
            )));
        }
    };
    let verdict: Verdict = serde_json::from_str(&text)
        .map_err(|error| ReadError::Unreadable(format!("{}: {error}", file.display())))?;
    if verdict.gate != gate {
        return Err(ReadError::Unreadable(format!(
            "{} is the verdict of gate {}",
            file.display(),
            verdict.gate
        )));
    }
    Ok(verdict)
}

/// Verifies with `body`, taking the tree id before and after: a tree that
/// changed during the verification makes the outcome a failure, whatever it
/// was, because it says nothing about either tree. The verdict carries the id
/// from before.
pub fn measure(
    gate: Gate,
    tree_of: impl Fn() -> Result<TreeId, String>,
    body: impl FnOnce() -> Outcome,
) -> Verdict {
    let start = match tree_of() {
        Ok(tree) => tree,
        Err(why) => {
            return Verdict {
                gate,
                outcome: Outcome::Fail(format!("the id of the work tree cannot be taken: {why}")),
                tree: TreeId::unknown(),
            };
        }
    };
    let outcome = body();
    let outcome = match tree_of() {
        Ok(end) if end == start => outcome,
        Ok(_) => Outcome::Fail("the work tree changed during verify".to_owned()),
        Err(why) => Outcome::Fail(format!(
            "the id of the work tree cannot be taken at the end of verify: {why}"
        )),
    };
    Verdict {
        gate,
        outcome,
        tree: start,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use lanectl_core::infra::platform::Platform;

    use super::*;

    fn tree(id: &str) -> TreeId {
        serde_json::from_value(serde_json::Value::String(id.to_owned())).unwrap()
    }

    #[test]
    fn a_verdict_is_read_back_as_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        for gate in Gate::ALL {
            for outcome in [
                Outcome::Pass,
                Outcome::Fail("a \"quoted\" reason\nover two lines".to_owned()),
                Outcome::NotRun("docker is not installed".to_owned()),
            ] {
                let verdict = Verdict {
                    gate,
                    outcome,
                    tree: tree("abc123"),
                };
                write(dir.path(), &verdict).unwrap();
                assert_eq!(read(dir.path(), gate), Ok(verdict));
            }
        }
    }

    #[test]
    fn the_verdict_of_a_gate_is_a_file_named_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let gate = Gate::Platform(Platform::Linux);
        let verdict = Verdict {
            gate,
            outcome: Outcome::Pass,
            tree: tree("t"),
        };
        write(dir.path(), &verdict).unwrap();
        assert!(dir.path().join("target/verify/linux.json").is_file());
    }

    #[test]
    fn a_gate_with_no_file_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path(), Gate::Common), Err(ReadError::Missing));
    }

    #[test]
    fn a_file_that_is_not_a_verdict_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(super::dir(dir.path())).unwrap();
        fs::write(path(dir.path(), Gate::Common), "not json").unwrap();
        assert!(matches!(
            read(dir.path(), Gate::Common),
            Err(ReadError::Unreadable(_))
        ));
    }

    #[test]
    fn the_verdict_of_another_gate_in_the_file_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let verdict = Verdict {
            gate: Gate::Platform(Platform::Macos),
            outcome: Outcome::Pass,
            tree: tree("t"),
        };
        write(dir.path(), &verdict).unwrap();
        fs::copy(
            path(dir.path(), Gate::Platform(Platform::Macos)),
            path(dir.path(), Gate::Common),
        )
        .unwrap();
        assert!(matches!(
            read(dir.path(), Gate::Common),
            Err(ReadError::Unreadable(_))
        ));
    }

    #[test]
    fn a_tree_that_stays_keeps_the_outcome_and_the_id_from_the_start() {
        let verdict = measure(Gate::Common, || Ok(tree("same")), || Outcome::Pass);
        assert_eq!(verdict.outcome, Outcome::Pass);
        assert_eq!(verdict.tree, tree("same"));
    }

    #[test]
    fn a_tree_that_changes_during_the_verification_is_a_failure() {
        let calls = Cell::new(0);
        let tree_of = || {
            calls.set(calls.get() + 1);
            Ok(tree(if calls.get() == 1 { "start" } else { "end" }))
        };
        for outcome in [
            Outcome::Pass,
            Outcome::NotRun("x".to_owned()),
            Outcome::Fail("y".to_owned()),
        ] {
            calls.set(0);
            let verdict = measure(Gate::Common, tree_of, || outcome);
            assert_eq!(
                verdict.outcome,
                Outcome::Fail("the work tree changed during verify".to_owned())
            );
            assert_eq!(verdict.tree, tree("start"));
        }
    }

    #[test]
    fn a_tree_that_cannot_be_taken_is_a_failure() {
        let verdict = measure(Gate::Common, || Err("no git".to_owned()), || Outcome::Pass);
        assert!(matches!(verdict.outcome, Outcome::Fail(_)));
        assert_eq!(verdict.tree, TreeId::unknown());
    }
}
