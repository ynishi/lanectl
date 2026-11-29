//! A command runner that runs nothing: it records what it was asked and
//! answers as the test says, so no test reaches `launchctl` or `systemctl`.

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{CommandOutput, CommandRunner};
use crate::app::ports::{Clock, Invocation, ProgramExit, SourceError};
use crate::domain::time::{Span, Timestamp};

/// What one answer is for, and what it says.
struct Answer {
    /// The commands it is for: those whose text starts with this.
    prefix: String,
    /// What the command does: its output, or that it cannot be started.
    result: Result<CommandOutput, String>,
}

#[derive(Default)]
struct State {
    calls: Vec<Invocation>,
    answers: Vec<Answer>,
    /// Answers given once each, oldest first, before `answers` are looked at.
    queued: Vec<Answer>,
}

/// The runner a test passes to an adapter.
#[derive(Clone, Default)]
pub(in crate::infra) struct FakeCommands(Arc<Mutex<State>>);

impl FakeCommands {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers the commands that start with `prefix` with this exit and these
    /// outputs, from now on. A later answer wins over an earlier one.
    pub(in crate::infra) fn answer(
        &self,
        prefix: &str,
        exit: ProgramExit,
        stdout: &str,
        stderr: &str,
    ) {
        self.state().answers.push(Answer {
            prefix: prefix.to_owned(),
            result: Ok(CommandOutput {
                exit,
                stdout: stdout.to_owned(),
                stderr: stderr.to_owned(),
            }),
        });
    }

    /// Answers the next command that starts with `prefix`, once, with this
    /// exit and these outputs; the answers given once are used in the order they
    /// were given, before any answer given with [`answer`](Self::answer).
    pub(in crate::infra) fn answer_once(
        &self,
        prefix: &str,
        exit: ProgramExit,
        stdout: &str,
        stderr: &str,
    ) {
        self.state().queued.push(Answer {
            prefix: prefix.to_owned(),
            result: Ok(CommandOutput {
                exit,
                stdout: stdout.to_owned(),
                stderr: stderr.to_owned(),
            }),
        });
    }

    /// Makes the commands that start with `prefix` impossible to start.
    pub(in crate::infra) fn cannot_start(&self, prefix: &str) {
        self.state().answers.push(Answer {
            prefix: prefix.to_owned(),
            result: Err("no such program".to_owned()),
        });
    }

    /// Every command asked, in order, as text.
    pub(in crate::infra) fn calls(&self) -> Vec<String> {
        self.state().calls.iter().map(ToString::to_string).collect()
    }

    /// Every command asked, in order.
    pub(in crate::infra) fn invocations(&self) -> Vec<Invocation> {
        self.state().calls.clone()
    }
}

impl CommandRunner for FakeCommands {
    async fn run(&self, invocation: &Invocation) -> Result<CommandOutput, SourceError> {
        let text = invocation.to_string();
        let mut state = self.state();
        state.calls.push(invocation.clone());
        if let Some(at) = state
            .queued
            .iter()
            .position(|answer| text.starts_with(&answer.prefix))
        {
            let Answer { result, .. } = state.queued.remove(at);
            return result.map_err(Into::into);
        }
        let found = state
            .answers
            .iter()
            .rev()
            .find(|answer| text.starts_with(&answer.prefix));
        match found {
            Some(Answer {
                result: Err(why), ..
            }) => Err(why.clone().into()),
            Some(Answer {
                result: Ok(output), ..
            }) => Ok(output.clone()),
            None => Ok(CommandOutput {
                exit: ProgramExit::Code(0),
                stdout: String::new(),
                stderr: String::new(),
            }),
        }
    }
}

/// A clock that does not wait: a sleep moves its time forward by the span and
/// resolves at once, and every span slept is kept.
#[derive(Clone, Default)]
pub(in crate::infra) struct FakeClock(Arc<Mutex<(i64, Vec<Span>)>>);

impl FakeClock {
    fn state(&self) -> MutexGuard<'_, (i64, Vec<Span>)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every span slept, in order.
    pub(in crate::infra) fn slept(&self) -> Vec<Span> {
        self.state().1.clone()
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_micros(self.state().0)
    }

    fn sleep(&self, span: Span) -> impl Future<Output = ()> + Send {
        {
            let mut state = self.state();
            state.0 = state
                .0
                .saturating_add(i64::try_from(span.as_micros()).unwrap_or(i64::MAX));
            state.1.push(span);
        }
        std::future::ready(())
    }
}
