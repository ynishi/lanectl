//! What a service is told: the spec made from what the entry read, and which
//! variables of the installing environment it is given.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use lanectl_core::app::ports::{Before, Definition, Registered, ServiceSpec, SpecError};
use lanectl_core::infra::{Environment, Locations};

fn variables(pairs: &[(&str, &str)]) -> BTreeMap<String, OsString> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), OsString::from(value)))
        .collect()
}

fn given(env: &[(&str, &str)]) -> BTreeMap<String, OsString> {
    let env = Environment::from_pairs(env.iter().copied());
    Locations::resolve(&env).unwrap().service_environment(&env)
}

fn as_text(environment: &BTreeMap<String, OsString>) -> Vec<(&str, &str)> {
    environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
        .collect()
}

#[test]
fn the_state_directory_is_always_given_as_it_is_in_effect() {
    let by_variable = given(&[("LANECTL_STATE_DIR", "/chosen/state"), ("HOME", "/srv/u")]);
    let by_xdg = given(&[("XDG_STATE_HOME", "/xdg/state"), ("HOME", "/srv/u")]);
    let by_home = given(&[("HOME", "/srv/u")]);

    let state = |environment: &BTreeMap<String, OsString>| {
        environment.get("LANECTL_STATE_DIR").unwrap().clone()
    };
    assert_eq!(state(&by_variable), "/chosen/state");
    assert_eq!(state(&by_xdg), "/xdg/state/lanectl");
    assert_eq!(state(&by_home), "/srv/u/.local/state/lanectl");
}

#[test]
fn a_settings_file_the_environment_named_is_given_and_the_default_one_is_found_by_xdg_config_home()
{
    let named = given(&[
        ("LANECTL_CONFIG", "/etc/my.toml"),
        ("XDG_CONFIG_HOME", "/xdg"),
        ("HOME", "/srv/u"),
    ]);
    let by_xdg = given(&[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/srv/u")]);
    let by_home = given(&[("HOME", "/srv/u")]);

    assert_eq!(named.get("LANECTL_CONFIG").unwrap(), "/etc/my.toml");
    assert!(
        !named.contains_key("XDG_CONFIG_HOME"),
        "a named file does not need it"
    );
    assert!(
        !by_xdg.contains_key("LANECTL_CONFIG"),
        "that would make the file required"
    );
    assert_eq!(by_xdg.get("XDG_CONFIG_HOME").unwrap(), "/xdg");
    assert!(!by_home.contains_key("LANECTL_CONFIG"));
    assert!(!by_home.contains_key("XDG_CONFIG_HOME"));
}

#[test]
fn a_relative_xdg_config_home_is_not_given_because_lanectl_ignores_it_too() {
    let environment = given(&[("XDG_CONFIG_HOME", "relative"), ("HOME", "/srv/u")]);

    assert!(!environment.contains_key("XDG_CONFIG_HOME"));
}

#[test]
fn path_is_given_when_set_and_home_and_other_variables_never_are() {
    let environment = given(&[
        ("PATH", "/opt/bin:/usr/bin"),
        ("HOME", "/srv/u"),
        ("LANECTL_GUARD_MODE", "enforce"),
        ("CARGO_HOME", "/cargo"),
    ]);
    let without_path = given(&[("HOME", "/srv/u")]);

    assert_eq!(
        as_text(&environment),
        [
            ("LANECTL_STATE_DIR", "/srv/u/.local/state/lanectl"),
            ("PATH", "/opt/bin:/usr/bin"),
        ]
    );
    assert!(!without_path.contains_key("PATH"));
}

#[test]
fn a_spec_runs_the_program_with_daemon_and_logs_in_the_state_directory() {
    let spec = ServiceSpec::new(
        Path::new("/opt/lanectl"),
        Path::new("/state"),
        &variables(&[("B", "2"), ("A", "1")]),
    )
    .unwrap();

    assert_eq!(spec.program(), "/opt/lanectl");
    assert_eq!(spec.arguments(), ["daemon"]);
    assert_eq!(spec.log(), "/state/daemon.log");
    assert_eq!(spec.log_dir(), Some(Path::new("/state")));
    assert_eq!(
        spec.environment().keys().collect::<Vec<_>>(),
        ["A", "B"],
        "in the order of the names, so a definition is the same every time"
    );
}

#[test]
fn what_a_definition_cannot_hold_is_refused_with_what_it_was() {
    let none = BTreeMap::new();
    let make = |program: &str, state: &str, env: &[(&str, &str)]| {
        ServiceSpec::new(Path::new(program), Path::new(state), &variables(env))
    };

    assert_eq!(
        make("lanectl", "/state", &[]).unwrap_err(),
        SpecError::NotAbsolute {
            what: "program",
            path: PathBuf::from("lanectl")
        }
    );
    assert!(matches!(
        make("/bin/lanectl", "state", &[]).unwrap_err(),
        SpecError::NotAbsolute {
            what: "state directory",
            ..
        }
    ));
    assert!(matches!(
        make("/bin/lan\nectl", "/state", &[]).unwrap_err(),
        SpecError::Unrepresentable { .. }
    ));
    assert!(matches!(
        make("/bin/lanectl", "/state\u{1b}", &[]).unwrap_err(),
        SpecError::Unrepresentable { .. }
    ));
    assert!(matches!(
        make("/bin/lanectl", "/state", &[("A", "tab\there")]).unwrap_err(),
        SpecError::Unrepresentable { .. }
    ));
    for name in ["", "1A", "A B", "A=B", "Ä"] {
        assert_eq!(
            make("/bin/lanectl", "/state", &[(name, "x")]).unwrap_err(),
            SpecError::BadVariableName {
                name: name.to_owned()
            },
            "{name:?}"
        );
    }
    assert!(ServiceSpec::new(Path::new("/bin/lanectl"), Path::new("/state"), &none).is_ok());
}

#[test]
fn every_path_in_a_spec_is_absolute_the_settings_file_and_the_places_included() {
    let make = |env: &[(&str, &str)]| {
        ServiceSpec::new(
            Path::new("/bin/lanectl"),
            Path::new("/state"),
            &variables(env),
        )
    };

    assert_eq!(
        make(&[("LANECTL_CONFIG", "config.toml")]).unwrap_err(),
        SpecError::NotAbsolute {
            what: "settings file",
            path: PathBuf::from("config.toml")
        }
    );
    assert_eq!(
        make(&[("LANECTL_STATE_DIR", "state")]).unwrap_err(),
        SpecError::NotAbsolute {
            what: "state directory",
            path: PathBuf::from("state")
        }
    );
    assert_eq!(
        make(&[("XDG_CONFIG_HOME", "./cfg")]).unwrap_err(),
        SpecError::NotAbsolute {
            what: "configuration directory",
            path: PathBuf::from("./cfg")
        }
    );
    assert!(
        make(&[
            ("LANECTL_CONFIG", "/etc/lanectl.toml"),
            ("LANECTL_STATE_DIR", "/state"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("PATH", "relative/bin:/usr/bin"),
        ])
        .is_ok(),
        "absolute paths pass, and PATH is a list of directories and not one path"
    );
}

#[test]
fn what_locations_give_a_service_always_passes_the_spec() {
    let env = Environment::from_pairs([
        ("LANECTL_CONFIG", "/etc/my.toml"),
        ("LANECTL_STATE_DIR", "/chosen/state"),
        ("HOME", "/srv/u"),
        ("PATH", "/usr/bin"),
    ]);
    let environment = Locations::resolve(&env).unwrap().service_environment(&env);

    assert!(
        ServiceSpec::new(
            Path::new("/bin/lanectl"),
            Path::new("/chosen/state"),
            &environment
        )
        .is_ok()
    );
}

#[test]
fn a_definition_is_compared_with_what_would_be_written_in_one_place() {
    assert_eq!(Registered::compare(None, "text"), Registered::Nothing);
    assert_eq!(Registered::compare(Some("text"), "text"), Registered::Same);
    assert_eq!(
        Registered::compare(Some("text\n"), "text"),
        Registered::Different
    );
    assert_eq!(Registered::compare(Some(""), "text"), Registered::Different);

    assert_eq!(Before::from(Registered::Nothing), Before::Nothing);
    assert_eq!(Before::from(Registered::Same), Before::Same);
    assert_eq!(Before::from(Registered::Different), Before::Different);
    assert_eq!(Registered::Nothing.definition(), None);
    assert_eq!(Registered::Same.definition(), Some(Definition::Current));
    assert_eq!(
        Registered::Different.definition(),
        Some(Definition::Differs)
    );
}

#[cfg(unix)]
#[test]
fn a_value_that_is_not_text_is_refused_and_not_changed() {
    use std::os::unix::ffi::OsStringExt;
    let mut environment = BTreeMap::new();
    environment.insert(
        "PATH".to_owned(),
        OsString::from_vec(vec![b'/', 0xff, b'x']),
    );

    let error =
        ServiceSpec::new(Path::new("/bin/lanectl"), Path::new("/state"), &environment).unwrap_err();

    assert!(
        matches!(&error, SpecError::Unrepresentable { what, .. } if what == "variable PATH"),
        "{error:?}"
    );
}
