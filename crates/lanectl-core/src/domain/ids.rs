//! Identifiers and validated names.
//!
//! Every identifier and every name in the model is its own type, so a job id
//! cannot be passed where a lease id is expected and a name that was never
//! checked cannot reach a rule.
//!
//! # Invariants
//!
//! - [`JobId`], [`LeaseId`] and [`KeepId`] wrap a UUID that the caller supplies. This
//!   module never generates one: a random or time-based id would make the
//!   domain impure, so the application obtains ids from a port and passes them
//!   in.
//! - [`OwnerName`], [`ResourceClass`], [`LaneName`], [`RecipeName`],
//!   [`EnvName`] and [`SweepName`] are 1 to 64 characters of ASCII letters, digits, `-`, `_` and
//!   `.`. The set is closed on purpose: these names appear in file names,
//!   command lines and environment variables, and a name that needs quoting
//!   somewhere is a name that breaks somewhere.
//! - [`WorkspaceKey`] is non-empty. It is the normalized name of a workspace,
//!   usually a path, so it has no length limit and no character set: the
//!   domain only asks whether two keys are equal. Producing the key from a
//!   path is the infrastructure's job.
//!
//! # Errors
//!
//! A constructor that rejects its input returns [`InvalidName`], which names
//! the kind of value and what is wrong with it, so a caller can show the user
//! which setting or argument to fix.

use core::fmt;

use thiserror::Error;
use uuid::Uuid;

const NAME_MAX_LEN: usize = 64;

/// Why a text was refused as a name.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidName {
    /// The text was empty.
    #[error("{kind} must not be empty")]
    Empty {
        /// Which kind of value was being built, for the message.
        kind: &'static str,
    },
    /// The text was longer than 64 characters.
    #[error("{kind} is {len} characters long; at most {max} are allowed")]
    TooLong {
        /// Which kind of value was being built, for the message.
        kind: &'static str,
        /// The length of the rejected text.
        len: usize,
        /// The longest length a name may have.
        max: usize,
    },
    /// The text held a character outside ASCII letters, digits, `-`, `_`, `.`.
    #[error("{kind} contains {found:?}; only ASCII letters, digits, '-', '_' and '.' are allowed")]
    BadChar {
        /// Which kind of value was being built, for the message.
        kind: &'static str,
        /// The first character that is not allowed.
        found: char,
    },
}

fn check_name(kind: &'static str, raw: &str) -> Result<(), InvalidName> {
    if raw.is_empty() {
        return Err(InvalidName::Empty { kind });
    }
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if let Some(found) = raw.chars().find(|c| !allowed(*c)) {
        return Err(InvalidName::BadChar { kind, found });
    }
    // Every character is ASCII here, so the byte length is the length.
    if raw.len() > NAME_MAX_LEN {
        return Err(InvalidName::TooLong {
            kind,
            len: raw.len(),
            max: NAME_MAX_LEN,
        });
    }
    Ok(())
}

macro_rules! uuid_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// Wraps a UUID the caller generated (version 7 in production, a
            /// fixed value in tests).
            pub const fn new(id: Uuid) -> Self {
                Self(id)
            }

            /// The wrapped UUID, for storing the id or showing it.
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }
    };
}

macro_rules! name_type {
    ($(#[$meta:meta])* $name:ident, $kind:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// Checks `raw` against the name rules of this module and wraps it.
            ///
            /// # Errors
            ///
            /// [`InvalidName`] when `raw` is empty, longer than 64 characters,
            /// or holds a character outside ASCII letters, digits, `-`, `_`
            /// and `.`.
            pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
                let raw = raw.into();
                check_name($kind, &raw)?;
                Ok(Self(raw))
            }

            /// The name as text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidName;

            fn try_from(raw: String) -> Result<Self, InvalidName> {
                Self::new(raw)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = InvalidName;

            fn try_from(raw: &str) -> Result<Self, InvalidName> {
                Self::new(raw)
            }
        }
    };
}

uuid_id! {
    /// Identifies one job for its whole life. The application obtains it from
    /// an id source and passes it in; see the module doc for why.
    JobId
}

uuid_id! {
    /// Identifies one lease. A lease is pointed at by this id and by nothing
    /// else: two owners may share a name, so a name cannot pick one lease.
    LeaseId
}

uuid_id! {
    /// Identifies one declared keep (`lanectl keep`). It is a surrogate key:
    /// what a keep says is its path and its owner, and this id only lets a
    /// report and the store point at the one declaration.
    KeepId
}

name_type! {
    /// The name an agent session gives itself. Several jobs and leases may
    /// carry the same owner name; it says who asked, not which request.
    OwnerName, "owner name"
}

name_type! {
    /// A kind of slot (`build`, `server`, or one a user defines). A lane has a
    /// capacity per resource class, and a job needs one class.
    ResourceClass, "resource class"
}

impl ResourceClass {
    /// The name of the class every built-in recipe and the built-in lane use.
    /// It is spelt here once so that the recipes and the settings defaults
    /// cannot drift apart.
    pub const BUILTIN: &'static str = "build";

    /// The built-in class, [`BUILTIN`](Self::BUILTIN).
    ///
    /// # Errors
    ///
    /// [`InvalidName`] only if [`BUILTIN`](Self::BUILTIN) broke the name rules.
    pub fn builtin() -> Result<Self, InvalidName> {
        Self::new(Self::BUILTIN)
    }
}

name_type! {
    /// The name of a lane, unique among the lanes of one queue.
    LaneName, "lane name"
}

name_type! {
    /// The name of a recipe, as written on a command line and in settings.
    RecipeName, "recipe name"
}

name_type! {
    /// The name of an environment variable a recipe adds to a child process.
    EnvName, "environment variable name"
}

name_type! {
    /// The name of a sweep (`cleanup.sweeps`), unique among the sweeps of the
    /// settings. It is how the report and the record say which sweep.
    SweepName, "sweep name"
}

/// The normalized name of a workspace.
///
/// The infrastructure turns a path into this key; the domain only compares keys
/// for equality, so two spellings of one directory must map to one key before
/// they get here.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkspaceKey(String);

impl WorkspaceKey {
    /// Wraps an already normalized workspace name.
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when `raw` is empty.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty {
                kind: "workspace key",
            });
        }
        Ok(Self(raw))
    }

    /// The key as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorkspaceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_of_allowed_characters_is_kept_as_written() {
        let name = OwnerName::new("run-4242_a.b").unwrap();
        assert_eq!(name.as_str(), "run-4242_a.b");
        assert_eq!(name.to_string(), "run-4242_a.b");
    }

    #[test]
    fn an_empty_name_is_refused_with_its_kind() {
        let err = ResourceClass::new("").unwrap_err();
        assert_eq!(
            err,
            InvalidName::Empty {
                kind: "resource class"
            }
        );
    }

    #[test]
    fn a_name_of_64_characters_is_accepted_and_65_is_refused() {
        assert!(LaneName::new("a".repeat(64)).is_ok());
        let err = LaneName::new("a".repeat(65)).unwrap_err();
        assert_eq!(
            err,
            InvalidName::TooLong {
                kind: "lane name",
                len: 65,
                max: 64
            }
        );
    }

    #[test]
    fn a_name_with_a_space_a_slash_or_a_non_ascii_letter_is_refused() {
        for raw in ["has space", "a/b", "caf\u{e9}"] {
            let err = RecipeName::new(raw).unwrap_err();
            assert!(
                matches!(err, InvalidName::BadChar { .. }),
                "{raw:?} gave {err:?}"
            );
        }
        let err = EnvName::new("a b").unwrap_err();
        assert_eq!(
            err,
            InvalidName::BadChar {
                kind: "environment variable name",
                found: ' '
            }
        );
    }

    #[test]
    fn try_from_applies_the_same_rules_as_new() {
        assert!(OwnerName::try_from("ok").is_ok());
        assert!(OwnerName::try_from(String::from("not ok")).is_err());
    }

    #[test]
    fn a_workspace_key_may_be_a_long_path_but_not_empty() {
        let long = format!("/{}", "dir/".repeat(100));
        assert_eq!(WorkspaceKey::new(long.clone()).unwrap().as_str(), long);
        assert_eq!(
            WorkspaceKey::new("").unwrap_err(),
            InvalidName::Empty {
                kind: "workspace key"
            }
        );
    }

    #[test]
    fn ids_keep_the_uuid_they_were_given_and_differ_when_it_differs() {
        let a = JobId::new(Uuid::from_u128(1));
        let b = JobId::new(Uuid::from_u128(2));
        assert_eq!(a.as_uuid(), Uuid::from_u128(1));
        assert_ne!(a, b);
        assert_eq!(a.to_string(), Uuid::from_u128(1).to_string());
        assert_eq!(
            LeaseId::new(Uuid::from_u128(7)).as_uuid(),
            Uuid::from_u128(7)
        );
    }
}
