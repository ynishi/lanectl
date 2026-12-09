//! A process as one reading of the process table showed it.
//!
//! ```text
//!   process table ──(infra reads)──> ProcessSeen { identity, parent, command, owner }
//!                                          │
//!                                          └─> classify_all ──> Classified
//!
//!   process table ──(infra reads, with memory)──> ProcessUsage { seen: ProcessSeen, resident: Resident }
//!                                                       │
//!                                                       └─> ProcessGroup::measure ──> Reading::ProcessMemory
//! ```
//!
//! # Invariants
//!
//! - The domain never handles a path. `program` is the name of the program
//!   (the file name of the first word of its command line), cut out by the
//!   adapter that read the table, so a rule compares names and nothing else.
//! - "Could not read" is a value of its own, never an empty command or a guess
//!   at an owner: [`Command::Unreadable`] and [`ProcessOwner::Unreadable`] are
//!   the two things the rules treat as "not known".
//! - The same goes for the resident memory of a process: [`Resident::Unreadable`]
//!   is not a size of zero, because a process that holds no memory is a
//!   reading and one that could not be read is not.

use crate::domain::health::Bytes;
use crate::domain::owner::ProcessIdentity;

/// What a process was started with, as far as the table could say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// The command line was read.
    Read {
        /// The name of the program, without its directory.
        program: String,
        /// The arguments after the program.
        args: Vec<String>,
    },
    /// The command line could not be read, or it is empty. The table may still
    /// have named the process.
    Unreadable(TableName),
}

/// The name the process table gives a process whose command line could not be
/// read, when it gives one.
///
/// It is carried to be shown, and for nothing else: it is not a command, and no
/// rule decides from it. The two places where a name could change an answer are
/// the arm of `builds_anywhere` that reads a process whose command is
/// unreadable, and `class_at` in the classification, which reads the command as
/// it is; both must go on treating every unreadable command alike, whatever
/// name it carries. The one way out to text is [`for_output`](Self::for_output).
///
/// On Linux the table cuts a name at 15 characters, so it may be shorter than
/// the name of the program.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct TableName(Option<String>);

impl TableName {
    /// The name as the table gave it; an empty one is no name.
    pub fn of(name: &str) -> Self {
        Self((!name.is_empty()).then(|| name.to_owned()))
    }

    /// The name, to show it. It is for showing only and never decides anything.
    pub fn for_output(&self) -> Option<String> {
        self.0.clone()
    }
}

/// Whose process it is, compared with the user lanectl runs as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessOwner {
    /// The user lanectl runs as, really and effectively.
    Mine,
    /// The real user is lanectl's and the effective user is another (a setuid
    /// program such as `login`, or `sudo`): it lists as the user's own, but
    /// runs with another's rights, so lanectl's signal does not reach it and
    /// its working directory may not be readable. Each consumer decides what
    /// this means for it; it is never folded into `Other`.
    Elevated,
    /// Another user.
    Other,
    /// The table could not say.
    Unreadable,
}

/// Whether lanectl's signal can act on a process, by whose it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The user's own, really and effectively: lanectl may act on it.
    Within,
    /// Another user's, or running with another user's rights: lanectl's signal
    /// does not reach it.
    Beyond,
    /// The table could not say whose it is.
    Unreadable,
}

impl ProcessOwner {
    /// Whether lanectl may act on a process of this owner: the one answer the
    /// guard's judging and descent read. An [`Elevated`](Self::Elevated)
    /// process is beyond reach, as another user's is.
    pub const fn reach(self) -> Reach {
        match self {
            Self::Mine => Reach::Within,
            Self::Elevated | Self::Other => Reach::Beyond,
            Self::Unreadable => Reach::Unreadable,
        }
    }
}

/// One process of one listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSeen {
    /// The process, told apart from a later one that reuses its id.
    pub identity: ProcessIdentity,
    /// The process id of its parent, when the table gave one.
    pub parent: Option<u32>,
    /// What it was started with.
    pub command: Command,
    /// Whose it is.
    pub owner: ProcessOwner,
}

/// How much memory a process holds in RAM (its resident set), as far as the
/// table could say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resident {
    /// The size was read.
    Read(Bytes),
    /// The table could not say.
    Unreadable,
}

/// One process of one listing, with its resident memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessUsage {
    /// The process.
    pub seen: ProcessSeen,
    /// How much memory it holds.
    pub resident: Resident,
}

impl ProcessSeen {
    /// Whether the real user of the process is another one: whether the
    /// classification and the cleanup's looks leave it out (`exempt_standing_of`,
    /// `hiding_ancestor`, `to_locate` and `builds_anywhere`). It is not the
    /// question "may lanectl act on it", which is [`ProcessOwner::reach`]: an
    /// [`Elevated`](ProcessOwner::Elevated) process is not another user's here
    /// (a `sudo cargo build` in a workspace is still a build to wait for), and
    /// is beyond reach there.
    pub fn is_another_users(&self) -> bool {
        self.owner == ProcessOwner::Other
    }

    /// The program name and the arguments, when the command was read.
    pub fn read_command(&self) -> Option<(&str, &[String])> {
        match &self.command {
            Command::Read { program, args } => Some((program, args)),
            Command::Unreadable(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_name_is_no_name_and_any_other_is_shown_as_given() {
        assert_eq!(TableName::of("").for_output(), None);
        assert_eq!(
            TableName::of("rustc").for_output(),
            Some("rustc".to_owned())
        );
        assert_eq!(TableName::of(""), TableName::of(""));
        assert_ne!(TableName::of("rustc"), TableName::of(""));
    }

    #[test]
    fn an_unreadable_command_has_no_program_whatever_name_it_carries() {
        for name in ["", "rustc", "cargo"] {
            let process = ProcessSeen {
                identity: ProcessIdentity::new(1, crate::domain::testkit::at(1)),
                parent: None,
                command: Command::Unreadable(TableName::of(name)),
                owner: ProcessOwner::Mine,
            };
            assert_eq!(process.read_command(), None, "{name}");
        }
    }
}
