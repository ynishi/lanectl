//! The JSON of `keep` and `unkeep`, and of a keep wherever it is shown
//! (`status`, and the workspaces `clean` left alone).

use lanectl::app::UnkeepReport;
use lanectl::domain::cleanup::{
    Declaration, DeclaredKeep, Keep, KeepEnd, KeepLookup, KeepRef, Keeps,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A keep, by where it came from. A line of the settings has a path and
/// nothing else; a declaration has its id, owner and times too: `until_micros`
/// for a keep that ends at a time (null otherwise), and for a keep that lapses
/// once its place goes unused, `idle_micros` (its span) and
/// `lapses_if_unused_micros` (when it lapses if its place is not used after it
/// was declared), both left out for any other keep. `Unlisted` is
/// a declaration that a reason names and that is not among the keeps the
/// workspace was judged against (the use case does not produce one): all there
/// is of it is its id.
///
/// `status` lists the keeps in force with it, and its text is drawn from it, so
/// it is read back as well as written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "origin", rename_all = "snake_case")]
pub(in crate::cli) enum KeepDto {
    Settings {
        path: String,
    },
    Declared {
        id: String,
        path: String,
        owner: String,
        at_micros: i64,
        until_micros: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idle_micros: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lapses_if_unused_micros: Option<i64>,
    },
    Unlisted {
        id: String,
    },
}

impl KeepDto {
    /// The keep `reference` points at: as it is among `judged` when it is,
    /// and as much as the reference says when it is not.
    pub(super) fn named(reference: &KeepRef, judged: &Keeps) -> Self {
        match judged.find(reference) {
            KeepLookup::Found(keep) => Self::from(keep),
            KeepLookup::Unlisted(KeepRef::Settings(path)) => Self::Settings {
                path: path.to_string(),
            },
            KeepLookup::Unlisted(KeepRef::Declared(id)) => Self::Unlisted { id: id.to_string() },
        }
    }
}

impl From<&DeclaredKeep> for KeepDto {
    fn from(keep: &DeclaredKeep) -> Self {
        let (until_micros, idle_micros) = match keep.end {
            KeepEnd::Never => (None, None),
            KeepEnd::At(until) => (Some(until.as_micros()), None),
            KeepEnd::Idle(idle) => (None, Some(idle.as_micros())),
        };
        Self::Declared {
            id: keep.id.to_string(),
            path: keep.path.to_string(),
            owner: keep.owner.to_string(),
            at_micros: keep.at.as_micros(),
            until_micros,
            idle_micros,
            lapses_if_unused_micros: keep.lapses_if_unused().map(|at| at.as_micros()),
        }
    }
}

impl From<&Keep> for KeepDto {
    fn from(keep: &Keep) -> Self {
        match keep {
            Keep::Settings { path } => Self::Settings {
                path: path.to_string(),
            },
            Keep::Declared(declared) => declared.into(),
        }
    }
}

/// The JSON of `keep`: the declaration, and the one of the same owner on the
/// same path that it replaced, if there was one.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum KeptDto {
    Kept {
        keep: KeepDto,
        replaced: Option<KeepDto>,
    },
}

impl From<&Declaration> for KeptDto {
    fn from(declaration: &Declaration) -> Self {
        Self::Kept {
            keep: (&declaration.keep).into(),
            replaced: declaration.replaced.as_ref().map(KeepDto::from),
        }
    }
}

/// The JSON of `unkeep`: the declaration removed (none when the owner had
/// none on the path), and the keeps in force that still name the path.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum UnkeptDto {
    Unkept {
        path: String,
        owner: String,
        removed: Option<KeepDto>,
        standing: Vec<KeepDto>,
    },
}

impl From<&UnkeepReport> for UnkeptDto {
    fn from(report: &UnkeepReport) -> Self {
        Self::Unkept {
            path: report.path.to_string(),
            owner: report.owner.to_string(),
            removed: report.removed.as_ref().map(KeepDto::from),
            standing: report.standing.iter().map(KeepDto::from).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::json_of;
    use crate::cli::exit::CliOutcome;
    use lanectl::app::UnkeepReport;
    use lanectl::domain::cleanup::{Declaration, DeclaredKeep, Keep, KeepEnd, KeepPath};
    use lanectl::domain::ids::{KeepId, OwnerName};
    use lanectl::domain::time::{Span, Timestamp};
    use serde_json::json;
    use uuid::Uuid;

    fn declared(n: u128, path: &str, owner: &str, until: Option<i64>) -> DeclaredKeep {
        DeclaredKeep {
            id: KeepId::new(Uuid::from_u128(n)),
            path: KeepPath::new(path).unwrap(),
            owner: OwnerName::new(owner).unwrap(),
            at: Timestamp::from_micros(1_000_000),
            end: until.map_or(KeepEnd::Never, |until| {
                KeepEnd::At(Timestamp::from_micros(until))
            }),
        }
    }

    #[test]
    fn an_idle_keep_gives_its_span_and_when_it_lapses_if_unused() {
        let idle = DeclaredKeep {
            end: KeepEnd::Idle(Span::from_secs(60)),
            ..declared(1, "/w/a", "alpha", None)
        };
        let json = json_of(CliOutcome::Keep(Declaration {
            keep: idle,
            replaced: Some(declared(1, "/w/a", "alpha", None)),
        }));
        assert_eq!(
            json["keep"],
            json!({
                "origin": "declared",
                "id": id_text(1),
                "path": "/w/a",
                "owner": "alpha",
                "at_micros": 1_000_000,
                "until_micros": null,
                "idle_micros": 60_000_000,
                "lapses_if_unused_micros": 61_000_000,
            })
        );
        // A keep that does not lapse so has neither field.
        assert_eq!(json["replaced"].get("idle_micros"), None);
        assert_eq!(json["replaced"].get("lapses_if_unused_micros"), None);
    }

    fn id_text(n: u128) -> String {
        Uuid::from_u128(n).to_string()
    }

    #[test]
    fn keep_gives_the_declaration_and_what_it_replaced() {
        let fresh = Declaration {
            keep: declared(1, "/w/a", "alpha", Some(9_000_000)),
            replaced: None,
        };
        assert_eq!(
            json_of(CliOutcome::Keep(fresh)),
            json!({
                "outcome": "kept",
                "keep": {
                    "origin": "declared",
                    "id": id_text(1),
                    "path": "/w/a",
                    "owner": "alpha",
                    "at_micros": 1_000_000,
                    "until_micros": 9_000_000,
                },
                "replaced": null,
            })
        );
        let again = Declaration {
            keep: declared(1, "/w/a", "alpha", None),
            replaced: Some(declared(1, "/w/a", "alpha", Some(500))),
        };
        let json = json_of(CliOutcome::Keep(again));
        assert_eq!(json["keep"]["until_micros"], json!(null));
        assert_eq!(json["replaced"]["until_micros"], json!(500));
    }

    #[test]
    fn unkeep_gives_what_was_removed_and_what_still_stands() {
        let report = UnkeepReport {
            path: KeepPath::new("/w/a").unwrap(),
            owner: lanectl::domain::ids::OwnerQuery::new("alpha").unwrap(),
            removed: Some(declared(1, "/w/a", "alpha", None)),
            standing: vec![
                Keep::Declared(declared(2, "/w/a", "beta", None)),
                Keep::Settings {
                    path: KeepPath::new("/w/a").unwrap(),
                },
            ],
        };
        let json = json_of(CliOutcome::Unkeep(report));
        assert_eq!(json["outcome"], json!("unkept"));
        assert_eq!(json["path"], json!("/w/a"));
        assert_eq!(json["owner"], json!("alpha"));
        assert_eq!(json["removed"]["id"], json!(id_text(1)));
        assert_eq!(json["standing"][0]["owner"], json!("beta"));
        assert_eq!(
            json["standing"][1],
            json!({"origin": "settings", "path": "/w/a"})
        );
    }

    #[test]
    fn unkeep_of_nothing_removed_nothing() {
        let report = UnkeepReport {
            path: KeepPath::new("/w/a").unwrap(),
            owner: lanectl::domain::ids::OwnerQuery::new("alpha").unwrap(),
            removed: None,
            standing: Vec::new(),
        };
        let json = json_of(CliOutcome::Unkeep(report));
        assert_eq!(json["removed"], json!(null));
        assert_eq!(json["standing"], json!([]));
    }
}
