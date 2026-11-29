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
    /// The command line could not be read, or it is empty.
    Unreadable,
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
    /// `hides_an_ancestor`, `to_locate` and `builds_anywhere`). It is not the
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
            Command::Unreadable => None,
        }
    }
}
