//! The signals port: the signals lanectl receives while it waits or runs.
//!
//! ```text
//!   operating system ──> adapter (buffers) ──> Signals::next() ──> Signal
//! ```
//!
//! # Invariants
//!
//! - [`Signals::next`] is cancel safe. A signal that arrives while no future is
//!   polling, or at the moment another branch of a `select!` wins, is kept
//!   inside the adapter and returned by a later call; none is lost. The use
//!   cases depend on this to forward a signal that comes in while a store
//!   write is in progress.
//! - Signals come out in the order they arrived.
//! - The mapping between a [`Signal`] and an operating system's signal number
//!   is [`signal_number`](crate::app::signal_number()), not this port.

use std::future::Future;

use crate::domain::job::Signal;

/// The stream of signals that lanectl forwards to its child or stops for.
pub trait Signals: Send + Sync {
    /// Resolves with the next signal received. It never resolves when no
    /// signal is ever received.
    fn next(&self) -> impl Future<Output = Signal> + Send;
}
