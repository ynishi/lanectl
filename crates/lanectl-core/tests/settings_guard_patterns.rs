//! The lists of process patterns of a recipe in the settings: how the layers
//! make one list (`heavy`, `light`, and what `heavy_add` and `light_add` add),
//! the `value_flags` of a recipe, the pattern's `lead` and `script`, what the
//! settings file may write, and what `config show` says of them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialRecipe, PartialSettings, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::guard::{
    InvalidPattern, InvalidValueFlag, ProcessPattern, check_value_flags,
};
use lanectl_core::domain::ids::RecipeName;
use lanectl_core::infra::{ConfigFile, Environment, Locations, read_layers};

fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// A pattern of one program and the words one of which is the first of its
/// arguments.
fn led(program: &str, lead: &[&str]) -> ProcessPattern {
    ProcessPattern::new(owned(&[program]), Vec::new(), Vec::new())
        .unwrap()
        .with_lead(owned(lead), Vec::new())
        .unwrap()
}

fn recipe(name: &str) -> RecipeName {
    RecipeName::new(name).unwrap()
}

/// A layer that writes this of the recipe `name`.
fn writing(name: &str, edit: impl FnOnce(&mut PartialRecipe)) -> PartialSettings {
    let mut written = PartialRecipe::default();
    edit(&mut written);
    let mut layer = PartialSettings::default();
    layer.recipes.insert(recipe(name), written);
    layer
}

fn layered(file: PartialSettings, env: PartialSettings, args: PartialSettings) -> SourcedSettings {
    Settings::layered(file, env, args).unwrap()
}

fn none() -> PartialSettings {
    PartialSettings::default()
}

fn heavy_of(sourced: &SourcedSettings, name: &str) -> Vec<ProcessPattern> {
    sourced
        .settings()
        .recipes()
        .get(&recipe(name))
        .unwrap()
        .heavy()
        .to_vec()
}

fn light_of(sourced: &SourcedSettings, name: &str) -> Vec<ProcessPattern> {
    sourced
        .settings()
        .recipes()
        .get(&recipe(name))
        .unwrap()
        .light()
        .to_vec()
}

fn builtin_heavy(name: &str) -> Vec<ProcessPattern> {
    heavy_of(&layered(none(), none(), none()), name)
}

#[test]
fn the_defaults_are_the_lists_of_the_built_in_recipes_and_cargo_has_a_light_list() {
    let sourced = layered(none(), none(), none());
    let cargo = sourced.settings().recipes().get(&recipe("cargo")).unwrap();

    assert_eq!(
        cargo.heavy(),
        [led(
            "cargo",
            &[
                "build", "b", "test", "t", "run", "r", "bench", "doc", "nextest", "install"
            ]
        )]
    );
    assert_eq!(cargo.light(), [led("cargo", &["check", "c", "clippy"])]);
    assert_eq!(
        cargo.value_flags(),
        owned(&["-C", "--config", "--color", "-Z"])
    );
    for key in [
        "recipes.cargo.heavy",
        "recipes.cargo.light",
        "recipes.cargo.value_flags",
        "recipes.gradle.light",
        "recipes.node.value_flags",
    ] {
        assert_eq!(sourced.layer_of(key), Some(Layer::Default), "{key}");
    }
    assert!(light_of(&sourced, "gradle").is_empty());
    assert_eq!(
        sourced
            .settings()
            .recipes()
            .get(&recipe("node"))
            .unwrap()
            .value_flags(),
        Vec::<String>::new(),
        "only Cargo has options listed by default"
    );
    assert_eq!(
        heavy_of(&sourced, "node").len(),
        1,
        "node's list is its own"
    );
}

#[test]
fn a_script_run_by_node_is_named_by_the_settings_and_by_nothing_else() {
    let script = ProcessPattern::new(owned(&["node"]), Vec::new(), Vec::new())
        .unwrap()
        .with_lead(Vec::new(), owned(&["vitest.mjs"]))
        .unwrap();
    let file = writing("node", |r| {
        r.heavy_add = Some(vec![script.clone()]);
        r.value_flags = Some(owned(&["--require"]));
    });

    let sourced = layered(file, none(), none());

    let node = sourced.settings().recipes().get(&recipe("node")).unwrap();
    let args = owned(&["--require", "y", "/x/vitest.mjs"]);
    let fits = |p: &ProcessPattern| p.matches_with("node", &args, node.value_flags());
    assert!(node.heavy().iter().any(fits));
    let default_node = layered(none(), none(), none());
    let default_node = default_node
        .settings()
        .recipes()
        .get(&recipe("node"))
        .unwrap();
    assert!(!default_node.heavy().iter().any(|p| p.matches_with(
        "node",
        &args,
        default_node.value_flags()
    )));
}

#[test]
fn a_layer_that_writes_the_list_replaces_it_and_then_adds_what_it_adds() {
    let file = writing("cargo", |r| {
        r.heavy = Some(vec![led("cargo", &["build"])]);
        r.heavy_add = Some(vec![led("just", &["build"])]);
        r.light = Some(vec![led("cargo", &["check"])]);
        r.light_add = Some(vec![led("just", &["check"])]);
    });

    let sourced = layered(file, none(), none());

    assert_eq!(
        heavy_of(&sourced, "cargo"),
        [led("cargo", &["build"]), led("just", &["build"])]
    );
    assert_eq!(
        light_of(&sourced, "cargo"),
        [led("cargo", &["check"]), led("just", &["check"])]
    );
    assert_eq!(sourced.layer_of("recipes.cargo.heavy"), Some(Layer::File));
    assert_eq!(sourced.layer_of("recipes.cargo.light"), Some(Layer::File));
}

#[test]
fn an_add_alone_goes_after_the_list_of_the_layers_below_it_and_the_built_in_list_stays() {
    let env = writing("cargo", |r| {
        r.heavy_add = Some(vec![led("just", &["build"])]);
        r.light_add = Some(vec![led("just", &["check"])]);
    });

    let sourced = layered(none(), env, none());

    let mut expected = builtin_heavy("cargo");
    expected.push(led("just", &["build"]));
    assert_eq!(heavy_of(&sourced, "cargo"), expected);
    let mut expected = light_of(&layered(none(), none(), none()), "cargo");
    expected.push(led("just", &["check"]));
    assert_eq!(light_of(&sourced, "cargo"), expected);
    assert_eq!(sourced.layer_of("recipes.cargo.heavy"), Some(Layer::Env));
}

#[test]
fn the_adds_of_every_layer_pile_up_until_a_later_layer_writes_the_list() {
    let file = writing("cargo", |r| r.heavy_add = Some(vec![led("one", &["x"])]));
    let env = writing("cargo", |r| r.heavy_add = Some(vec![led("two", &["x"])]));
    let args = writing("cargo", |r| r.heavy_add = Some(vec![led("three", &["x"])]));

    let piled = layered(file.clone(), env.clone(), args);

    let mut expected = builtin_heavy("cargo");
    expected.extend([led("one", &["x"]), led("two", &["x"]), led("three", &["x"])]);
    assert_eq!(heavy_of(&piled, "cargo"), expected);
    assert_eq!(piled.layer_of("recipes.cargo.heavy"), Some(Layer::Args));

    // A later layer that writes the list drops what the earlier layers added.
    let rewritten = layered(
        file,
        writing("cargo", |r| {
            r.heavy = Some(vec![led("cargo", &["build"])]);
            r.heavy_add = Some(vec![led("two", &["x"])]);
        }),
        none(),
    );
    assert_eq!(
        heavy_of(&rewritten, "cargo"),
        [led("cargo", &["build"]), led("two", &["x"])],
        "the added one of the file layer is gone, the one the same layer adds stays"
    );
    assert_eq!(rewritten.layer_of("recipes.cargo.heavy"), Some(Layer::Env));
}

#[test]
fn a_layer_that_writes_the_list_empty_turns_it_off_and_the_adds_above_it_still_count() {
    let file = writing("cargo", |r| r.light = Some(Vec::new()));
    let env = writing("cargo", |r| {
        r.light_add = Some(vec![led("just", &["check"])])
    });

    let off = layered(file.clone(), none(), none());
    let back = layered(file, env, none());

    assert!(light_of(&off, "cargo").is_empty());
    assert_eq!(light_of(&back, "cargo"), [led("just", &["check"])]);
}

#[test]
fn a_recipe_of_the_users_own_can_be_made_of_adds_only() {
    let file = writing("bazel", |r| {
        r.class = Some("build".try_into().unwrap());
        r.heavy_add = Some(vec![led("bazel", &["build", "test"])]);
    });

    let sourced = layered(file, none(), none());

    assert_eq!(
        heavy_of(&sourced, "bazel"),
        [led("bazel", &["build", "test"])]
    );
    assert!(light_of(&sourced, "bazel").is_empty());
}

#[test]
fn the_value_flags_of_the_last_layer_that_writes_them_are_the_list_and_nothing_adds_to_it() {
    let file = writing("cargo", |r| r.value_flags = Some(owned(&["-x"])));
    let env = writing("cargo", |r| r.value_flags = Some(owned(&["-y", "-z"])));

    let from_file = layered(file.clone(), none(), none());
    let from_env = layered(file, env, none());

    let flags = |sourced: &SourcedSettings| {
        sourced
            .settings()
            .recipes()
            .get(&recipe("cargo"))
            .unwrap()
            .value_flags()
            .to_vec()
    };
    assert_eq!(
        flags(&from_file),
        owned(&["-x"]),
        "not added to the built-in list"
    );
    assert_eq!(flags(&from_env), owned(&["-y", "-z"]));
    assert_eq!(
        from_file.layer_of("recipes.cargo.value_flags"),
        Some(Layer::File)
    );
    assert_eq!(
        from_env.layer_of("recipes.cargo.value_flags"),
        Some(Layer::Env)
    );
}

#[test]
fn the_value_flags_of_a_recipe_are_the_list_every_pattern_is_matched_with() {
    let file = writing("cargo", |r| {
        r.value_flags = Some(owned(&["-x"]));
        r.heavy_add = Some(vec![led("just", &["build"])]);
    });

    let sourced = layered(file, none(), none());

    let cargo = sourced.settings().recipes().get(&recipe("cargo")).unwrap();
    let args = owned(&["-x", "value", "build"]);
    let flags = cargo.value_flags();
    assert!(
        cargo
            .heavy()
            .iter()
            .any(|p| p.matches_with("cargo", &args, flags))
    );
    assert!(
        cargo
            .heavy()
            .iter()
            .any(|p| p.matches_with("just", &args, flags)),
        "an added pattern is matched with the list too"
    );
    let builtin_flag = owned(&["--color", "always", "build"]);
    assert!(
        !cargo
            .heavy()
            .iter()
            .any(|p| p.matches_with("cargo", &builtin_flag, flags)),
        "the list the file wrote replaced the built-in one"
    );
}

#[test]
fn config_show_says_each_list_and_the_layer_that_made_it() {
    let file = writing("cargo", |r| {
        r.heavy_add = Some(vec![led("just", &["build"])]);
        r.value_flags = Some(owned(&["-x"]));
    });
    let env = writing("cargo", |r| r.light = Some(vec![led("cargo", &["check"])]));
    let sourced = layered(file, env, none());

    let shown = config_show(&sourced, true);

    let line = |key: &str| shown.iter().find(|line| line.key == key).unwrap();
    let heavy = line("recipes.cargo.heavy");
    assert_eq!(heavy.layer, Some(Layer::File));
    assert_eq!(
        heavy.value,
        ConfigValue::Processes(heavy_of(&sourced, "cargo"))
    );
    let light = line("recipes.cargo.light");
    assert_eq!(light.layer, Some(Layer::Env));
    assert_eq!(
        light.value,
        ConfigValue::Processes(vec![led("cargo", &["check"])])
    );
    let flags = line("recipes.cargo.value_flags");
    assert_eq!(flags.layer, Some(Layer::File));
    assert_eq!(flags.value, ConfigValue::Patterns(owned(&["-x"])));
    let node = line("recipes.node.light");
    assert_eq!(node.layer, Some(Layer::Default));
    assert_eq!(node.value, ConfigValue::Processes(Vec::new()));
    assert!(
        shown.iter().all(|line| !line.key.ends_with("_add")),
        "an add is not a setting of its own: it is part of the list"
    );
}

// ── the settings file ──────────────────────────────────────────────────────

async fn read_file(text: &str) -> Result<PartialSettings, String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    tokio::fs::write(&path, text).await.unwrap();
    let locations = Locations {
        config_file: ConfigFile {
            path,
            required: true,
        },
        state_dir: dir.path().join("state"),
    };
    read_layers(&Environment::default(), &locations)
        .await
        .map(|layers| layers.file)
        .map_err(|error| {
            let mut text = error.to_string();
            let mut source = std::error::Error::source(&error);
            while let Some(cause) = source {
                text.push_str(&format!(": {cause}"));
                source = cause.source();
            }
            text
        })
}

#[tokio::test]
async fn the_file_writes_light_the_adds_the_value_flags_and_the_lead_and_script_of_a_pattern() {
    let text = r#"
[recipes.cargo]
heavy = [{ program = ["cargo"], lead = ["build"] }]
light = [{ program = ["cargo"], lead = ["check"] }]
heavy_add = [{ program = ["node"], any_arg = ["test"], script = ["npm", "npm-cli.js"] }]
light_add = [{ program = ["just"], any_arg = ["check"] }]
value_flags = ["-C", "--color"]
"#;

    let layer = read_file(text).await.unwrap();

    let cargo = &layer.recipes[&recipe("cargo")];
    assert_eq!(cargo.heavy, Some(vec![led("cargo", &["build"])]));
    assert_eq!(cargo.light, Some(vec![led("cargo", &["check"])]));
    let script = ProcessPattern::new(owned(&["node"]), owned(&["test"]), Vec::new())
        .unwrap()
        .with_lead(Vec::new(), owned(&["npm", "npm-cli.js"]))
        .unwrap();
    assert_eq!(cargo.heavy_add, Some(vec![script.clone()]));
    assert_eq!(
        cargo.heavy_add.as_ref().unwrap()[0].script(),
        script.script()
    );
    assert_eq!(
        cargo.light_add,
        Some(vec![
            ProcessPattern::new(owned(&["just"]), owned(&["check"]), Vec::new()).unwrap()
        ])
    );
    assert_eq!(cargo.value_flags, Some(owned(&["-C", "--color"])));
}

#[tokio::test]
async fn what_the_file_does_not_write_is_not_in_its_layer() {
    let layer = read_file("[recipes.cargo]\nclass = \"build\"\n")
        .await
        .unwrap();

    let cargo = &layer.recipes[&recipe("cargo")];
    assert_eq!(cargo.light, None);
    assert_eq!(cargo.heavy_add, None);
    assert_eq!(cargo.light_add, None);
    assert_eq!(cargo.value_flags, None);
}

#[tokio::test]
async fn an_empty_name_in_a_lead_or_a_script_or_an_add_is_refused_naming_the_key() {
    for (text, key) in [
        (
            "[recipes.cargo]\nheavy = [{ program = [\"cargo\"], lead = [\"\"] }]\n",
            "recipes.cargo.heavy[0]",
        ),
        (
            "[recipes.cargo]\nlight = [{ program = [\"cargo\"], script = [\"\"] }]\n",
            "recipes.cargo.light[0]",
        ),
        (
            "[recipes.cargo]\nheavy_add = [{ program = [\"cargo\"], lead = [\"b\"] }, { program = [] }]\n",
            "recipes.cargo.heavy_add[1]",
        ),
        (
            "[recipes.cargo]\nlight_add = [{ program = [\"\"] }]\n",
            "recipes.cargo.light_add[0]",
        ),
    ] {
        let refused = read_file(text).await.unwrap_err();
        assert!(refused.contains(key), "{key}: {refused}");
    }
}

#[tokio::test]
async fn a_key_that_is_not_one_of_the_recipe_keys_is_still_refused() {
    let refused = read_file("[recipes.cargo]\nvalue_flag = [\"-C\"]\n")
        .await
        .unwrap_err();

    assert!(refused.contains("value_flag"), "{refused}");
}

#[tokio::test]
async fn a_lead_word_that_starts_with_a_dash_or_a_plus_is_refused_because_it_could_never_match() {
    for (word, key) in [
        ("--release", "recipes.cargo.heavy[1]"),
        ("-p", "recipes.cargo.heavy[1]"),
        ("+nightly", "recipes.cargo.heavy[1]"),
    ] {
        let text = format!(
            "[recipes.cargo]\nheavy = [{{ program = [\"cargo\"], lead = [\"build\"] }}, {{ program = [\"cargo\"], lead = [\"{word}\"] }}]\n"
        );

        let refused = read_file(&text).await.unwrap_err();

        assert!(refused.contains(key), "{word}: {refused}");
        assert!(refused.contains(word), "{word}: {refused}");
    }
    let refused =
        read_file("[recipes.cargo]\nlight_add = [{ program = [\"cargo\"], lead = [\"-x\"] }]\n")
            .await
            .unwrap_err();
    assert!(refused.contains("recipes.cargo.light_add[0]"), "{refused}");
    assert_eq!(
        ProcessPattern::new(owned(&["cargo"]), Vec::new(), Vec::new())
            .unwrap()
            .with_lead(owned(&["+x"]), Vec::new()),
        Err(InvalidPattern::LeadIsAnOption {
            word: "+x".to_owned()
        })
    );
}

#[test]
fn a_value_flag_that_does_not_start_with_a_dash_is_refused_naming_the_key() {
    for layer in ["file", "env", "args"] {
        let written = writing("cargo", |r| r.value_flags = Some(owned(&["-C", "build"])));
        let (file, env, args) = match layer {
            "file" => (written, none(), none()),
            "env" => (none(), written, none()),
            _ => (none(), none(), written),
        };

        let refused = Settings::layered(file, env, args).unwrap_err();

        match refused {
            SettingsError::Invalid { key, reason } => {
                assert_eq!(key, "recipes.cargo.value_flags", "{layer}");
                assert!(reason.contains("\"build\""), "{layer}: {reason}");
            }
            other => panic!("not an invalid value: {other:?}"),
        }
    }
    assert_eq!(
        check_value_flags(&owned(&["-C", "x"])),
        Err(InvalidValueFlag {
            word: "x".to_owned()
        })
    );
    assert_eq!(check_value_flags(&owned(&["-C", "--color"])), Ok(()));
    assert_eq!(check_value_flags(&[]), Ok(()), "an empty list is allowed");
}

#[test]
fn an_error_of_the_layers_is_still_about_the_class_of_a_new_recipe() {
    let layer = writing("bazel", |r| {
        r.heavy_add = Some(vec![led("bazel", &["build"])])
    });

    let refused = Settings::layered(layer, none(), none()).unwrap_err();

    match refused {
        SettingsError::Invalid { key, .. } => assert_eq!(key, "recipes.bazel.class"),
        other => panic!("not an invalid value: {other:?}"),
    }
}
