//! The rules and types of the problem, in its own words.
//!
//! Pure: nothing here touches the file system, a process, the environment, the
//! network, the clock or a random source. A value that comes from outside
//! (a file's contents, the current time) is passed in by the caller.
//! A value with rules is a type, not a `String`: an enum for a closed set,
//! a newtype that checks its input for anything else.
//!
//! # Invariants
//!
//! Each rule has one owner, the concept named after it.
//!
//! - The running leases on a lane never exceed the capacity of their resource
//!   class (lane).
//! - Slots are granted by priority, then in order of arrival (queue).
//! - A lease expires when its owner is dead or its heartbeat is overdue.
//!   An owner is dead when its process id and its start time no longer match a
//!   live process, so a reused process id does not keep a lease alive (lease).
//! - A waiting job whose owner is dead leaves the queue (queue, using the
//!   lease's test of death).
//! - A lease held past its limit raises a notice; it is not cut short (lease).
//! - A heavy process that no lease covers, by the lease holder's processes or
//!   for a lease with no process by its workspace, is flagged after it has been
//!   seen so for a set time; nothing is stopped yet (guard).
//! - Every change of a job's state is an event with its time: queued, started,
//!   finished, expired (job).
//! - A place a live lease works in is claimed: the reclaim of space takes it
//!   last, and only while the run of the lease is held, which a live lease
//!   refuses (space, queue).
//! - A git worktree is removed only when its project's terms are met and none of
//!   the conditions that keep it holds (a change, an unpushed commit, a lease,
//!   another work tree inside it, anything that could not be read, and so on);
//!   the main checkout is never removed (worktree).
//! - A lane that sends work off the machine is used only after the user turns
//!   it on (lane). The settings now refuse a lane of any kind but local, so a
//!   user does not reach this form.
//! - A job is placed only on a lane that runs its class and has room; when none
//!   does, it waits and says why, and when no lane runs the class it does not
//!   wait (queue, using the lane's capacities).
//! - What the daemon does is a watch event, not a job event, and whether it
//!   runs is the owner's test of life applied to the process that wrote its
//!   beat (watch).
//! - A resource is short only after a reading has been past its entering limit
//!   for the holding time; it is reported once, repeated at an interval, and
//!   its end is reported once, past the leaving limit. A reading that could
//!   not be taken changes nothing about the resource (health).
//! - What may be done about a shortage depends on the resource, and the types
//!   say so: only the disk rule can carry a reaction beyond running a command
//!   (health).
//! - A keep only puts a place later in the order of the reclaim of space; a
//!   keep that has expired is as if it were not there (cleanup, space).
//! - The free space of a disk is kept as a series of points, thinned and cut
//!   to a window, and the falls of it are read from the points kept (health).
//! - A workspace held in the queue gets no slot for a job, nor does one that
//!   overlaps it, and the hold ends when its holder is gone or at its time
//!   limit (queue).
//! - The daemon's local server listens on a loopback host of this machine
//!   only, 127.0.0.1 or ::1 (listen).
//! - Space is taken back only inside the Allow rules of a scope, never in a
//!   denied or protected place; whatever can be had again may be taken, in the
//!   order Stale < Idle < Recent < Kept < Claimed (a keep and a claim only put
//!   it later), until the need is met; what cannot be had again is never
//!   taken (space).
//!
//! # Where each decision lives
//!
//! A decision has one entry point; callers match on the value it returns and do
//! not rebuild the decision from the data behind it.
//!
//! ```text
//!   owner   Owner::assess ──────────────> OwnerState
//!   lease   ActiveLease::liveness ──────> Liveness
//!   job     Job::waiter_liveness ───────> WaiterLiveness
//!   lane    Lane::room, Lane::usable
//!   queue   Queue::reap ────────────────> Reaped            (uses the three above, and Cleaning::liveness)
//!           Queue::place ───────────────> Placement         (uses Lane::room, Lane::usable, and the holds)
//!           Queue::enqueue / keep_waiting / Waiter::try_grant / Waiter::cancel
//!           Queue::attach_child / heartbeat / finish_run / release
//!           Queue::hold_for_cleaning ───> HoldDecision      (Queue::release_cleaning ends a hold)
//!           Cleaning::liveness ─────────> CleaningLiveness  (uses owner)
//!   recipe  Recipes::resolve ───────────> ResolvedRecipe
//!   guard   classify_all ───────────────> Classified        (uses recipe)
//!           judge ──────────────────────> Verdict           (uses Queue::workspaces_in_use)
//!           busy ───────────────────────> Busy              (uses Classified)
//!           lease_loads / LeaseLoad::observe
//!           Sighting::step ─────────────> Step { next, stop, event }
//!           Sighting::stop_answered ────> Answered { next, event }
//!   cleanup Keeps::in_force ────────────> the keeps that count now
//!           KeepAnswer::of ─────────────> KeepAnswer        (from the adapter's KeepRelation of each keep)
//!           Keeps::declare / unkeep ────> Declaration / Unkept
//!           CleanMode::effective ───────> CleanMode
//!           Urgency::pressure ──────────> Pressure
//!   health  GaugeRecord::assess ────────> Checked           (GaugeState::assess, ProbeState::assess;
//!                                                            the events and the ReactionOrder of an alert)
//!   job     JobCourse::of ──────────────> JobCourse         (the wait, the run and the outcome of a job)
//!   queue   WaitLimit::deadline ────────> Deadline          (when a wait ends by time)
//!           Reminder::due ──────────────> Option<Span>      (whether a wait that goes on says so)
//!           Reaped::settle ─────────────> the jobs as the reap leaves them
//!   history Log::merge ─────────────────> Vec<LogLine>      (the events of jobs and of the daemon as one list)
//!   inbox   Addressees::of ─────────────> BTreeSet<OwnerName> (whom a note about an event of a group is written for)
//!           PushRules::for_event ───────> the rules to run for an event of the daemon
//!           WatchKind::push_standing ───> PushStanding      (whether a rule may name a kind)
//!   health  FreePoint::follows ─────────> bool              (whether a reading of a disk's free space is kept)
//!           free_falls ─────────────────> [FreeFall]        (the largest falls of free space, each within an hour)
//!   protected entrance ─────────────────> Entrance          (whether any walk of the disk may enter a directory)
//!   worktree plan ──────────────────────> WorktreePlan      (Candidate, or Keep with why; protection_of, Shield::of_inner, WorktreeGroup::of)
//!   watched Watched::begin ─────────────> Begun             (whether there is anything to follow)
//!           WatchSet::step ─────────────> WatchStep         (whether what is followed has ended)
//!   listen  ListenAddr::parse ──────────> ListenAddr        (127.0.0.1 or ::1 and a port; any other host refused)
//!   space   Scope::verdict / entry ─────> Verdict / Entry   (where a walk may look for resources, and go into)
//!           Scope::starts ──────────────> [Location]        (where a walk starts: the fixed place of each Allow rule)
//!           Recoverable::as_found ──────> Recoverable       (regenerable unless it holds a closed place or a work tree)
//!           Recoverable::of_tracked ────> Recoverable       (right before a removal: not when git tracks files in it)
//!           found_fresh ────────────────> bool              (whether the places a walk found are used again)
//!           Assessment::of ─────────────> Candidate, Guarded (Occupant::classify, surplus, Band::of)
//!           select ─────────────────────> Selection         (the order of removal: Pressure::reaches)
//!           Need::met_at ───────────────> bool              (whether the reclaim stops, by the free space now)
//!           Removal::record ────────────> Removal, SpaceEvent
//!           Claim::of_run ──────────────> Claim             (a live lease's places: its workspace, the fixed places of its resources)
//!   restore the way back from stored fields (crate-private)
//! ```
//!
//! Every transition changes a job and its lease together and returns the new
//! values with their [`event::Event`]s. Nothing here generates an id, reads a
//! clock or serializes a value: ids and times come in as arguments, and storing
//! is the job of the adapters that use these types.

pub mod cleanup;
pub mod event;
pub mod guard;
pub mod health;
pub mod history;
pub mod ids;
pub mod inbox;
pub mod job;
pub mod lane;
pub mod lease;
pub mod listen;
pub(crate) mod names;
pub mod owner;
pub mod protected;
pub mod queue;
pub mod recipe;
pub(crate) mod restore;
pub mod space;
pub mod time;
pub mod watch;
pub mod watched;
pub mod worktree;

pub use restore::RestoreError;

#[cfg(test)]
mod testkit;
