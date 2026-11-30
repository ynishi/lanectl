//! A process table whose answers a test sets, and a gate that holds an
//! observation, or a listing, until the test lets it go. `usage` (the listing
//! with memory the health check asks for) has its own answer, its own count
//! and its own gate, apart from `list`'s.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};

use lanectl_core::app::ports::{IdentifyError, ListError, ProcessTable};
use lanectl_core::domain::guard::{
    Cwd, Location, NoPlace, Place, ProcessSeen, ProcessUsage, Whereabouts,
};
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::domain::owner::{OwnerObservation, ProcessIdentity};
use lanectl_core::domain::time::Timestamp;

/// The directory the table gives a process that a test put outside every
/// workspace, or did not place.
pub const OUTSIDE_CWD: &str = "/outside";

/// What `locate` answers for a process a test placed at `location`: a process
/// within a workspace works in the workspace itself, one outside works in
/// [`OUTSIDE_CWD`], and an unreadable one has no directory.
pub fn whereabouts_of(location: &Location) -> Whereabouts {
    match location {
        Location::Within(key) => Whereabouts::At {
            cwd: Cwd::new(key.as_str()).unwrap_or_else(|_| outside()),
            workspace: Some(key.clone()),
        },
        Location::Outside => Whereabouts::At {
            cwd: outside(),
            workspace: None,
        },
        Location::Unreadable => Whereabouts::Unknown(NoPlace::CwdUnreadable),
        Location::Gone => Whereabouts::Unknown(NoPlace::Gone),
    }
}

/// The place a record holds for a process that a test placed at `location`.
pub fn place_of(location: &Location) -> Place {
    Place::Recorded(whereabouts_of(location))
}

fn outside() -> Cwd {
    Cwd::new(OUTSIDE_CWD).unwrap()
}

#[derive(Default)]
struct GateState {
    open: bool,
    waiting: usize,
    waiters: Vec<Waker>,
    watchers: Vec<Waker>,
}

/// Holds whoever passes it until it is opened.
#[derive(Clone, Default)]
pub struct Gate(Arc<Mutex<GateState>>);

impl Gate {
    fn state(&self) -> MutexGuard<'_, GateState> {
        self.0.lock().unwrap()
    }

    /// Lets everyone through, now and later.
    pub fn open(&self) {
        let waiters = {
            let mut state = self.state();
            state.open = true;
            std::mem::take(&mut state.waiters)
        };
        waiters.into_iter().for_each(Waker::wake);
    }

    /// Resolves once someone is held at the gate.
    pub fn arrived(&self) -> impl Future<Output = ()> + Send + use<> {
        let gate = self.clone();
        std::future::poll_fn(move |cx| {
            let mut state = gate.state();
            if state.waiting > 0 {
                Poll::Ready(())
            } else {
                state.watchers.push(cx.waker().clone());
                Poll::Pending
            }
        })
    }

    /// Waits at the gate until it is opened.
    pub async fn pass(&self) {
        let mut counted = false;
        let gate = self.clone();
        std::future::poll_fn(move |cx| {
            let mut state = gate.state();
            if state.open {
                return Poll::Ready(());
            }
            if !counted {
                counted = true;
                state.waiting += 1;
                std::mem::take(&mut state.watchers)
                    .into_iter()
                    .for_each(Waker::wake);
            }
            state.waiters.push(cx.waker().clone());
            Poll::Pending
        })
        .await;
    }
}

/// What the table says about one process id.
#[derive(Clone, Copy)]
enum Proc {
    Present(Timestamp),
    Unreadable,
}

/// What `list` answers.
#[derive(Clone)]
enum Listing {
    Processes(Vec<ProcessSeen>),
    Unreadable,
}

impl Default for Listing {
    fn default() -> Self {
        Self::Processes(Vec::new())
    }
}

/// What `usage` answers.
#[derive(Clone)]
enum Usage {
    Processes(Vec<ProcessUsage>),
    Unreadable,
}

impl Default for Usage {
    fn default() -> Self {
        Self::Processes(Vec::new())
    }
}

#[derive(Default)]
struct State {
    usage: Usage,
    usage_calls: usize,
    usage_gate: Option<Gate>,
    current: Option<ProcessIdentity>,
    procs: HashMap<u32, Proc>,
    blind: bool,
    gate: Option<Gate>,
    listing: Listing,
    scripted_listings: VecDeque<Vec<ProcessSeen>>,
    list_gate: Option<Gate>,
    list_calls: usize,
    /// What runs once, when the nth call of `list` (counting from 1) is made.
    list_hooks: Vec<(usize, Box<dyn FnOnce() + Send>)>,
    locations: HashMap<ProcessIdentity, Whereabouts>,
    /// Processes `locate` gives no answer for, though it was asked.
    unanswered: Vec<ProcessIdentity>,
    located: Vec<(Vec<ProcessIdentity>, Vec<WorkspaceKey>)>,
}

/// The process table the use cases run on in a test. A process id that was not
/// set is absent.
#[derive(Clone, Default)]
pub struct ScriptedProcessTable(Arc<Mutex<State>>);

impl ScriptedProcessTable {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// The process lanectl itself runs as.
    pub fn set_current(&self, pid: u32, started_at: Timestamp) {
        let mut state = self.state();
        state.current = Some(ProcessIdentity::new(pid, started_at));
        state.procs.insert(pid, Proc::Present(started_at));
    }

    /// Lanectl itself cannot be read, while other processes can.
    pub fn clear_current(&self) {
        self.state().current = None;
    }

    /// A process that exists and started at `started_at`.
    pub fn set_present(&self, pid: u32, started_at: Timestamp) {
        self.state().procs.insert(pid, Proc::Present(started_at));
    }

    /// A process that does not exist.
    pub fn set_absent(&self, pid: u32) {
        self.state().procs.remove(&pid);
    }

    /// A process the table cannot read.
    pub fn set_unreadable(&self, pid: u32) {
        self.state().procs.insert(pid, Proc::Unreadable);
    }

    /// The table cannot be read at all: nothing is known about any process,
    /// including lanectl itself.
    pub fn go_blind(&self) {
        self.state().blind = true;
    }

    /// Makes the next observations wait at the returned gate.
    pub fn hold_observations(&self) -> Gate {
        let gate = Gate::default();
        self.state().gate = Some(gate.clone());
        gate
    }

    fn unreadable() -> IdentifyError {
        IdentifyError::Unreadable("planted by the test".into())
    }

    /// The whole listing the next calls of `list` return.
    pub fn set_listing(&self, listing: Vec<ProcessSeen>) {
        self.state().listing = Listing::Processes(listing);
    }

    /// The listings the next calls of `list` return, one for each call and in
    /// order; once they are used up, `list` returns the listing that was set.
    pub fn script_listings(&self, listings: Vec<Vec<ProcessSeen>>) {
        self.state().scripted_listings = listings.into();
    }

    /// The table cannot be listed: `list` fails until a listing is set.
    pub fn fail_listing(&self) {
        self.state().listing = Listing::Unreadable;
    }

    /// How many times `list` was called.
    pub fn list_calls(&self) -> usize {
        self.state().list_calls
    }

    /// The whole listing, with memory, the next calls of `usage` return.
    pub fn set_usage(&self, usage: Vec<ProcessUsage>) {
        self.state().usage = Usage::Processes(usage);
    }

    /// The table cannot be listed with memory: `usage` fails until a listing
    /// is set.
    pub fn fail_usage(&self) {
        self.state().usage = Usage::Unreadable;
    }

    /// How many times `usage` was called.
    pub fn usage_calls(&self) -> usize {
        self.state().usage_calls
    }

    /// Makes the next calls of `usage` wait at the returned gate: a listing
    /// that does not return.
    pub fn hold_usage(&self) -> Gate {
        let gate = Gate::default();
        self.state().usage_gate = Some(gate.clone());
        gate
    }

    /// Runs `hook` once, when the `nth` call of `list` (counting from 1, over
    /// the whole life of the table) is made: what the rest of the world looks
    /// like while the table is listed.
    pub fn during_listing(&self, nth: usize, hook: impl FnOnce() + Send + 'static) {
        self.state().list_hooks.push((nth, Box::new(hook)));
    }

    /// Makes the next calls of `list` wait at the returned gate.
    pub fn hold_listing(&self) -> Gate {
        let gate = Gate::default();
        self.state().list_gate = Some(gate.clone());
        gate
    }

    /// Where `locate` places this process. A process not set is outside every
    /// workspace.
    pub fn set_location(&self, process: ProcessIdentity, location: Location) {
        self.state()
            .locations
            .insert(process, whereabouts_of(&location));
    }

    /// Where `locate` finds this process, exactly as given.
    pub fn set_whereabouts(&self, process: ProcessIdentity, found: Whereabouts) {
        self.state().locations.insert(process, found);
    }

    /// Makes `locate` leave this process out of its answer.
    pub fn leave_unlocated(&self, process: ProcessIdentity) {
        self.state().unanswered.push(process);
    }

    /// What each call of `locate` was asked, in order.
    pub fn located(&self) -> Vec<(Vec<ProcessIdentity>, Vec<WorkspaceKey>)> {
        self.state().located.clone()
    }
}

impl ProcessTable for ScriptedProcessTable {
    fn current(&self) -> impl Future<Output = Result<ProcessIdentity, IdentifyError>> + Send {
        let state = self.state();
        let result = match (state.blind, state.current) {
            (false, Some(identity)) => Ok(identity),
            _ => Err(Self::unreadable()),
        };
        std::future::ready(result)
    }

    fn identify(
        &self,
        pid: u32,
    ) -> impl Future<Output = Result<ProcessIdentity, IdentifyError>> + Send {
        let state = self.state();
        let result = match (state.blind, state.procs.get(&pid)) {
            (true, _) | (false, Some(Proc::Unreadable)) => Err(Self::unreadable()),
            (false, Some(Proc::Present(started_at))) => Ok(ProcessIdentity::new(pid, *started_at)),
            (false, None) => Err(IdentifyError::NotFound),
        };
        std::future::ready(result)
    }

    fn list(&self) -> impl Future<Output = Result<Vec<ProcessSeen>, ListError>> + Send {
        let (gate, answer, hooks) = {
            let mut state = self.state();
            state.list_calls += 1;
            let calls = state.list_calls;
            let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut state.list_hooks)
                .into_iter()
                .partition(|(nth, _)| *nth == calls);
            state.list_hooks = later;
            let answer = match state.scripted_listings.pop_front() {
                Some(processes) => Ok(processes),
                None => match &state.listing {
                    Listing::Processes(processes) => Ok(processes.clone()),
                    Listing::Unreadable => Err(ListError::Unreadable("planted by the test".into())),
                },
            };
            (state.list_gate.clone(), answer, due)
        };
        for (_, hook) in hooks {
            hook();
        }
        async move {
            if let Some(gate) = gate {
                gate.pass().await;
            }
            answer
        }
    }

    fn usage(&self) -> impl Future<Output = Result<Vec<ProcessUsage>, ListError>> + Send {
        let (gate, answer) = {
            let mut state = self.state();
            state.usage_calls += 1;
            let answer = match &state.usage {
                Usage::Processes(processes) => Ok(processes.clone()),
                Usage::Unreadable => Err(ListError::Unreadable("planted by the test".into())),
            };
            (state.usage_gate.clone(), answer)
        };
        async move {
            if let Some(gate) = gate {
                gate.pass().await;
            }
            answer
        }
    }

    fn locate(
        &self,
        processes: &[ProcessIdentity],
        workspaces: &[WorkspaceKey],
    ) -> impl Future<Output = HashMap<ProcessIdentity, Whereabouts>> + Send {
        let mut state = self.state();
        state
            .located
            .push((processes.to_vec(), workspaces.to_vec()));
        let places: HashMap<_, _> = processes
            .iter()
            .filter(|process| !state.unanswered.contains(process))
            .map(|process| {
                let place = state.locations.get(process).cloned();
                (
                    *process,
                    place.unwrap_or_else(|| whereabouts_of(&Location::Outside)),
                )
            })
            .collect();
        std::future::ready(places)
    }

    fn observe(
        &self,
        identities: &[ProcessIdentity],
    ) -> impl Future<Output = HashMap<ProcessIdentity, OwnerObservation>> + Send {
        let (gate, observed) = {
            let state = self.state();
            let observed: HashMap<_, _> = identities
                .iter()
                .map(|identity| {
                    let seen = match (state.blind, state.procs.get(&identity.pid())) {
                        (true, _) | (false, Some(Proc::Unreadable)) => OwnerObservation::Unreadable,
                        (false, Some(Proc::Present(started_at))) => OwnerObservation::Present {
                            started_at: *started_at,
                        },
                        (false, None) => OwnerObservation::Absent,
                    };
                    (*identity, seen)
                })
                .collect();
            (state.gate.clone(), observed)
        };
        async move {
            if let Some(gate) = gate {
                gate.pass().await;
            }
            observed
        }
    }
}
