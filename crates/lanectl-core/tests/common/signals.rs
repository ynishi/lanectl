//! Signals a test delivers, at once or at a time on the fake clock.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};

use lanectl_core::app::ports::{Clock, Signals};
use lanectl_core::domain::job::Signal;
use lanectl_core::domain::time::{Span, Timestamp};

use super::clock::ManualClock;

#[derive(Default)]
struct State {
    queue: VecDeque<Signal>,
    scheduled: Vec<(Timestamp, Signal)>,
    wakers: Vec<Waker>,
}

/// The signals the use cases receive in a test. A signal that is not
/// delivered yet stays here, as the real port keeps it.
#[derive(Clone)]
pub struct ScriptedSignals {
    clock: ManualClock,
    state: Arc<Mutex<State>>,
}

impl ScriptedSignals {
    /// No signals, on `clock`.
    pub fn new(clock: ManualClock) -> Self {
        Self {
            clock,
            state: Arc::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// A signal that arrives now.
    pub fn push(&self, signal: Signal) {
        let wakers = {
            let mut state = self.state();
            state.queue.push_back(signal);
            std::mem::take(&mut state.wakers)
        };
        wakers.into_iter().for_each(Waker::wake);
    }

    /// A signal that arrives `after` from now on the fake clock.
    pub fn push_after(&self, after: Span, signal: Signal) {
        let at = self.clock.now().saturating_add(after);
        self.state().scheduled.push((at, signal));
    }
}

impl Signals for ScriptedSignals {
    fn next(&self) -> impl Future<Output = Signal> + Send {
        let this = self.clone();
        std::future::poll_fn(move |cx| {
            let now = this.clock.now();
            let mut state = this.state();
            let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut state.scheduled)
                .into_iter()
                .partition(|(at, _)| *at <= now);
            state.scheduled = later;
            state
                .queue
                .extend(due.into_iter().map(|(_, signal)| signal));
            match state.queue.pop_front() {
                Some(signal) => Poll::Ready(signal),
                None => {
                    state.wakers.push(cx.waker().clone());
                    this.clock.wake_on_advance(cx.waker());
                    Poll::Pending
                }
            }
        })
    }
}
