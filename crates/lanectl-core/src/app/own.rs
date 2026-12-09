//! The process lanectl itself runs as, and what it can say about it.
//!
//! `run` and `acquire --wait` wait as a process, and that process is the first
//! evidence that the waiting job's owner is alive. When the process table cannot
//! say what lanectl is, the evidence is a heartbeat alone, and the table of
//! `run`'s child handling needs to know which of the two it is.
//!
//! # Invariants
//!
//! - A process that cannot be read is a warning and a [`Own::Unreadable`], never
//!   a failure: a command still runs on a platform whose process table is
//!   closed to it.

use super::context::App;
use super::ports::ProcessTable;
use crate::domain::owner::{Evidence, ProcessIdentity};

/// What reading the process lanectl itself runs as gave.
#[derive(Debug, Clone, Copy)]
pub(super) enum Own {
    /// The process was read.
    Read(ProcessIdentity),
    /// The process could not be read.
    Unreadable,
}

impl Own {
    /// What was read of a process: its identity, or none when it could not be
    /// read. This is how a command tells the daemon what it runs as.
    pub(super) fn of(identity: Option<ProcessIdentity>) -> Self {
        identity.map_or(Self::Unreadable, Self::Read)
    }

    /// The identity that was read, if any.
    pub(super) fn identity(&self) -> Option<ProcessIdentity> {
        match self {
            Self::Read(identity) => Some(*identity),
            Self::Unreadable => None,
        }
    }

    /// The evidence of being alive that this process gives.
    pub(super) fn evidence(&self) -> Evidence {
        match self {
            Self::Read(identity) => Evidence::process(*identity),
            Self::Unreadable => Evidence::HeartbeatOnly,
        }
    }
}

impl<S, C, I, P: ProcessTable, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T> {
    /// Reads the process lanectl itself runs as.
    pub(super) async fn own_process(&self) -> Own {
        match self.ports.processes.current().await {
            Ok(identity) => Own::Read(identity),
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "the process lanectl runs as could not be read; relying on heartbeats"
                );
                Own::Unreadable
            }
        }
    }
}
