//! The safety rules of the stopper, against a machine that records what it was
//! asked to signal and sends nothing to anything.

use std::cell::RefCell;
use std::collections::HashMap;

use super::*;
use crate::domain::time::Timestamp;

const OWN: u32 = 4_000;

fn started(secs: i64) -> Timestamp {
    Timestamp::from_micros(secs * 1_000_000)
}

/// A machine with a table of what each pid reads as, and every send recorded.
struct Recording {
    table: HashMap<u32, Seen>,
    refuses_with: Option<Errno>,
    sent: RefCell<Vec<(i32, OsSignal)>>,
    read: RefCell<Vec<u32>>,
}

impl Recording {
    fn new(table: &[(u32, Seen)]) -> Self {
        Self {
            table: table.iter().copied().collect(),
            refuses_with: None,
            sent: RefCell::new(Vec::new()),
            read: RefCell::new(Vec::new()),
        }
    }
}

impl Os for Recording {
    fn own_pid(&self) -> u32 {
        OWN
    }

    fn read(&self, pid: u32) -> Seen {
        self.read.borrow_mut().push(pid);
        self.table.get(&pid).copied().unwrap_or(Seen::Gone)
    }

    fn send(&self, pid: Pid, signal: OsSignal) -> Result<(), Errno> {
        self.sent.borrow_mut().push((pid.as_raw(), signal));
        match self.refuses_with {
            Some(errno) => Err(errno),
            None => Ok(()),
        }
    }
}

fn process(pid: u32) -> ProcessIdentity {
    ProcessIdentity::new(pid, started(100))
}

#[test]
fn a_process_that_must_not_be_a_target_is_denied_and_nothing_is_sent_or_read() {
    let past_i32 = u32::try_from(i32::MAX).unwrap() + 1;
    for pid in [0, 1, OWN, past_i32, u32::MAX] {
        let machine = Recording::new(&[(pid, Seen::Running(started(100)))]);
        for kind in [StopKind::Graceful, StopKind::Forced] {
            let outcome = stop_with(&machine, process(pid), kind).unwrap();
            assert_eq!(outcome, StopOutcome::Denied, "pid {pid} {kind:?}");
        }
        assert!(machine.sent.borrow().is_empty(), "pid {pid}: a signal went");
        assert!(
            machine.read.borrow().is_empty(),
            "pid {pid}: the table was read"
        );
    }
}

#[test]
fn only_a_plain_process_id_is_a_target() {
    assert_eq!(target(0, OWN), None);
    assert_eq!(target(1, OWN), None);
    assert_eq!(target(OWN, OWN), None);
    assert_eq!(target(u32::MAX, OWN), None);
    assert_eq!(target(u32::try_from(i32::MAX).unwrap() + 1, OWN), None);
    assert_eq!(target(2, OWN), Some(Pid::from_raw(2)));
    assert_eq!(target(OWN + 1, OWN), Some(Pid::from_raw(4_001)));
    assert_eq!(
        target(u32::try_from(i32::MAX).unwrap(), OWN),
        Some(Pid::from_raw(i32::MAX))
    );
    for pid in [0, 1, 2, 3, 100, OWN, 5_000, u32::MAX] {
        if let Some(found) = target(pid, OWN) {
            assert!(found.as_raw() > 1, "{pid} gave {found}");
        }
    }
}

#[test]
fn the_process_that_was_meant_is_asked_with_one_signal_to_that_one_process() {
    for (kind, signal) in [
        (StopKind::Graceful, OsSignal::SIGTERM),
        (StopKind::Forced, OsSignal::SIGKILL),
    ] {
        let machine = Recording::new(&[(555, Seen::Running(started(100)))]);
        let outcome = stop_with(&machine, process(555), kind).unwrap();
        assert_eq!(outcome, StopOutcome::Asked);
        assert_eq!(*machine.sent.borrow(), [(555, signal)], "{kind:?}");
    }
}

#[test]
fn the_gentle_request_is_the_signal_that_run_passes_to_its_child() {
    let number = i32::from(signal_number(Signal::Terminate));
    assert_eq!(signal_of(StopKind::Graceful).unwrap() as i32, number);
    assert_eq!(signal_of(StopKind::Forced).unwrap(), OsSignal::SIGKILL);
}

#[test]
fn a_process_with_another_start_time_is_replaced_and_not_signalled() {
    let machine = Recording::new(&[(555, Seen::Running(started(101)))]);
    let outcome = stop_with(&machine, process(555), StopKind::Forced).unwrap();
    assert_eq!(outcome, StopOutcome::Replaced);
    assert!(machine.sent.borrow().is_empty());
}

#[test]
fn a_process_that_is_gone_is_not_there_and_nothing_is_signalled() {
    let machine = Recording::new(&[]);
    let outcome = stop_with(&machine, process(555), StopKind::Graceful).unwrap();
    assert_eq!(outcome, StopOutcome::NotThere);
    assert!(machine.sent.borrow().is_empty());
}

#[test]
fn a_start_time_that_cannot_be_read_is_an_error_and_nothing_is_signalled() {
    let machine = Recording::new(&[(555, Seen::Unreadable)]);
    let outcome = stop_with(&machine, process(555), StopKind::Graceful);
    assert!(
        matches!(outcome, Err(StopError::Unreadable(_))),
        "{outcome:?}"
    );
    assert!(machine.sent.borrow().is_empty());
}

#[test]
fn what_the_system_says_to_the_signal_is_told_as_an_outcome() {
    let cases = [
        (Errno::ESRCH, Some(StopOutcome::NotThere)),
        (Errno::EPERM, Some(StopOutcome::Denied)),
        (Errno::EINVAL, None),
    ];
    for (errno, expected) in cases {
        let mut machine = Recording::new(&[(555, Seen::Running(started(100)))]);
        machine.refuses_with = Some(errno);
        let outcome = stop_with(&machine, process(555), StopKind::Graceful);
        match expected {
            Some(outcome_expected) => assert_eq!(outcome.unwrap(), outcome_expected, "{errno}"),
            None => assert!(matches!(outcome, Err(StopError::Signal(_))), "{errno}"),
        }
    }
}
