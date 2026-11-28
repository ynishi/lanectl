//! A process as one reading of the process table showed it.
//!
//! ```text
//!   process table ──(infra reads)──> ProcessSeen { identity, parent, command, owner }
//!                                          │
//!                                          └─> classify_all ──> Classified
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
    /// The command line could not be read, or it is empty.
    Unreadable,
}

/// Whose process it is, compared with the user lanectl runs as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessOwner {
    /// The user lanectl runs as.
    Mine,
    /// Another user.
    Other,
    /// The table could not say.
    Unreadable,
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

impl ProcessSeen {
    /// Whether the process is another user's: the one answer to whether the
    /// guard leaves it out. A process whose owner could not be read is not.
    pub fn is_another_users(&self) -> bool {
        self.owner == ProcessOwner::Other
    }

    /// The program name and the arguments, when the command was read.
    pub fn read_command(&self) -> Option<(&str, &[String])> {
        match &self.command {
            Command::Read { program, args } => Some((program, args)),
            Command::Unreadable => None,
        }
    }
}
