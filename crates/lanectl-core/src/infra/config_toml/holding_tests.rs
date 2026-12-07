//! The holdings and the census of the settings file: how they are read, and
//! what is refused while reading. Which kind takes which field, whether the
//! paths are absolute and whether the caps and lengths are in order is the
//! layering's check (`tests/settings_holdings.rs`).

use std::path::{Path, PathBuf};

use super::file::parse;
use super::*;
use crate::app::settings::PartialSettings;
use crate::domain::health::Bytes;
use crate::domain::holding::{CapParts, ContainerVolume, HoldingKind, WhenParts, WorkOwner};
use crate::domain::ids::{HoldingName, OwnerName, SweepName};
use crate::domain::time::Span;

const GIB: u64 = 1024 * 1024 * 1024;

fn read(text: &str) -> Result<PartialSettings, ConfigReadError> {
    parse(text, Path::new("settings.toml"))
}

fn refusal(text: &str) -> String {
    let error = read(text).unwrap_err();
    let mut said = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        said.push_str(": ");
        said.push_str(&cause.to_string());
        source = cause.source();
    }
    said
}

#[test]
fn every_kind_of_entry_is_read_as_written() {
    let layer = read(
        r#"
[[holdings]]
name = "claude-transcripts"
kind = "transcript"
root = "/home/me/.claude/projects"
warn_above = { high = "30GiB", low = "20GiB" }

[[holdings]]
name = "gradle-cache"
kind = "cache"
root = "/home/me/.gradle/caches"
sweep = "gradle-caches"
reclaim_when = { above = { high = "15GiB", low = 8589934592 } }

[[holdings]]
name = "docker"
kind = "container_store"
root = "/home/me/docker.raw"
engine = "/usr/local/bin/docker"
volumes = ["lanectl-verify-target", "other"]
sweep = "docker-volumes"
reclaim_when = { idle_for = 86400 }

[[holdings]]
name = "agent-copy"
kind = "work_copy"
root = "/home/me/copies"
owner = "session:agent-1"
grace = 600
"#,
    )
    .unwrap();

    let holdings = layer.holdings.unwrap();
    assert_eq!(holdings.len(), 4);
    assert_eq!(
        holdings[0].name,
        HoldingName::new("claude-transcripts").unwrap()
    );
    assert_eq!(holdings[0].kind, HoldingKind::Transcript);
    assert_eq!(holdings[0].root, PathBuf::from("/home/me/.claude/projects"));
    assert_eq!(
        holdings[0].warn_above,
        Some(CapParts {
            high: Bytes::new(30 * GIB),
            low: Bytes::new(20 * GIB)
        })
    );
    assert_eq!(holdings[0].sweep, None, "what is not written is absent");
    assert_eq!(
        holdings[1].sweep,
        Some(SweepName::new("gradle-caches").unwrap())
    );
    assert_eq!(
        holdings[1].when,
        Some(WhenParts::Above(CapParts {
            high: Bytes::new(15 * GIB),
            low: Bytes::new(8 * GIB)
        }))
    );
    assert_eq!(
        holdings[2].engine,
        Some(PathBuf::from("/usr/local/bin/docker"))
    );
    assert_eq!(
        holdings[2].volumes,
        Some(vec![
            ContainerVolume::new("lanectl-verify-target").unwrap(),
            ContainerVolume::new("other").unwrap()
        ])
    );
    assert_eq!(
        holdings[2].when,
        Some(WhenParts::IdleFor(Span::from_secs(86_400)))
    );
    assert_eq!(
        holdings[3].owner,
        Some(WorkOwner::Session(OwnerName::new("agent-1").unwrap()))
    );
    assert_eq!(holdings[3].grace, Some(Span::from_secs(600)));
}

#[test]
fn an_owner_is_a_job_or_a_session() {
    let layer =
        read("[[holdings]]\nname = \"a\"\nkind = \"work_copy\"\nroot = \"/a\"\nowner = \"job\"\n")
            .unwrap();
    assert_eq!(layer.holdings.unwrap()[0].owner, Some(WorkOwner::Job));
    let said = refusal(
        "[[holdings]]\nname = \"a\"\nkind = \"work_copy\"\nroot = \"/a\"\nowner = \"somebody\"\n",
    );
    assert!(said.contains("holdings[0].owner"), "{said}");
    let said = refusal(
        "[[holdings]]\nname = \"a\"\nkind = \"work_copy\"\nroot = \"/a\"\nowner = \"session:run-5\"\n",
    );
    assert!(said.contains("holdings[0].owner"), "{said}");
}

#[test]
fn a_kind_does_not_decide_which_fields_are_read() {
    let layer =
        read("[[holdings]]\nname = \"t\"\nkind = \"transcript\"\nroot = \"/t\"\nsweep = \"s\"\n")
            .unwrap();
    assert!(layer.holdings.unwrap()[0].sweep.is_some());
}

#[test]
fn what_is_not_written_is_absent_and_not_the_default() {
    let layer = read("[cleanup]\nmode = \"on\"\n").unwrap();
    assert_eq!(layer.holdings, None);
    assert_eq!(layer.census, None);
}

#[test]
fn a_field_that_is_missing_is_refused_naming_its_key() {
    for (text, key) in [
        (
            "[[holdings]]\nkind = \"log\"\nroot = \"/a\"\n",
            "holdings[0].name",
        ),
        (
            "[[holdings]]\nname = \"a\"\nroot = \"/a\"\n",
            "holdings[0].kind",
        ),
        (
            "[[holdings]]\nname = \"ok\"\nkind = \"log\"\nroot = \"/ok\"\n\n[[holdings]]\nname = \"a\"\nkind = \"log\"\n",
            "holdings[1].root",
        ),
    ] {
        let said = refusal(text);
        assert!(said.contains(key), "{key} in {said}");
    }
}

#[test]
fn a_kind_a_name_and_a_volume_that_are_not_are_refused_naming_the_key() {
    let said = refusal("[[holdings]]\nname = \"a\"\nkind = \"diskimage\"\nroot = \"/a\"\n");
    assert!(said.contains("holdings[0].kind"), "{said}");
    assert!(
        said.contains("container_store"),
        "the kinds are listed: {said}"
    );
    let said = refusal("[[holdings]]\nname = \"two words\"\nkind = \"log\"\nroot = \"/a\"\n");
    assert!(said.contains("holdings[0].name"), "{said}");
    let said = refusal(
        "[[holdings]]\nname = \"a\"\nkind = \"container_store\"\nroot = \"/a\"\nvolumes = [\"-rf\"]\n",
    );
    assert!(said.contains("holdings[0].volumes"), "{said}");
}

#[test]
fn a_reclaim_when_with_both_forms_or_neither_is_refused_naming_it() {
    let both = "[[holdings]]\nname = \"a\"\nkind = \"cache\"\nroot = \"/a\"\n\
                reclaim_when = { idle_for = 1, above = { high = 2, low = 1 } }\n";
    let said = refusal(both);
    assert!(said.contains("holdings[0].reclaim_when"), "{said}");
    assert!(!said.contains("holdings[0].reclaim_when."), "{said}");
    let neither =
        "[[holdings]]\nname = \"a\"\nkind = \"cache\"\nroot = \"/a\"\nreclaim_when = {}\n";
    let said = refusal(neither);
    assert!(said.contains("holdings[0].reclaim_when"), "{said}");
}

#[test]
fn a_cap_without_a_mark_is_refused_naming_the_mark() {
    let said = refusal(
        "[[holdings]]\nname = \"a\"\nkind = \"log\"\nroot = \"/a\"\nwarn_above = { high = \"1GiB\" }\n",
    );
    assert!(said.contains("holdings[0].warn_above.low"), "{said}");
    let said = refusal(
        "[[holdings]]\nname = \"a\"\nkind = \"cache\"\nroot = \"/a\"\n\
         reclaim_when = { above = { low = \"1GiB\" } }\n",
    );
    assert!(
        said.contains("holdings[0].reclaim_when.above.high"),
        "{said}"
    );
}

#[test]
fn a_size_that_is_not_one_is_refused_naming_the_key_of_the_mark() {
    let said = refusal(
        "[[holdings]]\nname = \"a\"\nkind = \"log\"\nroot = \"/a\"\n\
         warn_above = { high = \"3 gigs\", low = 1 }\n",
    );
    assert!(said.contains("holdings[0].warn_above.high"), "{said}");
}

#[test]
fn a_key_the_entry_does_not_have_is_refused() {
    let said =
        refusal("[[holdings]]\nname = \"a\"\nkind = \"log\"\nroot = \"/a\"\nretention = 3\n");
    assert!(said.contains("retention"), "{said}");
}

#[test]
fn the_census_is_read_as_written() {
    let layer = read(
        "[census]\nscan = [\"/home/me\", \"/data\"]\ntop = 30\nmin_size = \"2GiB\"\nmin_growth = \"1GiB\"\n",
    )
    .unwrap();
    let census = layer.census.unwrap();
    assert_eq!(
        census.scan,
        [PathBuf::from("/home/me"), PathBuf::from("/data")]
    );
    assert_eq!(census.top, 30);
    assert_eq!(census.min_size, Bytes::new(2 * GIB));
    assert_eq!(census.min_growth, Bytes::new(GIB));
}

#[test]
fn a_census_key_that_is_missing_is_refused_naming_it() {
    let all = [
        ("scan", "scan = [\"/a\"]"),
        ("top", "top = 3"),
        ("min_size", "min_size = 1"),
        ("min_growth", "min_growth = 1"),
    ];
    for (left_out, _) in all {
        let lines: Vec<&str> = all
            .iter()
            .filter(|(name, _)| *name != left_out)
            .map(|(_, line)| *line)
            .collect();
        let said = refusal(&format!("[census]\n{}\n", lines.join("\n")));
        assert!(
            said.contains(&format!("census.{left_out}")),
            "{left_out}: {said}"
        );
    }
}

#[test]
fn do_census_in_a_schedule_is_read_by_the_one_table_of_what_a_schedule_does() {
    let layer = read(
        "[[health.schedule]]\nname = \"census\"\nevery = 21600\nwhen = \"quiet\"\ntimeout = 900\n\
         run = [{ do = \"census\" }]\n",
    )
    .unwrap();
    let schedules = layer.health.schedules.unwrap();
    assert_eq!(schedules.len(), 1);
    assert_eq!(schedules[0].run.len(), 1);
}
