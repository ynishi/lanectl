//! The operating system's number for each signal lanectl forwards.
//!
//! The command that runs a child sends a signal by number, and the command's
//! exit code for "ended by a signal" is 128 plus that number, so both read the
//! number from here and cannot disagree.
//!
//! ```text
//!   Signal::Hangup     ──> 1
//!   Signal::Interrupt  ──> 2
//!   Signal::Terminate  ──> 15
//! ```
//!
//! # Invariants
//!
//! - The numbers are those of Linux and macOS, which agree on these three.

use crate::domain::job::Signal;

/// The signal number of `signal` on the platforms lanectl supports.
pub const fn signal_number(signal: Signal) -> u8 {
    match signal {
        Signal::Hangup => 1,
        Signal::Interrupt => 2,
        Signal::Terminate => 15,
    }
}

/// The operating system's name of `signal`, for messages.
///
/// This is the only table of the names; the adapter that listens for signals
/// and the command's messages both read the name from here.
pub const fn signal_name(signal: Signal) -> &'static str {
    match signal {
        Signal::Hangup => "SIGHUP",
        Signal::Interrupt => "SIGINT",
        Signal::Terminate => "SIGTERM",
    }
}
