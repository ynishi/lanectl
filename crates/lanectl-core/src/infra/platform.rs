//! The platforms lanectl supports, and which of them this build is for.
//!
//! ```text
//!   build.rs  PLATFORMS ──┬─ cfg `lanectl_platform = "<name>"`  (code that must choose a type)
//!                         └─ OUT_DIR/platform.rs ──> Platform, Platform::ALL, CURRENT
//!                                                         │
//!   a decision that depends on the platform  ── asks ─────┘  `CURRENT` (a value),
//!                                                            or the cfg (a type or an item)
//! ```
//!
//! # Invariants
//!
//! - The table in `build.rs` is the only place the set of platforms, and the
//!   `target_os` each one answers to, is written. [`Platform`], [`CURRENT`] and
//!   the cfg `lanectl_platform` are made from it, and no other code matches on
//!   `target_os`.
//! - The branch for a target that is not supported is written
//!   `cfg(not(lanectl_platform))`, never as a negated list of the platforms
//!   that are, so adding a platform to the table does not leave a stale list
//!   behind.
//! - [`CURRENT`] is the platform the crate is built for, not the one that runs
//!   the build.
//! - An unsupported target is a value ([`Target::Unsupported`]), not an absent
//!   one: a caller matches on it and decides.

/// What this build is for: one of the supported platforms, or none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// One of the platforms in the table of `build.rs`.
    Supported(Platform),
    /// Any other target.
    Unsupported,
}

include!(concat!(env!("OUT_DIR"), "/platform.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(lanectl_platform)]
    fn this_build_is_for_a_supported_platform_on_macos_and_linux() {
        assert!(matches!(CURRENT, Target::Supported(_)), "{CURRENT:?}");
    }

    #[test]
    fn all_lists_the_platforms_in_the_order_of_the_table() {
        let names: Vec<&str> = Platform::ALL.iter().map(|p| p.name()).collect();
        assert_eq!(names, ["macos", "linux"]);
    }

    #[test]
    fn a_name_gives_back_its_platform() {
        for platform in Platform::ALL {
            assert_eq!(Platform::from_name(platform.name()), Some(platform));
        }
    }

    #[test]
    fn a_name_that_is_not_in_the_table_is_no_platform() {
        for name in ["", "windows", "Macos", "macos "] {
            assert_eq!(Platform::from_name(name), None, "{name:?}");
        }
    }
}
