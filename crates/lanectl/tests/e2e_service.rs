//! `lanectl service`, as a user runs it, with `--print` and `--help` only.
//!
//! These tests never install, uninstall or ask about a real service: the real
//! `launchctl` and `systemctl` and the real home directory are not to be
//! touched by a test. Every variable lanectl reads points into the sandbox's
//! temporary directory, so what `--print` shows is the sandbox's, and the
//! tests check that nothing is written where a definition would go.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::path::Path;

use lanectl_core::infra::platform::{CURRENT, Platform, Target};
use lanectl_test_support::{Ran, Sandbox, finish};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// Where the definition goes, as the sandbox's environment places it, and the
/// words that tell the platform's manager. The platform is whatever
/// [`CURRENT`] says; no `cfg` names one here.
mod platform {
    use super::{CURRENT, Platform, Target};

    pub const MANAGER: &str = match CURRENT {
        Target::Supported(Platform::Macos) => "launchctl",
        Target::Supported(Platform::Linux) => "systemctl",
        Target::Unsupported => "",
    };
    pub const FILE_NAME: &str = match CURRENT {
        Target::Supported(Platform::Macos) => "local.lanectl.daemon.plist",
        Target::Supported(Platform::Linux) => "lanectl.service",
        Target::Unsupported => "",
    };
    pub const DIR_IN_HOME: &str = match CURRENT {
        Target::Supported(Platform::Macos) => "home/Library/LaunchAgents",
        Target::Supported(Platform::Linux) => "xdg-config/systemd/user",
        Target::Unsupported => "",
    };
}

/// Whether this platform has a service manager lanectl knows.
const SUPPORTED: bool = matches!(CURRENT, Target::Supported(_));

fn printed(sandbox: &Sandbox, args: &[&str]) -> Ran {
    let ran = sandbox.lanectl(args);
    assert_eq!(ran.code, 0, "{ran:?}");
    ran
}

/// The sandbox has made nothing where a definition goes, nor the home or the
/// configuration directory it is in.
fn assert_nothing_installed(sandbox: &Sandbox) {
    assert!(!sandbox.path().join("home").exists(), "the home was made");
    assert!(
        !sandbox.path().join("xdg-config").exists(),
        "the configuration directory was made"
    );
    assert!(!sandbox.path().join(platform::DIR_IN_HOME).exists());
}

fn json(ran: &Ran) -> Value {
    serde_json::from_str(ran.stdout.trim()).unwrap()
}

#[test]
fn the_help_of_the_commands_is_there_and_lanectl_lists_service() {
    let sandbox = Sandbox::new(LANECTL);

    let top = printed(&sandbox, &["--help"]);
    assert!(top.stdout.contains("service"), "{}", top.stdout);
    assert!(
        top.stdout.contains("lanectl service install"),
        "the help for an agent names it: {}",
        top.stdout
    );
    for args in [
        &["service", "--help"][..],
        &["service", "install", "--help"],
        &["service", "uninstall", "--help"],
        &["service", "status", "--help"],
    ] {
        let help = printed(&sandbox, args);
        assert!(help.stdout.contains("service"), "{args:?}: {}", help.stdout);
    }
    let install = printed(&sandbox, &["service", "install", "--help"]);
    assert!(install.stdout.contains("--print"), "{}", install.stdout);
    assert_nothing_installed(&sandbox);
}

#[test]
fn a_misspelt_service_command_is_a_usage_error() {
    let sandbox = Sandbox::new(LANECTL);

    for args in [
        &["service"][..],
        &["service", "restart"],
        &["service", "status", "--print"],
    ] {
        let ran = sandbox.lanectl(args);
        assert_eq!(ran.code, 125, "{args:?}: {ran:?}");
    }
}

/// The steps of an install plan (`{"Planned": {"steps": [..]}}`), each as its
/// kind and its fields.
fn install_steps(ran: &Ran) -> Vec<(String, Value)> {
    let plan = json(ran);
    kinds(&plan["Planned"]["steps"])
}

/// Each externally tagged step of `steps` as its kind and its fields.
fn kinds(steps: &Value) -> Vec<(String, Value)> {
    steps
        .as_array()
        .unwrap_or_else(|| panic!("no steps: {steps}"))
        .iter()
        .map(|step| {
            let (kind, body) = step.as_object().unwrap().iter().next().unwrap();
            (kind.clone(), body.clone())
        })
        .collect()
}

/// The content of the one file an install plan writes.
fn written(steps: &[(String, Value)]) -> String {
    steps
        .iter()
        .find(|(kind, _)| kind == "WriteFile")
        .unwrap()
        .1["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn install_print_has_the_plan_and_writes_nothing() {
    if !SUPPORTED {
        return;
    }
    let sandbox = Sandbox::new(LANECTL);

    let steps = install_steps(&printed(&sandbox, &["service", "install", "--print"]));

    let names: Vec<&str> = steps.iter().map(|(kind, _)| kind.as_str()).collect();
    assert_eq!(names.first(), Some(&"CreateDir"), "{names:?}");
    assert!(names.contains(&"WriteFile"), "{names:?}");
    assert_eq!(names.last(), Some(&"Run"), "{names:?}");
    let dir = sandbox.path().join(platform::DIR_IN_HOME);
    assert_eq!(steps[0].1["path"], dir.to_str().unwrap());
    let write = &steps
        .iter()
        .find(|(kind, _)| kind == "WriteFile")
        .unwrap()
        .1;
    assert_eq!(
        write["path"],
        dir.join(platform::FILE_NAME).to_str().unwrap()
    );
    let content = written(&steps);
    let state = sandbox.path().join("state");
    assert!(
        content.contains(&format!("{}/daemon.log", state.display())),
        "the log goes to the state directory: {content}"
    );
    for name in ["LANECTL_STATE_DIR", "LANECTL_CONFIG", "PATH"] {
        assert!(content.contains(name), "{name}: {content}");
    }
    assert!(
        steps
            .iter()
            .filter(|(kind, _)| kind == "Run")
            .all(|(_, run)| run["invocation"]["program"] == platform::MANAGER),
        "{steps:?}"
    );
    assert_nothing_installed(&sandbox);
}

#[test]
fn the_definition_of_a_print_runs_this_lanectl_with_daemon() {
    if !SUPPORTED {
        return;
    }
    let sandbox = Sandbox::new(LANECTL);

    let content = written(&install_steps(&printed(
        &sandbox,
        &["service", "install", "--print"],
    )));

    let program = std::path::Path::new(env!("CARGO_BIN_EXE_lanectl"));
    assert!(
        content.contains(program.file_name().unwrap().to_str().unwrap()),
        "{content}"
    );
    assert!(content.contains("daemon"), "{content}");
    assert!(
        content.contains(sandbox.path().join("config.toml").to_str().unwrap()),
        "the settings file the shell named is given to the service: {content}"
    );
}

#[test]
fn without_a_named_settings_file_xdg_config_home_is_given_so_the_default_file_is_found() {
    if !SUPPORTED {
        return;
    }
    let sandbox = Sandbox::new(LANECTL);
    let mut command = sandbox.command(&["service", "install", "--print"]);
    command.env_remove("LANECTL_CONFIG");

    let ran = finish(command.spawn().unwrap());

    assert_eq!(ran.code, 0, "{ran:?}");
    let content = written(&install_steps(&ran));
    assert!(
        !content.contains("LANECTL_CONFIG"),
        "that would make the file required: {content}"
    );
    assert!(
        content.contains(sandbox.path().join("xdg-config").to_str().unwrap()),
        "{content}"
    );
    assert_nothing_installed(&sandbox);
}

/// The definition file as the sandbox's environment places it.
fn definition_file(sandbox: &Sandbox) -> std::path::PathBuf {
    sandbox
        .path()
        .join(platform::DIR_IN_HOME)
        .join(platform::FILE_NAME)
}

#[test]
fn uninstall_print_with_nothing_installed_says_so_exactly_as_the_real_run_would() {
    if !SUPPORTED {
        return;
    }
    let sandbox = Sandbox::new(LANECTL);

    let ran = printed(&sandbox, &["service", "uninstall", "--print"]);

    assert_eq!(json(&ran), serde_json::json!({"Planned": "NotInstalled"}));
    assert_eq!(ran.stderr, "");
    assert_nothing_installed(&sandbox);
}

#[test]
fn uninstall_print_with_a_definition_installed_shows_the_commands_and_the_removal_and_changes_nothing()
 {
    if !SUPPORTED {
        return;
    }
    let sandbox = Sandbox::new(LANECTL);
    let file = definition_file(&sandbox);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "a definition an earlier install wrote").unwrap();

    let plan = json(&printed(&sandbox, &["service", "uninstall", "--print"]));

    let remove = &plan["Planned"]["Remove"];
    assert_eq!(remove["file"], file.to_str().unwrap(), "{plan}");
    let steps = kinds(&remove["plan"]["steps"]);
    let removal = steps.iter().find(|(kind, _)| kind == "RemoveFile").unwrap();
    assert_eq!(removal.1["path"], file.to_str().unwrap());
    let run = &steps.iter().find(|(kind, _)| kind == "Run").unwrap().1;
    assert_eq!(run["invocation"]["program"], platform::MANAGER, "{run}");
    assert!(
        !run["absent"].as_array().unwrap().is_empty(),
        "the answers that mean 'it was not there' are data of the step: {run}"
    );
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "a definition an earlier install wrote",
        "--print removed nothing"
    );
    assert!(!sandbox.path().join("state").exists());
}

/// Every name directly in the sandbox's directory.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn the_service_commands_do_not_make_the_state_directory_or_open_the_store() {
    if !SUPPORTED {
        return;
    }
    let sandbox = Sandbox::new(LANECTL);
    let before = entries(sandbox.path());

    printed(&sandbox, &["service", "install", "--print"]);
    printed(&sandbox, &["service", "uninstall", "--print"]);

    assert!(
        !sandbox.path().join("state").exists(),
        "the state directory was made, and with it the store"
    );
    assert_eq!(
        entries(sandbox.path()),
        before,
        "nothing was created in the sandbox"
    );
    assert_eq!(before, ["config.toml", "work"]);
    assert!(
        entries(&sandbox.work_dir()).is_empty(),
        "nor in the working directory"
    );
}

#[test]
fn an_uninstall_does_not_need_a_store_that_can_be_opened() {
    if !SUPPORTED {
        return;
    }
    let sandbox = Sandbox::new(LANECTL);
    let state = sandbox.path().join("state");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("state.json"), "this is not a state").unwrap();

    let ran = printed(&sandbox, &["service", "uninstall", "--print"]);

    assert_eq!(json(&ran), serde_json::json!({"Planned": "NotInstalled"}));
    assert_eq!(
        fs::read_to_string(state.join("state.json")).unwrap(),
        "this is not a state",
        "the damaged store was not opened or changed"
    );
    assert_eq!(
        entries(&state),
        ["state.json"],
        "no other file or lock file was made"
    );
}

#[test]
fn a_relative_settings_file_and_state_directory_are_made_absolute_in_what_the_service_is_given() {
    if !SUPPORTED {
        return;
    }
    let sandbox = Sandbox::new(LANECTL);
    fs::copy(
        sandbox.path().join("config.toml"),
        sandbox.work_dir().join("rel.toml"),
    )
    .unwrap();
    let mut command = sandbox.command(&["service", "install", "--print"]);
    command
        .env("LANECTL_CONFIG", "rel.toml")
        .env("LANECTL_STATE_DIR", "rel-state");

    let ran = finish(command.spawn().unwrap());

    assert_eq!(ran.code, 0, "{ran:?}");
    let content = written(&install_steps(&ran));
    // The working directory as the child sees it (a temporary directory may be
    // reached through a link).
    let work = fs::canonicalize(sandbox.work_dir()).unwrap();
    let config = work.join("rel.toml");
    let state = work.join("rel-state");
    assert!(
        content.contains(config.to_str().unwrap()),
        "{config:?} missing from:\n{content}"
    );
    assert!(
        content.contains(&format!("{}/daemon.log", state.to_str().unwrap())),
        "{state:?} missing from:\n{content}"
    );
    for (name, absolute) in [("rel.toml", &config), ("rel-state", &state)] {
        assert_eq!(
            content.matches(name).count(),
            content.matches(absolute.to_str().unwrap()).count(),
            "every {name} is part of an absolute path:\n{content}"
        );
    }
    assert!(!sandbox.work_dir().join("rel-state").exists());
}

#[test]
fn without_a_home_directory_print_fails_and_says_so() {
    if !SUPPORTED {
        return;
    }
    let sandbox = Sandbox::new(LANECTL);

    for args in [
        &["service", "install", "--print"][..],
        &["service", "uninstall", "--print"],
    ] {
        let mut command = sandbox.command(args);
        command.env_remove("HOME").env_remove("XDG_CONFIG_HOME");
        let ran = finish(command.spawn().unwrap());

        assert_eq!(ran.code, 125, "{args:?}: {ran:?}");
        assert_eq!(ran.stdout, "");
        assert!(ran.stderr.starts_with("lanectl: "), "{ran:?}");
        assert!(ran.stderr.contains("HOME"), "{ran:?}");
    }
}
