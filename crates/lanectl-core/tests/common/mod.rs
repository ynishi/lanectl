//! Fake ports for the use-case tests, in one place.
//!
//! Each fake keeps its state behind a shared handle, so a test keeps a clone to
//! plant failures and to look at what happened, while the `App` owns another.
//!
//! ```text
//!   MemoryStore         domain values in memory; a write that errs is rolled back; failures planted
//!   ManualClock         time moves when told to, or when something sleeps on it
//!   FixedIds            ids that count up
//!   ScriptedProcessTable  answers set by the test, with a listing and where processes work;
//!                         observations and the listing can be held at a gate
//!   Recorder            the notes a call says while it waits, kept for the test to read
//!   ScriptedProbe       readings of disk, memory and swap set by the test, failures, and a count of
//!                         what was read
//!   ScriptedLedger      what the roots of the ledger take, when they were last written, how keeps stand to
//!                         them, where a root stands (a work copy's), and the census walk, as the test says
//!                         (a part of the probe: `Harness::ledger`)
//!   ScriptedEngine      which volumes of a container store are in use, as the test says (a part of the
//!                         cleaner: `Harness::engine`)
//!   ScriptedPrograms    what the files of executables look like, as the test says, and the one program
//!                         that asks; an argument of `status`, so a part of the Harness only through
//!                         its `status` and `status_with`
//!   ScriptedRunner      children that end as scripted; records signals and kills
//!   ScriptedSignals     signals delivered now or at a time on the clock
//!   ScriptedWorkspaces  one fixed workspace, or the directory asked for, the overlaps and the
//!                         keep relations a test plants
//!   ScriptedCleaner     the build output a test plants, what was measured and removed (a work copy
//!                         whole, too), and a gate that holds a removal
//!   ScriptedStopper     records whom it was asked to stop and how, and answers as the test
//!                         says; it signals nothing
//!   ScriptedWorktrees   the listing of a repository, the facts of each worktree (one answer for
//!                         each look), what git refuses to remove, and a hook while one is removed
//!   ScriptedService     records what the service manager was asked and answers as the test
//!                         says; it writes and runs nothing. The service use cases take a
//!                         service manager and nothing else, so it is used on its own and is
//!                         not a part of the Harness
//!   Harness             the fakes above, except that one, over an `App`
//! ```

pub mod cleaner;
pub mod clock;
pub mod harness;
pub mod holding;
pub mod ids;
pub mod listing;
pub mod notices;
pub mod probe;
pub mod process;
pub mod program;
pub mod runner;
pub mod service;
pub mod signals;
pub mod stopper;
pub mod store;
pub mod view;
pub mod workspace;
pub mod worktrees;

pub use clock::ManualClock;
pub use harness::{
    EARLIER, Harness, START, acquire_request, defaults, leave_waiting, owner, run_request, secs,
    settings, settings_with_burst, settings_with_capacity, sourced,
};
pub use notices::Recorder;
pub use runner::{ChildScript, StartFailure, killed, signaled};
pub use store::Failure;
pub use view::{active, ended, event_kinds, the_job, the_lease};
