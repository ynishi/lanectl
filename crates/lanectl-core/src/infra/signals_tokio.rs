//! The signals port over tokio's Unix signal handling.
//!
//! ```text
//!   SIGINT  ─┐  one task per signal, each awaiting tokio's stream
//!   SIGTERM ─┼─> Signal::Interrupt / Terminate / Hangup ──unbounded channel──> next()
//!   SIGHUP  ─┘                                                (lock, then receive)
//! ```
//!
//! # Invariants
//!
//! - A signal is put in the channel by its task as soon as it arrives,
//!   whether or not anyone is in `next`, so a signal that comes while the
//!   caller is busy elsewhere is kept. `next` takes the channel's lock and
//!   receives; both steps are cancel safe, so dropping its future loses no
//!   signal.
//! - Signals come out of `next` in the order the tasks forwarded them.
//! - Installing the adapter replaces the default action of SIGINT, SIGTERM
//!   and SIGHUP for the whole process for as long as it lives (tokio does not
//!   restore the defaults): from then on those signals stop lanectl only
//!   through what the use cases do with them. Dropping the adapter stops the
//!   tasks; signals that arrive after that are ignored.
//!
//! # Errors
//!
//! [`SignalsError`]: a handler could not be registered, because no tokio
//! runtime with signal handling is running or the system refused. Call
//! [`TokioSignals::install`] from inside the runtime.

use std::io;

use thiserror::Error;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;

use crate::app::ports::Signals;
use crate::app::signal_name;
use crate::domain::job::Signal;

/// The signals lanectl receives, buffered until asked for.
#[derive(Debug)]
pub struct TokioSignals {
    received: Mutex<mpsc::UnboundedReceiver<Signal>>,
    forwarders: Vec<JoinHandle<()>>,
}

/// Why the signal handlers could not be installed.
#[derive(Debug, Error)]
#[error("the handler for {signal} could not be registered")]
pub struct SignalsError {
    signal: &'static str,
    #[source]
    source: io::Error,
}

impl TokioSignals {
    /// Registers the handlers and starts forwarding. Must be called inside a
    /// tokio runtime.
    ///
    /// # Errors
    ///
    /// [`SignalsError`] when a handler cannot be registered.
    pub fn install() -> Result<Self, SignalsError> {
        let (sender, received) = mpsc::unbounded_channel();
        let kinds = [
            (SignalKind::interrupt(), Signal::Interrupt),
            (SignalKind::terminate(), Signal::Terminate),
            (SignalKind::hangup(), Signal::Hangup),
        ];
        let mut forwarders = Vec::with_capacity(kinds.len());
        for (kind, as_signal) in kinds {
            let mut stream = signal(kind).map_err(|source| SignalsError {
                signal: signal_name(as_signal),
                source,
            })?;
            let sender = sender.clone();
            forwarders.push(tokio::spawn(async move {
                while stream.recv().await.is_some() {
                    if sender.send(as_signal).is_err() {
                        break;
                    }
                }
            }));
        }
        Ok(Self {
            received: Mutex::new(received),
            forwarders,
        })
    }
}

impl Drop for TokioSignals {
    fn drop(&mut self) {
        for forwarder in &self.forwarders {
            forwarder.abort();
        }
    }
}

impl Signals for TokioSignals {
    async fn next(&self) -> Signal {
        let mut received = self.received.lock().await;
        match received.recv().await {
            Some(signal) => signal,
            // Every forwarder ended: no signal will come again.
            None => std::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use nix::sys::signal::{Signal as OsSignal, raise};

    use super::*;

    /// Waits for `wanted`. Tests share one process, so a signal another test
    /// raised may come first; it is skipped.
    async fn receives(signals: &TokioSignals, wanted: Signal) -> bool {
        let look = async { while signals.next().await != wanted {} };
        tokio::time::timeout(Duration::from_secs(5), look)
            .await
            .is_ok()
    }

    #[tokio::test]
    async fn a_signal_sent_to_this_process_comes_out_of_next() {
        let signals = TokioSignals::install().unwrap();
        raise(OsSignal::SIGHUP).unwrap();
        assert!(receives(&signals, Signal::Hangup).await);
    }

    #[tokio::test]
    async fn a_signal_that_arrives_after_a_dropped_next_is_kept_for_the_next_one() {
        let signals = TokioSignals::install().unwrap();
        let first = tokio::time::timeout(Duration::from_millis(20), signals.next()).await;
        assert!(
            !matches!(first, Ok(Signal::Terminate)),
            "nothing was raised yet"
        );
        raise(OsSignal::SIGTERM).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(receives(&signals, Signal::Terminate).await);
    }
}
