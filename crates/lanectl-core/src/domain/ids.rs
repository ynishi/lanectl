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
//! - [`OwnerName`], [`OwnerQuery`], [`ResourceClass`], [`LaneName`], [`RecipeName`],
//!   [`EnvName`], [`SweepName`], [`PushName`] and [`HoldingName`] are 1 to 64 characters of ASCII letters, digits, `-`, `_` and
//!   `.`. The set is closed on purpose: these names appear in file names,
//!   command lines and environment variables, and a name that needs quoting
//!   somewhere is a name that breaks somewhere.
//! - An [`OwnerName`] someone claims is never `run-<digits>`: that form is the
//!   default name of a `run` that names no owner, and only
//!   [`OwnerName::unnamed_run`] and the store's reader make it.
//!   [`OwnerName::standing`] reads the difference. An [`OwnerQuery`] accepts
//!   both forms, matches an owner by its text, and never becomes an
//!   [`OwnerName`].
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
    /// The text has a form lanectl keeps for itself.
    #[error(
        "{kind} {name:?} is the form lanectl gives a run that names no owner (run-<number>); choose another name"
    )]
    Reserved {
        /// Which kind of value was being built, for the message.
        kind: &'static str,
        /// The rejected text.
        name: String,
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

        /// The store writes the id as the text of its UUID.
        #[cfg(feature = "infra")]
        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(&self.0)
            }
        }

        #[cfg(feature = "infra")]
        $crate::domain::names::deserialize_through!($name, String, |text: String| {
            Uuid::parse_str(&text).map(Self)
        });
    };
}

macro_rules! name_type {
    ($(#[$meta:meta])* $name:ident, $kind:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[cfg_attr(feature = "infra", derive(::serde::Serialize))]
        pub struct $name(String);

        #[cfg(feature = "infra")]
        $crate::domain::names::deserialize_through!($name, String, $name::new);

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

/// The name an agent session gives itself. Several jobs and leases may
/// carry the same owner name; it says who asked, not which request.
///
/// A name has one of two standings. A name somebody chose is
/// [`Named`](OwnerStanding::Named). The name lanectl gives a `run` that names
/// no owner, `run-<pid>`, is [`Unnamed`](OwnerStanding::Unnamed): nobody
/// claimed it. The three ways to build one keep the two apart:
///
/// - [`new`](Self::new) (and the `TryFrom` impls) builds a claimed name and
///   refuses the `run-<digits>` form;
/// - [`unnamed_run`](Self::unnamed_run) builds that form and nothing else;
/// - `restore` (with the `infra` feature) accepts both, for reading a stored
///   row back.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct OwnerName(String);

// A stored name may be either form, so it is read through `restore`.
#[cfg(feature = "infra")]
super::names::deserialize_through!(OwnerName, String, OwnerName::restore);

/// Whether an [`OwnerName`] was claimed or given by lanectl.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerStanding {
    /// A name somebody chose.
    Named,
    /// The `run-<pid>` name lanectl gives a `run` that names no owner.
    Unnamed,
}

const OWNER_KIND: &str = "owner name";
const UNNAMED_RUN_PREFIX: &str = "run-";

/// Whether `raw` is `run-` followed by one or more ASCII digits.
fn is_unnamed_run_form(raw: &str) -> bool {
    raw.strip_prefix(UNNAMED_RUN_PREFIX)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

impl OwnerName {
    /// Checks a name somebody chose and wraps it.
    ///
    /// # Errors
    ///
    /// [`InvalidName`] when `raw` is empty, longer than 64 characters, holds a
    /// character outside ASCII letters, digits, `-`, `_` and `.`, or has the
    /// form `run-<digits>` ([`InvalidName::Reserved`]).
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        check_name(OWNER_KIND, &raw)?;
        if is_unnamed_run_form(&raw) {
            return Err(InvalidName::Reserved {
                kind: OWNER_KIND,
                name: raw,
            });
        }
        Ok(Self(raw))
    }

    /// The name lanectl gives a `run` that names no owner: `run-<pid>`.
    pub fn unnamed_run(pid: u32) -> Self {
        Self(format!("{UNNAMED_RUN_PREFIX}{pid}"))
    }

    /// The process id of a name [`Self::unnamed_run`] gave; `None` for a name
    /// somebody chose (and for one of that form whose number is not a process
    /// id).
    pub fn unnamed_run_pid(&self) -> Option<u32> {
        if !is_unnamed_run_form(&self.0) {
            return None;
        }
        self.0
            .strip_prefix(UNNAMED_RUN_PREFIX)
            .and_then(|digits| digits.parse().ok())
    }

    /// Reads a stored name back. It accepts both the claimed names and the
    /// `run-<digits>` form, because a row may hold either. Only the store's
    /// row readers call it.
    ///
    /// # Errors
    ///
    /// [`InvalidName`] when `raw` is empty, longer than 64 characters, or
    /// holds a character outside ASCII letters, digits, `-`, `_` and `.`.
    #[cfg(any(feature = "infra", test))]
    pub(crate) fn restore(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        check_name(OWNER_KIND, &raw)?;
        Ok(Self(raw))
    }

    /// Whether the name was claimed or is the one lanectl gives.
    pub fn standing(&self) -> OwnerStanding {
        if is_unnamed_run_form(&self.0) {
            OwnerStanding::Unnamed
        } else {
            OwnerStanding::Named
        }
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OwnerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for OwnerName {
    type Error = InvalidName;

    fn try_from(raw: String) -> Result<Self, InvalidName> {
        Self::new(raw)
    }
}

impl TryFrom<&str> for OwnerName {
    type Error = InvalidName;

    fn try_from(raw: &str) -> Result<Self, InvalidName> {
        Self::new(raw)
    }
}

/// An owner name used to look jobs up. It is checked against the character
/// rules of [`OwnerName`] and nothing else, so it may have the `run-<digits>`
/// form: a person asking about a `run` that named no owner has to be able to
/// say `run-<pid>`. It cannot become an [`OwnerName`], so a query never turns
/// into a claim.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct OwnerQuery(String);

impl OwnerQuery {
    /// Checks the characters of `raw` and wraps it.
    ///
    /// # Errors
    ///
    /// [`InvalidName`] when `raw` is empty, longer than 64 characters, or
    /// holds a character outside ASCII letters, digits, `-`, `_` and `.`.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        check_name(OWNER_KIND, &raw)?;
        Ok(Self(raw))
    }

    /// Whether `owner` is spelt as this query is.
    pub fn matches(&self, owner: &OwnerName) -> bool {
        self.0 == owner.0
    }

    /// The query as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OwnerQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A name somebody claimed is spelt as a query: asking for one's own name
/// needs no new check.
impl From<&OwnerName> for OwnerQuery {
    fn from(owner: &OwnerName) -> Self {
        Self(owner.0.clone())
    }
}

impl TryFrom<String> for OwnerQuery {
    type Error = InvalidName;

    fn try_from(raw: String) -> Result<Self, InvalidName> {
        Self::new(raw)
    }
}

impl TryFrom<&str> for OwnerQuery {
    type Error = InvalidName;

    fn try_from(raw: &str) -> Result<Self, InvalidName> {
        Self::new(raw)
    }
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

/// A class the code itself names: the built-in one, and those the settings
/// give a default to. Each name keeps the name rules (a test checks every
/// one), so the [`ResourceClass`] made from it cannot be invalid and needs no
/// check when it is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownClass {
    /// `build`, the built-in class ([`ResourceClass::BUILTIN`]).
    Build,
    /// `rust`.
    Rust,
    /// `server`.
    Server,
}

impl KnownClass {
    /// Every class the code names.
    pub const ALL: [Self; 3] = [Self::Build, Self::Rust, Self::Server];

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Build => ResourceClass::BUILTIN,
            Self::Rust => "rust",
            Self::Server => "server",
        }
    }
}

impl From<KnownClass> for ResourceClass {
    fn from(known: KnownClass) -> Self {
        Self(known.name().to_owned())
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

name_type! {
    /// The name of a push rule (`notify.push`), unique among the rules of the
    /// settings. It is how the record says which rule failed.
    PushName, "push rule name"
}

name_type! {
    /// The name of a holding (`[[holdings]]`), unique in the ledger. How the
    /// record, the report and `status` say which holding.
    HoldingName, "holding name"
}

/// The normalized name of a workspace.
///
/// The infrastructure turns a path into this key; the domain only compares keys
/// for equality, so two spellings of one directory must map to one key before
/// they get here.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct WorkspaceKey(String);

#[cfg(feature = "infra")]
super::names::deserialize_through!(WorkspaceKey, String, WorkspaceKey::new);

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
    fn every_class_the_code_names_keeps_the_name_rules() {
        for known in KnownClass::ALL {
            let checked = ResourceClass::new(known.name()).unwrap();
            assert_eq!(ResourceClass::from(known), checked);
        }
        assert_eq!(KnownClass::Build.name(), ResourceClass::BUILTIN);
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
    fn a_claimed_owner_name_refuses_the_default_form_of_a_run() {
        let refused = InvalidName::Reserved {
            kind: "owner name",
            name: "run-123".to_owned(),
        };
        assert_eq!(OwnerName::new("run-123").unwrap_err(), refused);
        assert_eq!(OwnerName::try_from("run-123").unwrap_err(), refused);
        assert_eq!(
            OwnerName::try_from(String::from("run-123")).unwrap_err(),
            refused
        );
        let message = refused.to_string();
        assert!(message.contains("lanectl gives"), "{message}");
    }

    #[test]
    fn a_claimed_owner_name_passes_near_misses_of_the_default_form() {
        for raw in [
            "run-x", "run-", "runner-1", "run-1a", "Run-1", "run1", "xrun-1",
        ] {
            let name = OwnerName::new(raw).unwrap();
            assert_eq!(name.standing(), OwnerStanding::Named, "{raw}");
            assert!(OwnerName::try_from(raw).is_ok(), "{raw}");
        }
    }

    #[test]
    fn the_default_name_of_a_run_is_unnamed_and_a_claimed_one_is_named() {
        let unnamed = OwnerName::unnamed_run(4242);
        assert_eq!(unnamed.as_str(), "run-4242");
        assert_eq!(unnamed.standing(), OwnerStanding::Unnamed);
        assert_eq!(
            OwnerName::new("agent-a").unwrap().standing(),
            OwnerStanding::Named
        );
    }

    #[test]
    fn restore_accepts_both_forms_and_still_checks_the_characters() {
        let unnamed = OwnerName::restore("run-123").unwrap();
        assert_eq!(unnamed.standing(), OwnerStanding::Unnamed);
        assert_eq!(unnamed, OwnerName::unnamed_run(123));
        assert_eq!(
            OwnerName::restore("agent-a").unwrap().standing(),
            OwnerStanding::Named
        );
        assert!(OwnerName::restore("has space").is_err());
        assert!(OwnerName::restore("").is_err());
    }

    #[test]
    fn an_owner_query_accepts_both_forms_and_refuses_bad_characters() {
        assert_eq!(OwnerQuery::new("run-123").unwrap().as_str(), "run-123");
        assert_eq!(OwnerQuery::new("agent-a").unwrap().to_string(), "agent-a");
        assert!(OwnerQuery::try_from("run-123").is_ok());
        assert!(matches!(
            OwnerQuery::new("has space").unwrap_err(),
            InvalidName::BadChar { .. }
        ));
        assert!(matches!(
            OwnerQuery::new("").unwrap_err(),
            InvalidName::Empty { .. }
        ));
        assert!(OwnerQuery::new("a".repeat(65)).is_err());
    }

    #[test]
    fn an_owner_query_matches_the_owner_of_the_same_text_only() {
        let query = OwnerQuery::new("agent-a").unwrap();
        assert!(query.matches(&OwnerName::new("agent-a").unwrap()));
        assert!(!query.matches(&OwnerName::new("agent-b").unwrap()));
        assert!(!query.matches(&OwnerName::new("agent-a2").unwrap()));
        let default = OwnerQuery::new("run-77").unwrap();
        assert!(default.matches(&OwnerName::unnamed_run(77)));
        assert!(!default.matches(&OwnerName::unnamed_run(78)));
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
