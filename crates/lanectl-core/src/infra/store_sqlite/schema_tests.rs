//! The one test that lists every table of the store.
//!
//! A step that adds a migration updates the list here. It is kept in a file of
//! its own so that such an update does not touch a test file that an approved
//! verification document pins.

use super::test_fixtures::{opened, raw};
use crate::domain::time::Span;

const BUSY: Span = Span::from_secs(5);

#[tokio::test]
async fn a_fresh_store_has_exactly_these_tables() {
    let store = opened(BUSY).await;
    let db = store.db();
    store.driver.shutdown().await.unwrap();
    let mut tables: Vec<String> = raw(&db)
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    tables.sort();
    assert_eq!(
        tables,
        [
            "census_dirs",
            "census_held",
            "census_reported",
            "census_runs",
            "census_unreadable",
            "census_withheld",
            "cleanings",
            "daemon_beat",
            "daemon_run",
            "events",
            "gauge_levels",
            "gauge_states",
            "holding_warnings",
            "inbox",
            "jobs",
            "keeps",
            "lease_loads",
            "leases",
            "push_cursor",
            "reaction_runs",
            "schedules",
            "sightings",
            "watch_events"
        ]
    );
}
