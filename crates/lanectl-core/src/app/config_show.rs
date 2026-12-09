//! `config show`: the effective settings, each with where its value came from.
//!
//! ```text
//!   SourcedSettings ──> config_show(settings, with_origin) ──> [ConfigLine { key, value, layer? }]
//! ```
//!
//! # Invariants
//!
//! - The lines are the settings the use cases run with, not a second reading of
//!   the layers: the entries were made by the same picks that made the
//!   [`Settings`](super::Settings).
//! - The layer is present only when the origin was asked for, so a caller that
//!   does not show origins cannot show one by mistake.

use super::settings::{ConfigValue, Layer, SourcedSettings};

/// One effective setting, with its layer when the origin was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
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
