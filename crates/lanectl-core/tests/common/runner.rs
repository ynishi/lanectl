//! A runner whose children end the way a test scripts, and that records what
//! it was asked to do.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};

use lanectl_core::app::ports::{Clock, Runner, RunnerError, RunningChild, WorkspaceLocation};
use lanectl_core::domain::ids::EnvName;
use lanectl_core::domain::job::{ChildExit, CommandLine, Signal, TerminationSignal};
use lanectl_core::domain::time::{Span, Timestamp};

use super::clock::{ManualClock, Sleep};

/// How far a running child's own time moves the clock at a time: the interval
/// at which a run looked at its child when it still sent heartbeats, so the
/// tests see time pass as they did then.
const CHILD_STEP: Span = Span::from_secs(10);

/// SIGKILL as the child's end.
pub fn killed() -> ChildExit {
    ChildExit::Signaled(TerminationSignal::new(9).unwrap())
}

/// A signal as the child's end.
pub fn signaled(number: u8) -> ChildExit {
    ChildExit::Signaled(TerminationSignal::new(number).unwrap())
}

/// How a scripted child behaves.
#[derive(Clone, Debug)]
pub struct ChildScript {
    /// The child's process id.
    pub pid: u32,
    /// How long it runs when nothing disturbs it.
    pub runs_for: Span,
    /// How it ends when it is left alone.
    pub exit: ChildExit,
    /// How it ends when it receives a signal, or `None` when it ignores them.
    pub on_signal: Option<ChildExit>,
    /// Whether asking how it ended fails.
    pub wait_fails: bool,
}

impl ChildScript {
    /// A child that runs for `runs_for` and exits with code `code`.
    pub fn exits(pid: u32, runs_for: Span, code: i32) -> Self {
        Self {
            pid,
            runs_for,
            exit: ChildExit::Exited(code),
            on_signal: None,
            wait_fails: false,
        }
    }

    /// The same child, ending as `exit` when it receives a signal.
    pub fn dies_on_signal(mut self, exit: ChildExit) -> Self {
        self.on_signal = Some(exit);
        self
    }

    /// The same child, whose wait fails.
    pub fn failing_wait(mut self) -> Self {
        self.wait_fails = true;
        self
    }
}

/// How a start fails.
#[derive(Clone, Copy, Debug)]
pub enum StartFailure {
    /// The program is not found.
    NotFound,
    /// The program cannot be executed.
    NotExecutable,
    /// The directory it was to start in is gone (a port that looks at the
    /// directory first says so; the runner of `run` does not).
    DirectoryGone,
    /// Any other reason.
    Other,
}

enum Script {
    Child(ChildScript),
    Fail(StartFailure),
}

/// What one `spawn` was asked to do.
#[derive(Clone, Debug)]
pub struct Spawned {
    /// The command.
    pub command: CommandLine,
    /// Where it was to run.
    pub location: WorkspaceLocation,
    /// The environment added to it.
    pub env: BTreeMap<EnvName, String>,
}

struct Shared {
    scripts: VecDeque<Script>,
    spawned: Vec<Spawned>,
    children: Vec<ChildHandle>,
}

/// The runner the use cases run on in a test.
#[derive(Clone)]
pub struct ScriptedRunner {
    clock: ManualClock,
    shared: Arc<Mutex<Shared>>,
}

struct ChildState {
    script: ChildScript,
    exit_at: Timestamp,
    exit: Option<ChildExit>,
    signals: Vec<(Signal, Timestamp)>,
    killed_at: Option<Timestamp>,
    wakers: Vec<Waker>,
}

/// What happened to one child, and a way to end it from the test.
#[derive(Clone)]
pub struct ChildHandle {
    clock: ManualClock,
    state: Arc<Mutex<ChildState>>,
}

impl ChildHandle {
    fn state(&self) -> MutexGuard<'_, ChildState> {
        self.state.lock().unwrap()
    }

    /// The signals the child received, with the time each arrived.
    pub fn signals(&self) -> Vec<(Signal, Timestamp)> {
        self.state().signals.clone()
    }

    /// When the child was sent SIGKILL, if it was.
    pub fn killed_at(&self) -> Option<Timestamp> {
        self.state().killed_at
    }

    /// Ends the child now, as `exit`.
    pub fn finish(&self, exit: ChildExit) {
        let wakers = {
            let mut state = self.state();
            state.exit.get_or_insert(exit);
            std::mem::take(&mut state.wakers)
        };
        wakers.into_iter().for_each(Waker::wake);
    }
}

impl ScriptedRunner {
    /// A runner with no scripts, on `clock`.
    pub fn new(clock: ManualClock) -> Self {
        Self {
            clock,
            shared: Arc::new(Mutex::new(Shared {
                scripts: VecDeque::new(),
                spawned: Vec::new(),
                children: Vec::new(),
            })),
        }
    }

    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap()
    }

    /// The next `spawn` starts a child that behaves like `script`.
    pub fn script_child(&self, script: ChildScript) {
        self.shared().scripts.push_back(Script::Child(script));
    }

    /// The next `spawn` fails.
    pub fn script_failure(&self, failure: StartFailure) {
        self.shared().scripts.push_back(Script::Fail(failure));
    }

    /// Every `spawn` asked for so far.
    pub fn spawned(&self) -> Vec<Spawned> {
        self.shared().spawned.clone()
    }

    /// Every child started so far, in order.
    pub fn children(&self) -> Vec<ChildHandle> {
        self.shared().children.clone()
    }

    /// Lets the other futures of the test run until a child has been started.
    /// A running child sleeps on no clock, so this is how a test waits for a
    /// command to be running. It panics when no child is started after many
    /// turns, so a test whose run never starts one fails instead of hanging.
    pub async fn until_started(&self) {
        for _ in 0..10_000 {
            if !self.shared().children.is_empty() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("no child was started");
    }

    fn start(&self, script: ChildScript) -> ScriptedChild {
        let handle = ChildHandle {
            clock: self.clock.clone(),
            state: Arc::new(Mutex::new(ChildState {
                exit_at: self.clock.now().saturating_add(script.runs_for),
                exit: None,
                signals: Vec::new(),
                killed_at: None,
                wakers: Vec::new(),
                script: script.clone(),
            })),
        };
        self.shared().children.push(handle.clone());
        ScriptedChild {
            pid: script.pid,
            handle,
        }
    }
}

impl Runner for ScriptedRunner {
    type Child = ScriptedChild;

    fn spawn(
        &self,
        command: &CommandLine,
        workspace: &WorkspaceLocation,
        env: &BTreeMap<EnvName, String>,
    ) -> impl Future<Output = Result<ScriptedChild, RunnerError>> + Send {
        let source = || "planted by the test".into();
        let script = {
            let mut shared = self.shared();
            shared.spawned.push(Spawned {
                command: command.clone(),
                location: workspace.clone(),
                env: env.clone(),
            });
            shared.scripts.pop_front()
        };
        let result = match script {
            Some(Script::Child(script)) => Ok(self.start(script)),
            Some(Script::Fail(StartFailure::NotFound)) => Err(RunnerError::NotFound(source())),
            Some(Script::Fail(StartFailure::NotExecutable)) => {
                Err(RunnerError::NotExecutable(source()))
            }
            Some(Script::Fail(StartFailure::DirectoryGone)) => {
                Err(RunnerError::DirectoryGone(source()))
            }
            Some(Script::Fail(StartFailure::Other)) => Err(RunnerError::Spawn(source())),
            None => panic!("the test did not script this spawn"),
        };
        std::future::ready(result)
    }
}

/// A child started by a [`ScriptedRunner`].
pub struct ScriptedChild {
    pid: u32,
    handle: ChildHandle,
}

impl RunningChild for ScriptedChild {
    fn pid(&self) -> u32 {
        self.pid
    }

    /// The child's end. While it runs, its own time passes on the clock, one
    /// [`CHILD_STEP`] at a time: a real process ends when its time is up, with
    /// nothing else moving the clock, and between two steps whatever else the
    /// caller waits for (a signal, the daemon) is looked at, as it is while a
    /// real process runs. A wait just begun gives way once before its first
    /// step, so what is already there (a signal) is handled at the same time,
    /// before any of the child's time passes.
    fn wait(&self) -> impl Future<Output = Result<ChildExit, RunnerError>> + Send {
        let handle = self.handle.clone();
        let mut step: Option<Pin<Box<Sleep>>> = None;
        let mut gave_way = false;
        std::future::poll_fn(move |cx| {
            let now = handle.clock.now();
            let mut state = handle.state();
            if state.script.wait_fails {
                return Poll::Ready(Err(RunnerError::Wait("planted by the test".into())));
            }
            if state.exit.is_none() && now >= state.exit_at {
                state.exit = Some(state.script.exit);
            }
            if let Some(exit) = state.exit {
                return Poll::Ready(Ok(exit));
            }
            state.wakers.push(cx.waker().clone());
            let exit_at = state.exit_at;
            drop(state);
            handle.clock.wake_on_advance(cx.waker());
            if !gave_way {
                gave_way = true;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            let sleep = step.get_or_insert_with(|| {
                Box::pin(
                    handle
                        .clock
                        .pass_until(now.saturating_add(CHILD_STEP).min(exit_at)),
                )
            });
            if sleep.as_mut().poll(cx).is_ready() {
                step = None;
                cx.waker().wake_by_ref();
            }
            Poll::Pending
        })
    }

    fn signal(&self, signal: Signal) -> Result<(), RunnerError> {
        let now = self.handle.clock.now();
        let wakers = {
            let mut state = self.handle.state();
            state.signals.push((signal, now));
            if let Some(exit) = state.script.on_signal {
                state.exit.get_or_insert(exit);
            }
            std::mem::take(&mut state.wakers)
        };
        wakers.into_iter().for_each(Waker::wake);
        Ok(())
    }

    fn kill(&self) -> Result<(), RunnerError> {
        let now = self.handle.clock.now();
        let wakers = {
            let mut state = self.handle.state();
            state.killed_at.get_or_insert(now);
            state.exit.get_or_insert(killed());
            std::mem::take(&mut state.wakers)
        };
        wakers.into_iter().for_each(Waker::wake);
        Ok(())
    }
}
