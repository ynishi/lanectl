//! A process in a directory that is gone (`Whereabouts::Lost`) is, for the
//! guard and the cleanup, what `Unknown(NotResolved)` always was: its location
//! is unreadable, so the verdict and the "unknown" of a workspace are the same.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

#[allow(
    dead_code,
    unused_imports,
    reason = "each test crate uses a different part of the shared fakes"
)]
mod common;

use std::collections::HashMap;

use common::listing::{identity, mine};
use lanectl_core::domain::cleanup::WorkspaceGroup;
use lanectl_core::domain::guard::{Busy, Cwd, Location, NoPlace, Whereabouts, busy, classify_all};
use lanectl_core::domain::ids::WorkspaceKey;

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

fn lost() -> Whereabouts {
    Whereabouts::Lost {
        nearest: Cwd::new("/w/a").unwrap(),
        workspace: Some(key("/w/a")),
    }
}

#[test]
fn a_lost_place_gives_the_location_a_not_resolved_one_gave() {
    let unresolved = Whereabouts::Unknown(NoPlace::NotResolved);
    assert_eq!(lost().location(), Location::Unreadable);
    assert_eq!(lost().location(), unresolved.location());
}

#[test]
fn a_build_in_a_lost_place_makes_the_workspace_as_unknown_as_not_resolved_did() {
    let recipes = common::settings(|_| {}).recipes().clone();
    let classified = classify_all(&[mine(1, None, "cargo", &["build"])], &recipes, &[]);
    let group = WorkspaceGroup::alone(key("/w/a"));
    let answer = |found: &Whereabouts| {
        let places: HashMap<_, _> = [(identity(1), found.location())].into();
        busy(&classified, &places, &group)
    };
    let from_lost = answer(&lost());
    let from_unresolved = answer(&Whereabouts::Unknown(NoPlace::NotResolved));
    assert!(matches!(from_lost, Busy::Unknown(_)));
    assert_eq!(from_lost, from_unresolved);
}
