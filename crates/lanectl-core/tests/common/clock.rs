//! A clock that moves only when told to, or when something sleeps on it.
//!
//! In the automatic mode `sleep` jumps time forward by the span and returns at
//! once, so a use case that waits runs in no real time. In the manual mode a
//! sleep stays pending until the test advances time, so a test can run another
//! use case while the first one is parked.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use lanectl_core::app::ports::Clock;
use lanectl_core::domain::time::{Span, Timestamp};

struct State {
    now: Timestamp,
    auto: bool,
    wakers: Vec<Waker>,
    watchers: Vec<Waker>,
    sleepers: usize,
    sleeps: Vec<Span>,
    sleep_hooks: Vec<(usize, Box<dyn FnOnce() + Send>)>,
}

/// The clock the use cases run on in a test.
#[derive(Clone)]
pub struct ManualClock(Arc<Mutex<State>>);

impl ManualClock {
    /// A clock in the automatic mode, at `start`.
    pub fn new(start: Timestamp) -> Self {
        Self(Arc::new(Mutex::new(State {
            now: start,
            auto: true,
            wakers: Vec::new(),
            watchers: Vec::new(),
            sleepers: 0,
            sleeps: Vec::new(),
            sleep_hooks: Vec::new(),
        })))
    }

    /// Runs `hook` once, when the `nth` sleep (counting from 1, over the whole
    /// life of the clock) is asked for: what happens while a use case waits.
    pub fn after_sleep_asked(&self, nth: usize, hook: impl FnOnce() + Send + 'static) {
        self.state().sleep_hooks.push((nth, Box::new(hook)));
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// Switches the mode. Switching to automatic lets every pending sleep end.
    pub fn set_auto(&self, auto: bool) {
        let wakers = {
            let mut state = self.state();
            state.auto = auto;
            std::mem::take(&mut state.wakers)
        };
        wakers.into_iter().for_each(Waker::wake);
    }

    /// Moves time forward and wakes whoever sleeps.
    pub fn advance(&self, span: Span) {
        let wakers = {
            let mut state = self.state();
            state.now = state.now.saturating_add(span);
            std::mem::take(&mut state.wakers)
        };
        wakers.into_iter().for_each(Waker::wake);
    }

    /// The span of every sleep asked for so far.
    pub fn sleeps(&self) -> Vec<Span> {
        self.state().sleeps.clone()
    }

    /// Registers `waker` to be woken when time moves.
    pub fn wake_on_advance(&self, waker: &Waker) {
        self.state().wakers.push(waker.clone());
    }

    /// Resolves once some sleep is pending.
    pub fn until_sleeping(&self) -> impl Future<Output = ()> + Send + use<> {
        let clock = self.clone();
        std::future::poll_fn(move |cx| {
            let mut state = clock.state();
            if state.sleepers > 0 {
                Poll::Ready(())
            } else {
                state.watchers.push(cx.waker().clone());
                Poll::Pending
            }
        })
    }
}

/// A sleep on a [`ManualClock`].
pub struct Sleep {
    clock: ManualClock,
    wake_at: Timestamp,
    counted: bool,
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let clock = self.clock.clone();
        let wake_at = self.wake_at;
        let mut state = clock.state();
        if state.auto {
            state.now = state.now.max(wake_at);
        }
        if state.now >= wake_at {
            if self.counted {
                state.sleepers -= 1;
                self.counted = false;
            }
            return Poll::Ready(());
        }
        if !self.counted {
            self.counted = true;
            state.sleepers += 1;
            std::mem::take(&mut state.watchers)
                .into_iter()
                .for_each(Waker::wake);
        }
        state.wakers.push(cx.waker().clone());
        Poll::Pending
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        if self.counted {
            self.clock.state().sleepers -= 1;
        }
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        self.state().now
    }

    fn sleep(&self, span: Span) -> impl Future<Output = ()> + Send {
        let mut state = self.state();
        state.sleeps.push(span);
        let wake_at = state.now.saturating_add(span);
        let asked = state.sleeps.len();
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut state.sleep_hooks)
            .into_iter()
            .partition(|(nth, _)| *nth == asked);
        state.sleep_hooks = later;
        drop(state);
        for (_, hook) in due {
            hook();
        }
        Sleep {
            clock: self.clone(),
            wake_at,
            counted: false,
        }
    }
}
