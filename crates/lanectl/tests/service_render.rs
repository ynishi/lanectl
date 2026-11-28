//! What the service definitions look like for a few specs, as snapshots: the
//! property list of launchd and the unit of systemd, for a plain spec and for
//! one whose paths and values hold a space, `&`, `<`, quotes, `%`, `$` and a
//! backslash.
//!
//! Rendering is a pure function of the spec, so these run the same on every
//! platform; nothing here starts a program or touches a file.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use lanectl::app::ports::ServiceSpec;
use lanectl::infra::{service_launchd, service_systemd};

fn spec(program: &str, state_dir: &str, variables: &[(&str, &str)]) -> ServiceSpec {
    let environment: BTreeMap<String, OsString> = variables
        .iter()
        .map(|(name, value)| ((*name).to_owned(), OsString::from(value)))
        .collect();
    ServiceSpec::new(Path::new(program), Path::new(state_dir), &environment).unwrap()
}

/// What a user's shell typically gives: the state directory and `PATH`.
fn plain() -> ServiceSpec {
    spec(
        "/opt/u/.cargo/bin/lanectl",
        "/opt/u/.local/state/lanectl",
        &[
            ("LANECTL_STATE_DIR", "/opt/u/.local/state/lanectl"),
            ("PATH", "/opt/u/.cargo/bin:/opt/homebrew/bin:/usr/bin:/bin"),
        ],
    )
}

/// Everything a definition has to quote or escape.
fn awkward() -> ServiceSpec {
    spec(
        "/opt/u/My Tools/a & b/<lanectl> \"q\" 'r' 100% $HOME \\bin/lanectl",
        "/opt/u/My State/100%/a & b",
        &[
            ("LANECTL_CONFIG", "/opt/u/My Config/a & b.toml"),
            ("LANECTL_STATE_DIR", "/opt/u/My State/100%/a & b"),
            ("PATH", "/opt/u/My Tools:/usr/bin"),
            ("TRICKY", "<&>\"' % $X \\ end"),
        ],
    )
}

fn bare() -> ServiceSpec {
    spec("/usr/local/bin/lanectl", "/var/lanectl", &[])
}

#[test]
fn the_launchd_property_list_of_a_plain_spec() {
    insta::assert_snapshot!("launchd_plain", service_launchd::render(&plain()));
}

#[test]
fn the_launchd_property_list_of_a_spec_that_needs_escaping() {
    insta::assert_snapshot!("launchd_awkward", service_launchd::render(&awkward()));
}

#[test]
fn the_launchd_property_list_without_variables() {
    insta::assert_snapshot!("launchd_bare", service_launchd::render(&bare()));
}

#[test]
fn the_systemd_unit_of_a_plain_spec() {
    insta::assert_snapshot!("systemd_plain", service_systemd::render(&plain()));
}

#[test]
fn the_systemd_unit_of_a_spec_that_needs_quoting() {
    insta::assert_snapshot!("systemd_awkward", service_systemd::render(&awkward()));
}

#[test]
fn the_systemd_unit_without_variables() {
    insta::assert_snapshot!("systemd_bare", service_systemd::render(&bare()));
}

#[test]
fn rendering_the_same_spec_twice_gives_the_same_text() {
    assert_eq!(
        service_launchd::render(&awkward()),
        service_launchd::render(&awkward())
    );
    assert_eq!(
        service_systemd::render(&awkward()),
        service_systemd::render(&awkward())
    );
}
