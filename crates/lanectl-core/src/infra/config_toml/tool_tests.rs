//! The tools of the settings file: how they are read, and what is refused
//! while reading. Whether a program is absolute and whether the arguments fit
//! the scope is the layering's check (`tests/settings_tools.rs`).

use std::path::{Path, PathBuf};

use super::file::parse;
use super::*;
use crate::app::settings::PartialSettings;
use crate::domain::cleanup::ToolScope;
use crate::domain::ids::RecipeName;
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
fn a_recipes_tool_and_the_targets_and_the_budget_are_read_as_written() {
    let layer = read(
        r#"
[cleanup]
work_budget = 600

[[cleanup.targets]]
under = "/work/big"
tool = { program = "/opt/tools/bin/cleaner", args = ["--clean", "{workspace}"], scope = "workspace" }

[recipes.node.clean]
tool = { program = "/opt/tools/bin/cleaner", args = ["{place}"], scope = "place" }
"#,
    )
    .unwrap();

    assert_eq!(layer.cleanup.work_budget, Some(Span::from_secs(600)));
    let targets = layer.cleanup.targets.unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].under, PathBuf::from("/work/big"));
    assert_eq!(
        targets[0].tool.program,
        PathBuf::from("/opt/tools/bin/cleaner")
    );
    assert_eq!(targets[0].tool.args, ["--clean", "{workspace}"]);
    assert_eq!(targets[0].tool.scope, ToolScope::Workspace);
    let node = &layer.recipes[&RecipeName::new("node").unwrap()];
    assert_eq!(node.tool.as_ref().unwrap().scope, ToolScope::Place);
    assert_eq!(node.artifacts, None);
}

#[test]
fn clean_dirs_is_artifacts_by_another_name_and_not_both() {
    let dirs = read(
        r#"
[recipes.cargo.clean]
dirs = [{ dir = "target", beside = ["Cargo.toml"], cachedir_tag = true }]
"#,
    )
    .unwrap();
    let artifacts = read(
        r#"
[recipes.cargo]
artifacts = [{ dir = "target", beside = ["Cargo.toml"], cachedir_tag = true }]
"#,
    )
    .unwrap();
    let name = RecipeName::new("cargo").unwrap();
    assert_eq!(
        dirs.recipes[&name].artifacts,
        artifacts.recipes[&name].artifacts
    );
    assert!(dirs.recipes[&name].artifacts.is_some());

    let said = refusal(
        r#"
[recipes.cargo]
artifacts = [{ dir = "target", beside = ["Cargo.toml"] }]
[recipes.cargo.clean]
dirs = [{ dir = "target", beside = ["Cargo.toml"] }]
"#,
    );
    assert!(said.contains("recipes.cargo.clean.dirs"), "{said}");
}

#[test]
fn a_scope_that_is_not_one_a_tool_without_a_program_or_a_scope_and_a_target_without_a_tool_are_refused_naming_the_key()
 {
    let said = refusal(
        r#"
[recipes.node.clean]
tool = { program = "/opt/tools/bin/cleaner", args = ["{workspace}"], scope = "everywhere" }
"#,
    );
    assert!(said.contains("recipes.node.clean.tool.scope"), "{said}");
    assert!(said.contains("\"workspace\" and \"place\""), "{said}");

    let said = refusal(
        r#"
[recipes.node.clean]
tool = { args = ["{workspace}"], scope = "workspace" }
"#,
    );
    assert!(said.contains("recipes.node.clean.tool.program"), "{said}");

    let said = refusal(
        r#"
[[cleanup.targets]]
under = "/work"
tool = { program = "/opt/tools/bin/cleaner", args = ["{workspace}"] }
"#,
    );
    assert!(said.contains("cleanup.targets[0].tool.scope"), "{said}");

    let said = refusal(
        r#"
[[cleanup.targets]]
under = "/work"
"#,
    );
    assert!(said.contains("cleanup.targets[0]"), "{said}");
}

#[test]
fn a_key_a_tool_does_not_have_is_refused() {
    let said = refusal(
        r#"
[recipes.node.clean]
tool = { program = "/opt/tools/bin/cleaner", args = ["{workspace}"], scope = "workspace", cwd = "/" }
"#,
    );
    assert!(said.contains("cwd"), "{said}");
}

#[test]
fn the_budget_can_be_set_by_the_environment() {
    let env = Environment::from_pairs([("LANECTL_CLEANUP_WORK_BUDGET", "120")]);
    let layer = super::env::layer(&env).unwrap();
    assert_eq!(layer.cleanup.work_budget, Some(Span::from_secs(120)));
}
