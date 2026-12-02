//! What a machine test is run in, and how it knows.
//!
//! ```text
//!   writer (the verification of a platform)          reader (a machine test)
//!     Isolation::as_env()      ── E2E_ISOLATION ───────> Isolation::from_env()
//!     CanaryExpect::as_env()   ── E2E_CANARY_EXPECT ───> CanaryExpect::from_env()
//!     FOREIGN_MARKER_VAR       ── E2E_FOREIGN_MARKER ──> foreign_marker()
//!     LANECTL_BIN_VAR          ── E2E_LANECTL_BIN ─────> lanectl_bin()
//! ```
//!
//! A machine test is a test whose result depends on the processes of the
//! machine it runs on, which a marker or a fence cannot keep out: it runs only
//! where the processes of other users are not visible, as a user that is not
//! root. Whoever runs it says so by setting [`Isolation`]; a test that finds no
//! such value fails, so it is never run, and passed, outside the isolation by
//! mistake.
//!
//! # Invariants
//!
//! - The four names of the environment variables are spelled in this module
//!   and nowhere else. A writer uses the constants and the `as_env` methods; a
//!   reader uses the `from_env` methods and the two functions.
//! - [`Isolation`] is the way the isolation is made and nothing else. Which
//!   direction the canary expects is [`CanaryExpect`], a value of its own that
//!   only the canary test reads: the two are never one variable, so a value of
//!   one is not taken for a value of the other.
//! - A variable that is not set, and one with a value that is not known, are
//!   both a failure of the test, never a default.
//!
//! # Errors
//!
//! The `from_env` methods and the two functions panic, which fails the test.
//! Each message says what is wrong and that a machine test is run through
//! `just verify <platform>`.

use std::path::PathBuf;

/// The name of the variable that carries the [`Isolation`].
pub const ISOLATION_VAR: &str = "E2E_ISOLATION";
/// The name of the variable that carries the [`CanaryExpect`].
pub const CANARY_EXPECT_VAR: &str = "E2E_CANARY_EXPECT";
/// The name of the variable that carries the marker of the process the canary
/// looks for.
pub const FOREIGN_MARKER_VAR: &str = "E2E_FOREIGN_MARKER";
/// The name of the variable that carries the path of the lanectl program a
/// machine test runs.
pub const LANECTL_BIN_VAR: &str = "E2E_LANECTL_BIN";

/// What the value of `name` is, or why a test cannot go on: the variable is not
/// set, or its value is not text.
fn read(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|error| {
        format!(
            "{name} cannot be read ({error}): a machine test is run only through \
             `just verify <platform>`"
        )
    })
}

/// How the machine of a machine test is isolated from the processes of other
/// users.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    /// A container, with a process namespace of its own.
    Container,
    /// A user of the operating system made for the tests, which cannot see the
    /// processes of other users.
    OsUser,
}

impl Isolation {
    /// Every isolation.
    pub const ALL: [Isolation; 2] = [Isolation::Container, Isolation::OsUser];

    /// The text of the variable for this isolation.
    fn value(self) -> &'static str {
        match self {
            Isolation::Container => "container",
            Isolation::OsUser => "os-user",
        }
    }

    /// The isolation a variable value names, or what is wrong with it.
    fn parse(value: Option<&str>) -> Result<Isolation, String> {
        let Some(value) = value else {
            return Err(format!(
                "{ISOLATION_VAR} is not set: a machine test is run only through \
                 `just verify <platform>`"
            ));
        };
        Isolation::ALL
            .into_iter()
            .find(|isolation| isolation.value() == value)
            .ok_or_else(|| {
                format!(
                    "{ISOLATION_VAR} is {value:?}, which is not an isolation (one of {}): a \
                     machine test is run only through `just verify <platform>`",
                    Isolation::ALL.map(Isolation::value).join(", ")
                )
            })
    }

    /// The isolation this process was started in. Panics, so the test fails,
    /// when the variable is not set or its value is not known, and says that a
    /// machine test is run through `just verify <platform>`.
    pub fn from_env() -> Isolation {
        match Isolation::parse(std::env::var(ISOLATION_VAR).ok().as_deref()) {
            Ok(isolation) => isolation,
            Err(message) => panic!("{message}"),
        }
    }

    /// The variables that start a process in this isolation.
    pub fn as_env(self) -> Vec<(&'static str, String)> {
        vec![(ISOLATION_VAR, self.value().to_owned())]
    }
}

/// What the canary of the isolation must find.
///
/// The canary looks for a process that another user started (the foreign
/// marker). It is run twice by the verification, outside the isolation and
/// inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanaryExpect {
    /// The process is seen and counted: the run is not isolated, which proves
    /// the canary can see anything at all.
    Visible,
    /// The process is not seen: the run is isolated.
    Hidden,
}

impl CanaryExpect {
    /// Every direction.
    pub const ALL: [CanaryExpect; 2] = [CanaryExpect::Visible, CanaryExpect::Hidden];

    /// The text of the variable for this direction.
    fn value(self) -> &'static str {
        match self {
            CanaryExpect::Visible => "visible",
            CanaryExpect::Hidden => "hidden",
        }
    }

    /// The direction a variable value names, or what is wrong with it.
    fn parse(value: Option<&str>) -> Result<CanaryExpect, String> {
        let Some(value) = value else {
            return Err(format!(
                "{CANARY_EXPECT_VAR} is not set: the canary is run only through \
                 `just verify <platform>`"
            ));
        };
        CanaryExpect::ALL
            .into_iter()
            .find(|expect| expect.value() == value)
            .ok_or_else(|| {
                format!(
                    "{CANARY_EXPECT_VAR} is {value:?}, which is not a direction (one of {}): \
                     the canary is run only through `just verify <platform>`",
                    CanaryExpect::ALL.map(CanaryExpect::value).join(", ")
                )
            })
    }

    /// The direction this process was started with. Panics, so the test fails,
    /// when the variable is not set or its value is not known.
    pub fn from_env() -> CanaryExpect {
        match CanaryExpect::parse(std::env::var(CANARY_EXPECT_VAR).ok().as_deref()) {
            Ok(expect) => expect,
            Err(message) => panic!("{message}"),
        }
    }

    /// The variables that start a process with this direction.
    pub fn as_env(self) -> Vec<(&'static str, String)> {
        vec![(CANARY_EXPECT_VAR, self.value().to_owned())]
    }
}

/// The marker of the process of another user that the canary looks for. Panics,
/// so the test fails, when the variable is not set.
pub fn foreign_marker() -> String {
    match read(FOREIGN_MARKER_VAR) {
        Ok(marker) => marker,
        Err(message) => panic!("{message}"),
    }
}

/// The path of the lanectl program a machine test runs. Panics, so the test
/// fails, when the variable is not set.
pub fn lanectl_bin() -> PathBuf {
    match read(LANECTL_BIN_VAR) {
        Ok(path) => PathBuf::from(path),
        Err(message) => panic!("{message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_isolation_is_read_back_from_the_variables_it_writes() {
        for isolation in Isolation::ALL {
            let env = isolation.as_env();
            assert_eq!(env.len(), 1, "{env:?}");
            assert_eq!(env[0].0, ISOLATION_VAR);
            assert_eq!(Isolation::parse(Some(&env[0].1)), Ok(isolation));
        }
    }

    #[test]
    fn a_direction_is_read_back_from_the_variables_it_writes() {
        for expect in CanaryExpect::ALL {
            let env = expect.as_env();
            assert_eq!(env.len(), 1, "{env:?}");
            assert_eq!(env[0].0, CANARY_EXPECT_VAR);
            assert_eq!(CanaryExpect::parse(Some(&env[0].1)), Ok(expect));
        }
    }

    #[test]
    fn no_isolation_and_an_unknown_one_are_refused_with_the_way_to_run_the_test() {
        for value in [
            None,
            Some(""),
            Some("Container"),
            Some("none"),
            Some("visible"),
        ] {
            let refused = Isolation::parse(value).unwrap_err();
            assert!(refused.contains(ISOLATION_VAR), "{value:?}: {refused}");
            assert!(
                refused.contains("just verify <platform>"),
                "{value:?}: {refused}"
            );
        }
    }

    #[test]
    fn no_direction_and_an_unknown_one_are_refused() {
        for value in [
            None,
            Some(""),
            Some("Visible"),
            Some("both"),
            Some("container"),
        ] {
            let refused = CanaryExpect::parse(value).unwrap_err();
            assert!(refused.contains(CANARY_EXPECT_VAR), "{value:?}: {refused}");
            assert!(
                refused.contains("just verify <platform>"),
                "{value:?}: {refused}"
            );
        }
    }
}
