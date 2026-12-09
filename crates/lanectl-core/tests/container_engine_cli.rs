//! The container engine adapter against a fake engine: a shell script the test
//! writes into its own temporary directory and starts as the engine, which
//! answers `ps --filter volume=<volume> --format {{.ID}}` as the test says.
//!
//! Nothing here names a program, a directory or a process that the test did not
//! make.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use lanectl_core::app::ports::ContainerEngine;
use lanectl_core::domain::cleanup::ToolProgram;
use lanectl_core::domain::holding::{
    Busy, ContainerVolume, Holding, HoldingKind, HoldingParts, HoldingRoot, Volumes, WhenParts,
};
use lanectl_core::domain::ids::{HoldingName, SweepName};
use lanectl_core::domain::time::Span;
use lanectl_core::domain::worktree::Read;
use lanectl_core::infra::container_engine::{ContainerEngineCli, ENGINE_TIMEOUT};
use lanectl_test_support::busy;
use tempfile::TempDir;

/// The volumes of a container store, which only a holding makes.
fn volumes(names: &[&str]) -> Volumes {
    let parts = HoldingParts {
        name: HoldingName::new("docker").unwrap(),
        kind: HoldingKind::ContainerStore,
        root: HoldingRoot::new("/unused").unwrap(),
        owner: None,
        grace: None,
        warn_above: None,
        when: Some(WhenParts::IdleFor(Span::from_secs(1))),
        sweep: Some(SweepName::new("volumes").unwrap()),
        engine: Some(ToolProgram::new("/unused/engine").unwrap()),
        volumes: Some(
            names
                .iter()
                .map(|name| ContainerVolume::new(*name).unwrap())
                .collect(),
        ),
    };
    match Holding::from_parts(parts).unwrap() {
        Holding::ContainerStore(store) => store.volumes().clone(),
        other => panic!("not a container store: {other:?}"),
    }
}

fn volume(name: &str) -> ContainerVolume {
    ContainerVolume::new(name).unwrap()
}

/// A temporary directory that holds the fake engine.
struct Engine {
    _dir: TempDir,
    path: PathBuf,
}

impl Engine {
    /// An engine whose script is `body`.
    fn with(body: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = fs::canonicalize(dir.path()).unwrap().join("engine");
        fs::write(
            &path,
            format!("#!/bin/sh\n[ -n \"$ENGINE_PROBE\" ] && exit 0\n{body}"),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        // The engine is started by the code under test, which does not try
        // again on Linux's "text file busy" (see `lanectl_test_support::busy`).
        // Running the script once here waits that out: once a run of it has
        // started, no child holds a descriptor that writes it. The probe ends
        // at once, before the body.
        busy::output(Command::new(&path).env("ENGINE_PROBE", "1")).unwrap();
        Self { _dir: dir, path }
    }

    /// An engine that checks it is asked as `docker` is, and that says which
    /// containers use which volume.
    fn answering() -> Self {
        Self::with(
            "[ \"$#\" = 5 ] && [ \"$1\" = ps ] && [ \"$2\" = --filter ] \
             && [ \"$4\" = --format ] && [ \"$5\" = '{{.ID}}' ] || exit 64\n\
             case \"$3\" in\n\
               volume=busy) echo 4f1c9a; echo 7be2d0 ;;\n\
               volume=also-busy) echo 91aa00 ;;\n\
               volume=blank) echo '  ' ;;\n\
               volume=idle) ;;\n\
               volume=broken) echo oops >&2; exit 3 ;;\n\
               volume=binary) printf '\\377\\376\\n' ;;\n\
               *) exit 65 ;;\n\
             esac\n",
        )
    }

    fn program(&self) -> ToolProgram {
        ToolProgram::new(self.path.to_str().unwrap()).unwrap()
    }
}

async fn asked(engine: &Engine, names: &[&str]) -> Read<Busy> {
    ContainerEngineCli::default()
        .volumes_in_use(&engine.program(), &volumes(names))
        .await
}

#[tokio::test]
async fn volumes_no_container_uses_are_idle() {
    let engine = Engine::answering();
    assert_eq!(
        asked(&engine, &["idle", "blank"]).await,
        Read::Got(Busy::Idle)
    );
}

#[tokio::test]
async fn the_volumes_a_container_uses_are_named_in_the_order_the_ledger_names_them() {
    let engine = Engine::answering();
    assert_eq!(
        asked(&engine, &["also-busy", "idle", "busy"]).await,
        Read::Got(Busy::InUse(vec![volume("also-busy"), volume("busy")]))
    );
}

#[tokio::test]
async fn an_engine_that_ends_with_a_failure_makes_every_volume_unknown() {
    let engine = Engine::answering();
    assert_eq!(asked(&engine, &["idle", "broken"]).await, Read::Failed);
    assert_eq!(asked(&engine, &["busy", "broken"]).await, Read::Failed);
}

#[tokio::test]
async fn output_that_is_not_text_is_not_an_answer() {
    let engine = Engine::answering();
    assert_eq!(asked(&engine, &["binary"]).await, Read::Failed);
}

#[tokio::test]
async fn an_engine_that_is_not_there_makes_the_answer_unknown() {
    let engine = Engine::answering();
    let missing = ToolProgram::new(
        engine
            .path
            .parent()
            .unwrap()
            .join("no-such-engine")
            .to_str()
            .unwrap(),
    )
    .unwrap();
    let answer = ContainerEngineCli::default()
        .volumes_in_use(&missing, &volumes(&["idle"]))
        .await;
    assert_eq!(answer, Read::Failed);
}

#[tokio::test]
async fn an_engine_that_does_not_answer_in_time_is_unknown_and_is_not_waited_for() {
    let engine = Engine::with("exec sleep 20\n");
    let cli = ContainerEngineCli::new(Duration::from_millis(300));
    let started = Instant::now();

    let answer = cli
        .volumes_in_use(&engine.program(), &volumes(&["idle"]))
        .await;

    assert_eq!(answer, Read::Failed);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn the_engine_has_a_time_to_answer_that_is_not_none() {
    assert!(ENGINE_TIMEOUT > Duration::ZERO);
}
