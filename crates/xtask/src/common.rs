//! The gate of the checks that do not depend on a platform: formatting, the
//! rustdoc, `cargo deny` and the books. It runs once, on the host.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::run::{Step, capture, fail, run};
use crate::steps::{WHYSHELF_REV, cargo};

/// Runs the checks in order; the first one that fails stops the gate.
pub fn verify(root: &Path) -> Step {
    run(&mut cargo(root, &args(&["fmt", "--all", "--", "--check"])))?;
    doc(root)?;
    run(&mut deny(root))?;
    books(root)
}

fn args(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

/// The rustdoc is the documentation, so a warning in it (a broken link) fails.
/// The old docs go first: whyshelf reads the built docs, and a leftover page
/// of an item since removed would read as there.
fn doc(root: &Path) -> Step {
    run(&mut cargo(root, &args(&["clean", "--doc", "--locked"])))?;
    run(cargo(
        root,
        &args(&["doc", "--workspace", "--no-deps", "--locked"]),
    )
    .env("RUSTDOCFLAGS", "-D warnings"))
}

fn deny(root: &Path) -> Command {
    let mut command = Command::new("cargo");
    command
        .args(["deny", "--locked", "check"])
        .current_dir(root);
    command
}

/// The whyshelf binary: env `WHYSHELF` if set, else the one `cargo install`
/// puts in the install root's `bin`, the same root `cargo install --list`
/// reads.
fn whyshelf_binary() -> PathBuf {
    if let Some(path) = env::var_os("WHYSHELF") {
        return PathBuf::from(path);
    }
    let root = env::var_os("CARGO_INSTALL_ROOT")
        .or_else(|| env::var_os("CARGO_HOME"))
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")))
        .unwrap_or_default();
    root.join("bin").join("whyshelf")
}

/// Whether `list`, the output of `cargo install --list`, has whyshelf-cli at
/// `rev`.
fn installed_at(list: &str, rev: &str) -> bool {
    list.lines()
        .any(|line| line.starts_with("whyshelf-cli ") && line.contains(rev))
}

/// The books are well formed and no approved document is stale. Pending
/// documents are not a failure. The version check is skipped when `WHYSHELF`
/// is set: the binary named there is used as it is.
fn books(root: &Path) -> Step {
    if env::var_os("WHYSHELF").is_none() {
        let list = capture(Command::new("cargo").args(["install", "--list"]))?;
        if !installed_at(&list, WHYSHELF_REV) {
            return fail(format!(
                "books: whyshelf-cli at {WHYSHELF_REV} is not installed (CONTRIBUTING.md, Working with the books)"
            ));
        }
    }
    let whyshelf = whyshelf_binary();
    for sub in [
        &["check"][..],
        &["fmt", "--check"][..],
        &["stale", "--exit-code"][..],
    ] {
        run(Command::new(&whyshelf).args(sub).current_dir(root))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whyshelf_is_installed_when_the_list_has_it_at_the_revision() {
        let list = "other v1.0.0:\n    other\nwhyshelf-cli v0.2.0 (https://github.com/ynishi/whyshelf?rev=abc123#abc123):\n    whyshelf\n";
        assert!(installed_at(list, "abc123"));
        assert!(!installed_at(list, "def456"));
    }

    #[test]
    fn another_crate_at_the_revision_is_not_whyshelf() {
        assert!(!installed_at(
            "other v1.0.0 (abc123):\n    other\n",
            "abc123"
        ));
    }
}
