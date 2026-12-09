//! What a requester asks for: who, what work, where, which slot, how urgent.
//!
//! A [`JobSpec`] is fixed when a job is queued and never changes during the
//! job's life; only the job's state moves.

use super::super::ids::{ResourceClass, WorkspaceKey};
use super::super::names::named;
use super::super::owner::Owner;

/// How urgent a job is. A higher value is granted a slot first; the default is
/// 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Priority(i8);

impl Priority {
    /// The lowest priority: it goes after every other.
    pub const MIN: Self = Self(i8::MIN);

    /// The highest priority: it goes before every other.
    pub const MAX: Self = Self(i8::MAX);

    /// A priority; every `i8` is a valid one.
    pub const fn new(value: i8) -> Self {
        Self(value)
    }

    /// The numeric value.
    pub const fn get(&self) -> i8 {
        self.0
    }
}

/// A program and its arguments, as lanectl runs them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct CommandLine {
    program: String,
    args: Vec<String>,
}

impl CommandLine {
    /// A program with its arguments.
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
        }
    }

    /// The program to run.
    pub fn program(&self) -> &str {
        &self.program
    }

    /// The arguments, not including the program.
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The program and then the arguments, as the words of an `argv`.
    pub fn words(&self) -> Vec<String> {
        let mut words = vec![self.program.clone()];
        words.extend(self.args.iter().cloned());
        words
    }
}

named! {
    lists(pub(crate))
    /// Which kind of work a job is, without the work itself.
    ///
    /// The name is what a kind of work is shown and stored by; output and the
    /// store both take it from here, so they cannot name a kind differently.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WorkKind {
        /// lanectl runs the command.
        Command => "command",
        /// The requester runs the work itself and gives the slot back.
        Manual => "manual",
    }
}

impl WorkKind {
    /// Whether a job of this kind keeps its slot through the connection of
    /// the call that asked for it: a run does (lanectl runs the command, and
    /// the call stays open while it does, so the lease lives as long as the
    /// connection). Manual work keeps its slot by its lease and heartbeats.
    pub fn keeps_a_connection(self) -> bool {
        match self {
            Self::Command => true,
            Self::Manual => false,
        }
    }
}

/// The work a job stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum Work {
    /// A command lanectl runs and waits for.
    Command(CommandLine),
    /// Work the requester runs itself while holding the slot.
    Manual {
        /// A short description of the work, for people reading the status.
        what: String,
    },
}

impl Work {
    /// Which kind of work this is.
    pub fn kind(&self) -> WorkKind {
        match self {
            Self::Command(_) => WorkKind::Command,
            Self::Manual { .. } => WorkKind::Manual,
        }
    }
}

/// Everything a requester specifies about a job.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct JobSpec {
    owner: Owner,
    work: Work,
    workspace: WorkspaceKey,
    class: ResourceClass,
    priority: Priority,
}

impl JobSpec {
    /// A request for a slot of `class` to do `work` in `workspace`.
    pub fn new(
        owner: Owner,
        work: Work,
        workspace: WorkspaceKey,
        class: ResourceClass,
        priority: Priority,
    ) -> Self {
        Self {
            owner,
            work,
            workspace,
            class,
            priority,
        }
    }

    /// Who asked.
    pub fn owner(&self) -> &Owner {
        &self.owner
    }

    /// What is to be done.
    pub fn work(&self) -> &Work {
        &self.work
    }

    /// Where it is done.
    pub fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }

    /// Which kind of slot it needs.
    pub fn class(&self) -> &ResourceClass {
        &self.class
    }

    /// How urgent it is.
    pub fn priority(&self) -> Priority {
        self.priority
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{command_work, manual_work};

    #[test]
    fn priority_defaults_to_zero_and_orders_by_value() {
        assert_eq!(Priority::default(), Priority::new(0));
        assert!(Priority::new(5) > Priority::new(0));
        assert!(Priority::new(-1) < Priority::default());
        assert_eq!(Priority::new(i8::MIN).get(), i8::MIN);
    }

    #[test]
    fn only_a_run_keeps_its_slot_through_its_connection() {
        assert!(command_work().kind().keeps_a_connection());
        assert!(!manual_work().kind().keeps_a_connection());
    }

    #[test]
    fn the_kind_of_a_work_follows_its_variant() {
        assert_eq!(command_work().kind(), WorkKind::Command);
        assert_eq!(manual_work().kind(), WorkKind::Manual);
    }

    #[test]
    fn a_command_line_keeps_the_program_apart_from_its_arguments() {
        let line = CommandLine::new("cargo", vec!["test".into(), "--all".into()]);
        assert_eq!(line.program(), "cargo");
        assert_eq!(line.args(), ["test", "--all"]);
    }

    #[test]
    fn the_words_of_a_command_line_are_the_program_and_then_the_arguments() {
        let line = CommandLine::new("cargo", vec!["test".into(), "--all".into()]);
        assert_eq!(line.words(), ["cargo", "test", "--all"]);
        assert_eq!(CommandLine::new("cargo", vec![]).words(), ["cargo"]);
    }
}
