//! `Settings::layered` and `config_show`: the defaults, which layer wins, and
//! what is refused.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::collections::BTreeMap;

use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialLane, PartialRecipe, PartialSettings, PartialTiming, SettingsError,
};
use lanectl_core::app::{Settings, config_show, signal_number};
use lanectl_core::domain::ids::{EnvName, LaneName, RecipeName, ResourceClass};
use lanectl_core::domain::job::{Priority, Signal};
use lanectl_core::domain::lane::{Capacity, LaneKind};
use lanectl_core::domain::time::Span;

fn lane(name: &str) -> LaneName {
    LaneName::new(name).unwrap()
}

fn class(name: &str) -> ResourceClass {
    ResourceClass::new(name).unwrap()
}

fn timing(edit: impl FnOnce(&mut PartialTiming)) -> PartialSettings {
    let mut partial = PartialSettings::default();
    edit(&mut partial.timing);
    partial
}

fn defaults() -> lanectl_core::app::SourcedSettings {
    Settings::layered(
        PartialSettings::default(),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap()
}

#[test]
fn the_defaults_are_the_documented_ones() {
    let sourced = defaults();
    let settings = sourced.settings();

    let timing = settings.timing();
    assert_eq!(timing.heartbeat_interval(), Span::from_secs(10));
    assert_eq!(timing.heartbeat_within(), Span::from_secs(60));
    assert_eq!(timing.poll_interval(), Span::from_secs(2));
    assert_eq!(timing.waiter_stale_after(), Span::from_secs(30));
    assert_eq!(timing.wait_timeout(), Span::from_secs(3600));
    assert_eq!(timing.signal_grace(), Span::from_secs(10));
    assert_eq!(timing.store_busy_timeout(), Span::from_secs(5));
    assert_eq!(settings.default_class(), &class("build"));
    assert_eq!(settings.default_priority(), Priority::new(0));

    assert_eq!(settings.lanes().len(), 1);
    let local = &settings.lanes()[0];
    assert_eq!(local.name(), &lane("local"));
    assert_eq!(local.kind(), LaneKind::Local);
    assert_eq!(local.capacities().len(), 1);
    assert_eq!(
        local.capacity(&class("build")),
        Some(Capacity::new(1).unwrap())
    );

    let recipes: Vec<&str> = settings
        .recipes()
        .iter()
        .map(|r| r.name().as_str())
        .collect();
    assert_eq!(recipes, ["cargo", "dotnet", "gradle", "node"]);
    assert!(
        sourced
            .entries()
            .iter()
            .all(|entry| entry.layer == Layer::Default),
        "nothing was written, so everything is the default"
    );
}

#[test]
fn the_last_layer_that_wrote_a_key_gives_its_value_and_its_layer() {
    let file = timing(|t| {
        t.poll_interval = Some(Span::from_secs(3));
        t.signal_grace = Some(Span::from_secs(20));
        t.wait_timeout = Some(Span::from_secs(100));
    });
    let env = timing(|t| {
        t.poll_interval = Some(Span::from_secs(4));
        t.wait_timeout = Some(Span::from_secs(200));
    });
    let args = timing(|t| t.wait_timeout = Some(Span::from_secs(300)));

    let sourced = Settings::layered(file, env, args).unwrap();

    let timing = sourced.settings().timing();
    assert_eq!(timing.poll_interval(), Span::from_secs(4));
    assert_eq!(timing.signal_grace(), Span::from_secs(20));
    assert_eq!(timing.wait_timeout(), Span::from_secs(300));
    assert_eq!(sourced.layer_of("timing.poll_interval"), Some(Layer::Env));
    assert_eq!(sourced.layer_of("timing.signal_grace"), Some(Layer::File));
    assert_eq!(sourced.layer_of("timing.wait_timeout"), Some(Layer::Args));
    assert_eq!(
        sourced.layer_of("timing.heartbeat_within"),
        Some(Layer::Default)
    );
    assert_eq!(sourced.layer_of("no.such.key"), None);
}

#[test]
fn lanes_and_recipes_merge_key_by_key() {
    let mut file = PartialSettings::default();
    file.lanes.insert(
        lane("local"),
        PartialLane {
            kind: None,
            capacities: BTreeMap::from([(class("build"), 2), (class("server"), 1)]),
            bursts: BTreeMap::new(),
        },
    );
    let mut args = PartialSettings::default();
    args.lanes.insert(
        lane("local"),
        PartialLane {
            kind: None,
            capacities: BTreeMap::from([(class("server"), 3)]),
            bursts: BTreeMap::new(),
        },
    );
    args.recipes.insert(
        RecipeName::new("cargo").unwrap(),
        PartialRecipe {
            detect: None,
            class: None,
            env: BTreeMap::from([(EnvName::new("CARGO_BUILD_JOBS").unwrap(), "2".to_owned())]),
            heavy: None,
            light: None,
            heavy_add: None,
            light_add: None,
            value_flags: None,
            daemons: None,
            artifacts: None,
            tool: None,
            output_clock: None,
        },
    );

    let sourced = Settings::layered(file, PartialSettings::default(), args).unwrap();

    let local = &sourced.settings().lanes()[0];
    assert_eq!(
        local.capacity(&class("build")),
        Some(Capacity::new(2).unwrap())
    );
    assert_eq!(
        local.capacity(&class("server")),
        Some(Capacity::new(3).unwrap())
    );
    assert_eq!(
        sourced.layer_of("lanes.local.capacity.build"),
        Some(Layer::File)
    );
    assert_eq!(
        sourced.layer_of("lanes.local.capacity.server"),
        Some(Layer::Args)
    );
    assert_eq!(sourced.layer_of("lanes.local.kind"), Some(Layer::Default));
    let cargo = sourced
        .settings()
        .recipes()
        .get(&RecipeName::new("cargo").unwrap())
        .unwrap();
    assert_eq!(cargo.detect(), ["Cargo.toml"]);
    assert_eq!(cargo.env().len(), 1);
    assert_eq!(
        sourced.layer_of("recipes.cargo.detect"),
        Some(Layer::Default)
    );
    assert_eq!(
        sourced.layer_of("recipes.cargo.env.CARGO_BUILD_JOBS"),
        Some(Layer::Args)
    );
}

#[test]
fn a_lane_that_is_not_local_is_refused() {
    let mut file = PartialSettings::default();
    file.lanes.insert(
        lane("remote"),
        PartialLane {
            kind: Some(LaneKind::Ssh),
            capacities: BTreeMap::from([(class("build"), 1)]),
            bursts: BTreeMap::new(),
        },
    );

    let result = Settings::layered(file, PartialSettings::default(), PartialSettings::default());

    assert!(
        matches!(
            &result,
            Err(SettingsError::UnsupportedLaneKind { lane: name, kind: LaneKind::Ssh })
                if name == &lane("remote")
        ),
        "{result:?}"
    );
}

#[test]
fn a_kind_is_judged_after_the_layers_are_merged() {
    let local = |kind| {
        let mut partial = PartialSettings::default();
        partial.lanes.insert(
            lane("local"),
            PartialLane {
                kind: Some(kind),
                capacities: BTreeMap::new(),
                bursts: BTreeMap::new(),
            },
        );
        partial
    };

    let corrected = Settings::layered(
        local(LaneKind::CiRunner),
        PartialSettings::default(),
        local(LaneKind::Local),
    );
    let spoiled = Settings::layered(
        PartialSettings::default(),
        local(LaneKind::ManagedEnv),
        PartialSettings::default(),
    );

    assert!(corrected.is_ok(), "{corrected:?}");
    assert!(
        matches!(
            spoiled,
            Err(SettingsError::UnsupportedLaneKind {
                kind: LaneKind::ManagedEnv,
                ..
            })
        ),
        "{spoiled:?}"
    );
}

fn invalid_key(result: Result<lanectl_core::app::SourcedSettings, SettingsError>) -> String {
    match result {
        Err(SettingsError::Invalid { key, .. }) => key,
        other => panic!("not an invalid value: {other:?}"),
    }
}

#[test]
fn a_value_out_of_range_names_its_key() {
    let zero_poll = timing(|t| t.poll_interval = Some(Span::from_secs(0)));
    let mut zero_capacity = PartialSettings::default();
    zero_capacity.lanes.insert(
        lane("local"),
        PartialLane {
            kind: None,
            capacities: BTreeMap::from([(class("build"), 0)]),
            bursts: BTreeMap::new(),
        },
    );
    let mut no_kind = PartialSettings::default();
    no_kind.lanes.insert(lane("extra"), PartialLane::default());
    let mut no_class = PartialSettings::default();
    no_class
        .recipes
        .insert(RecipeName::new("bazel").unwrap(), PartialRecipe::default());
    let layered =
        |args| Settings::layered(PartialSettings::default(), PartialSettings::default(), args);

    assert_eq!(invalid_key(layered(zero_poll)), "timing.poll_interval");
    assert_eq!(
        invalid_key(layered(zero_capacity)),
        "lanes.local.capacity.build"
    );
    assert_eq!(invalid_key(layered(no_kind)), "lanes.extra.kind");
    assert_eq!(invalid_key(layered(no_class)), "recipes.bazel.class");
}

/// A layer that writes the capacities and the bursts of `local`.
fn lane_layer(capacities: &[(&str, u32)], bursts: &[(&str, u32)]) -> PartialSettings {
    let mut partial = PartialSettings::default();
    partial.lanes.insert(
        lane("local"),
        PartialLane {
            kind: None,
            capacities: capacities.iter().map(|(c, n)| (class(c), *n)).collect(),
            bursts: bursts.iter().map(|(c, n)| (class(c), *n)).collect(),
        },
    );
    partial
}

#[test]
fn no_burst_is_written_by_default_and_burst_settle_is_a_minute() {
    let sourced = defaults();
    let local = &sourced.settings().lanes()[0];
    assert!(local.bursts().is_empty());
    assert_eq!(
        sourced.settings().timing().burst_settle(),
        Span::from_secs(60)
    );
    assert_eq!(
        sourced.layer_of("timing.burst_settle"),
        Some(Layer::Default)
    );
    // A burst nobody wrote has no entry at all, so `config show` lists none.
    assert!(
        sourced
            .entries()
            .iter()
            .all(|entry| !entry.key.contains(".burst."))
    );
}

#[test]
fn a_burst_is_merged_key_by_key_next_to_its_capacity() {
    let file = lane_layer(&[("build", 2)], &[("build", 3)]);
    let args = lane_layer(&[], &[("build", 4)]);
    let mut env = timing(|t| t.burst_settle = Some(Span::from_secs(90)));
    env.lanes = lane_layer(&[("build", 2)], &[]).lanes;

    let sourced = Settings::layered(file, env, args).unwrap();

    let local = &sourced.settings().lanes()[0];
    assert_eq!(
        local.capacity(&class("build")),
        Some(Capacity::new(2).unwrap())
    );
    assert_eq!(
        local.burst(&class("build")),
        Some(Capacity::new(4).unwrap())
    );
    assert_eq!(
        sourced.settings().timing().burst_settle(),
        Span::from_secs(90)
    );
    assert_eq!(
        sourced.layer_of("lanes.local.burst.build"),
        Some(Layer::Args)
    );
    assert_eq!(
        sourced.layer_of("lanes.local.capacity.build"),
        Some(Layer::Env)
    );
    assert_eq!(sourced.layer_of("timing.burst_settle"), Some(Layer::Env));
    let shown = sourced
        .entries()
        .iter()
        .find(|entry| entry.key == "lanes.local.burst.build")
        .map(|entry| entry.value.clone());
    assert_eq!(
        shown,
        Some(ConfigValue::Capacity(Capacity::new(4).unwrap()))
    );
}

#[test]
fn a_burst_equal_to_the_capacity_is_allowed_and_gives_no_room_above_it() {
    let sourced = Settings::layered(
        lane_layer(&[("build", 2)], &[("build", 2)]),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap();
    let local = &sourced.settings().lanes()[0];
    assert_eq!(
        local.burst(&class("build")),
        Some(Capacity::new(2).unwrap())
    );
}

#[test]
fn a_burst_below_its_capacity_or_without_one_is_refused_at_its_key() {
    let layered =
        |args| Settings::layered(PartialSettings::default(), PartialSettings::default(), args);
    let reason = |result: Result<lanectl_core::app::SourcedSettings, SettingsError>| match result {
        Err(SettingsError::Invalid { key, reason }) => (key, reason),
        other => panic!("not an invalid value: {other:?}"),
    };

    let (key, why) = reason(layered(lane_layer(&[("build", 3)], &[("build", 2)])));
    assert_eq!(key, "lanes.local.burst.build");
    assert!(why.contains("at least the capacity"), "{why}");
    assert!(why.contains("lanes.local.capacity.build = 3"), "{why}");

    let (key, why) = reason(layered(lane_layer(&[], &[("test", 2)])));
    assert_eq!(key, "lanes.local.burst.test");
    assert!(why.contains("lanes.local.capacity.test"), "{why}");

    let (key, _) = reason(layered(lane_layer(&[("build", 1)], &[("build", 0)])));
    assert_eq!(key, "lanes.local.burst.build");

    let (key, _) = reason(layered(timing(|t| {
        t.burst_settle = Some(Span::from_secs(0))
    })));
    assert_eq!(key, "timing.burst_settle");
}

#[test]
fn a_burst_is_judged_after_the_layers_are_merged() {
    // The file writes a burst below its capacity; the command line raises it.
    let corrected = Settings::layered(
        lane_layer(&[("build", 2)], &[("build", 1)]),
        PartialSettings::default(),
        lane_layer(&[], &[("build", 3)]),
    );
    assert!(corrected.is_ok(), "{corrected:?}");
}

#[test]
fn a_limit_not_longer_than_the_interval_it_is_checked_at_is_refused() {
    let layered =
        |args| Settings::layered(PartialSettings::default(), PartialSettings::default(), args);
    let slow_poll = timing(|t| t.poll_interval = Some(Span::from_secs(30)));
    let slow_beat = timing(|t| t.heartbeat_interval = Some(Span::from_secs(60)));
    let both_longer = timing(|t| {
        t.poll_interval = Some(Span::from_secs(60));
        t.waiter_stale_after = Some(Span::from_secs(61));
    });

    assert_eq!(invalid_key(layered(slow_poll)), "timing.waiter_stale_after");
    assert_eq!(invalid_key(layered(slow_beat)), "timing.heartbeat_within");
    assert!(layered(both_longer).is_ok());
}

#[test]
fn a_bad_value_that_a_later_layer_replaces_is_not_an_error() {
    let file = timing(|t| t.poll_interval = Some(Span::from_secs(0)));
    let args = timing(|t| t.poll_interval = Some(Span::from_secs(1)));

    let sourced = Settings::layered(file, PartialSettings::default(), args).unwrap();

    assert_eq!(
        sourced.settings().timing().poll_interval(),
        Span::from_secs(1)
    );
}

#[test]
fn config_show_lists_every_setting_with_its_origin_when_asked() {
    let env = timing(|t| t.poll_interval = Some(Span::from_secs(4)));
    let sourced =
        Settings::layered(PartialSettings::default(), env, PartialSettings::default()).unwrap();

    let with_origin = config_show(&sourced, true);
    let without = config_show(&sourced, false);

    let poll = with_origin
        .iter()
        .find(|line| line.key == "timing.poll_interval")
        .unwrap();
    assert_eq!(poll.value, ConfigValue::Span(Span::from_secs(4)));
    assert_eq!(poll.layer, Some(Layer::Env));
    assert_eq!(with_origin.len(), sourced.entries().len());
    assert!(without.iter().all(|line| line.layer.is_none()));
    let keys: Vec<&str> = with_origin.iter().map(|line| line.key.as_str()).collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    assert_eq!(keys, sorted, "the lines are in key order");
    assert!(keys.contains(&"lanes.local.capacity.build"));
    assert!(keys.contains(&"defaults.class"));
}

#[test]
fn signals_have_their_operating_system_numbers() {
    assert_eq!(signal_number(Signal::Hangup), 1);
    assert_eq!(signal_number(Signal::Interrupt), 2);
    assert_eq!(signal_number(Signal::Terminate), 15);
}
