//! The JSON of a keep as `status` shows it.

use lanectl::domain::cleanup::{DeclaredKeep, Keep, KeepEnd};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A keep, by where it came from. A line of the settings has a path and
/// nothing else; a declaration has its id, owner and times too: `until_micros`
/// for a keep that ends at a time (null otherwise), and for a keep that lapses
/// once its place goes unused, `idle_micros` (its span) and
/// `lapses_if_unused_micros` (when it lapses if its place is not used after it
/// was declared), both left out for any other keep.
///
/// `status` lists the keeps in force with it, so it is read back as well as
/// written.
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

#[cfg(test)]
mod tests {
    use super::KeepDto;
    use lanectl::domain::cleanup::{DeclaredKeep, Keep, KeepEnd, KeepPath};
    use lanectl::domain::ids::{KeepId, OwnerName};
    use lanectl::domain::time::{Span, Timestamp};
    use serde_json::json;
    use uuid::Uuid;

    fn declared(end: KeepEnd) -> DeclaredKeep {
        DeclaredKeep {
            id: KeepId::new(Uuid::from_u128(1)),
            path: KeepPath::new("/w/a").unwrap(),
            owner: OwnerName::new("alpha").unwrap(),
            at: Timestamp::from_micros(1_000_000),
            end,
        }
    }

    fn json_of(keep: &Keep) -> serde_json::Value {
        serde_json::to_value(KeepDto::from(keep)).unwrap()
    }

    #[test]
    fn an_idle_keep_gives_its_span_and_when_it_lapses_if_unused() {
        let idle = Keep::Declared(declared(KeepEnd::Idle(Span::from_secs(60))));
        assert_eq!(
            json_of(&idle),
            json!({
                "origin": "declared",
                "id": Uuid::from_u128(1).to_string(),
                "path": "/w/a",
                "owner": "alpha",
                "at_micros": 1_000_000,
                "until_micros": null,
                "idle_micros": 60_000_000,
                "lapses_if_unused_micros": 61_000_000,
            })
        );
    }

    #[test]
    fn a_keep_that_ends_at_a_time_gives_the_time_and_nothing_of_idleness() {
        let json = json_of(&Keep::Declared(declared(KeepEnd::At(
            Timestamp::from_micros(9_000_000),
        ))));
        assert_eq!(json["until_micros"], json!(9_000_000));
        assert_eq!(json.get("idle_micros"), None);
        assert_eq!(json.get("lapses_if_unused_micros"), None);
    }

    #[test]
    fn a_keep_of_the_settings_gives_its_path_only() {
        let settings = Keep::Settings {
            path: KeepPath::new("/w/a").unwrap(),
        };
        assert_eq!(
            json_of(&settings),
            json!({"origin": "settings", "path": "/w/a"})
        );
    }
}
