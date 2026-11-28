//! `timing.daemon_tick` in the settings file and in the environment.

use std::path::Path;

use super::*;
use crate::domain::time::Span;

fn at(path: &Path) -> Locations {
    Locations {
        config_file: ConfigFile {
            path: path.to_path_buf(),
            required: false,
        },
        state_dir: path.with_file_name("state"),
    }
}

#[tokio::test]
async fn the_file_writes_the_daemon_tick_in_seconds_with_a_fraction_allowed() {
    for (text, expected) in [
        ("[timing]\ndaemon_tick = 30", Span::from_secs(30)),
        ("[timing]\ndaemon_tick = 0.5", Span::from_micros(500_000)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        tokio::fs::write(&path, text).await.unwrap();
        let layers = read_layers(&Environment::default(), &at(&path))
            .await
            .unwrap();
        assert_eq!(layers.file.timing.daemon_tick, Some(expected), "{text}");
        assert_eq!(layers.env.timing.daemon_tick, None);
    }
}

#[tokio::test]
async fn the_variable_derived_from_the_key_writes_the_daemon_tick() {
    let env = Environment::from_pairs([("LANECTL_TIMING_DAEMON_TICK", "2")]);
    let dir = tempfile::tempdir().unwrap();
    let layers = read_layers(&env, &at(&dir.path().join("none.toml")))
        .await
        .unwrap();
    assert_eq!(layers.env.timing.daemon_tick, Some(Span::from_secs(2)));
    assert_eq!(layers.file.timing.daemon_tick, None);
}

#[tokio::test]
async fn a_daemon_tick_of_the_wrong_shape_names_the_key_or_the_variable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    tokio::fs::write(&path, "[timing]\ndaemon_tick = -1")
        .await
        .unwrap();
    let in_file = read_layers(&Environment::default(), &at(&path)).await;
    assert!(
        matches!(
            &in_file,
            Err(ConfigReadError::Parse {
                origin: ConfigOrigin::File(_),
                ..
            })
        ),
        "{in_file:?}"
    );
    let env = Environment::from_pairs([("LANECTL_TIMING_DAEMON_TICK", "soon")]);
    let in_env = read_layers(&env, &at(&dir.path().join("none.toml"))).await;
    assert!(
        matches!(
            &in_env,
            Err(ConfigReadError::Parse { origin: ConfigOrigin::Env(name), .. })
                if name == "LANECTL_TIMING_DAEMON_TICK"
        ),
        "{in_env:?}"
    );
}
