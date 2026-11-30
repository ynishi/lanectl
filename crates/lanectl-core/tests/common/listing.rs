//! Processes of a listing, for the tests of the guard.
//!
//! Every process started at [`EARLIER`], as a holder that `acquire --pid` names
//! does in the scripted table, so a lease held by process `pid` and a process
//! of a listing with that `pid` are the same process.

use lanectl_core::domain::guard::{Command, ProcessOwner, ProcessSeen, TableName};
use lanectl_core::domain::owner::ProcessIdentity;

use super::harness::EARLIER;

/// The identity the helpers of this module give a process id.
pub fn identity(pid: u32) -> ProcessIdentity {
    ProcessIdentity::new(pid, EARLIER)
}

/// A process of my user whose command was read.
pub fn mine(pid: u32, parent: Option<u32>, program: &str, args: &[&str]) -> ProcessSeen {
    ProcessSeen {
        identity: identity(pid),
        parent,
        command: Command::Read {
            program: program.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        },
        owner: ProcessOwner::Mine,
    }
}

/// The same process, owned by `owner`.
pub fn owned_by(owner: ProcessOwner, mut process: ProcessSeen) -> ProcessSeen {
    process.owner = owner;
    process
}

/// A process of my user whose command could not be read.
pub fn unreadable(pid: u32, parent: Option<u32>) -> ProcessSeen {
    unreadable_named(pid, parent, "")
}

/// A process of my user whose command could not be read, and which the table
/// names.
pub fn unreadable_named(pid: u32, parent: Option<u32>, name: &str) -> ProcessSeen {
    ProcessSeen {
        identity: identity(pid),
        parent,
        command: Command::Unreadable(TableName::of(name)),
        owner: ProcessOwner::Mine,
    }
}
