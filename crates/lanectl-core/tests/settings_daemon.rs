//! The setting `daemon.listen`: the address the daemon's local server listens
//! on. Its default, how the file and the environment write it, which wins, and
//! that a host other than 127.0.0.1 or ::1 is refused naming the key.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;

use lanectl_core::app::settings::{
    ConfigValue, DEFAULT_LISTEN, Layer, PartialSettings, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::listen::{ListenAddr, LoopbackHost};
use lanectl_core::infra::{ConfigFile, Environment, Layers, Locations, read_layers};

/// The variable that writes `daemon.listen`.
const VARIABLE: &str = "LANECTL_DAEMON_LISTEN";

/// The layers a settings file with `text` and the variables `pairs` write, or
/// what is said of why not: the error, its source and the source's own form.
async fn read(text: &str, pairs: &[(&str, &str)]) -> Result<Layers, String> {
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
    let env = Environment::from_pairs(pairs.iter().map(|(name, value)| (*name, *value)));
    read_layers(&env, &locations).await.map_err(|error| {
        format!(
            "{error:?} {} {}",
            error.source().map(ToString::to_string).unwrap_or_default(),
            error.source().map(|s| format!("{s:?}")).unwrap_or_default()
        )
    })
}

async fn settings_of(text: &str, pairs: &[(&str, &str)]) -> Result<SourcedSettings, SettingsError> {
    let layers = read(text, pairs).await.unwrap();
    Settings::layered(layers.file, layers.env, PartialSettings::default())
}

/// What is said when the file or the environment is refused.
async fn refusal(text: &str, pairs: &[(&str, &str)]) -> String {
    read(text, pairs).await.expect_err("the layers were read")
}

fn listen_in_file(addr: &str) -> String {
    format!("[daemon]\nlisten = \"{addr}\"\n")
}

#[tokio::test]
async fn without_a_layer_the_server_listens_on_127_0_0_1_port_0() {
    let sourced = settings_of("", &[]).await.unwrap();

    let listen = sourced.settings().daemon().listen();
    assert_eq!(listen, DEFAULT_LISTEN);
    assert_eq!(listen, ListenAddr::new(LoopbackHost::V4, 0));
    assert_eq!(sourced.layer_of("daemon.listen"), Some(Layer::Default));
}

#[tokio::test]
async fn the_file_writes_the_address_in_the_daemon_table() {
    let sourced = settings_of(&listen_in_file("[::1]:7000"), &[])
        .await
        .unwrap();

    assert_eq!(
        sourced.settings().daemon().listen(),
        ListenAddr::new(LoopbackHost::V6, 7000)
    );
    assert_eq!(sourced.layer_of("daemon.listen"), Some(Layer::File));
}

#[tokio::test]
async fn the_environment_wins_over_the_file() {
    let sourced = settings_of(
        &listen_in_file("[::1]:7000"),
        &[(VARIABLE, "127.0.0.1:7001")],
    )
    .await
    .unwrap();

    assert_eq!(
        sourced.settings().daemon().listen(),
        ListenAddr::new(LoopbackHost::V4, 7001)
    );
    assert_eq!(sourced.layer_of("daemon.listen"), Some(Layer::Env));
}

#[tokio::test]
async fn config_show_lists_the_address_as_it_is_written() {
    let sourced = settings_of("", &[]).await.unwrap();
    let lines = config_show(&sourced, true);
    let line = lines
        .iter()
        .find(|line| line.key == "daemon.listen")
        .expect("daemon.listen is not shown");
    assert_eq!(line.value, ConfigValue::Text("127.0.0.1:0".to_owned()));

    let written = settings_of(&listen_in_file("[::1]:7000"), &[])
        .await
        .unwrap();
    let lines = config_show(&written, true);
    let line = lines
        .iter()
        .find(|line| line.key == "daemon.listen")
        .expect("daemon.listen is not shown");
    assert_eq!(line.value, ConfigValue::Text("[::1]:7000".to_owned()));
}

#[tokio::test]
async fn a_host_that_is_not_loopback_is_refused_in_the_file_naming_the_key() {
    for addr in ["0.0.0.0:7000", "192.168.0.1:7000", "localhost:7000"] {
        let said = refusal(&listen_in_file(addr), &[]).await;
        assert!(said.contains("daemon.listen"), "{addr}: {said}");
        assert!(said.contains("config.toml"), "{addr}: {said}");
    }
}

#[tokio::test]
async fn a_host_that_is_not_loopback_is_refused_in_the_environment_naming_the_key() {
    for addr in ["0.0.0.0:7000", "192.168.0.1:7000", "localhost:7000"] {
        let said = refusal("", &[(VARIABLE, addr)]).await;
        assert!(said.contains("daemon.listen"), "{addr}: {said}");
        assert!(said.contains(VARIABLE), "{addr}: {said}");
    }
}

#[tokio::test]
async fn a_key_the_daemon_table_does_not_have_is_refused() {
    let said = refusal("[daemon]\nport = 7000\n", &[]).await;
    assert!(said.contains("port"), "{said}");
}
