//! What the last discovery walk found, kept in a file of a temporary state
//! directory: what is saved is loaded back, and a file that is missing, not
//! JSON or of another version answers nothing.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;

use lanectl_core::app::space::{Discovery, Found, FoundCache as _};
use lanectl_core::domain::space::{Kind, Location};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::infra::space_cache_fs::SpaceCacheFile;

fn discovery() -> Discovery {
    Discovery {
        made: Timestamp::from_micros(1_700_000_000_000_000),
        scope: "/r\nallow /r".to_owned(),
        found: vec![
            Found {
                location: Location::new("/r/a/target").unwrap(),
                kind: Kind::CargoTarget,
                touched: Timestamp::from_micros(1_600_000_000_000_000),
                holds_denied: false,
                holds_work_tree: true,
            },
            Found {
                location: Location::new("/r/.cache/tool").unwrap(),
                kind: Kind::Cache,
                touched: Timestamp::from_micros(1_500_000_000_000_000),
                holds_denied: true,
                holds_work_tree: false,
            },
        ],
    }
}

#[tokio::test]
async fn what_is_saved_is_loaded_back_and_only_its_owner_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    let cache = SpaceCacheFile::in_dir(dir.path());

    assert_eq!(cache.load().await, None, "nothing kept yet");
    cache.save(&discovery()).await;

    assert_eq!(cache.load().await, Some(discovery()));
    let mode = fs::metadata(cache.path()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test]
async fn a_file_that_is_not_a_record_of_this_build_answers_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cache = SpaceCacheFile::in_dir(dir.path());

    fs::write(cache.path(), "not json").unwrap();
    assert_eq!(cache.load().await, None);

    cache.save(&discovery()).await;
    let written = fs::read_to_string(cache.path()).unwrap();
    fs::write(
        cache.path(),
        written.replacen("\"version\":1", "\"version\":999", 1),
    )
    .unwrap();
    assert_eq!(cache.load().await, None, "another version");
}
