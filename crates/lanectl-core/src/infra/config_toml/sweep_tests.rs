//! The sweeps of the settings file: how they are read, and what is refused
//! while reading. Whether a program and a directory are absolute, whether the
//! arguments are free of the markers of a tool and whether `blocked_by` names
//! recipes that exist is the layering's check (`tests/settings_sweeps.rs`).

use std::path::{Path, PathBuf};

use super::file::parse;
use super::*;
use crate::app::settings::PartialSettings;
use crate::domain::ids::{RecipeName, SweepName};
use crate::domain::time::Span;

fn read(text: &str) -> Result<PartialSettings, ConfigReadError> {
    parse(text, Path::new("settings.toml"))
}

fn refusal(text: &str) -> String {
    let error = read(text).unwrap_err();
    let mut said = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        said.push_str(": ");
        said.push_str(&cause.to_string());
        source = cause.source();
    }
    said
}

#[test]
fn sweeps_and_their_budget_are_read_as_written() {
    let layer = read(
        r#"
[cleanup]
sweep_budget = 600

[[cleanup.sweeps]]
name = "caches"
program = "/opt/tools/bin/free-caches"
args = ["--all", "--quiet"]
frees = "/"
blocked_by = ["gradle", "node"]

[[cleanup.sweeps]]
name = "more"
program = "/opt/tools/bin/more"
frees = "/data"
"#,
    )
    .unwrap();

    assert_eq!(layer.cleanup.sweep_budget, Some(Span::from_secs(600)));
    let sweeps = layer.cleanup.sweeps.unwrap();
    assert_eq!(sweeps.len(), 2);
    assert_eq!(sweeps[0].name, SweepName::new("caches").unwrap());
    assert_eq!(
        sweeps[0].program,
        Some(PathBuf::from("/opt/tools/bin/free-caches"))
    );
    assert_eq!((&sweeps[0].remove, sweeps[0].empty), (&None, None));
    assert_eq!(sweeps[0].args, ["--all", "--quiet"]);
    assert_eq!(sweeps[0].frees, PathBuf::from("/"));
    assert_eq!(
        sweeps[0].blocked_by,
        Some(vec![
            RecipeName::new("gradle").unwrap(),
            RecipeName::new("node").unwrap()
        ])
    );
    assert_eq!(sweeps[1].args, Vec::<String>::new());
    assert_eq!(sweeps[1].blocked_by, None, "left out: every recipe");
}

#[test]
fn what_is_not_written_is_absent_and_not_the_default() {
    let layer = read("[cleanup]\nmode = \"on\"\n").unwrap();
    assert_eq!(layer.cleanup.sweeps, None);
    assert_eq!(layer.cleanup.sweep_budget, None);
}

#[test]
fn a_sweep_that_removes_is_read_as_written() {
    let layer = read(
        r#"
[[cleanup.sweeps]]
name = "gradle"
remove = ["8.12/transforms", "build-cache-1"]
frees = "/Users/me/.gradle/caches"

[[cleanup.sweeps]]
name = "go-build"
empty = true
frees = "/Users/me/Library/Caches/go-build"

[[cleanup.sweeps]]
name = "off"
empty = false
frees = "/data"
"#,
    )
    .unwrap();
    let sweeps = layer.cleanup.sweeps.unwrap();
    assert_eq!(sweeps[0].program, None);
    assert_eq!(
        sweeps[0].remove,
        Some(vec![
            "8.12/transforms".to_owned(),
            "build-cache-1".to_owned()
        ])
    );
    assert_eq!(sweeps[0].empty, None);
    assert_eq!(sweeps[1].remove, None);
    assert_eq!(sweeps[1].empty, Some(true));
    assert_eq!(
        sweeps[2].empty,
        Some(false),
        "read as written: refused by the layering"
    );
}

#[test]
fn the_wrong_type_for_remove_or_empty_is_refused_naming_the_key() {
    let said = refusal(
        r#"
[[cleanup.sweeps]]
name = "caches"
remove = "a"
frees = "/"
"#,
    );
    assert!(said.contains("remove"), "{said}");
    let said = refusal(
        r#"
[[cleanup.sweeps]]
name = "caches"
empty = "yes"
frees = "/"
"#,
    );
    assert!(said.contains("empty"), "{said}");
}

#[test]
fn a_sweep_without_a_name_or_the_directory_is_refused_naming_the_field() {
    let said = refusal(
        r#"
[[cleanup.sweeps]]
program = "/opt/tools/bin/free-caches"
frees = "/"
"#,
    );
    assert!(said.contains("cleanup.sweeps[0].name"), "{said}");

    // Which of `program`, `remove` and `empty` is written is the layering's
    // to judge (`tests/settings_sweeps.rs`), so none is no refusal here.
    let layer = read(
        r#"
[[cleanup.sweeps]]
name = "caches"
frees = "/"
"#,
    )
    .unwrap();
    let sweeps = layer.cleanup.sweeps.unwrap();
    assert_eq!(sweeps[0].program, None);

    let said = refusal(
        r#"
[[cleanup.sweeps]]
name = "caches"
program = "/opt/tools/bin/free-caches"
"#,
    );
    assert!(said.contains("cleanup.sweeps[0].frees"), "{said}");
}

#[test]
fn a_name_that_is_not_simple_and_a_recipe_name_that_is_not_one_are_refused_naming_the_field() {
    let said = refusal(
        r#"
[[cleanup.sweeps]]
name = "free caches"
program = "/opt/tools/bin/free-caches"
frees = "/"
"#,
    );
    assert!(said.contains("cleanup.sweeps[0].name"), "{said}");

    let said = refusal(
        r#"
[[cleanup.sweeps]]
name = "caches"
program = "/opt/tools/bin/free-caches"
frees = "/"
blocked_by = ["gradle", "not a name"]
"#,
    );
    assert!(said.contains("cleanup.sweeps[0].blocked_by"), "{said}");
}

#[test]
fn a_key_a_sweep_does_not_have_is_refused() {
    let said = refusal(
        r#"
[[cleanup.sweeps]]
name = "caches"
program = "/opt/tools/bin/free-caches"
frees = "/"
cwd = "/"
"#,
    );
    assert!(said.contains("cwd"), "{said}");
}

#[test]
fn the_budget_can_be_set_by_the_environment_and_the_list_cannot() {
    let env = Environment::from_pairs([("LANECTL_CLEANUP_SWEEP_BUDGET", "120")]);
    let layer = super::env::layer(&env).unwrap();
    assert_eq!(layer.cleanup.sweep_budget, Some(Span::from_secs(120)));
    assert_eq!(layer.cleanup.sweeps, None);
}
