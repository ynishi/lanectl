//! A build that runs with another user's rights while its real user is the
//! user's own (`sudo cargo build`) is located and counted as the user's own
//! build is, so the cleanup waits for it: when its place cannot be read the
//! answer is "not known", and when it is read inside the workspace it is a
//! writer.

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

use common::listing::{identity, mine, owned_by};
use lanectl_core::domain::cleanup::WorkspaceGroup;
use lanectl_core::domain::guard::{
    Busy, Doubt, Location, ProcessOwner, Unread, busy, classify_all,
};
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::domain::owner::ProcessIdentity;

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

fn answer(location: Location) -> (Busy, Vec<ProcessIdentity>) {
    let build = owned_by(ProcessOwner::Elevated, mine(1, None, "cargo", &["build"]));
    let recipes = common::settings(|_| {}).recipes().clone();
    let classified = classify_all(&[build], &recipes, &[]);
    let located = classified.to_locate();
    let places: HashMap<_, _> = [(identity(1), location)].into();
    (
        busy(&classified, &places, &WorkspaceGroup::alone(key("/w/a"))),
        located,
    )
}

#[test]
fn an_elevated_build_is_located_and_makes_the_workspace_unknown_when_its_place_is_unread() {
    let (found, located) = answer(Location::Unreadable);
    assert_eq!(located, [identity(1)], "located as a process of mine is");
    match found {
        Busy::Unknown(doubts) => assert!(matches!(
            doubts.as_slice(),
            [Doubt::Process {
                unread: Unread::Location,
                ..
            }]
        )),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_elevated_build_read_inside_the_workspace_is_a_writer() {
    let (found, _) = answer(Location::Within(key("/w/a")));
    match found {
        Busy::Busy(writers) => assert_eq!(writers.len(), 1),
        other => panic!("{other:?}"),
    }
}
