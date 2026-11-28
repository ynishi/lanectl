//! The tools of the cleanup settings and the budget of a cleaning: what is
//! checked when the layers are put together, and which key each refusal names.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a failing assertion is how a test reports"
)]

use std::path::PathBuf;

use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialRecipe, PartialSettings, PartialTarget, PartialTool, Settings,
    SettingsError, SourcedSettings,
};
use lanectl_core::domain::cleanup::{ArtifactRule, CleanMeans, OutputClock, ToolScope};
use lanectl_core::domain::ids::RecipeName;
use lanectl_core::domain::time::Span;

const PROGRAM: &str = "/opt/tools/bin/cleaner";

fn recipe(name: &str) -> RecipeName {
    RecipeName::new(name).unwrap()
}

fn tool_of(program: &str, scope: ToolScope, args: &[&str]) -> PartialTool {
    PartialTool {
        program: PathBuf::from(program),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        scope,
    }
}

fn good_tool() -> PartialTool {
    tool_of(PROGRAM, ToolScope::Workspace, &["--clean", "{workspace}"])
}

fn rule(dir: &str) -> ArtifactRule {
    ArtifactRule::new(dir, vec!["marker".to_owned()], false).unwrap()
}

fn layer_with_recipe(name: &str, written: PartialRecipe) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.recipes.insert(recipe(name), written);
    layer
}

fn tool_recipe(tool: PartialTool) -> PartialRecipe {
    PartialRecipe {
        tool: Some(tool),
        ..PartialRecipe::default()
    }
}

fn layered(
    file: PartialSettings,
    env: PartialSettings,
    args: PartialSettings,
) -> Result<SourcedSettings, SettingsError> {
    Settings::layered(file, env, args)
}

fn file_only(file: PartialSettings) -> Result<SourcedSettings, SettingsError> {
    layered(file, PartialSettings::default(), PartialSettings::default())
}

fn refused_key(result: Result<SourcedSettings, SettingsError>) -> String {
    match result {
        Err(SettingsError::Invalid { key, .. }) => key,
        other => panic!("not refused as an invalid value: {other:?}"),
    }
}

fn means_of(sourced: &SourcedSettings, name: &str) -> CleanMeans {
    sourced
        .settings()
        .recipes()
        .get(&recipe(name))
        .unwrap()
        .clean()
        .clone()
}

fn target(under: &str, tool: PartialTool) -> PartialTarget {
    PartialTarget {
        under: PathBuf::from(under),
        tool,
    }
}

fn with_targets(targets: Vec<PartialTarget>) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.cleanup.targets = Some(targets);
    layer
}

// ── a tool is an absolute program and arguments that fit its scope ─────────

#[test]
fn a_tool_of_a_recipe_is_the_means_and_has_no_clock() {
    let sourced = file_only(layer_with_recipe("node", tool_recipe(good_tool()))).unwrap();

    let means = means_of(&sourced, "node");
    let tool = means.tool().unwrap();
    assert_eq!(tool.program().as_str(), PROGRAM);
    assert_eq!(tool.args(), ["--clean", "{workspace}"]);
    assert_eq!(tool.scope(), ToolScope::Workspace);
    assert_eq!(means.clock(), None);
    assert!(means.dir_rules().is_empty());
}

#[test]
fn a_program_that_is_not_an_absolute_path_is_refused_naming_the_key_of_the_tool() {
    for program in ["cleaner", "bin/cleaner", "./cleaner", "../cleaner"] {
        let bad = tool_of(program, ToolScope::Workspace, &["{workspace}"]);
        assert_eq!(
            refused_key(file_only(layer_with_recipe(
                "node",
                tool_recipe(bad.clone())
            ))),
            "recipes.node.clean.tool.program",
            "{program}"
        );
        assert_eq!(
            refused_key(file_only(with_targets(vec![
                target("/work", good_tool()),
                target("/work/b", bad),
            ]))),
            "cleanup.targets[1].tool.program",
            "{program}"
        );
    }
}

#[test]
fn arguments_that_do_not_fit_the_scope_are_refused_naming_the_args() {
    let missing = tool_of(PROGRAM, ToolScope::Workspace, &["--clean"]);
    assert_eq!(
        refused_key(file_only(layer_with_recipe("node", tool_recipe(missing)))),
        "recipes.node.clean.tool.args"
    );
    let wrong_marker = tool_of(PROGRAM, ToolScope::Workspace, &["{place}"]);
    assert_eq!(
        refused_key(file_only(with_targets(vec![target("/work", wrong_marker)]))),
        "cleanup.targets[0].tool.args"
    );
    let both = tool_of(PROGRAM, ToolScope::Place, &["{place}", "{workspace}"]);
    let said = match file_only(layer_with_recipe("node", tool_recipe(both))) {
        Err(SettingsError::Invalid { key, reason }) => (key, reason),
        other => panic!("{other:?}"),
    };
    assert_eq!(said.0, "recipes.node.clean.tool.args");
    assert!(said.1.contains("{workspace}"), "{}", said.1);
}

// ── a recipe is cleaned by directory rules or by a tool ────────────────────

#[test]
fn a_layer_that_writes_rules_and_a_tool_for_one_recipe_is_refused_after_the_layers_are_merged() {
    let both = PartialRecipe {
        artifacts: Some(vec![rule("out")]),
        tool: Some(good_tool()),
        ..PartialRecipe::default()
    };
    assert_eq!(
        refused_key(file_only(layer_with_recipe("node", both.clone()))),
        "recipes.node.clean"
    );
    // A layer above that rewrites the means leaves nothing to refuse.
    let sourced = layered(
        layer_with_recipe("node", both),
        layer_with_recipe("node", tool_recipe(good_tool())),
        PartialSettings::default(),
    )
    .unwrap();
    assert!(means_of(&sourced, "node").tool().is_some());
}

#[test]
fn a_layer_replaces_the_whole_means_of_the_layers_below_it() {
    let rules = PartialRecipe {
        artifacts: Some(vec![rule("out")]),
        ..PartialRecipe::default()
    };
    let over_a_tool = layered(
        layer_with_recipe("node", tool_recipe(good_tool())),
        layer_with_recipe("node", rules),
        PartialSettings::default(),
    )
    .unwrap();
    let means = means_of(&over_a_tool, "node");
    assert!(means.tool().is_none());
    assert_eq!(means.dir_rules(), [rule("out")]);
    assert_eq!(
        means.clock(),
        Some(OutputClock::Untrusted),
        "rules written without a clock are untrusted"
    );
    assert_eq!(
        over_a_tool.layer_of("recipes.node.clean.tool"),
        Some(Layer::Env)
    );

    let over_rules = layered(
        layer_with_recipe(
            "node",
            PartialRecipe {
                artifacts: Some(vec![rule("out")]),
                ..PartialRecipe::default()
            },
        ),
        layer_with_recipe("node", tool_recipe(good_tool())),
        PartialSettings::default(),
    )
    .unwrap();
    assert!(means_of(&over_rules, "node").dir_rules().is_empty());
    assert!(means_of(&over_rules, "node").tool().is_some());
}

#[test]
fn a_layer_that_rewrites_a_built_in_recipe_to_a_tool_drops_the_clock_of_the_layers_below() {
    // The built-in cargo recipe is trusted, and a file that says so is too.
    let trusting = PartialRecipe {
        output_clock: Some(OutputClock::Trusted),
        ..PartialRecipe::default()
    };
    let sourced = layered(
        layer_with_recipe("cargo", trusting),
        layer_with_recipe("cargo", tool_recipe(good_tool())),
        PartialSettings::default(),
    )
    .unwrap();

    let means = means_of(&sourced, "cargo");
    assert!(means.tool().is_some());
    assert_eq!(means.clock(), None, "a tool has no clock");
}

#[test]
fn an_output_clock_written_for_a_recipe_that_a_tool_cleans_is_refused_naming_it() {
    let same_layer = PartialRecipe {
        tool: Some(good_tool()),
        output_clock: Some(OutputClock::Trusted),
        ..PartialRecipe::default()
    };
    assert_eq!(
        refused_key(file_only(layer_with_recipe("node", same_layer))),
        "recipes.node.output_clock"
    );
    let above = PartialRecipe {
        output_clock: Some(OutputClock::Untrusted),
        ..PartialRecipe::default()
    };
    assert_eq!(
        refused_key(layered(
            layer_with_recipe("node", tool_recipe(good_tool())),
            layer_with_recipe("node", above),
            PartialSettings::default(),
        )),
        "recipes.node.output_clock"
    );
}

#[test]
fn a_clock_written_below_a_layer_that_sets_the_rules_again_is_reset_not_refused() {
    let trusted_rules = PartialRecipe {
        artifacts: Some(vec![rule("out")]),
        output_clock: Some(OutputClock::Trusted),
        ..PartialRecipe::default()
    };
    let sourced = layered(
        layer_with_recipe("node", trusted_rules),
        layer_with_recipe("node", tool_recipe(good_tool())),
        layer_with_recipe(
            "node",
            PartialRecipe {
                artifacts: Some(vec![rule("again")]),
                ..PartialRecipe::default()
            },
        ),
    )
    .unwrap();
    assert_eq!(
        means_of(&sourced, "node").clock(),
        Some(OutputClock::Untrusted)
    );
}

#[test]
fn config_show_has_the_tool_of_each_recipe_and_says_which_layer_wrote_it() {
    let sourced = file_only(layer_with_recipe("node", tool_recipe(good_tool()))).unwrap();

    let entry = |key: &str| {
        sourced
            .entries()
            .iter()
            .find(|entry| entry.key == key)
            .unwrap_or_else(|| panic!("no {key}"))
    };
    assert!(matches!(
        &entry("recipes.node.clean.tool").value,
        ConfigValue::Tool(Some(_))
    ));
    assert_eq!(entry("recipes.node.clean.tool").layer, Layer::File);
    assert_eq!(
        entry("recipes.node.artifacts").value,
        ConfigValue::Artifacts(Vec::new())
    );
    assert_eq!(
        entry("recipes.cargo.clean.tool").value,
        ConfigValue::Tool(None),
        "a recipe cleaned by rules shows no tool"
    );
    assert_eq!(entry("recipes.cargo.clean.tool").layer, Layer::Default);
}

// ── the targets ────────────────────────────────────────────────────────────

#[test]
fn there_is_no_target_by_default_and_a_layer_replaces_the_list_as_a_whole() {
    let none = file_only(PartialSettings::default()).unwrap();
    assert!(none.settings().cleanup().targets().is_empty());
    assert_eq!(none.layer_of("cleanup.targets"), Some(Layer::Default));

    let sourced = layered(
        with_targets(vec![
            target("/work", good_tool()),
            target("/other", good_tool()),
        ]),
        with_targets(vec![target("/work/big", good_tool())]),
        PartialSettings::default(),
    )
    .unwrap();
    let targets = sourced.settings().cleanup().targets();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].under.as_str(), "/work/big");
    assert_eq!(sourced.layer_of("cleanup.targets"), Some(Layer::Env));
}

#[test]
fn a_directory_that_is_not_absolute_or_is_named_twice_is_refused_naming_the_entry() {
    assert_eq!(
        refused_key(file_only(with_targets(vec![
            target("/work", good_tool()),
            target("work/big", good_tool()),
        ]))),
        "cleanup.targets[1].under"
    );
    assert_eq!(
        refused_key(file_only(with_targets(vec![
            target("/work/", good_tool()),
            target("/work", good_tool()),
        ]))),
        "cleanup.targets[1].under",
        "two spellings of one directory are one"
    );
}

// ── the budget ─────────────────────────────────────────────────────────────

fn budget_of(sourced: &SourcedSettings) -> Span {
    sourced.settings().cleanup().work_budget()
}

fn with_budget(budget: Option<u64>, hold: Option<u64>) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.cleanup.work_budget = budget.map(Span::from_secs);
    layer.cleanup.max_hold = hold.map(Span::from_secs);
    layer
}

#[test]
fn the_budget_is_half_of_the_hold_unless_written_and_is_shown_by_config() {
    let default = file_only(PartialSettings::default()).unwrap();
    assert_eq!(budget_of(&default), Span::from_secs(900));
    assert_eq!(
        default.layer_of("cleanup.work_budget"),
        Some(Layer::Default)
    );

    let shorter_hold = file_only(with_budget(None, Some(100))).unwrap();
    assert_eq!(budget_of(&shorter_hold), Span::from_secs(50));

    let written = file_only(with_budget(Some(600), None)).unwrap();
    assert_eq!(budget_of(&written), Span::from_secs(600));
    assert_eq!(written.layer_of("cleanup.work_budget"), Some(Layer::File));
}

#[test]
fn a_budget_that_is_zero_or_not_shorter_than_the_hold_is_refused_naming_the_budget() {
    for (budget, hold) in [
        (0, None),
        (1800, None),
        (2000, None),
        (100, Some(100)),
        (5, Some(3)),
    ] {
        assert_eq!(
            refused_key(file_only(with_budget(Some(budget), hold))),
            "cleanup.work_budget",
            "{budget} {hold:?}"
        );
    }
}

#[test]
fn a_budget_is_judged_against_the_hold_of_the_merged_layers() {
    // Too long for the hold of the file, fine for the hold the environment sets.
    assert!(
        layered(
            with_budget(Some(2000), None),
            with_budget(None, Some(4000)),
            PartialSettings::default()
        )
        .is_ok()
    );
}

// ── a tool must be gone before the hold ends ───────────────────────────────

fn with_grace(grace: u64) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.timing.signal_grace = Some(Span::from_secs(grace));
    layer
}

fn refusal(result: Result<SourcedSettings, SettingsError>) -> (String, String) {
    match result {
        Err(SettingsError::Invalid { key, reason }) => (key, reason),
        other => panic!("not refused as an invalid value: {other:?}"),
    }
}

#[test]
fn the_default_budget_and_the_default_grace_fit_in_the_default_hold() {
    let sourced = file_only(PartialSettings::default()).unwrap();
    let cleanup = sourced.settings().cleanup();
    let grace = sourced.settings().timing().signal_grace();
    assert!(
        cleanup.work_budget().as_micros() + grace.as_micros() < cleanup.max_hold().as_micros(),
        "a tool killed at budget + grace is gone before the hold ends"
    );
    assert_eq!(cleanup.work_budget(), Span::from_secs(900));
}

#[test]
fn a_written_budget_that_with_the_grace_period_is_not_shorter_than_the_hold_is_refused() {
    // The default grace is 10 seconds and the default hold 1800.
    assert!(file_only(with_budget(Some(1789), None)).is_ok());
    let (key, reason) = refusal(file_only(with_budget(Some(1790), None)));
    assert_eq!(key, "cleanup.work_budget");
    for named in ["timing.signal_grace", "cleanup.max_hold"] {
        assert!(reason.contains(named), "{named}: {reason}");
    }
    assert!(
        reason.contains("1790s") && reason.contains("10s") && reason.contains("1800s"),
        "it says by how much: {reason}"
    );
    assert!(
        reason.contains("gone before its hold ends"),
        "it says why: {reason}"
    );
    assert_eq!(
        refused_key(file_only(with_budget(Some(1795), None))),
        "cleanup.work_budget"
    );
}

#[test]
fn the_grace_period_is_the_one_of_the_merged_layers() {
    // A budget that fits the default grace stops fitting when a later layer
    // makes the grace period longer, and the other way round.
    assert!(file_only(with_budget(Some(1000), None)).is_ok());
    assert_eq!(
        refused_key(layered(
            with_budget(Some(1000), None),
            with_grace(900),
            PartialSettings::default()
        )),
        "cleanup.work_budget"
    );
    assert!(
        layered(
            with_budget(Some(1000), None),
            with_grace(900),
            with_budget(None, Some(2000))
        )
        .is_ok(),
        "a longer hold makes room for it"
    );
}

#[test]
fn an_unwritten_budget_leaves_room_for_a_long_grace_period_when_the_hold_has_it() {
    // Half of the hold would leave no room for a grace of 1000 seconds.
    let sourced = file_only(with_grace(1000)).unwrap();
    assert_eq!(budget_of(&sourced), Span::from_secs(400));
    assert_eq!(
        sourced.layer_of("cleanup.work_budget"),
        Some(Layer::Default)
    );
    let cleanup = sourced.settings().cleanup();
    assert!(
        cleanup.work_budget().as_micros() + Span::from_secs(1000).as_micros()
            < cleanup.max_hold().as_micros()
    );
    // And where half fits, it is half.
    assert_eq!(
        budget_of(&file_only(with_grace(100)).unwrap()),
        Span::from_secs(900)
    );
}

#[test]
fn a_hold_no_longer_than_the_grace_period_is_refused_naming_all_the_keys() {
    for (grace, hold) in [(1800, None), (2000, None), (10, Some(10)), (10, Some(5))] {
        let mut layer = with_grace(grace);
        layer.cleanup.max_hold = hold.map(Span::from_secs);
        let (key, reason) = refusal(file_only(layer));
        assert_eq!(key, "cleanup.work_budget", "{grace} {hold:?}");
        for named in [
            "timing.signal_grace",
            "cleanup.max_hold",
            "cleanup.work_budget",
        ] {
            assert!(reason.contains(named), "{named}: {reason}");
        }
    }
    // The same when the budget is written: nothing fits.
    let mut layer = with_grace(2000);
    layer.cleanup.work_budget = Some(Span::from_secs(1));
    let (key, reason) = refusal(file_only(layer));
    assert_eq!(key, "cleanup.work_budget");
    assert!(reason.contains("timing.signal_grace"), "{reason}");
}

#[test]
fn a_zero_budget_is_still_refused_as_zero() {
    let (key, reason) = refusal(file_only(with_budget(Some(0), None)));
    assert_eq!(key, "cleanup.work_budget");
    assert!(reason.contains("longer than zero"), "{reason}");
}
