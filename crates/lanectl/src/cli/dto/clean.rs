//! The JSON of `clean`, and of the holds in `status`.

use lanectl::app::{CleanReport, WorkspaceReport};
use lanectl::domain::cleanup::{KeepReason, Kept, PlaceDir, Removed, SkipReason};
use lanectl::domain::queue::{Cleaning, InUse};
use serde::Serialize;

use super::keep::KeepDto;

/// Why a workspace was left alone, as a tag. The two reasons that name a keep
/// carry it (`keep`), as the workspace was judged against it; no other reason
/// has the field.
#[derive(Debug, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
enum KeepReasonDto {
    ModeOff,
    Declared { keep: KeepDto },
    KeepUnknown { keep: KeepDto },
    ActivityUnknown,
    NotTracked,
    RecentlyUsed,
    OtherVolume,
    VolumeUnknown,
    Busy,
    BusyUnknown,
}

impl KeepReasonDto {
    /// `reason`, with the keep it names told from `report`.
    fn of(reason: &KeepReason, report: &WorkspaceReport) -> Self {
        match reason {
            KeepReason::ModeOff => Self::ModeOff,
            KeepReason::Declared(reference) => Self::Declared {
                keep: KeepDto::named(reference, &report.keeps),
            },
            KeepReason::KeepUnknown(reference) => Self::KeepUnknown {
                keep: KeepDto::named(reference, &report.keeps),
            },
            KeepReason::ActivityUnknown => Self::ActivityUnknown,
            KeepReason::NotTracked => Self::NotTracked,
            KeepReason::RecentlyUsed => Self::RecentlyUsed,
            KeepReason::OtherVolume => Self::OtherVolume,
            KeepReason::VolumeUnknown => Self::VolumeUnknown,
            KeepReason::Busy => Self::Busy,
            KeepReason::BusyUnknown => Self::BusyUnknown,
        }
    }
}

/// What in the queue stopped a hold, as a tag.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum InUseDto {
    Leased,
    Waiting,
    AlreadyHeld,
}

impl From<InUse> for InUseDto {
    fn from(why: InUse) -> Self {
        match why {
            InUse::Leased => Self::Leased,
            InUse::Waiting => Self::Waiting,
            InUse::AlreadyHeld => Self::AlreadyHeld,
        }
    }
}

/// Why a directory was not selected, as a tag.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SkipReasonDto {
    Absent,
    Unreadable,
    Redirected,
    Elsewhere,
    MarkerMissing,
    TagMissing,
    HoldsBoundary,
}

impl From<SkipReason> for SkipReasonDto {
    fn from(why: SkipReason) -> Self {
        match why {
            SkipReason::Absent => Self::Absent,
            SkipReason::Unreadable => Self::Unreadable,
            SkipReason::Redirected => Self::Redirected,
            SkipReason::Elsewhere => Self::Elsewhere,
            SkipReason::MarkerMissing => Self::MarkerMissing,
            SkipReason::TagMissing => Self::TagMissing,
            SkipReason::HoldsBoundary => Self::HoldsBoundary,
        }
    }
}

/// The place of a directory as the JSON shows it: a path relative to the
/// workspace, and not there at all for the workspace itself, so that the
/// output of a workspace with no place below it is what it always was.
fn place_text(place: &PlaceDir) -> Option<String> {
    (!place.is_root()).then(|| place.as_str().to_owned())
}

/// What was left alone and why.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum KeptDto {
    Workspace {
        #[serde(flatten)]
        reason: KeepReasonDto,
    },
    InUse {
        why: InUseDto,
    },
    OwnProcessUnreadable,
    Directory {
        recipe: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        place: Option<String>,
        dir: String,
        why: SkipReasonDto,
    },
    Failed {
        recipe: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        place: Option<String>,
        dir: String,
    },
}

impl KeptDto {
    /// What was left alone in `report`, with the keep a reason names.
    fn of(kept: &Kept, report: &WorkspaceReport) -> Self {
        match kept {
            Kept::Workspace(reason) => Self::Workspace {
                reason: KeepReasonDto::of(reason, report),
            },
            Kept::InUse(why) => Self::InUse { why: (*why).into() },
            Kept::OwnProcessUnreadable => Self::OwnProcessUnreadable,
            Kept::Directory {
                recipe,
                place,
                dir,
                why,
            } => Self::Directory {
                recipe: recipe.to_string(),
                place: place_text(place),
                dir: dir.to_string(),
                why: (*why).into(),
            },
            Kept::Failed { recipe, place, dir } => Self::Failed {
                recipe: recipe.to_string(),
                place: place_text(place),
                dir: dir.to_string(),
            },
        }
    }
}

/// One directory removed, or that would be.
#[derive(Debug, Serialize)]
struct RemovedDto {
    recipe: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    place: Option<String>,
    dir: String,
    bytes: u64,
}

impl From<&Removed> for RemovedDto {
    fn from(removed: &Removed) -> Self {
        Self {
            recipe: removed.recipe.to_string(),
            place: place_text(&removed.place),
            dir: removed.dir.to_string(),
            bytes: removed.bytes.get(),
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct WorkspaceDto {
    workspace: String,
    removed: Vec<RemovedDto>,
    kept: Vec<KeptDto>,
}

impl From<&WorkspaceReport> for WorkspaceDto {
    fn from(report: &WorkspaceReport) -> Self {
        Self {
            workspace: report.workspace.to_string(),
            removed: report.removed.iter().map(RemovedDto::from).collect(),
            kept: report
                .kept
                .iter()
                .map(|kept| KeptDto::of(kept, report))
                .collect(),
        }
    }
}

/// The JSON of `clean`. With the mode `dry_run`, `removed` lists what would be
/// removed.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum CleanDto {
    Clean {
        mode: &'static str,
        workspaces: Vec<WorkspaceDto>,
        unreadable: Vec<String>,
    },
}

impl From<&CleanReport> for CleanDto {
    fn from(report: &CleanReport) -> Self {
        Self::Clean {
            mode: report.mode.name(),
            workspaces: report.workspaces.iter().map(WorkspaceDto::from).collect(),
            unreadable: report.unreadable.iter().map(ToString::to_string).collect(),
        }
    }
}

/// A workspace held for a cleaning, as `status` shows it.
#[derive(Debug, Serialize)]
pub(super) struct CleaningDto {
    workspace: String,
    overlapping: Vec<String>,
    holder: String,
    pid: Option<u32>,
    began_at_micros: i64,
    until_micros: i64,
}

impl From<&Cleaning> for CleaningDto {
    fn from(cleaning: &Cleaning) -> Self {
        Self {
            workspace: cleaning.target().to_string(),
            overlapping: cleaning
                .group()
                .overlapping()
                .iter()
                .map(ToString::to_string)
                .collect(),
            holder: cleaning.holder().name().to_string(),
            pid: cleaning
                .holder()
                .evidence()
                .identities()
                .next()
                .map(|process| process.pid()),
            began_at_micros: cleaning.began_at().as_micros(),
            until_micros: cleaning.until().as_micros(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::json_of;
    use crate::cli::exit::CliOutcome;
    use lanectl::app::{CleanReport, WorkspaceReport};
    use lanectl::domain::cleanup::{
        ArtifactDir, CleanMode, KeepReason, Keeps, Kept, PlaceDir, Removed, ScanDir, SkipReason,
    };
    use lanectl::domain::health::Bytes;
    use lanectl::domain::ids::{KeepId, RecipeName, WorkspaceKey};
    use lanectl::domain::queue::InUse;
    use serde_json::json;

    fn removed(dir: &str, bytes: u64) -> Removed {
        Removed {
            recipe: RecipeName::new("cargo").unwrap(),
            place: PlaceDir::root(),
            dir: ArtifactDir::new(dir).unwrap(),
            bytes: Bytes::new(bytes),
        }
    }

    fn workspace(path: &str, removed: Vec<Removed>, kept: Vec<Kept>) -> WorkspaceReport {
        WorkspaceReport {
            workspace: WorkspaceKey::new(path).unwrap(),
            removed,
            kept,
            keeps: Keeps::default(),
        }
    }

    #[test]
    fn a_workspace_kept_for_a_keep_carries_the_keep_it_was_judged_against() {
        use lanectl::domain::cleanup::{DeclaredKeep, KeepPath, KeepRef};
        use lanectl::domain::ids::OwnerName;
        use lanectl::domain::time::Timestamp;
        let declared = DeclaredKeep {
            id: KeepId::new(uuid::Uuid::from_u128(1)),
            path: KeepPath::new("/w/a").unwrap(),
            owner: OwnerName::new("alpha").unwrap(),
            at: Timestamp::from_micros(1_000_000),
            until: Some(Timestamp::from_micros(9_000_000)),
        };
        let line = KeepPath::new("/w/b").unwrap();
        let mut kept = workspace(
            "/w/a",
            Vec::new(),
            vec![
                Kept::Workspace(KeepReason::Declared(KeepRef::Declared(declared.id))),
                Kept::Workspace(KeepReason::Declared(KeepRef::Settings(line.clone()))),
                Kept::Workspace(KeepReason::KeepUnknown(KeepRef::Declared(declared.id))),
                Kept::Workspace(KeepReason::KeepUnknown(KeepRef::Settings(line.clone()))),
                Kept::Workspace(KeepReason::KeepUnknown(KeepRef::Declared(KeepId::new(
                    uuid::Uuid::from_u128(9),
                )))),
                Kept::Workspace(KeepReason::Declared(KeepRef::Declared(KeepId::new(
                    uuid::Uuid::from_u128(8),
                )))),
            ],
        );
        kept.keeps = Keeps::new([declared.clone()], [line]);
        let report = CleanReport {
            mode: CleanMode::DryRun,
            workspaces: vec![kept],
            unreadable: Vec::new(),
        };
        let json = json_of(CliOutcome::Clean(report));
        assert_eq!(
            json["workspaces"][0]["kept"],
            json!([
                {
                    "kind": "workspace",
                    "reason": "declared",
                    "keep": {
                        "origin": "declared",
                        "id": declared.id.to_string(),
                        "path": "/w/a",
                        "owner": "alpha",
                        "at_micros": 1_000_000,
                        "until_micros": 9_000_000,
                    },
                },
                {
                    "kind": "workspace",
                    "reason": "declared",
                    "keep": {"origin": "settings", "path": "/w/b"},
                },
                {
                    "kind": "workspace",
                    "reason": "keep_unknown",
                    "keep": {
                        "origin": "declared",
                        "id": declared.id.to_string(),
                        "path": "/w/a",
                        "owner": "alpha",
                        "at_micros": 1_000_000,
                        "until_micros": 9_000_000,
                    },
                },
                {
                    "kind": "workspace",
                    "reason": "keep_unknown",
                    "keep": {"origin": "settings", "path": "/w/b"},
                },
                {
                    "kind": "workspace",
                    "reason": "keep_unknown",
                    "keep": {"origin": "unlisted", "id": uuid::Uuid::from_u128(9).to_string()},
                },
                {
                    "kind": "workspace",
                    "reason": "declared",
                    "keep": {"origin": "unlisted", "id": uuid::Uuid::from_u128(8).to_string()},
                },
            ])
        );
    }

    #[test]
    fn clean_lists_each_workspace_with_what_was_removed_and_what_was_kept_and_why() {
        let report = CleanReport {
            mode: CleanMode::DryRun,
            workspaces: vec![
                workspace("/w/a", vec![removed("target", 1_500)], Vec::new()),
                workspace(
                    "/w/b",
                    Vec::new(),
                    vec![
                        Kept::Workspace(KeepReason::RecentlyUsed),
                        Kept::InUse(InUse::Leased),
                        Kept::OwnProcessUnreadable,
                        Kept::Directory {
                            recipe: RecipeName::new("gradle").unwrap(),
                            place: PlaceDir::root(),
                            dir: ArtifactDir::new(".gradle").unwrap(),
                            why: SkipReason::Redirected,
                        },
                        Kept::Failed {
                            recipe: RecipeName::new("gradle").unwrap(),
                            place: PlaceDir::root(),
                            dir: ArtifactDir::new("build").unwrap(),
                        },
                    ],
                ),
            ],
            unreadable: Vec::new(),
        };
        assert_eq!(
            json_of(CliOutcome::Clean(report)),
            json!({
                "outcome": "clean",
                "mode": "dry_run",
                "unreadable": [],
                "workspaces": [
                    {
                        "workspace": "/w/a",
                        "removed": [{"recipe": "cargo", "dir": "target", "bytes": 1500}],
                        "kept": [],
                    },
                    {
                        "workspace": "/w/b",
                        "removed": [],
                        "kept": [
                            {"kind": "workspace", "reason": "recently_used"},
                            {"kind": "in_use", "why": "leased"},
                            {"kind": "own_process_unreadable"},
                            {"kind": "directory", "recipe": "gradle", "dir": ".gradle", "why": "redirected"},
                            {"kind": "failed", "recipe": "gradle", "dir": "build"},
                        ],
                    },
                ],
            })
        );
    }

    #[test]
    fn a_clean_of_nothing_is_an_empty_list() {
        let report = CleanReport {
            mode: CleanMode::On,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
        };
        assert_eq!(
            json_of(CliOutcome::Clean(report)),
            json!({"outcome": "clean", "mode": "on", "workspaces": [], "unreadable": []})
        );
    }

    #[test]
    fn a_place_below_the_workspace_a_new_reason_and_an_unreadable_directory_are_in_the_json() {
        let nested = PlaceDir::new("crates/x").unwrap();
        let report = CleanReport {
            mode: CleanMode::DryRun,
            workspaces: vec![workspace(
                "/w/a",
                vec![Removed {
                    place: nested.clone(),
                    ..removed("target", 7)
                }],
                vec![
                    Kept::Workspace(KeepReason::ActivityUnknown),
                    Kept::Workspace(KeepReason::NotTracked),
                    Kept::Directory {
                        recipe: RecipeName::new("cargo").unwrap(),
                        place: nested.clone(),
                        dir: ArtifactDir::new("target").unwrap(),
                        why: SkipReason::HoldsBoundary,
                    },
                    Kept::Failed {
                        recipe: RecipeName::new("cargo").unwrap(),
                        place: nested,
                        dir: ArtifactDir::new("target").unwrap(),
                    },
                ],
            )],
            unreadable: vec![ScanDir::new("/w/secret").unwrap()],
        };
        assert_eq!(
            json_of(CliOutcome::Clean(report)),
            json!({
                "outcome": "clean",
                "mode": "dry_run",
                "unreadable": ["/w/secret"],
                "workspaces": [{
                    "workspace": "/w/a",
                    "removed": [{"recipe": "cargo", "place": "crates/x", "dir": "target", "bytes": 7}],
                    "kept": [
                        {"kind": "workspace", "reason": "activity_unknown"},
                        {"kind": "workspace", "reason": "not_tracked"},
                        {"kind": "directory", "recipe": "cargo", "place": "crates/x", "dir": "target", "why": "holds_boundary"},
                        {"kind": "failed", "recipe": "cargo", "place": "crates/x", "dir": "target"},
                    ],
                }],
            })
        );
    }
}
