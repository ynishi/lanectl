//! The unit of a verification: a gate.

use std::fmt;

use lanectl_core::infra::platform::Platform;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A gate is one check that a tree is green for: the checks that do not depend
/// on a platform, or the checks of one platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Gate {
    /// Formatting, the rustdoc, `cargo deny` and the books: run once, on the
    /// host.
    Common,
    /// The checks of one platform, in the isolation that platform has.
    Platform(Platform),
}

impl Gate {
    /// Every gate: `Common`, then each platform in the order of
    /// `Platform::ALL`. Made from that list, so a platform added to the table of
    /// `build.rs` is a gate here without a second edit.
    pub const ALL: [Gate; 1 + Platform::ALL.len()] = {
        let mut all = [Gate::Common; 1 + Platform::ALL.len()];
        let mut at = 0;
        while at < Platform::ALL.len() {
            #[allow(
                clippy::indexing_slicing,
                reason = "at is below the length of both arrays, and a const block cannot return an error"
            )]
            {
                all[at + 1] = Gate::Platform(Platform::ALL[at]);
            }
            at += 1;
        }
        all
    };

    /// The name that is the file of its verdict and the argument of
    /// `xtask verify`.
    pub fn name(self) -> &'static str {
        match self {
            Gate::Common => "common",
            Gate::Platform(platform) => platform.name(),
        }
    }

    /// The gate called `name`, or `None` when there is none.
    pub fn from_name(name: &str) -> Option<Gate> {
        Gate::ALL.into_iter().find(|gate| gate.name() == name)
    }

    /// The machine CI runs the gate on. The match is exhaustive, so a platform
    /// added to the table says here where it runs.
    pub fn runs_on(self) -> &'static str {
        match self {
            Gate::Common => "ubuntu-latest",
            Gate::Platform(platform) => match platform {
                Platform::Macos => "macos-latest",
                Platform::Linux => "ubuntu-latest",
            },
        }
    }
}

impl fmt::Display for Gate {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.name())
    }
}

impl Serialize for Gate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for Gate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Gate, D::Error> {
        let name = String::deserialize(deserializer)?;
        Gate::from_name(&name).ok_or_else(|| serde::de::Error::custom(format!("no gate {name:?}")))
    }
}

/// One entry of the matrix CI makes its jobs from.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MatrixEntry {
    /// The gate the job verifies.
    pub gate: Gate,
    /// The machine the job runs on.
    pub runs_on: String,
}

/// The matrix of CI: one entry for each gate of [`Gate::ALL`], in its order.
pub fn matrix() -> Vec<MatrixEntry> {
    Gate::ALL
        .into_iter()
        .map(|gate| MatrixEntry {
            gate,
            runs_on: gate.runs_on().to_owned(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_is_common_then_each_platform_in_the_order_of_the_table() {
        let names: Vec<&str> = Gate::ALL.iter().map(|gate| gate.name()).collect();
        assert_eq!(names, ["common", "macos", "linux"]);
    }

    #[test]
    fn a_name_gives_back_its_gate() {
        for gate in Gate::ALL {
            assert_eq!(Gate::from_name(gate.name()), Some(gate));
        }
        assert_eq!(Gate::from_name("windows"), None);
        assert_eq!(Gate::from_name(""), None);
    }

    #[test]
    fn the_matrix_has_one_entry_for_each_gate_in_order() {
        let text = serde_json::to_string(&matrix()).unwrap();
        let read: Vec<MatrixEntry> = serde_json::from_str(&text).unwrap();
        let gates: Vec<Gate> = read.iter().map(|entry| entry.gate).collect();
        assert_eq!(gates, Gate::ALL);
        assert_eq!(read.len(), 1 + Platform::ALL.len());
        assert!(read.iter().all(|entry| !entry.runs_on.is_empty()));
    }

    #[test]
    fn the_matrix_is_written_with_the_names_of_the_gates() {
        let value: serde_json::Value = serde_json::to_value(matrix()).unwrap();
        assert_eq!(value[0]["gate"], "common");
        assert_eq!(value[1]["gate"], "macos");
        assert_eq!(value[1]["runs_on"], "macos-latest");
        assert_eq!(value[2]["gate"], "linux");
    }
}
