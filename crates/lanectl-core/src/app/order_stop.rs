//! What stops the order that runs: one input for the daemon's shutdown and for
//! a more pressing order that cuts it short.
//!
//! ```text
//!   daemon stop flag (watch<bool>) ──────────────┐
//!                                                ├──> OrderStop ──> current(): Option<OrderCut>   the strongest that came
//!   OrderStopHandle::preempt(seq, by) ──┐        │                  beyond(seen): the first cut stronger than `seen`
//!     (the slow loop, through the       └─ seq matches this order ──┘
//!      `RunningOrder` of the running watch)
//!
//!   OrderStop::for_order(seq, flag) ──> (OrderStop, OrderStopHandle)       one pair for each order the loop takes
//!   OrderStop::shutdown_only(flag)  ──> OrderStop                          for a command that cannot be preempted (a push rule's)
//! ```
//!
//! # Invariants
//!
//! - There is one stop input for an order, whoever stops it: the loop that runs
//!   the order reads [`OrderStop::current`] and waits on [`OrderStop::beyond`]
//!   and nothing else, so a cut is not told twice in two shapes.
//! - Of the cuts that came, the strongest is the one that counts
//!   ([`OrderCut`]'s order): a shutdown that comes after a preemption counts,
//!   and a preemption that comes after a shutdown changes nothing.
//! - A preemption reaches only the order its handle was made for: the handle
//!   checks the number the cut names against its own ([`OrderSeq`]), so a cut
//!   that is applied late, after the order it was decided for has ended, stops
//!   nothing, and a handle of an order that has ended does not reach the next.
//!   The first preemption keeps its `by`; a second does not replace it.
//! - Waiting never loses a cut: the state is read before every wait, and a
//!   change since the last read ends the wait at once.
//! - Whether a cut stopped a step is told apart from whether a cut has come:
//!   the loop that runs the step says ([`OrderStop::note_acted`]) when it told
//!   the step to stop, and [`OrderStop::acted`] answers for the step that ran
//!   last, so a step that ended on its own before the cut was acted on is not
//!   taken for one that was cut.
//! - A step's time limit is not here: it ends one step and is the step's own
//!   input ([`Deadline`](crate::domain::queue::Deadline)).

use std::sync::Arc;

use tokio::sync::watch;

use crate::domain::health::{Alarm, OrderCut, OrderSeq, ReactionOwner};

/// The part of an order's stop that the slow loop holds, to cut the order
/// short. Cheap to clone; made together with the [`OrderStop`] of one order.
#[derive(Debug, Clone)]
pub(super) struct OrderStopHandle {
    seq: OrderSeq,
    preempted: Arc<watch::Sender<Option<Alarm>>>,
}

impl OrderStopHandle {
    /// Cuts the order short for the critical alert `by`, if `seq` is the number
    /// of the order this handle was made for. Whether it did is answered, for
    /// the tests; the caller does not need it.
    pub(super) fn preempt(&self, seq: OrderSeq, by: Alarm) -> bool {
        seq == self.seq
            && self.preempted.send_if_modified(|slot| {
                let first = slot.is_none();
                if first {
                    *slot = Some(by);
                }
                first
            })
    }
}

/// The order the reaction loop is running, as the slow loop sees it: which one
/// (its number and whose it is), and the handle that cuts it short. The loop
/// puts it in the `running` watch the moment it takes an order and takes it out
/// when the order is over.
#[derive(Debug, Clone)]
pub(super) struct RunningOrder {
    pub(super) seq: OrderSeq,
    pub(super) owner: ReactionOwner,
    pub(super) stop: OrderStopHandle,
}

/// What stops one order: the daemon's shutdown and a preemption, as the
/// strongest [`OrderCut`] that has come.
#[derive(Debug)]
pub(super) struct OrderStop {
    preempted: Option<watch::Receiver<Option<Alarm>>>,
    shutdown: watch::Receiver<bool>,
    /// Whether the step that runs, or ran last, was told to stop by a cut.
    acted: bool,
}

impl OrderStop {
    /// The stop of the order numbered `seq`, and the handle that preempts it.
    pub(super) fn for_order(
        seq: OrderSeq,
        shutdown: watch::Receiver<bool>,
    ) -> (Self, OrderStopHandle) {
        let (sender, receiver) = watch::channel(None);
        (
            Self {
                preempted: Some(receiver),
                shutdown,
                acted: false,
            },
            OrderStopHandle {
                seq,
                preempted: Arc::new(sender),
            },
        )
    }

    /// A stop that only the daemon's shutdown reaches: for a command nothing
    /// preempts.
    pub(super) fn shutdown_only(shutdown: watch::Receiver<bool>) -> Self {
        Self {
            preempted: None,
            shutdown,
            acted: false,
        }
    }

    /// Says that a step starts: whether a cut stopped the one before does not
    /// count for this one.
    pub(super) fn begin_step(&mut self) {
        self.acted = false;
    }

    /// Says that the step that runs was told to stop by a cut (a command was
    /// sent SIGTERM, a cleaning was cancelled). A cut that came when the step
    /// had ended on its own, or before it, is not that.
    pub(super) fn note_acted(&mut self) {
        self.acted = true;
    }

    /// Whether the last step was told to stop by a cut since
    /// [`begin_step`](Self::begin_step): the one thing that says the step did
    /// not run whole because of the cut, whatever the cut is by now.
    pub(super) const fn acted(&self) -> bool {
        self.acted
    }

    /// The strongest cut that has come, if any.
    pub(super) fn current(&self) -> Option<OrderCut> {
        let preempted = self
            .preempted
            .as_ref()
            .is_some_and(|receiver| receiver.borrow().is_some());
        let shutdown = *self.shutdown.borrow();
        [
            shutdown.then_some(OrderCut::Shutdown),
            preempted.then_some(OrderCut::Preempted),
        ]
        .into_iter()
        .flatten()
        .max()
    }

    /// The critical alert whose order cut this one short, once it did.
    pub(super) fn preempted_by(&self) -> Option<Alarm> {
        self.preempted
            .as_ref()
            .and_then(|receiver| receiver.borrow().clone())
    }

    /// Waits for a cut stronger than `seen` (any cut, when `seen` is `None`)
    /// and answers it. Cancelling it loses nothing: the next call reads the
    /// state first.
    pub(super) async fn beyond(&mut self, seen: Option<OrderCut>) -> OrderCut {
        loop {
            if let Some(cut) = self.current()
                && Some(cut) > seen
            {
                return cut;
            }
            tokio::select! {
                () = changed(&mut self.shutdown) => {}
                () = preempt_changed(self.preempted.as_mut()) => {}
            }
        }
    }
}

/// Waits until the daemon's stop flag changes; for ever when its sender is gone.
async fn changed(flag: &mut watch::Receiver<bool>) {
    if flag.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Waits until a preemption comes; for ever when there is none to come.
async fn preempt_changed(receiver: Option<&mut watch::Receiver<Option<Alarm>>>) {
    if let Some(receiver) = receiver
        && receiver.changed().await.is_ok()
    {
        return;
    }
    std::future::pending::<()>().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::{GaugeId, Level};

    fn alarm(level: Level) -> Alarm {
        Alarm {
            gauge: GaugeId::Swap,
            level,
        }
    }

    fn pair() -> (watch::Sender<bool>, OrderStop, OrderStopHandle) {
        let (flag, shutdown) = watch::channel(false);
        let (stop, handle) = OrderStop::for_order(OrderSeq::first(), shutdown);
        (flag, stop, handle)
    }

    #[test]
    fn nothing_has_cut_a_new_order() {
        let (_flag, stop, _handle) = pair();
        assert_eq!(stop.current(), None);
        assert_eq!(stop.preempted_by(), None);
    }

    #[test]
    fn a_preemption_that_names_this_order_cuts_it_and_keeps_the_first_by() {
        let (_flag, stop, handle) = pair();
        assert!(handle.preempt(OrderSeq::first(), alarm(Level::Critical)));
        assert_eq!(stop.current(), Some(OrderCut::Preempted));
        assert!(!handle.preempt(OrderSeq::first(), alarm(Level::Warning)));
        assert_eq!(stop.preempted_by(), Some(alarm(Level::Critical)));
    }

    #[test]
    fn a_preemption_that_names_another_order_stops_nothing() {
        let (_flag, stop, handle) = pair();
        assert!(!handle.preempt(OrderSeq::first().next(), alarm(Level::Critical)));
        assert_eq!(stop.current(), None);
    }

    #[test]
    fn of_the_cuts_that_came_the_strongest_counts_whichever_came_first() {
        let (flag, stop, handle) = pair();
        handle.preempt(OrderSeq::first(), alarm(Level::Critical));
        flag.send_replace(true);
        assert_eq!(stop.current(), Some(OrderCut::Shutdown));
        let (flag, stop, handle) = pair();
        flag.send_replace(true);
        handle.preempt(OrderSeq::first(), alarm(Level::Critical));
        assert_eq!(stop.current(), Some(OrderCut::Shutdown));
    }

    #[test]
    fn a_stop_that_only_the_shutdown_reaches_ignores_a_preemption() {
        let (flag, shutdown) = watch::channel(false);
        let stop = OrderStop::shutdown_only(shutdown);
        assert_eq!(stop.current(), None);
        assert_eq!(stop.preempted_by(), None);
        flag.send_replace(true);
        assert_eq!(stop.current(), Some(OrderCut::Shutdown));
    }

    #[test]
    fn a_step_is_cut_only_when_it_was_told_to_stop_and_a_new_step_starts_clean() {
        let (_flag, mut stop, handle) = pair();
        handle.preempt(OrderSeq::first(), alarm(Level::Critical));
        assert!(!stop.acted(), "a cut that nothing acted on");
        stop.note_acted();
        assert!(stop.acted());
        stop.begin_step();
        assert!(!stop.acted());
    }

    #[tokio::test]
    async fn waiting_for_a_cut_ends_when_one_comes_and_then_only_for_a_stronger() {
        let (flag, mut stop, handle) = pair();
        handle.preempt(OrderSeq::first(), alarm(Level::Critical));
        assert_eq!(stop.beyond(None).await, OrderCut::Preempted);
        let waiting = stop.beyond(Some(OrderCut::Preempted));
        tokio::pin!(waiting);
        // Nothing stronger has come: the wait does not end (the other arm is
        // ready, and the waiting one is polled first).
        tokio::select! {
            biased;
            cut = &mut waiting => panic!("a cut that is not stronger ended the wait: {cut:?}"),
            () = std::future::ready(()) => {}
        }
        flag.send_replace(true);
        assert_eq!(waiting.await, OrderCut::Shutdown);
    }
}
