//! Where the settings file and the store's directory are, as a pure function
//! of the environment.
//!
//! ```text
//!   settings file  LANECTL_CONFIG ──> $XDG_CONFIG_HOME/lanectl/config.toml ──> $HOME/.config/lanectl/config.toml
//!   state dir      LANECTL_STATE_DIR ──> $XDG_STATE_HOME/lanectl ──> $HOME/.local/state/lanectl
//!                  (the first source that is set wins; none set ──> LocationError)
//! ```
//!
//! # Invariants
//!
//! - The rule is the same on every platform, so a path in a bug report means
//!   the same thing everywhere, and no platform directory is looked up.
//! - Nothing here reads the process or the file system: [`Locations::resolve`]
//!   takes an [`Environment`], and a test passes one in.
//! - `XDG_CONFIG_HOME`, `XDG_STATE_HOME` and `HOME` count only when they hold
//!   an absolute path (the XDG specification ignores a relative one); an
//!   empty variable counts as unset. `LANECTL_CONFIG` and `LANECTL_STATE_DIR`
//!   are taken as written.
//! - No default is spelt with `~`: the home directory is the value of `HOME`.
//!
//! # Errors
//!
//! [`LocationError`]: none of the variables that could place the file or the
//! directory is set; it lists them. Set one, usually `HOME`.

use std::path::PathBuf;

use thiserror::Error;

use super::env::Environment;

/// The settings file to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFile {
    /// Its path.
    pub path: PathBuf,
    /// Whether it must exist: true when `LANECTL_CONFIG` named it, because a
    /// file the user named and lanectl did not find is a mistake to report,
    /// while the file at the default place is optional.
    pub required: bool,
}

/// Where lanectl's files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locations {
    /// The settings file.
    pub config_file: ConfigFile,
    /// The directory the store lives in.
    pub state_dir: PathBuf,
}

/// Why a place could not be decided.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("no place for the {what} is known: none of {} is set to a usable path", .looked_at.join(", "))]
pub struct LocationError {
    /// What could not be placed: `settings file` or `state directory`.
    pub what: &'static str,
    /// The variables looked at, in order.
    pub looked_at: [&'static str; 3],
}

const APP: &str = "lanectl";

/// The variable that names the settings file. The environment layer lists it
/// among the variables it knows but does not read.
pub(super) const CONFIG_VAR: &str = "LANECTL_CONFIG";

/// The variable that names the store's directory; see [`CONFIG_VAR`].
pub(super) const STATE_VAR: &str = "LANECTL_STATE_DIR";

const XDG_CONFIG_VAR: &str = "XDG_CONFIG_HOME";
const XDG_STATE_VAR: &str = "XDG_STATE_HOME";
const HOME_VAR: &str = "HOME";
const CONFIG_VARS: [&str; 3] = [CONFIG_VAR, XDG_CONFIG_VAR, HOME_VAR];
const STATE_VARS: [&str; 3] = [STATE_VAR, XDG_STATE_VAR, HOME_VAR];

/// The value of `name` when it is an absolute path.
fn absolute(env: &Environment, name: &str) -> Option<PathBuf> {
    env.path(name).filter(|dir| dir.is_absolute())
}

impl Locations {
    /// Decides both places, each from the first source that is set (see the
    /// module doc for the order).
    ///
    /// # Errors
    ///
    /// [`LocationError`] for the first place that none of its variables can
    /// decide.
    pub fn resolve(env: &Environment) -> Result<Self, LocationError> {
        let home = absolute(env, HOME_VAR);
        let config_file = match env.path(CONFIG_VAR) {
            Some(path) => ConfigFile {
                path,
                required: true,
            },
            None => absolute(env, XDG_CONFIG_VAR)
                .or_else(|| home.as_ref().map(|home| home.join(".config")))
                .map(|dir| ConfigFile {
                    path: dir.join(APP).join("config.toml"),
                    required: false,
                })
                .ok_or(LocationError {
                    what: "settings file",
                    looked_at: CONFIG_VARS,
                })?,
        };
        let state_dir = env
            .path(STATE_VAR)
            .or_else(|| absolute(env, XDG_STATE_VAR).map(|dir| dir.join(APP)))
            .or_else(|| home.map(|home| home.join(".local").join("state").join(APP)))
            .ok_or(LocationError {
                what: "state directory",
                looked_at: STATE_VARS,
            })?;
        Ok(Self {
            config_file,
            state_dir,
        })
    }
}
