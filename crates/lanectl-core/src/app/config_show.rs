//! `config show`: the effective settings, each with where its value came from,
//! and how two sets of settings differ.
//!
//! ```text
//!   SourcedSettings ──> config_show(settings, with_origin) ──> [ConfigLine { key, value, layer? }]
//!
//!   daemon's lines, this call's lines ──> Drift::of ──> Drift { changes: [Change { key, daemon?, here? }] }
//! ```
//!
//! # Invariants
//!
//! - The lines are the settings the use cases run with, not a second reading of
//!   the layers: the entries were made by the same picks that made the
//!   [`Settings`](super::Settings).
//! - The layer is present only when the origin was asked for, so a caller that
//!   does not show origins cannot show one by mistake.
//! - [`Drift::of`] is the one place that says whether two sets of settings
//!   differ. It compares the values ([`ConfigValue`], in their own types), key
//!   by key, and never looks at the layer a value came from: the same value
//!   from another layer is not a difference. A key only one side has is a
//!   difference too. Nothing here turns a value into text.

use std::collections::BTreeMap;

use super::settings::{ConfigValue, Layer, SourcedSettings};

/// One effective setting, with its layer when the origin was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLine {
    /// The setting's dotted key.
    pub key: String,
    /// Its value.
    pub value: ConfigValue,
    /// The layer that set it; `None` unless the origin was asked for.
    pub layer: Option<Layer>,
}

/// The effective settings in key order. With `with_origin`, each line carries
/// the layer its value came from.
pub fn config_show(settings: &SourcedSettings, with_origin: bool) -> Vec<ConfigLine> {
    settings
        .entries()
        .iter()
        .map(|entry| ConfigLine {
            key: entry.key.clone(),
            value: entry.value.clone(),
            layer: with_origin.then_some(entry.layer),
        })
        .collect()
}

/// A setting that has another value (or none) on one side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The setting's dotted key.
    pub key: String,
    /// Its value for the daemon; `None` when the daemon has no such setting.
    pub daemon: Option<ConfigValue>,
    /// Its value for this call; `None` when this call has no such setting.
    pub here: Option<ConfigValue>,
}

/// How the settings of a daemon differ from the settings of this call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Drift {
    /// The settings that differ, in key order.
    pub changes: Vec<Change>,
}

impl Drift {
    /// The keys whose value is not the same in `daemon` and in `here`.
    pub fn of(daemon: &[ConfigLine], here: &[ConfigLine]) -> Self {
        let mut keys: BTreeMap<&str, (Option<&ConfigValue>, Option<&ConfigValue>)> =
            BTreeMap::new();
        for line in daemon {
            keys.entry(line.key.as_str()).or_default().0 = Some(&line.value);
        }
        for line in here {
            keys.entry(line.key.as_str()).or_default().1 = Some(&line.value);
        }
        let changes = keys
            .into_iter()
            .filter(|(_, (daemon, here))| daemon != here)
            .map(|(key, (daemon, here))| Change {
                key: key.to_owned(),
                daemon: daemon.cloned(),
                here: here.cloned(),
            })
            .collect();
        Self { changes }
    }

    /// Whether the two sets of settings are the same.
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::time::Span;

    fn line(key: &str, secs: u64, layer: Option<Layer>) -> ConfigLine {
        ConfigLine {
            key: key.to_owned(),
            value: ConfigValue::Span(Span::from_secs(secs)),
            layer,
        }
    }

    #[test]
    fn the_same_lines_do_not_drift() {
        let lines = [
            line("timing.guard_tick", 5, None),
            line("timing.poll_interval", 2, None),
        ];
        assert!(Drift::of(&lines, &lines).is_empty());
    }

    #[test]
    fn the_same_value_from_another_layer_does_not_drift() {
        let daemon = [line("timing.guard_tick", 5, Some(Layer::File))];
        let here = [line("timing.guard_tick", 5, Some(Layer::Env))];
        assert!(Drift::of(&daemon, &here).is_empty());
    }

    #[test]
    fn a_value_that_differs_is_a_change_with_both_values() {
        let daemon = [
            line("timing.guard_tick", 5, None),
            line("timing.poll_interval", 2, None),
        ];
        let here = [
            line("timing.guard_tick", 2, None),
            line("timing.poll_interval", 2, None),
        ];
        assert_eq!(
            Drift::of(&daemon, &here).changes,
            [Change {
                key: "timing.guard_tick".to_owned(),
                daemon: Some(ConfigValue::Span(Span::from_secs(5))),
                here: Some(ConfigValue::Span(Span::from_secs(2))),
            }]
        );
    }

    #[test]
    fn a_key_only_one_side_has_is_a_change_with_no_value_on_the_other() {
        let daemon = [line("timing.guard_tick", 5, None)];
        let here = [line("timing.poll_interval", 2, None)];
        let drift = Drift::of(&daemon, &here);
        assert_eq!(
            drift.changes,
            [
                Change {
                    key: "timing.guard_tick".to_owned(),
                    daemon: Some(ConfigValue::Span(Span::from_secs(5))),
                    here: None,
                },
                Change {
                    key: "timing.poll_interval".to_owned(),
                    daemon: None,
                    here: Some(ConfigValue::Span(Span::from_secs(2))),
                },
            ]
        );
    }
}
