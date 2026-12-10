//! The cancel of a cleaning: a value the caller of `clean` passes in and raises
//! (rule R-U9 of the cleanup).
//!
//! ```text
//!   CleanCancel::new() ──> (CancelSwitch, CleanCancel)
//!        CancelSwitch::raise()          the caller cancels the cleaning (the CLI on its first signal,
//!                                       the daemon when it is told to stop)
//!        CleanCancel::state()           CancelState::Calm | Raised     (what the domain's WorkBudget reads)
//!        CleanCancel::raised().await    resolves once it is raised, and never when it cannot be
//!   CleanCancel::never()                a cancel nobody can raise
//! ```
//!
//! # Invariants
//!
//! - A raised cancel stays raised: it is never lowered, and every clone of the
//!   [`CleanCancel`] sees it.
//! - [`CleanCancel::raised`] is cancel safe, so a use case races it against a
//!   tool that runs.
//! - A [`CleanCancel`] whose switch was dropped without raising it is never
//!   raised: [`CleanCancel::raised`] then does not resolve, which is what
//!   [`CleanCancel::never`] is.
//! - What a raised cancel means for the work is the domain's
//!   ([`WorkBudget::standing`](crate::domain::cleanup::WorkBudget::standing)
//!   and [`Standing::of_run`](crate::domain::cleanup::Standing::of_run)); this
//!   module only carries the fact.

use tokio::sync::watch;

use crate::domain::cleanup::CancelState;

/// How a run that can be cancelled ended: a reclaim of space, a removal of
/// worktrees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum CleanEnd {
    /// It went through everything it was to do.
    Finished,
    /// The caller cancelled it: what it was working on was finished or
    /// stopped, and nothing after it was started.
    Cancelled,
}

/// What a use case reads to learn that the cleaning was cancelled.
#[derive(Debug, Clone)]
pub struct CleanCancel {
    raised: watch::Receiver<bool>,
}

/// What the caller raises to cancel the cleaning.
#[derive(Debug)]
pub struct CancelSwitch {
    raise: watch::Sender<bool>,
}

impl CleanCancel {
    /// A cancel and the switch that raises it.
    pub fn new() -> (CancelSwitch, Self) {
        let (raise, raised) = watch::channel(false);
        (CancelSwitch { raise }, Self { raised })
    }

    /// A cancel nobody can raise.
    pub fn never() -> Self {
        Self::new().1
    }

    /// Whether it is raised now.
    pub fn state(&self) -> CancelState {
        if *self.raised.borrow() {
            CancelState::Raised
        } else {
            CancelState::Calm
        }
    }

    /// Resolves when it is raised, at once if it already is. Never resolves for
    /// a cancel that cannot be raised.
    pub async fn raised(&self) {
        let mut raised = self.raised.clone();
        loop {
            if *raised.borrow_and_update() {
                return;
            }
            if raised.changed().await.is_err() {
                // The switch is gone and the cancel was not raised.
                std::future::pending::<()>().await;
            }
        }
    }
}

impl CancelSwitch {
    /// Raises the cancel, for every clone of it.
    pub fn raise(&self) {
        self.raise.send_replace(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_cancel_is_calm_until_the_switch_raises_it_and_then_stays_raised() {
        let (switch, cancel) = CleanCancel::new();
        let copy = cancel.clone();
        assert_eq!(cancel.state(), CancelState::Calm);
        switch.raise();
        assert_eq!(cancel.state(), CancelState::Raised);
        assert_eq!(copy.state(), CancelState::Raised);
        copy.raised().await;
        switch.raise();
        assert_eq!(cancel.state(), CancelState::Raised);
    }

    #[tokio::test]
    async fn waiting_for_it_ends_when_it_is_raised() {
        let (switch, cancel) = CleanCancel::new();
        let waiting = tokio::spawn({
            let cancel = cancel.clone();
            async move { cancel.raised().await }
        });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        switch.raise();
        waiting.await.unwrap();
    }

    #[tokio::test]
    async fn a_cancel_nobody_can_raise_is_never_raised() {
        let cancel = CleanCancel::never();
        assert_eq!(cancel.state(), CancelState::Calm);
        for _ in 0..3 {
            tokio::select! {
                biased;
                () = cancel.raised() => panic!("it must not resolve"),
                () = tokio::task::yield_now() => {}
            }
        }
    }
}
