//! Settings files in a temporary directory, and environments made by hand.

use std::path::{Path, PathBuf};

use super::*;
use crate::app::Settings;
use crate::app::settings::key::{RemovedKey, RemovedRecipeKey};
use crate::app::settings::{Layer, PartialLane, PartialRecipe, PartialTiming, SettingsError};
use crate::domain::ids::{EnvName, LaneName, RecipeName, ResourceClass};
use crate::domain::job::Priority;
use crate::domain::lane::LaneKind;
use crate::domain::space::ResourceName;
use crate::domain::time::Span;

const FULL: &str = r#"
[defaults]
class = "test"
priority = -5

[timing]
heartbeat_interval = 3
heartbeat_within = 18
poll_interval = 0.25
waiter_stale_after = 30
wait_timeout = 600
signal_grace = 4

[lanes.local]
kind = "local"
capacity = { build = 2, test = 4 }

[lanes.remote]
kind = "ssh"

[recipes.cargo]
detect = ["Cargo.toml"]
class = "build"
env = { CARGO_BUILD_JOBS = "4" }

[recipes.bazel]
detect = ["WORKSPACE", "*.bzl"]
"#;

fn env_of(pairs: &[(&str, &str)]) -> Environment {
    Environment::from_pairs(pairs.iter().map(|(name, value)| (*name, *value)))
}

fn file_at(path: &Path, required: bool) -> Locations {
    Locations {
        config_file: ConfigFile {
            path: path.to_path_buf(),
            required,
        },
        state_dir: path.with_file_name("state"),
    }
}

/// A settings file that may be missing and is: the env layer alone.
fn no_file(dir: &tempfile::TempDir) -> Locations {
    file_at(&dir.path().join("none.toml"), false)
}

async fn read_text(text: &str) -> (tempfile::TempDir, Result<Layers, ConfigReadError>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    tokio::fs::write(&path, text).await.unwrap();
    let layers = read_layers(&Environment::default(), &file_at(&path, false)).await;
    (dir, layers)
}

fn expected_full() -> PartialSettings {
    let class = |name: &str| ResourceClass::new(name).unwrap();
    let mut layer = PartialSettings {
        default_class: Some(class("test")),
        default_priority: Some(Priority::new(-5)),
        timing: PartialTiming {
            heartbeat_interval: Some(Span::from_secs(3)),
            heartbeat_within: Some(Span::from_secs(18)),
            poll_interval: Some(Span::from_micros(250_000)),
            waiter_stale_after: Some(Span::from_secs(30)),
            wait_timeout: Some(Span::from_secs(600)),
            signal_grace: Some(Span::from_secs(4)),
            daemon_tick: None,
            guard_tick: None,
            probe_timeout: None,
            wait_notice_every: None,
            burst_settle: None,
        },
        ..PartialSettings::default()
    };
    let local = PartialLane {
        kind: Some(LaneKind::Local),
        capacities: [(class("build"), 2), (class("test"), 4)].into(),
        bursts: [].into(),
    };
    let remote = PartialLane {
        kind: Some(LaneKind::Ssh),
        capacities: [].into(),
        bursts: [].into(),
    };
    layer.lanes = [
        (LaneName::new("local").unwrap(), local),
        (LaneName::new("remote").unwrap(), remote),
    ]
    .into();
    let cargo = PartialRecipe {
        detect: Some(vec!["Cargo.toml".into()]),
        class: Some(class("build")),
        env: [(EnvName::new("CARGO_BUILD_JOBS").unwrap(), "4".to_owned())].into(),
        heavy: None,
        light: None,
        heavy_add: None,
        light_add: None,
        value_flags: None,
        daemons: None,
    };
    let bazel = PartialRecipe {
        detect: Some(vec!["WORKSPACE".into(), "*.bzl".into()]),
        class: None,
        env: [].into(),
        heavy: None,
        light: None,
        heavy_add: None,
        light_add: None,
        value_flags: None,
        daemons: None,
    };
    layer.recipes = [
        (RecipeName::new("cargo").unwrap(), cargo),
        (RecipeName::new("bazel").unwrap(), bazel),
    ]
    .into();
    layer
}

#[tokio::test]
async fn max_hold_is_seconds_or_none_for_each_class_it_names() {
    use crate::app::settings::Settings;
    use crate::domain::queue::HoldLimit;
    let class = |name: &str| ResourceClass::new(name).unwrap();
    let (_dir, layers) =
        read_text("[max_hold]\nbuild = 120\nrust = \"none\"\ngpu = 7200.5\n").await;
    let file = layers.unwrap().file;
    assert_eq!(
        file.max_hold,
        [
            (class("build"), HoldLimit::Within(Span::from_secs(120))),
            (class("rust"), HoldLimit::Unlimited),
            (
                class("gpu"),
                HoldLimit::Within(Span::from_micros(7_200_500_000))
            ),
        ]
        .into()
    );

    let settings =
        Settings::layered(file, PartialSettings::default(), PartialSettings::default()).unwrap();
    assert_eq!(
        settings.max_hold(&class("build")),
        HoldLimit::Within(Span::from_secs(120))
    );
    assert_eq!(settings.max_hold(&class("rust")), HoldLimit::Unlimited);
    assert_eq!(settings.max_hold(&class("server")), HoldLimit::Unlimited);
    assert_eq!(
        settings.max_hold(&class("other")),
        HoldLimit::Unlimited,
        "a class no layer names has no limit"
    );
    let defaults = Settings::layered(
        PartialSettings::default(),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap();
    for name in ["build", "rust"] {
        assert_eq!(
            defaults.max_hold(&class(name)),
            HoldLimit::Within(Span::from_secs(3600)),
            "{name}"
        );
    }

    for text in ["[max_hold]\nbuild = \"soon\"\n", "[max_hold]\nbuild = -1\n"] {
        let (_dir, layers) = read_text(text).await;
        let error = layers.unwrap_err().to_string();
        assert!(!error.is_empty(), "{text:?}");
    }
    let (_dir, layers) = read_text("[max_hold]\nbuild = 0\n").await;
    let zero = Settings::layered(
        layers.unwrap().file,
        PartialSettings::default(),
        PartialSettings::default(),
    );
    assert!(zero.is_err(), "a zero limit is refused");
}

#[tokio::test]
async fn every_table_of_the_file_is_read_into_the_file_layer() {
    let (_dir, layers) = read_text(FULL).await;
    let layers = layers.unwrap();
    assert_eq!(layers.file, expected_full());
    assert_eq!(layers.env, PartialSettings::default());
}

#[tokio::test]
async fn a_missing_file_is_an_empty_layer_unless_it_was_named() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("none.toml");
    let env = Environment::default();
    let layers = read_layers(&env, &file_at(&missing, false)).await.unwrap();
    assert_eq!(layers, Layers::default());
    let named = read_layers(&env, &file_at(&missing, true)).await;
    assert!(
        matches!(&named, Err(ConfigReadError::Read { path, .. }) if *path == missing),
        "{named:?}"
    );
}

#[tokio::test]
async fn broken_toml_and_wrong_shapes_are_parse_errors_naming_the_file() {
    let cases = [
        "[defaults\nclass = 1",
        "[defaults]\ncolour = \"red\"",
        "[lanes.local]\nkind = \"cloud\"",
        "[lanes.local]\ncapacity = { build = -1 }",
        "[timing]\npoll_interval = -2",
        "[timing]\nheartbeat_within = 10000000000000",
        "[defaults]\npriority = 300",
        "[recipes.cargo]\nclass = \"has space\"",
    ];
    for text in cases {
        let (dir, layers) = read_text(text).await;
        let path = dir.path().join("config.toml");
        let error = layers.unwrap_err();
        assert!(
            matches!(&error, ConfigReadError::Parse { origin: ConfigOrigin::File(p), .. } if *p == path),
            "{text:?}: {error:?}"
        );
    }
}

#[tokio::test]
async fn out_of_range_values_are_left_for_the_layering_to_refuse() {
    let (_dir, layers) =
        read_text("[timing]\npoll_interval = 0\n[lanes.local]\ncapacity = { build = 0 }").await;
    let layers = layers.unwrap();
    assert_eq!(layers.file.timing.poll_interval, Some(Span::from_micros(0)));
    let local = LaneName::new("local").unwrap();
    let build = ResourceClass::new("build").unwrap();
    assert_eq!(layers.file.lanes[&local].capacities[&build], 0);
}

#[tokio::test]
async fn a_burst_is_read_next_to_the_capacity_and_burst_settle_under_timing() {
    let (_dir, layers) = read_text(
        "[timing]\nburst_settle = 90\n\
         [lanes.local]\ncapacity = { build = 2 }\nburst = { build = 3 }",
    )
    .await;
    let layers = layers.unwrap();
    assert_eq!(layers.file.timing.burst_settle, Some(Span::from_secs(90)));
    let local = LaneName::new("local").unwrap();
    let build = ResourceClass::new("build").unwrap();
    assert_eq!(layers.file.lanes[&local].capacities[&build], 2);
    assert_eq!(layers.file.lanes[&local].bursts[&build], 3);

    // A burst below its capacity is still read; the layering refuses it.
    let (_dir, below) =
        read_text("[lanes.local]\ncapacity = { build = 2 }\nburst = { build = 1 }").await;
    assert_eq!(below.unwrap().file.lanes[&local].bursts[&build], 1);
    let (_dir, negative) = read_text("[lanes.local]\nburst = { build = -1 }").await;
    assert!(negative.is_err(), "{negative:?}");

    let env = env_of(&[("LANECTL_TIMING_BURST_SETTLE", "120")]);
    let dir = tempfile::tempdir().unwrap();
    let layers = read_layers(&env, &no_file(&dir)).await.unwrap();
    assert_eq!(layers.env.timing.burst_settle, Some(Span::from_secs(120)));
}

#[tokio::test]
async fn lanectl_variables_make_the_env_layer() {
    let env = env_of(&[
        ("LANECTL_DEFAULTS_CLASS", "server"),
        ("LANECTL_DEFAULTS_PRIORITY", "7"),
        ("LANECTL_TIMING_POLL_INTERVAL", "0.5"),
        ("LANECTL_TIMING_WAIT_TIMEOUT", "2"),
        ("LANECTL_TIMING_SIGNAL_GRACE", ""),
        ("LANECTL_SOMETHING_ELSE", "ignored"),
        ("PATH", "/bin"),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let layers = read_layers(&env, &no_file(&dir)).await.unwrap();
    let expected = PartialSettings {
        default_class: Some(ResourceClass::new("server").unwrap()),
        default_priority: Some(Priority::new(7)),
        timing: PartialTiming {
            poll_interval: Some(Span::from_micros(500_000)),
            wait_timeout: Some(Span::from_secs(2)),
            ..PartialTiming::default()
        },
        ..PartialSettings::default()
    };
    assert_eq!(layers.env, expected);
    assert_eq!(layers.file, PartialSettings::default());
}

#[tokio::test]
async fn a_variable_of_the_wrong_shape_is_a_parse_error_naming_it() {
    let cases = [
        ("LANECTL_DEFAULTS_PRIORITY", "high"),
        ("LANECTL_DEFAULTS_CLASS", "two words"),
        ("LANECTL_TIMING_WAIT_TIMEOUT", "-1"),
        ("LANECTL_TIMING_WAIT_TIMEOUT", "1e3"),
        ("LANECTL_TIMING_WAIT_TIMEOUT", "inf"),
    ];
    let dir = tempfile::tempdir().unwrap();
    for (name, value) in cases {
        let result = read_layers(&env_of(&[(name, value)]), &no_file(&dir)).await;
        let error = result.unwrap_err();
        assert!(
            matches!(&error, ConfigReadError::Parse { origin: ConfigOrigin::Env(n), .. } if n == name),
            "{name}={value}: {error:?}"
        );
    }
}

fn config_of(pairs: &[(&str, &str)]) -> ConfigFile {
    let mut with_state = pairs.to_vec();
    with_state.push(("LANECTL_STATE_DIR", "/state"));
    Locations::resolve(&env_of(&with_state))
        .unwrap()
        .config_file
}

fn state_of(pairs: &[(&str, &str)]) -> PathBuf {
    let mut with_config = pairs.to_vec();
    with_config.push(("LANECTL_CONFIG", "/config.toml"));
    Locations::resolve(&env_of(&with_config)).unwrap().state_dir
}

fn optional(path: &str) -> ConfigFile {
    ConfigFile {
        path: path.into(),
        required: false,
    }
}

#[test]
fn the_settings_file_is_found_by_env_then_xdg_then_home() {
    let named = config_of(&[
        ("LANECTL_CONFIG", "/mine.toml"),
        ("XDG_CONFIG_HOME", "/xdg"),
        ("HOME", "/test-home"),
    ]);
    let required = ConfigFile {
        path: "/mine.toml".into(),
        required: true,
    };
    assert_eq!(named, required);
    let xdg = config_of(&[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/test-home")]);
    assert_eq!(xdg, optional("/xdg/lanectl/config.toml"));
    let home = optional("/test-home/.config/lanectl/config.toml");
    let relative_xdg = [
        ("XDG_CONFIG_HOME", "relative"),
        ("LANECTL_CONFIG", ""),
        ("HOME", "/test-home"),
    ];
    assert_eq!(config_of(&relative_xdg), home);
    assert_eq!(config_of(&[("HOME", "/test-home")]), home);
}

#[test]
fn the_state_directory_is_found_by_env_then_xdg_then_home() {
    let named = [
        ("LANECTL_STATE_DIR", "/var/lanectl"),
        ("XDG_STATE_HOME", "/xdg-state"),
        ("HOME", "/test-home"),
    ];
    assert_eq!(state_of(&named), PathBuf::from("/var/lanectl"));
    let xdg = [("XDG_STATE_HOME", "/xdg-state"), ("HOME", "/test-home")];
    assert_eq!(state_of(&xdg), PathBuf::from("/xdg-state/lanectl"));
    let relative_xdg = [("XDG_STATE_HOME", "state"), ("HOME", "/test-home")];
    let home = PathBuf::from("/test-home/.local/state/lanectl");
    assert_eq!(state_of(&relative_xdg), home);
    assert_eq!(state_of(&[("HOME", "/test-home")]), home);
}

#[test]
fn without_home_a_place_nothing_names_is_an_error_listing_the_variables() {
    let only_state = env_of(&[("LANECTL_STATE_DIR", "/state"), ("HOME", "relative")]);
    assert_eq!(
        Locations::resolve(&only_state),
        Err(LocationError {
            what: "settings file",
            looked_at: ["LANECTL_CONFIG", "XDG_CONFIG_HOME", "HOME"],
        })
    );
    let only_config = env_of(&[("LANECTL_CONFIG", "/config.toml")]);
    let error = Locations::resolve(&only_config).unwrap_err();
    assert_eq!(error.what, "state directory");
    assert_eq!(
        error.looked_at,
        ["LANECTL_STATE_DIR", "XDG_STATE_HOME", "HOME"]
    );
    assert!(
        error
            .to_string()
            .contains("LANECTL_STATE_DIR, XDG_STATE_HOME, HOME")
    );
}

#[test]
fn the_settings_part_of_an_environment_is_the_variables_that_start_with_lanectl_and_no_other() {
    let env = env_of(&[
        ("LANECTL_GUARD_MODE", "enforce"),
        ("LANECTL_STATE_DIR", "/abs/path/state"),
        ("LANECTL_SOMETHING_ELSE", "not a setting"),
        ("LANECTL", "no underscore"),
        ("lanectl_guard_mode", "lower case"),
        ("MY_LANECTL_GUARD_MODE", "not at the start"),
        ("PATH", "/bin"),
        ("HOME", "/abs/path/home"),
    ]);
    assert_eq!(
        env.settings_part(),
        [
            ("LANECTL_GUARD_MODE".to_owned(), "enforce".to_owned()),
            (
                "LANECTL_SOMETHING_ELSE".to_owned(),
                "not a setting".to_owned()
            ),
            ("LANECTL_STATE_DIR".to_owned(), "/abs/path/state".to_owned()),
        ]
    );
}

#[test]
fn a_variable_that_is_not_text_is_left_out_of_the_settings_part() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;
    let env = Environment::from_pairs([
        (
            OsString::from("LANECTL_STATE_DIR"),
            OsString::from_vec(vec![b'/', 0xff]),
        ),
        (OsString::from("LANECTL_GUARD_MODE"), OsString::from("off")),
    ]);
    assert_eq!(
        env.settings_part(),
        [("LANECTL_GUARD_MODE".to_owned(), "off".to_owned())]
    );
}

#[cfg(lanectl_platform = "macos")]
#[test]
fn the_places_to_keep_out_of_are_below_the_home_the_environment_names() {
    use crate::domain::protected::{HomeDir, Protection};
    let home = env_of(&[("HOME", "/home/me")]).protection();
    assert_eq!(home, Protection::InHome(HomeDir::new("/home/me").unwrap()));
    for pairs in [
        &[][..],
        &[("HOME", "")][..],
        &[("HOME", "relative/home")][..],
    ] {
        let unknown = env_of(pairs).protection();
        assert_eq!(unknown, Protection::HomeUnknown, "{pairs:?}");
    }
}

#[cfg(lanectl_platform = "linux")]
#[test]
fn there_are_no_places_to_keep_out_of_on_this_platform() {
    use crate::domain::protected::Protection;
    for pairs in [&[][..], &[("HOME", "/home/me")][..]] {
        assert_eq!(env_of(pairs).protection(), Protection::NoPlaces);
    }
}

#[tokio::test]
async fn the_layers_built_from_a_recorded_input_are_the_layers_read_from_the_file_and_the_environment()
 {
    let env = env_of(&[
        ("LANECTL_DEFAULTS_CLASS", "server"),
        ("LANECTL_TIMING_POLL_INTERVAL", "0.5"),
        ("LANECTL_SOMETHING_ELSE", "ignored"),
        ("PATH", "/bin"),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    tokio::fs::write(&path, FULL).await.unwrap();
    let locations = file_at(&path, false);

    let read = read_layers(&env, &locations).await.unwrap();
    let input = read_input(&env, &locations).await.unwrap();
    let rebuilt = layers_from_input(&input).unwrap();

    assert_eq!(rebuilt, read);
    assert_eq!(input.file.as_ref().unwrap().text, FULL, "byte for byte");
    assert_eq!(
        input.file.as_ref().unwrap().shown,
        path.display().to_string()
    );
}

#[tokio::test]
async fn an_input_without_a_file_builds_the_layers_of_the_environment_alone() {
    let env = env_of(&[("LANECTL_DEFAULTS_PRIORITY", "7")]);
    let dir = tempfile::tempdir().unwrap();
    let locations = no_file(&dir);
    let input = read_input(&env, &locations).await.unwrap();
    assert_eq!(input.file, None);
    assert_eq!(
        layers_from_input(&input).unwrap(),
        read_layers(&env, &locations).await.unwrap()
    );
}

#[tokio::test]
async fn a_recorded_input_that_cannot_be_parsed_is_the_same_error_as_reading_it_would_be() {
    let text = "[timing]\npoll_interval = \"soon\"\n";
    let (dir, read) = read_text(text).await;
    let read = read.unwrap_err();
    let input = RunInput {
        file: Some(FileInput {
            shown: dir.path().join("config.toml").display().to_string(),
            text: text.to_owned(),
        }),
        env: Vec::new(),
    };
    let rebuilt = layers_from_input(&input).unwrap_err();
    assert!(
        matches!(rebuilt, ConfigReadError::Parse { .. }),
        "{rebuilt:?}"
    );
    assert_eq!(rebuilt.to_string(), read.to_string());
    let input = RunInput {
        file: None,
        env: vec![("LANECTL_DEFAULTS_PRIORITY".to_owned(), "high".to_owned())],
    };
    assert!(matches!(
        layers_from_input(&input).unwrap_err(),
        ConfigReadError::Parse {
            origin: ConfigOrigin::Env(_),
            ..
        }
    ));
}

#[tokio::test]
async fn reading_a_recorded_input_warns_of_nothing_and_reads_no_file() {
    // The path names a file that is not there: the text in the input is what
    // is read, whatever is at the path now.
    let input = RunInput {
        file: Some(FileInput {
            shown: "/abs/path/none/config.toml".to_owned(),
            text: "[defaults]\nclass = \"test\"\n".to_owned(),
        }),
        env: vec![("LANECTL_UNKNOWN_THING".to_owned(), "x".to_owned())],
    };
    let layers = layers_from_input(&input).unwrap();
    assert_eq!(
        layers.file.default_class,
        Some(ResourceClass::new("test").unwrap())
    );
    assert_eq!(layers.env, PartialSettings::default());
}

// ── [space.claims] ─────────────────────────────────────────────────────────

/// A `[space]` with two resources, whose root is written (the layers here know
/// no home).
const SPACE: &str = r#"
[space]
root = "/work"
allow = ["/work"]

[[space.resources]]
name = "rust-targets"
kind = "cargo_target"
locations = ["/work/shared/target", "glob:/work/*/target"]

[[space.resources]]
name = "gradle-caches"
kind = "cache"
locations = ["/work/.gradle/caches"]
"#;

fn parsed(text: &str) -> Result<PartialSettings, ConfigReadError> {
    super::file::parse(text, Path::new("settings.toml"))
}

/// What a refusal says, with each of its causes.
fn said(error: &ConfigReadError) -> String {
    let mut said = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        said.push_str(": ");
        said.push_str(&cause.to_string());
        source = cause.source();
    }
    said
}

fn file_only(file: PartialSettings) -> Result<crate::app::SourcedSettings, SettingsError> {
    Settings::layered(file, PartialSettings::default(), PartialSettings::default())
}

#[test]
fn the_claims_of_space_are_read_by_class_and_give_the_resources_in_the_order_written() {
    let text = format!(
        "{SPACE}\n[space.claims]\nrust = [\"gradle-caches\", \"rust-targets\"]\nbuild = [\"gradle-caches\"]\n"
    );
    let layer = parsed(&text).unwrap();
    let rust = ResourceClass::new("rust").unwrap();
    let written = &layer.space.as_ref().unwrap().claims;
    assert_eq!(
        written[&rust],
        [
            ResourceName::new("gradle-caches").unwrap(),
            ResourceName::new("rust-targets").unwrap()
        ]
    );

    let sourced = file_only(layer).unwrap();
    let space = sourced.settings().space().unwrap();
    let names: Vec<&str> = space
        .claimed_by(&rust)
        .iter()
        .map(|resource| resource.name().as_str())
        .collect();
    assert_eq!(names, ["gradle-caches", "rust-targets"]);
    assert!(
        space
            .claimed_by(&ResourceClass::new("server").unwrap())
            .is_empty(),
        "a class with no list claims nothing"
    );
    assert_eq!(sourced.layer_of("space.claims"), Some(Layer::File));
}

#[test]
fn without_claims_no_class_claims_a_resource() {
    let sourced = file_only(parsed(SPACE).unwrap()).unwrap();
    let space = sourced.settings().space().unwrap();
    assert!(
        space
            .claimed_by(&ResourceClass::new("rust").unwrap())
            .is_empty()
    );
}

#[test]
fn a_claim_that_names_no_resource_is_refused_naming_its_place_in_the_list() {
    let text = format!("{SPACE}\n[space.claims]\nrust = [\"rust-targets\", \"nothing\"]\n");
    let error = file_only(parsed(&text).unwrap()).unwrap_err();
    match error {
        SettingsError::Invalid { key, reason } => {
            assert_eq!(key, "space.claims.rust[1]");
            assert!(reason.contains("nothing"), "{reason}");
            assert!(reason.contains("space.resources"), "{reason}");
        }
        other => panic!("not refused as an invalid value: {other:?}"),
    }
}

#[test]
fn a_claim_that_is_not_a_name_is_refused_by_the_reader_naming_it() {
    let text = format!("{SPACE}\n[space.claims]\nrust = [\"two words\"]\n");
    let error = parsed(&text).unwrap_err();
    assert!(
        said(&error).contains("space.claims.rust[0]"),
        "{}",
        said(&error)
    );
}

#[test]
fn a_worktree_a_clone_or_other_is_no_kind_of_resource_and_is_refused_naming_the_kinds() {
    for gone in ["worktree", "clone", "other"] {
        let resource = format!(
            "[space]\nroot = \"/work\"\nallow = [\"/work\"]\n\n[[space.resources]]\n\
             name = \"x\"\nkind = \"{gone}\"\nlocations = [\"/work/x\"]\n"
        );
        let refused = said(&parsed(&resource).unwrap_err());
        assert!(refused.contains("space.resources[0].kind"), "{refused}");
        assert!(refused.contains("python_venv"), "{refused}");

        let ages = format!("[space]\nroot = \"/work\"\n\n[space.ages.{gone}]\nidle_after = 60\n");
        let refused = said(&parsed(&ages).unwrap_err());
        assert!(refused.contains("space.ages"), "{refused}");
    }
}

// ── the keys that were removed ─────────────────────────────────────────────

#[test]
fn every_removed_key_is_refused_naming_it_and_the_key_of_space_that_replaced_it() {
    let cases = [
        ("[cleanup]\nmode = \"on\"\n", "cleanup.mode", "[space]"),
        (
            "[cleanup]\nidle_after = 1800\n",
            "cleanup.idle_after",
            "space.ages",
        ),
        (
            "[cleanup]\nroots = [\"/work\"]\n",
            "cleanup.roots",
            "space.allow",
        ),
        (
            "[cleanup]\nwork_budget = 900\n",
            "cleanup.work_budget",
            "time limit of the reaction",
        ),
        (
            "[[cleanup.targets]]\nunder = \"/work\"\n",
            "cleanup.targets",
            "space.resources",
        ),
        (
            "[cleanup]\nsweep_budget = 900\n",
            "cleanup.sweep_budget",
            "time limit of the reaction",
        ),
        (
            "[[cleanup.sweeps]]\nname = \"caches\"\nempty = true\nfrees = \"/work/caches\"\n",
            "cleanup.sweeps",
            "space.allow",
        ),
        (
            "[[holdings]]\nname = \"copy\"\nkind = \"work_copy\"\nroot = \"/work/copy\"\n",
            "holdings",
            "space.resources",
        ),
        (
            "[census]\nscan = [\"/work\"]\ntop = 30\nmin_size = \"2GiB\"\nmin_growth = \"1GiB\"\n",
            "census",
            "lanectl disk",
        ),
        (
            "[recipes.cargo]\nartifacts = [{ dir = \"target\", beside = [\"Cargo.toml\"] }]\n",
            "recipes.cargo.artifacts",
            "space.resources",
        ),
        (
            "[recipes.node.clean]\ntool = { program = \"/bin/true\" }\n",
            "recipes.node.clean",
            "space.resources",
        ),
        (
            "[recipes.cargo]\noutput_clock = \"trusted\"\n",
            "recipes.cargo.output_clock",
            "space.ages",
        ),
        (
            "[cleanup]\nkeep = [\"/work/main\"]\n",
            "cleanup.keep",
            "nothing replaced it",
        ),
        (
            "[worktrees]\ngit = \"/usr/bin/git\"\n",
            "worktrees",
            "nothing replaced it",
        ),
        (
            "[notify]\nlookback = 3600\n",
            "notify.lookback",
            "nothing replaced it",
        ),
    ];
    for (text, key, hint) in cases {
        let error = parsed(text).unwrap_err();
        assert!(
            matches!(error, ConfigReadError::Parse { .. }),
            "{text:?}: {error:?}"
        );
        let said = said(&error);
        assert!(
            said.contains(&format!("{key}: was removed")),
            "{text:?}: {said}"
        );
        assert!(said.contains(hint), "{text:?}: {said}");
    }
    assert_eq!(
        cases.len(),
        RemovedKey::ALL.len() + RemovedRecipeKey::ALL.len(),
        "every removed key has a case"
    );
}

#[test]
fn a_removed_key_is_refused_whatever_its_value_and_beside_keys_that_stay() {
    for text in [
        "[cleanup]\nmax_hold = 600\nkeep = [\"/work/main\"]\nmode = \"enforce\"\n",
        "[cleanup]\nidle_after = \"soon\"\n",
        "holdings = 3\n",
        "[cleanup]\nmax_hold = 600\nkeep = \"anything\"\n",
        "worktrees = 3\n",
        "census = \"yes\"\n",
        "[census]\n",
    ] {
        let error = parsed(text).unwrap_err();
        assert!(
            said(&error).contains("was removed"),
            "{text:?}: {}",
            said(&error)
        );
    }
    let kept = parsed("[cleanup]\nmax_hold = 600\n").unwrap();
    assert_eq!(kept.cleanup.max_hold, Some(Span::from_secs(600)));
}

#[test]
fn a_project_of_worktrees_is_refused_as_removed_naming_its_table() {
    let text = "[worktrees.projects.x]\nrepo = \"/work/x\"\nmode = \"on\"\n";
    let said = said(&parsed(text).unwrap_err());
    assert!(said.contains("worktrees: was removed"), "{said}");
    assert!(said.contains("no longer removes git worktrees"), "{said}");
}

#[test]
fn a_step_that_removes_worktrees_is_refused_as_removed_naming_its_key() {
    let schedule = "[[health.schedule]]\nname = \"trees\"\nevery = 60\ntimeout = 10\n";
    let cases = [
        (
            format!("{schedule}run = [{{ do = \"worktrees\" }}]\n"),
            "health.schedule[0].run[0].do",
        ),
        (
            format!(
                "{schedule}run = [{{ do = \"clean\" }}, {{ do = \"worktrees\", project = \"web\" }}]\n"
            ),
            "health.schedule[0].run[1].do",
        ),
        (
            format!("{schedule}run = [{{ do = \"clean\", project = \"web\" }}]\n"),
            "health.schedule[0].run[0].project",
        ),
    ];
    for (text, key) in cases {
        let said = said(&parsed(&text).unwrap_err());
        assert!(
            said.contains(&format!("{key}: was removed")),
            "{text:?}: {said}"
        );
        assert!(
            said.contains("no longer removes git worktrees"),
            "{text:?}: {said}"
        );
    }
}

#[test]
fn a_do_of_the_census_is_refused_naming_its_do_and_saying_it_was_removed() {
    let disk = "[health.disk]\npath = \"/\"\nbelow = \"10GiB\"\nrecover_above = \"12GiB\"\n";
    let cases = [
        (
            format!("{disk}on_alert = [{{ do = \"census\" }}]\n"),
            "health.disk.on_alert[0].do",
        ),
        (
            format!(
                "{disk}on_alert = [{{ do = \"clean\" }}, {{ do = \"census\", argv = [\"x\"] }}]\n"
            ),
            "health.disk.on_alert[1].do",
        ),
        (
            "[health.memory]\nbelow = \"2GiB\"\nrecover_above = \"3GiB\"\n\
             on_alert = [{ do = \"census\" }]\n"
                .to_owned(),
            "health.memory.on_alert[0].do",
        ),
        (
            "[[health.schedule]]\nname = \"census\"\nevery = 21600\ntimeout = 600\n\
             run = [{ do = \"clean\" }, { do = \"census\" }]\n"
                .to_owned(),
            "health.schedule[0].run[1].do",
        ),
    ];
    for (text, key) in cases {
        let error = parsed(&text).unwrap_err();
        assert!(
            matches!(error, ConfigReadError::Parse { .. }),
            "{text:?}: {error:?}"
        );
        let said = said(&error);
        assert!(
            said.contains(&format!("{key}: \"census\" was removed")),
            "{text:?}: {said}"
        );
        assert!(said.contains("lanectl disk"), "{text:?}: {said}");
    }
}

#[test]
fn a_when_of_a_reaction_or_a_schedule_is_refused_naming_its_key_whatever_its_value() {
    let disk = "[health.disk]\npath = \"/\"\nbelow = \"10GiB\"\nrecover_above = \"12GiB\"\n";
    let cases = [
        (
            format!("{disk}on_alert = [{{ do = \"clean\", when = \"quiet\" }}]\n"),
            "health.disk.on_alert[0].when",
        ),
        (
            format!(
                "{disk}on_alert = [{{ do = \"command\", argv = [\"true\"] }}, \
                 {{ do = \"command\", argv = [\"x\"], when = \"always\" }}]\n"
            ),
            "health.disk.on_alert[1].when",
        ),
        (
            "[health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
             on_alert = [{ do = \"command\", argv = [\"true\"], when = 3 }]\n"
                .to_owned(),
            "health.swap.on_alert[0].when",
        ),
        (
            "[[health.schedule]]\nname = \"free\"\nevery = 60\nwhen = \"quiet\"\ntimeout = 10\n\
             run = [{ do = \"clean\" }]\n"
                .to_owned(),
            "health.schedule[0].when",
        ),
    ];
    for (text, key) in cases {
        let error = parsed(&text).unwrap_err();
        let said = said(&error);
        assert!(
            said.contains(&format!("{key}: was removed")),
            "{text:?}: {said}"
        );
        assert!(said.contains("quiet machine"), "{text:?}: {said}");
    }
}
