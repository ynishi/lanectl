//! Whether a tree is green. The one place that decides it.

use std::path::Path;

use crate::gate::Gate;
use crate::tree::TreeId;
use crate::verdict::{self, Outcome, ReadError, Verdict};

/// What each gate says about the tree, in the order of [`Gate::ALL`].
#[derive(Debug, PartialEq, Eq)]
pub struct Green {
    /// One line for each gate.
    pub rows: Vec<(Gate, Outcome)>,
}

impl Green {
    /// Green only when every gate passed on this tree. A gate that was not run
    /// is not a pass.
    pub fn is_green(&self) -> bool {
        self.rows
            .iter()
            .all(|(_, outcome)| *outcome == Outcome::Pass)
    }

    /// One line for each gate, then the verdict on the tree.
    pub fn report(&self) -> String {
        let mut text = String::new();
        for (gate, outcome) in &self.rows {
            let line = match outcome {
                Outcome::Pass => format!("pass     {gate}"),
                Outcome::Fail(why) => format!("FAIL     {gate}: {why}"),
                Outcome::NotRun(why) => format!("not run  {gate}: {why}"),
            };
            text.push_str(&line);
            text.push('\n');
        }
        text.push_str(if self.is_green() {
            "green\n"
        } else {
            "not green\n"
        });
        text
    }
}

/// What one gate says about the tree `now`, given what was read for it.
fn judge(read: Result<Verdict, ReadError>, now: &TreeId) -> Outcome {
    match read {
        Err(ReadError::Missing) => Outcome::Fail("no result".to_owned()),
        Err(ReadError::Unreadable(why)) => Outcome::Fail(format!("unreadable result: {why}")),
        Ok(verdict) if verdict.tree != *now => Outcome::Fail("stale result".to_owned()),
        Ok(verdict) => verdict.outcome,
    }
}

/// Collects the verdict of every gate of [`Gate::ALL`] for the tree `now`. A
/// gate with no verdict, one that cannot be read and one made for another tree
/// are failures. This is the only function that adds the gates up: the hand
/// check and CI both call it.
pub fn green(read: impl Fn(Gate) -> Result<Verdict, ReadError>, now: &TreeId) -> Green {
    Green {
        rows: Gate::ALL
            .into_iter()
            .map(|gate| (gate, judge(read(gate), now)))
            .collect(),
    }
}

/// [`green`] over the verdict files under `root`, for the work tree there.
pub fn green_of(root: &Path) -> Result<Green, String> {
    let now = TreeId::of(root)?;
    Ok(green(|gate| verdict::read(root, gate), &now))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn tree(id: &str) -> TreeId {
        serde_json::from_value(serde_json::Value::String(id.to_owned())).unwrap()
    }

    /// The verdicts that are there, by gate; every other gate has no file.
    fn read_from(
        files: HashMap<Gate, Result<Verdict, ReadError>>,
    ) -> impl Fn(Gate) -> Result<Verdict, ReadError> {
        move |gate| files.get(&gate).cloned().unwrap_or(Err(ReadError::Missing))
    }

    fn verdict(gate: Gate, outcome: Outcome, id: &str) -> Result<Verdict, ReadError> {
        Ok(Verdict {
            gate,
            outcome,
            tree: tree(id),
        })
    }

    /// Every gate has the same outcome on tree `now`, except those in `changes`.
    fn files(
        changes: &[(Gate, Result<Verdict, ReadError>)],
    ) -> HashMap<Gate, Result<Verdict, ReadError>> {
        let mut files: HashMap<Gate, Result<Verdict, ReadError>> = Gate::ALL
            .into_iter()
            .map(|gate| (gate, verdict(gate, Outcome::Pass, "now")))
            .collect();
        for (gate, read) in changes {
            files.insert(*gate, read.clone());
        }
        files
    }

    fn outcome_of(green: &Green, gate: Gate) -> &Outcome {
        &green.rows.iter().find(|(g, _)| *g == gate).unwrap().1
    }

    #[test]
    fn every_gate_passing_on_this_tree_is_green() {
        let green = green(read_from(files(&[])), &tree("now"));
        assert!(green.is_green(), "{}", green.report());
        assert_eq!(green.rows.len(), Gate::ALL.len());
    }

    #[test]
    fn one_failure_is_not_green_and_the_report_names_the_gate_and_why() {
        let gate = Gate::ALL[1];
        let green = green(
            read_from(files(&[(
                gate,
                verdict(gate, Outcome::Fail("clippy".into()), "now"),
            )])),
            &tree("now"),
        );
        assert!(!green.is_green());
        assert!(
            green.report().contains(&format!("{gate}: clippy")),
            "{}",
            green.report()
        );
    }

    #[test]
    fn one_gate_not_run_is_not_green_and_is_named_as_not_run() {
        let gate = Gate::ALL[2];
        let green = green(
            read_from(files(&[(
                gate,
                verdict(gate, Outcome::NotRun("no docker".into()), "now"),
            )])),
            &tree("now"),
        );
        assert!(!green.is_green());
        let report = green.report();
        assert!(
            report.contains("not run") && report.contains("no docker"),
            "{report}"
        );
    }

    #[test]
    fn a_gate_with_no_result_is_a_failure() {
        let gate = Gate::ALL[1];
        let green = green(
            read_from(files(&[(gate, Err(ReadError::Missing))])),
            &tree("now"),
        );
        assert!(!green.is_green());
        assert_eq!(
            outcome_of(&green, gate),
            &Outcome::Fail("no result".to_owned())
        );
    }

    #[test]
    fn a_result_that_cannot_be_read_is_a_failure() {
        let gate = Gate::ALL[1];
        let green = green(
            read_from(files(&[(
                gate,
                Err(ReadError::Unreadable("bad json".into())),
            )])),
            &tree("now"),
        );
        assert!(!green.is_green());
        assert!(
            matches!(outcome_of(&green, gate), Outcome::Fail(why) if why.contains("unreadable"))
        );
    }

    #[test]
    fn a_result_made_for_another_tree_is_stale() {
        let gate = Gate::ALL[2];
        let green = green(
            read_from(files(&[(gate, verdict(gate, Outcome::Pass, "before"))])),
            &tree("now"),
        );
        assert!(!green.is_green());
        assert_eq!(
            outcome_of(&green, gate),
            &Outcome::Fail("stale result".to_owned())
        );
    }

    #[test]
    fn a_missing_common_result_alone_is_not_green() {
        let green = green(
            read_from(files(&[(Gate::Common, Err(ReadError::Missing))])),
            &tree("now"),
        );
        assert!(!green.is_green());
        assert_eq!(
            outcome_of(&green, Gate::Common),
            &Outcome::Fail("no result".to_owned())
        );
        for gate in &Gate::ALL[1..] {
            assert_eq!(outcome_of(&green, *gate), &Outcome::Pass);
        }
    }

    #[test]
    fn no_result_at_all_is_not_green() {
        let green = green(read_from(HashMap::new()), &tree("now"));
        assert!(!green.is_green());
    }
}
