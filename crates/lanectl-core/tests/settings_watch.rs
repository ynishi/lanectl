//! `timing.daemon_tick`: its default, how the layers give it, and that zero is
//! refused naming the key.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use lanectl_core::app::settings::key::TimingKey;
use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialSettings, PartialTiming, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::time::Span;

fn tick(secs: u64) -> PartialSettings {
    PartialSettings {
        timing: PartialTiming {
            daemon_tick: Some(Span::from_secs(secs)),
            ..PartialTiming::default()
        },
        ..PartialSettings::default()
    }
}

fn layered(
    file: PartialSettings,
    env: PartialSettings,
    args: PartialSettings,
) -> Result<SourcedSettings, SettingsError> {
    Settings::layered(file, env, args)
}

#[test]
fn the_default_tick_is_sixty_seconds_and_reported_as_the_default() {
    let sourced = layered(
        PartialSettings::default(),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap();

    assert_eq!(
        sourced.settings().timing().daemon_tick(),
        Span::from_secs(60)
    );
    assert_eq!(sourced.layer_of("timing.daemon_tick"), Some(Layer::Default));
}

#[test]
fn the_key_is_in_the_list_of_timing_keys_with_its_own_name() {
    assert!(TimingKey::ALL.contains(&TimingKey::DaemonTick));
    assert_eq!(TimingKey::DaemonTick.key(), "timing.daemon_tick");
}

#[test]
fn the_file_the_environment_and_the_command_line_each_win_over_the_one_before() {
    let none = PartialSettings::default;
    let from_file = layered(tick(30), none(), none()).unwrap();
    let from_env = layered(tick(30), tick(20), none()).unwrap();
    let from_args = layered(tick(30), tick(20), tick(10)).unwrap();

    let seen = |sourced: &SourcedSettings| {
        (
            sourced.settings().timing().daemon_tick(),
            sourced.layer_of("timing.daemon_tick"),
        )
    };
    assert_eq!(seen(&from_file), (Span::from_secs(30), Some(Layer::File)));
    assert_eq!(seen(&from_env), (Span::from_secs(20), Some(Layer::Env)));
    assert_eq!(seen(&from_args), (Span::from_secs(10), Some(Layer::Args)));
}

#[test]
fn a_tick_of_zero_is_refused_naming_the_key() {
    let result = layered(
        PartialSettings::default(),
        PartialSettings::default(),
        tick(0),
    );

    match result {
        Err(SettingsError::Invalid { key, .. }) => assert_eq!(key, "timing.daemon_tick"),
        other => panic!("not an invalid value: {other:?}"),
    }
}

#[test]
fn a_zero_tick_that_a_later_layer_replaces_is_not_an_error() {
    let sourced = layered(tick(0), PartialSettings::default(), tick(5)).unwrap();

    assert_eq!(
        sourced.settings().timing().daemon_tick(),
        Span::from_secs(5)
    );
}

#[test]
fn config_show_lists_the_tick_with_its_origin() {
    let sourced = layered(
        PartialSettings::default(),
        tick(15),
        PartialSettings::default(),
    )
    .unwrap();

    let lines = config_show(&sourced, true);

    let line = lines
        .iter()
        .find(|line| line.key == "timing.daemon_tick")
        .unwrap();
    assert_eq!(line.value, ConfigValue::Span(Span::from_secs(15)));
    assert_eq!(line.layer, Some(Layer::Env));
}
