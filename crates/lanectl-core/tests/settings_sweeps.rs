//! The sweeps of the cleanup settings and the budget of a sweep: what is checked
//! when the layers are put together, and which key each refusal names.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a failing assertion is how a test reports"
)]

use std::path::PathBuf;

use lanectl_core::app::settings::key::CleanupKey;
use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialRecipe, PartialSettings, PartialSweep, Settings, SettingsError,
    SourcedSettings,
};
use lanectl_core::domain::cleanup::{RemovalSpec, SweepAction, SweepEntry, ToolProgram};
use lanectl_core::domain::ids::{RecipeName, SweepName};
use lanectl_core::domain::time::Span;

const PROGRAM: &str = "/opt/tools/bin/free-caches";

fn recipe(name: &str) -> RecipeName {
    RecipeName::new(name).unwrap()
}

fn sweep(name: &str) -> PartialSweep {
    PartialSweep {
        name: SweepName::new(name).unwrap(),
        program: Some(PathBuf::from(PROGRAM)),
        args: vec!["--all".to_owned()],
        frees: PathBuf::from("/work"),
        blocked_by: None,
        remove: None,
        empty: None,
    }
}

/// A sweep that removes these entries itself.
fn remover(name: &str, entries: &[&str]) -> PartialSweep {
    PartialSweep {
        program: None,
        args: Vec::new(),
        remove: Some(entries.iter().map(|entry| (*entry).to_owned()).collect()),
        ..sweep(name)
    }
}

/// A sweep that empties its directory itself.
fn emptier(name: &str) -> PartialSweep {
    PartialSweep {
        program: None,
        args: Vec::new(),
        empty: Some(true),
        ..sweep(name)
    }
}

fn with_sweeps(sweeps: Vec<PartialSweep>) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.cleanup.sweeps = Some(sweeps);
    layer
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

fn refusal(result: Result<SourcedSettings, SettingsError>) -> (String, String) {
    match result {
        Err(SettingsError::Invalid { key, reason }) => (key, reason),
        other => panic!("not refused as an invalid value: {other:?}"),
    }
}

fn refused_key(result: Result<SourcedSettings, SettingsError>) -> String {
    refusal(result).0
}

// ── what is not written is no sweep ────────────────────────────────────────

#[test]
fn there_is_no_sweep_by_default_and_the_key_says_so_in_config_show() {
    let sourced = file_only(PartialSettings::default()).unwrap();
    assert!(sourced.settings().ledger().free_sweeps().is_empty());
    assert_eq!(sourced.layer_of("cleanup.sweeps"), Some(Layer::Default));
    let value = sourced
        .entries()
        .iter()
        .find(|entry| entry.key == CleanupKey::Sweeps.key())
        .map(|entry| entry.value.clone());
    assert_eq!(value, Some(ConfigValue::Sweeps(Vec::new())));
}

#[test]
fn a_sweep_that_is_written_is_a_sweep_with_what_was_written_and_comes_from_the_file() {
    let mut written = sweep("caches");
    written.blocked_by = Some(vec![recipe("gradle"), recipe("node"), recipe("gradle")]);
    let sourced = file_only(with_sweeps(vec![written, sweep("more")])).unwrap();

    let sweeps = sourced.settings().ledger().free_sweeps();
    assert_eq!(sweeps.len(), 2);
    assert_eq!(sweeps[0].name().as_str(), "caches");
    assert_eq!(
        *sweeps[0].action(),
        SweepAction::Program {
            program: ToolProgram::new(PROGRAM).unwrap(),
            args: vec!["--all".to_owned()],
        }
    );
    assert_eq!(sweeps[0].frees().as_str(), "/work");
    assert_eq!(
        sweeps[0].blocked_by(),
        [recipe("gradle"), recipe("node")],
        "each recipe once, in the order written"
    );
    assert!(
        sweeps[1].blocked_by().is_empty(),
        "not written: every recipe"
    );
    assert_eq!(sourced.layer_of("cleanup.sweeps"), Some(Layer::File));
}

#[test]
fn a_sweep_that_removes_is_a_sweep_with_what_was_written_in_the_order_written() {
    let sourced = file_only(with_sweeps(vec![
        remover("gradle", &["8.12/transforms", "build-cache-1"]),
        emptier("go-build"),
    ]))
    .unwrap();
    let sweeps = sourced.settings().ledger().free_sweeps();
    assert_eq!(sweeps.len(), 2);
    let SweepAction::Remove(RemovalSpec::Entries(entries)) = sweeps[0].action() else {
        panic!("not entries: {:?}", sweeps[0].action());
    };
    let written: Vec<&str> = entries.as_slice().iter().map(SweepEntry::as_str).collect();
    assert_eq!(written, ["8.12/transforms", "build-cache-1"]);
    assert_eq!(
        *sweeps[1].action(),
        SweepAction::Remove(RemovalSpec::Contents)
    );
    assert_eq!(sweeps[1].frees().as_str(), "/work");
}

// ── which of program, remove and empty a sweep is: exactly one ─────────────

#[test]
fn a_sweep_that_writes_none_or_more_than_one_of_program_remove_and_empty_is_refused_naming_the_entry()
 {
    let mut none = sweep("caches");
    none.program = None;
    let mut two = remover("caches", &["a"]);
    two.program = Some(PathBuf::from(PROGRAM));
    let mut three = emptier("caches");
    three.remove = Some(vec!["a".to_owned()]);
    three.program = Some(PathBuf::from(PROGRAM));
    let mut remove_and_empty = remover("caches", &["a"]);
    remove_and_empty.empty = Some(true);
    for bad in [none, two, three, remove_and_empty] {
        let (key, reason) = refusal(file_only(with_sweeps(vec![sweep("first"), bad.clone()])));
        assert_eq!(key, "cleanup.sweeps[1]", "{bad:?}");
        assert!(reason.contains("exactly one"), "{reason}");
    }
}

#[test]
fn empty_false_is_refused_naming_empty() {
    let mut off = emptier("caches");
    off.empty = Some(false);
    let (key, reason) = refusal(file_only(with_sweeps(vec![off])));
    assert_eq!(key, "cleanup.sweeps[0].empty");
    assert!(reason.contains("true"), "{reason}");
    let mut beside_a_program = sweep("caches");
    beside_a_program.empty = Some(false);
    let (key, _) = refusal(file_only(with_sweeps(vec![beside_a_program])));
    assert_eq!(key, "cleanup.sweeps[0].empty", "whatever else is written");
}

#[test]
fn arguments_beside_remove_or_empty_are_refused_naming_the_arguments() {
    for mut bad in [remover("caches", &["a"]), emptier("caches")] {
        bad.args = vec!["--all".to_owned()];
        assert_eq!(
            refused_key(file_only(with_sweeps(vec![sweep("first"), bad]))),
            "cleanup.sweeps[1].args"
        );
    }
}

#[test]
fn an_entry_that_is_not_a_plain_relative_path_is_refused_naming_its_place_in_the_list() {
    for raw in ["", "/etc", "..", "a/../b", "a//b", "a/", "./a"] {
        let bad = remover("caches", &["fine", raw]);
        let (key, _) = refusal(file_only(with_sweeps(vec![sweep("first"), bad])));
        assert_eq!(key, "cleanup.sweeps[1].remove[1]", "{raw:?}");
    }
}

#[test]
fn a_list_that_is_empty_has_a_name_twice_or_one_inside_another_is_refused_naming_the_list() {
    for entries in [
        &[][..],
        &["a", "b", "a"][..],
        &["a", "a/b"][..],
        &["x/y", "x"][..],
    ] {
        let bad = remover("caches", entries);
        assert_eq!(
            refused_key(file_only(with_sweeps(vec![bad]))),
            "cleanup.sweeps[0].remove",
            "{entries:?}"
        );
    }
}

#[test]
fn a_marker_in_an_entry_is_refused_naming_the_list() {
    for marker in ["{workspace}", "{place}", "{volume}"] {
        let bad = remover("caches", &["fine", &format!("a/{marker}")]);
        let (key, reason) = refusal(file_only(with_sweeps(vec![bad])));
        assert_eq!(key, "cleanup.sweeps[0].remove", "{marker}");
        assert!(reason.contains(marker), "{reason}");
    }
}

#[test]
fn the_directory_of_a_sweep_that_removes_is_checked_as_a_program_s_is() {
    let mut relative = remover("caches", &["a"]);
    relative.frees = PathBuf::from("work");
    assert_eq!(
        refused_key(file_only(with_sweeps(vec![relative]))),
        "cleanup.sweeps[0].frees"
    );
    let mut typo = emptier("caches");
    typo.blocked_by = Some(vec![recipe("gradel")]);
    assert_eq!(
        refused_key(file_only(with_sweeps(vec![typo]))),
        "cleanup.sweeps[0].blocked_by"
    );
}

#[test]
fn the_directory_a_sweep_frees_space_on_is_written_the_way_a_keep_is() {
    let mut written = sweep("caches");
    written.frees = PathBuf::from("/work/");
    let sourced = file_only(with_sweeps(vec![written])).unwrap();
    assert_eq!(
        sourced.settings().ledger().free_sweeps()[0]
            .frees()
            .as_str(),
        "/work"
    );
}

#[test]
fn a_recipe_a_layer_adds_is_a_recipe_a_sweep_may_name() {
    let mut added = PartialSettings::default();
    added.recipes.insert(
        recipe("swift"),
        PartialRecipe {
            class: Some(lanectl_core::domain::ids::ResourceClass::builtin().unwrap()),
            ..PartialRecipe::default()
        },
    );
    let mut written = sweep("caches");
    written.blocked_by = Some(vec![recipe("swift")]);
    let sweeps = with_sweeps(vec![written]);
    assert!(layered(sweeps, PartialSettings::default(), added).is_ok());
}

// ── every refusal names the key of the field ───────────────────────────────

#[test]
fn a_program_that_is_not_an_absolute_path_is_refused_naming_its_key() {
    for program in [
        "free-caches",
        "bin/free-caches",
        "./free-caches",
        "../free-caches",
    ] {
        let mut bad = sweep("caches");
        bad.program = Some(PathBuf::from(program));
        let (key, reason) = refusal(file_only(with_sweeps(vec![sweep("first"), bad])));
        assert_eq!(key, "cleanup.sweeps[1].program", "{program}");
        assert!(reason.contains("absolute path"), "{reason}");
        assert!(reason.contains(program), "{reason}");
    }
}

#[test]
fn a_program_that_is_not_text_is_refused_naming_its_key() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let mut bad = sweep("caches");
    bad.program = Some(PathBuf::from(OsString::from_vec(
        b"/opt/tools/\xff".to_vec(),
    )));
    let (key, reason) = refusal(file_only(with_sweeps(vec![bad])));
    assert_eq!(key, "cleanup.sweeps[0].program");
    assert!(reason.contains("UTF-8"), "{reason}");
}

#[test]
fn a_marker_of_a_tool_in_the_arguments_is_refused_naming_the_arguments() {
    for marker in ["{workspace}", "{place}"] {
        let mut bad = sweep("caches");
        bad.args = vec!["--ok".to_owned(), format!("--dir={marker}")];
        let (key, reason) = refusal(file_only(with_sweeps(vec![bad])));
        assert_eq!(key, "cleanup.sweeps[0].args", "{marker}");
        assert!(reason.contains(marker), "{reason}");
    }
}

#[test]
fn a_directory_that_is_not_absolute_is_refused_naming_its_key() {
    for frees in ["work", "./work", "../work", ""] {
        let mut bad = sweep("caches");
        bad.frees = PathBuf::from(frees);
        assert_eq!(
            refused_key(file_only(with_sweeps(vec![bad]))),
            "cleanup.sweeps[0].frees",
            "{frees:?}"
        );
    }
}

#[test]
fn a_name_used_twice_is_refused_naming_the_second_entry() {
    assert_eq!(
        refused_key(file_only(with_sweeps(vec![
            sweep("caches"),
            sweep("other"),
            sweep("caches")
        ]))),
        "cleanup.sweeps[2].name"
    );
}

#[test]
fn a_recipe_that_does_not_exist_is_refused_naming_the_key_so_a_typo_cannot_unblock_the_sweep() {
    let mut typo = sweep("caches");
    typo.blocked_by = Some(vec![recipe("gradle"), recipe("gradel")]);
    let (key, reason) = refusal(file_only(with_sweeps(vec![sweep("first"), typo])));
    assert_eq!(key, "cleanup.sweeps[1].blocked_by");
    assert!(reason.contains("gradel"), "{reason}");
    assert!(reason.contains("no such recipe"), "{reason}");
}

#[test]
fn a_list_of_recipes_that_is_empty_is_refused_because_leaving_it_out_is_every_recipe() {
    let mut empty = sweep("caches");
    empty.blocked_by = Some(Vec::new());
    let (key, reason) = refusal(file_only(with_sweeps(vec![empty])));
    assert_eq!(key, "cleanup.sweeps[0].blocked_by");
    assert!(reason.contains("leave `blocked_by` out"), "{reason}");
}

#[test]
fn the_entry_that_is_wrong_is_the_one_named_when_an_earlier_one_is_fine() {
    let mut bad = sweep("caches");
    bad.frees = PathBuf::from("work");
    bad.args = vec!["{place}".to_owned()];
    // The fields are checked in the order of the entry: the program, then the
    // directory, then the recipes, then the arguments.
    assert_eq!(
        refused_key(file_only(with_sweeps(vec![sweep("a"), sweep("b"), bad]))),
        "cleanup.sweeps[2].frees"
    );
}

// ── from the user's settings layers only, as the other cleanup settings ────

#[test]
fn the_last_layer_that_writes_the_list_replaces_the_whole_list() {
    let file = with_sweeps(vec![sweep("one"), sweep("two")]);
    let args = with_sweeps(vec![sweep("three")]);
    let sourced = layered(file, PartialSettings::default(), args).unwrap();
    let names: Vec<_> = sourced
        .settings()
        .ledger()
        .free_sweeps()
        .iter()
        .map(|sweep| sweep.name().to_string())
        .collect();
    assert_eq!(names, ["three"]);
    assert_eq!(sourced.layer_of("cleanup.sweeps"), Some(Layer::Args));
}

// ── the budget of a sweep is the budget of a workspace's work ──────────────

fn budget_of(sourced: &SourcedSettings) -> Span {
    sourced.settings().cleanup().sweep_budget()
}

fn with_budget(budget: Option<u64>, hold: Option<u64>) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.cleanup.sweep_budget = budget.map(Span::from_secs);
    layer.cleanup.max_hold = hold.map(Span::from_secs);
    layer
}

fn with_grace(grace: u64) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.timing.signal_grace = Some(Span::from_secs(grace));
    layer
}

#[test]
fn the_budget_of_a_sweep_has_the_default_of_the_work_budget_and_is_shown_by_config() {
    let default = file_only(PartialSettings::default()).unwrap();
    assert_eq!(budget_of(&default), Span::from_secs(900));
    assert_eq!(
        budget_of(&default),
        default.settings().cleanup().work_budget()
    );
    assert_eq!(
        default.layer_of("cleanup.sweep_budget"),
        Some(Layer::Default)
    );

    let shorter_hold = file_only(with_budget(None, Some(100))).unwrap();
    assert_eq!(budget_of(&shorter_hold), Span::from_secs(50));

    let written = file_only(with_budget(Some(600), None)).unwrap();
    assert_eq!(budget_of(&written), Span::from_secs(600));
    assert_eq!(written.layer_of("cleanup.sweep_budget"), Some(Layer::File));
    assert_eq!(
        written.settings().cleanup().work_budget(),
        Span::from_secs(900),
        "the two budgets are written apart"
    );
}

#[test]
fn a_budget_that_is_zero_or_does_not_leave_room_for_the_grace_period_is_refused_naming_it() {
    for (budget, hold) in [
        (0, None),
        (1800, None),
        (2000, None),
        (100, Some(100)),
        (1790, None),
    ] {
        assert_eq!(
            refused_key(file_only(with_budget(Some(budget), hold))),
            "cleanup.sweep_budget",
            "{budget} {hold:?}"
        );
    }
    assert!(file_only(with_budget(Some(1789), None)).is_ok());
}

#[test]
fn the_refusal_names_the_three_keys_that_decide_it_as_the_one_of_the_work_budget_does() {
    let (key, reason) = refusal(file_only(with_budget(Some(1790), None)));
    assert_eq!(key, "cleanup.sweep_budget");
    for named in [
        "timing.signal_grace",
        "cleanup.max_hold",
        "cleanup.sweep_budget",
    ] {
        assert!(reason.contains(named), "{named}: {reason}");
    }
    assert!(
        reason.contains("1790s") && reason.contains("10s") && reason.contains("1800s"),
        "{reason}"
    );
    let (_, zero) = refusal(file_only(with_budget(Some(0), None)));
    assert!(zero.contains("longer than zero"), "{zero}");
}

#[test]
fn the_budget_is_judged_against_the_hold_and_the_grace_period_of_the_merged_layers() {
    assert!(
        layered(
            with_budget(Some(2000), None),
            with_budget(None, Some(4000)),
            PartialSettings::default()
        )
        .is_ok()
    );
    assert_eq!(
        refused_key(layered(
            with_budget(Some(1000), None),
            with_grace(900),
            PartialSettings::default()
        )),
        "cleanup.sweep_budget"
    );
    let sourced = file_only(with_grace(1000)).unwrap();
    assert_eq!(
        budget_of(&sourced),
        Span::from_secs(400),
        "an unwritten budget leaves room for a long grace period"
    );
}

#[test]
fn both_budgets_are_refused_by_the_one_check_so_each_names_its_own_key() {
    let mut both = PartialSettings::default();
    both.cleanup.work_budget = Some(Span::from_secs(1790));
    both.cleanup.sweep_budget = Some(Span::from_secs(1790));
    assert_eq!(refused_key(file_only(both)), "cleanup.work_budget");
    let mut only_the_sweep = PartialSettings::default();
    only_the_sweep.cleanup.work_budget = Some(Span::from_secs(100));
    only_the_sweep.cleanup.sweep_budget = Some(Span::from_secs(1790));
    assert_eq!(
        refused_key(file_only(only_the_sweep)),
        "cleanup.sweep_budget"
    );
}
