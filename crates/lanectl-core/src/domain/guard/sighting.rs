//! Following a build entry that no lease covers, from the first sight of it to
//! the end, and, in the mode `enforce`, asking it to stop (rules R-G6 to R-G9).
//!
//! A [`Sighting`] is what the guard keeps about one process while it is outside
//! a lease. Two functions change it and nothing else does: [`Sighting::step`]
//! decides the next state, whether to ask the process to stop and the event to
//! record, and [`Sighting::stop_answered`] takes what came of the asking.
//!
//! ```text
//!   (none) ─Seen(Stray)─> Suspected{since} ─Seen(Stray) for confirm_after─> Flagged{at, under}  ── StraySeen
//!                                                                              │
//!                          Seen(Stray), under = the mode, mode enforce         │
//!                                                                              ▼
//!   Seen(Stray), under <> the mode: back to Suspected (R-G9)             StopPending(Graceful) ── Stop(Graceful)
//!                                                                              │ stop_answered
//!                                                      Asked ──────────────────┤
//!                                                                              ▼
//!                                                                      Terminating{asked_at}   ── StopAsked
//!                                                                              │ Seen(Stray) and stop_grace has passed
//!                                                                              ▼
//!                                                                       StopPending(Forced)    ── Stop(Forced)
//!                                                                              │ stop_answered(Asked)
//!                                                                              ▼
//!                                                                  Killing{asked_at, seen_since}  ── StopAsked
//!                                                                              │ Seen(Stray / Unknown): seen_since = true
//!
//!   StopPending(_) or Terminating, Seen(Stray), the mode is not enforce: back to Suspected (R-G9)
//!
//!   stop_answered(Denied) from StopPending(kind) ──> Refused{kind, at}  ── StopDenied   (never asked again)
//!
//!   Missing from a state that was asked: Ended(Stopped{by})  ── ProcessStopped
//!   Missing from Refused:                Ended(ExitedItself)  ── StrayCleared
//!   Seen(Covered) / Seen(NotJudged) from a followed state:    Ended(CoveredLater / NoLongerJudged) ── StrayCleared
//!   Suspected + anything but Seen(Stray): dropped, nothing recorded
//!   mode off: every followed sighting ends as GuardOff (a suspected one is dropped)
//! ```
//!
//! | state | `Seen(Stray)` | `Seen(Covered)` | `Seen(NotJudged)` | `Seen(Unknown)` | `Missing` | `TableUnreadable` |
//! |---|---|---|---|---|---|---|
//! | (none) | `Suspected{since: now}` | | | | | |
//! | `Suspected{since}` | `Flagged{at: now, under: mode}` and `StraySeen` once `confirm_after` has passed since `since`, else unchanged | dropped | dropped | dropped | dropped | dropped |
//! | `Flagged{at, under}` | `under` is not the mode: `Suspected{since: now}`; the mode is `enforce`: `StopPending(Graceful)` and `Stop(Graceful)`; else unchanged | `Ended(CoveredLater)` and `StrayCleared` | `Ended(NoLongerJudged)` and `StrayCleared` | unchanged | `Ended(ExitedItself)` and `StrayCleared` | unchanged |
//! | `StopPending(Graceful)` | the mode is `enforce`: `Stop(Graceful)` again; else `Suspected{since: now}` | `Ended(CoveredLater)` and `StrayCleared` | `Ended(NoLongerJudged)` and `StrayCleared` | unchanged | `Ended(GoneWhileStopping)` and `StrayCleared` | unchanged |
//! | `Terminating{asked_at}` | the mode is `enforce`: `StopPending(Forced)` and `Stop(Forced)` once `stop_grace` has passed since `asked_at`, else unchanged; not `enforce`: `Suspected{since: now}` | `Ended(CoveredLater)` and `StrayCleared` | `Ended(NoLongerJudged)` and `StrayCleared` | unchanged | `Ended(Stopped{by: Graceful})` and `ProcessStopped` | unchanged |
//! | `StopPending(Forced)` | the mode is `enforce`: `Stop(Forced)` again; else `Suspected{since: now}` | `Ended(CoveredLater)` and `StrayCleared` | `Ended(NoLongerJudged)` and `StrayCleared` | unchanged | `Ended(Stopped{by: Graceful})` and `ProcessStopped` | unchanged |
//! | `Killing{asked_at, seen_since}` | `Killing{asked_at, seen_since: true}`, whatever the mode | `Ended(CoveredLater)` and `StrayCleared` | `Ended(NoLongerJudged)` and `StrayCleared` | `Killing{asked_at, seen_since: true}` | `Ended(Stopped{by: Forced})` and `ProcessStopped` | unchanged |
//! | `Refused{kind, at}` | unchanged, whatever the mode | `Ended(CoveredLater)` and `StrayCleared` | `Ended(NoLongerJudged)` and `StrayCleared` | unchanged | `Ended(ExitedItself)` and `StrayCleared` | unchanged |
//! | `Ended` | over; a process that is a stray again starts a new sighting | | | | | |
//!
//! What [`Sighting::stop_answered`] makes of the answer to a `Stop`, from
//! `StopPending(kind)`:
//!
//! | `StopOutcome` | `StopPending(Graceful)` | `StopPending(Forced)` |
//! |---|---|---|
//! | `Asked` | `Terminating{asked_at: now}` and `StopAsked` | `Killing{asked_at: now, seen_since: false}` and `StopAsked` |
//! | `NotThere`, `Replaced` | `Ended(ExitedItself)` and `StrayCleared` | `Ended(Stopped{by: Graceful})` and `ProcessStopped` |
//! | `Denied` | `Refused{kind: Graceful, at: now}` and `StopDenied` | `Refused{kind: Forced, at: now}` and `StopDenied` |
//!
//! # Invariants
//!
//! - A process is flagged only after it has been judged a stray at every
//!   round for `confirm_after` (R-G6). Any other input to a suspected process
//!   drops it, so the time is counted again from the next stray reading.
//!   A sighting that was dropped leaves no trace and no event.
//! - A process is asked to stop only by a [`Step`] that carries a
//!   [`StopKind`], and only in the mode `enforce` (R-G7); this is the one place
//!   that decides it. A sighting that is stopping is not asked again once the
//!   asking is recorded (R-G8): `Terminating` and `Killing` return no `Stop`
//!   for the kind they are in. What a `Stop` that is not yet recorded as asked
//!   (`StopPending`) does on a later round is to ask again, and only in the mode
//!   `enforce`.
//! - A refused sighting is never asked again: `Refused` returns no `Stop`, in
//!   any mode, and the refusal is recorded once, by the answer that made it.
//!   It stays followed until the process is gone (it ended itself: nothing says
//!   it was stopped), a lease covers it or it is no longer judged.
//! - A flagged sighting remembers the mode it was flagged under, which is
//!   `shadow` or `enforce` and never `off` ([`ActiveMode`]). One that was
//!   flagged under another mode than the one now in force is suspected again
//!   and has to be confirmed for the whole time (R-G9), so that changing the
//!   mode never stops a process on what was seen under the other.
//! - A sighting that is being stopped (`StopPending`, `Terminating`) was
//!   decided under `enforce` and does not remember it, so it is the same as a
//!   flagged one under another mode: a stray reading in a mode that is not
//!   `enforce` suspects it again, and a later `enforce` has to confirm it for
//!   the whole time before anything is sent (R-G9). `Killing` and `Refused`
//!   have nothing left to send in any mode, so the mode does not change them
//!   and they are kept; the only thing a reading does to `Killing` is to note
//!   that the process is still there.
//! - A flagged sighting is ended only by the readings that say what happened to
//!   the process. A reading that says nothing about it (`Unknown`, an
//!   unreadable table) leaves it as it was, and a process that is `Unknown` is
//!   never asked to stop. A sighting that was reset to suspected by a change of
//!   mode records nothing: the `StraySeen` of its first finding stands alone.
//! - `Killing` records whether a round saw the process after the stop it cannot
//!   refuse was recorded as asked (`seen_since`), so that
//!   [`Sighting::not_stopping`] is true only when the process was seen to
//!   survive it, never merely because the stop was sent.
//! - `Ended(Stopped)` is made only from a state in which a stop was asked:
//!   `Terminating`, `StopPending(Forced)` or `Killing`.
//! - An ended sighting is never stepped again: whatever is passed for it
//!   comes back unchanged. The same process that is a stray again later starts
//!   a new sighting, which has its own `began_at`, so the two are two records.
//! - Every sighting that was flagged and has ended has exactly one closing
//!   event: `StrayCleared` (it was covered, no longer judged, exited itself,
//!   gone while stopping, or the guard went off) or `ProcessStopped` (it
//!   was stopped); a suspected one has none. A refusal is not a closing:
//!   `StopDenied` is recorded once when it is made, and the sighting is closed
//!   later by `StrayCleared`. A flagged one has exactly one `StraySeen`.
//! - With the mode `Off` nothing is followed: [`Sighting::step`] ends what is
//!   live as [`Sighting::switch_off`] does, and starts nothing.
//! - What a reader needs to know about a sighting is [`Sighting::standing`]:
//!   followed or not, finding or not, and [`Sighting::stopping`] for how far
//!   the asking has got. Callers match on those and do not rebuild the
//!   questions from [`SightingState`]; the stored form keeps its own tag for
//!   each state ([`SightingState::name`]) and builds its conditions from them.
//! - A sighting keeps the [`Place`] of the round that first saw its process, in
//!   its [`Subject`], and no later round replaces it. The events a sighting
//!   makes copy that place at the moment they are made, so an event does not
//!   need the sighting to be looked up again to say where the process was.

use super::judge::Verdict;
use super::place::Place;
use super::stop::{StopKind, StopOutcome};
use crate::domain::ids::RecipeName;
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::WatchEvent;

/// What the guard does with what it sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardMode {
    /// Nothing: the process table is not read.
    Off,
    /// Strays are recorded and shown, and nothing is stopped.
    Shadow,
    /// Strays are recorded and shown, and asked to stop.
    Enforce,
}

impl GuardMode {
    /// Every mode with its name, the one table the names are read from.
    pub const NAMES: &'static [(Self, &'static str)] = &[
        (Self::Off, "off"),
        (Self::Shadow, "shadow"),
        (Self::Enforce, "enforce"),
    ];

    /// The mode as it is written in the settings: `off`, `shadow` or `enforce`.
    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(mode, _)| *mode == self)
            .map_or("", |(_, name)| name)
    }

    /// The mode a settings value names, or `None` for any other text.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(mode, _)| *mode)
    }

    /// The names of the modes, in the order of the table, as a list for a
    /// message: `"off", "shadow" and "enforce"`.
    pub fn names_text() -> String {
        let quoted: Vec<String> = Self::NAMES
            .iter()
            .map(|(_, name)| format!("\"{name}\""))
            .collect();
        match quoted.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            Some((last, _)) => last.clone(),
            None => String::new(),
        }
    }

    /// The mode as one that follows processes, or `None` for `Off`, which
    /// follows none. This is the one place that says whether the guard follows
    /// processes: every caller that needs to know asks it (`is_some`,
    /// `is_none` or a match on the result) and compares no mode with a variant.
    pub const fn active(self) -> Option<ActiveMode> {
        match self {
            Self::Off => None,
            Self::Shadow => Some(ActiveMode::Shadow),
            Self::Enforce => Some(ActiveMode::Enforce),
        }
    }
}

/// A mode in which the guard follows processes: the modes a finding can be
/// made under. `Off` is not one, so a finding under `Off` cannot be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveMode {
    /// The mode `shadow`.
    Shadow,
    /// The mode `enforce`.
    Enforce,
}

impl ActiveMode {
    /// The mode as the settings know it.
    pub const fn mode(self) -> GuardMode {
        match self {
            Self::Shadow => GuardMode::Shadow,
            Self::Enforce => GuardMode::Enforce,
        }
    }

    /// The name of the mode: that of [`GuardMode::name`].
    pub fn name(self) -> &'static str {
        self.mode().name()
    }

    /// The mode a written name stands for, or `None` for `off` and for any
    /// other text.
    pub fn from_name(name: &str) -> Option<Self> {
        GuardMode::from_name(name).and_then(GuardMode::active)
    }
}

/// How the guard follows a stray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardPolicy {
    /// What to do with what is seen.
    pub mode: GuardMode,
    /// How long a process must be judged a stray at every round before it is
    /// flagged. The settings keep it at no less than two rounds.
    pub confirm_after: Span,
    /// How long a process that was asked to stop has to end before it is
    /// forced to.
    pub stop_grace: Span,
}

/// One round's input to a sighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    /// The process is in the listing, with this verdict.
    Seen(Verdict),
    /// The listing was read and the process is not in it.
    Missing,
    /// The listing could not be read, so nothing is known about the process.
    TableUnreadable,
}

/// Why a followed sighting ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SightingEnd {
    /// A lease covers the process now.
    CoveredLater,
    /// The process is no longer one the guard judges (a daemon, an exempt one,
    /// not a build).
    NoLongerJudged,
    /// The process ended on its own.
    ExitedItself,
    /// The guard was turned off.
    GuardOff,
    /// The process was asked to stop and is gone, after a request of this
    /// kind (the last that was asked).
    Stopped {
        /// The last kind of stop it was asked.
        by: StopKind,
    },
    /// The process went away while it was to be asked to stop, and it was not
    /// recorded whether it was asked: it neither ended itself nor was it
    /// stopped, as far as is known.
    GoneWhileStopping,
}

impl SightingEnd {
    /// Every reason with its name, the one table the names are read from.
    pub const NAMES: &'static [(Self, &'static str)] = &[
        (Self::CoveredLater, "covered_later"),
        (Self::NoLongerJudged, "no_longer_judged"),
        (Self::ExitedItself, "exited_itself"),
        (Self::GuardOff, "guard_off"),
        (
            Self::Stopped {
                by: StopKind::Graceful,
            },
            "stopped_graceful",
        ),
        (
            Self::Stopped {
                by: StopKind::Forced,
            },
            "stopped_forced",
        ),
        (Self::GoneWhileStopping, "gone_while_stopping"),
    ];

    /// The reason as it is written down.
    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(end, _)| *end == self)
            .map_or("", |(_, name)| name)
    }

    /// The reason a written name stands for, or `None` for any other text.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(end, _)| *end)
    }
}

/// The program and arguments a process was classified with, for showing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSummary {
    /// The name of the program.
    pub program: String,
    /// Its arguments.
    pub args: Vec<String>,
}

/// What is known about the process a sighting follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    /// The process.
    pub process: ProcessIdentity,
    /// The recipe whose heavy pattern it matched.
    pub recipe: RecipeName,
    /// What it was started with.
    pub command: CommandSummary,
    /// Where it was found when it was first seen. A later round does not
    /// change it.
    pub place: Place,
}

/// Where a sighting stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SightingState {
    /// Judged a stray, not for long enough yet to be sure.
    Suspected {
        /// When it was first judged a stray in this run of readings.
        since: Timestamp,
    },
    /// Judged a stray at every round for the confirming time.
    Flagged {
        /// When it was flagged.
        at: Timestamp,
        /// The mode it was flagged under.
        under: ActiveMode,
    },
    /// To be asked to stop with this kind: decided, and not yet recorded as
    /// asked.
    StopPending {
        /// How the process is to be asked.
        kind: StopKind,
    },
    /// Asked to stop, gracefully, and given the grace to end.
    Terminating {
        /// When the request was recorded.
        asked_at: Timestamp,
    },
    /// Asked to stop with the stop it cannot refuse.
    Killing {
        /// When the request was recorded.
        asked_at: Timestamp,
        /// Whether a round has seen the process since the request was
        /// recorded: if so, it survived it.
        seen_since: bool,
    },
    /// The process may not be asked to stop (the system refused it, or it is
    /// not a process that may be a target). It stays a finding that could not
    /// be stopped, is never asked again, and ends when the process is gone,
    /// covered or no longer judged.
    Refused {
        /// The kind of stop it was to be asked with.
        kind: StopKind,
        /// When the refusal was recorded.
        at: Timestamp,
    },
    /// Over.
    Ended {
        /// When it ended.
        at: Timestamp,
        /// Why.
        end: SightingEnd,
    },
}

/// What a sighting is worth to whoever reads it: the one answer to "is it
/// still followed" and "is it a finding".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Followed, not yet a finding.
    Suspected,
    /// Followed, and a finding: a build outside a lease.
    Stray,
    /// Followed, a finding, and being asked to stop.
    Stopping,
    /// Followed, a finding, and one that could not be asked to stop.
    Refused,
    /// Over.
    Cleared,
}

impl Standing {
    /// Whether a sighting with this standing is still followed.
    pub const fn is_live(self) -> bool {
        match self {
            Self::Suspected | Self::Stray | Self::Stopping | Self::Refused => true,
            Self::Cleared => false,
        }
    }

    /// Whether a sighting with this standing is a finding that is not over: a
    /// build outside a lease, asked to stop or not.
    pub const fn is_finding(self) -> bool {
        match self {
            Self::Stray | Self::Stopping | Self::Refused => true,
            Self::Suspected | Self::Cleared => false,
        }
    }
}

/// How far the asking of a finding to stop has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopping {
    /// To be asked with this kind; not recorded as asked.
    Pending(StopKind),
    /// Asked with this kind at this time, and not gone since.
    Asked {
        /// The kind of the request.
        kind: StopKind,
        /// When it was recorded.
        at: Timestamp,
    },
    /// The process may not be asked: not asked with this kind, and never
    /// asked again.
    Refused {
        /// The kind of the request that was refused.
        kind: StopKind,
        /// When the refusal was recorded.
        at: Timestamp,
    },
}

impl Stopping {
    /// The name of how far the asking has got, as it is written down:
    /// `pending`, `asked` or `refused`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Pending(_) => "pending",
            Self::Asked { .. } => "asked",
            Self::Refused { .. } => "refused",
        }
    }

    /// The kind of stop that is to be asked, or was, or was refused.
    pub const fn kind(self) -> StopKind {
        match self {
            Self::Pending(kind) | Self::Asked { kind, .. } | Self::Refused { kind, .. } => kind,
        }
    }
}

impl SightingState {
    /// The standing this state gives a sighting.
    pub const fn standing(self) -> Standing {
        match self {
            Self::Suspected { .. } => Standing::Suspected,
            Self::Flagged { .. } => Standing::Stray,
            Self::StopPending { .. } | Self::Terminating { .. } | Self::Killing { .. } => {
                Standing::Stopping
            }
            Self::Refused { .. } => Standing::Refused,
            Self::Ended { .. } => Standing::Cleared,
        }
    }

    /// How far the asking has got, or `None` for a state that is not asking.
    pub const fn stopping(self) -> Option<Stopping> {
        match self {
            Self::StopPending { kind } => Some(Stopping::Pending(kind)),
            Self::Terminating { asked_at } => Some(Stopping::Asked {
                kind: StopKind::Graceful,
                at: asked_at,
            }),
            Self::Killing { asked_at, .. } => Some(Stopping::Asked {
                kind: StopKind::Forced,
                at: asked_at,
            }),
            Self::Refused { kind, at } => Some(Stopping::Refused { kind, at }),
            Self::Suspected { .. } | Self::Flagged { .. } | Self::Ended { .. } => None,
        }
    }

    /// The name of the state as it is written down: the one place the names are
    /// spelt.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Suspected { .. } => "suspected",
            Self::Flagged { .. } => "flagged",
            Self::StopPending { .. } => "stop_pending",
            Self::Terminating { .. } => "terminating",
            Self::Killing { .. } => "killing",
            Self::Refused { .. } => "refused",
            Self::Ended { .. } => "ended",
        }
    }
}

/// What the guard keeps about one process outside a lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sighting {
    subject: Subject,
    began_at: Timestamp,
    state: SightingState,
}

/// What a step returns: the sighting to keep, if any, whether to ask the
/// process to stop, and what to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The sighting after the step; `None` when none is kept.
    pub next: Option<Sighting>,
    /// How to ask the process to stop now, if it is to be asked. This is the
    /// only way a process comes to be asked.
    pub stop: Option<StopKind>,
    /// The event to record, if the step is one worth recording.
    pub event: Option<WatchEvent>,
}

impl Step {
    fn keep(sighting: Sighting) -> Self {
        Self {
            next: Some(sighting),
            stop: None,
            event: None,
        }
    }

    fn drop_it() -> Self {
        Self {
            next: None,
            stop: None,
            event: None,
        }
    }

    fn ask(sighting: Sighting, kind: StopKind) -> Self {
        Self {
            next: Some(sighting),
            stop: Some(kind),
            event: None,
        }
    }
}

/// What the answer to a stop makes of a sighting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    /// The sighting after the answer.
    pub next: Sighting,
    /// The event to record, if there is one.
    pub event: Option<WatchEvent>,
}

impl Sighting {
    /// A sighting put together from stored parts. A suspected sighting began
    /// when it was first suspected, whatever `began_at` says.
    pub fn from_parts(subject: Subject, began_at: Timestamp, state: SightingState) -> Self {
        let began_at = match state {
            SightingState::Suspected { since } => since,
            SightingState::Flagged { .. }
            | SightingState::StopPending { .. }
            | SightingState::Terminating { .. }
            | SightingState::Killing { .. }
            | SightingState::Refused { .. }
            | SightingState::Ended { .. } => began_at,
        };
        Self {
            subject,
            began_at,
            state,
        }
    }

    /// The process and what it was classified with.
    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    /// The process.
    pub fn process(&self) -> ProcessIdentity {
        self.subject.process
    }

    /// The recipe whose heavy pattern the process matched.
    pub fn recipe(&self) -> &RecipeName {
        &self.subject.recipe
    }

    /// The program and arguments the process was classified with.
    pub fn command(&self) -> &CommandSummary {
        &self.subject.command
    }

    /// Where the process was found when this sighting began.
    pub fn place(&self) -> &Place {
        &self.subject.place
    }

    /// When the process was first judged a stray in the run of readings this
    /// sighting follows. Together with the process it tells this sighting from
    /// an earlier or a later one of the same process.
    pub fn began_at(&self) -> Timestamp {
        self.began_at
    }

    /// Where the sighting stands.
    pub fn state(&self) -> SightingState {
        self.state
    }

    /// What the sighting is worth to a reader: [`Standing::Suspected`],
    /// [`Standing::Stray`], [`Standing::Stopping`] or [`Standing::Cleared`].
    pub fn standing(&self) -> Standing {
        self.state.standing()
    }

    /// Whether the sighting is still followed: suspected, a stray or stopping.
    pub fn is_live(&self) -> bool {
        self.standing().is_live()
    }

    /// How far the asking of the process to stop has got, or `None` when the
    /// sighting is not asking.
    pub fn stopping(&self) -> Option<Stopping> {
        self.state.stopping()
    }

    /// Whether the process was sent the stop it cannot refuse and a round has
    /// seen it there since: it does not stop. A sighting in this state is not
    /// asked again. Right after the request is recorded no round has looked
    /// yet, and this is false.
    pub fn not_stopping(&self) -> bool {
        matches!(
            self.state,
            SightingState::Killing {
                seen_since: true,
                ..
            }
        )
    }

    fn with_state(&self, state: SightingState) -> Self {
        Self {
            subject: self.subject.clone(),
            began_at: self.began_at,
            state,
        }
    }

    /// The sighting over, for `end`, with the event that closes it: the
    /// process is no longer outside a lease, or is no longer followed.
    fn cleared(&self, now: Timestamp, end: SightingEnd) -> (Self, WatchEvent) {
        let event = WatchEvent::StrayCleared {
            at: now,
            process: self.subject.process,
            reason: end,
            place: self.subject.place.clone(),
        };
        (
            self.with_state(SightingState::Ended { at: now, end }),
            event,
        )
    }

    /// The sighting over because the process is gone after it was asked to
    /// stop with `by`, with the event that closes it.
    fn stopped_by(&self, now: Timestamp, by: StopKind) -> (Self, WatchEvent) {
        let event = WatchEvent::ProcessStopped {
            at: now,
            process: self.subject.process,
            by,
            place: self.subject.place.clone(),
        };
        let end = SightingEnd::Stopped { by };
        (
            self.with_state(SightingState::Ended { at: now, end }),
            event,
        )
    }

    fn closing(closed: (Self, WatchEvent)) -> Step {
        let (next, event) = closed;
        Step {
            next: Some(next),
            stop: None,
            event: Some(event),
        }
    }

    fn ended(self, now: Timestamp, end: SightingEnd) -> Step {
        Self::closing(self.cleared(now, end))
    }

    /// Ends the sighting of a process that is gone after it was asked to stop.
    fn stopped(self, now: Timestamp, by: StopKind) -> Step {
        Self::closing(self.stopped_by(now, by))
    }

    /// The end that a lease covering the process or the process no longer
    /// being judged gives a followed sighting, if the reading is one of those.
    fn left_alone(observation: Observation) -> Option<SightingEnd> {
        match observation {
            Observation::Seen(Verdict::Covered(_)) => Some(SightingEnd::CoveredLater),
            Observation::Seen(Verdict::NotJudged(_)) => Some(SightingEnd::NoLongerJudged),
            Observation::Seen(Verdict::Stray | Verdict::Unknown(_))
            | Observation::Missing
            | Observation::TableUnreadable => None,
        }
    }

    /// The next state of the sighting of `subject` after one round's input
    /// (the table above). `current` is the sighting kept for the process, if
    /// any; `subject` says what the process is, for a sighting that starts now.
    #[must_use]
    pub fn step(
        current: Option<Self>,
        subject: &Subject,
        observation: Observation,
        now: Timestamp,
        policy: &GuardPolicy,
    ) -> Step {
        let Some(active) = policy.mode.active() else {
            return current.map_or_else(Step::drop_it, |sighting| sighting.switch_off(now));
        };
        let Some(sighting) = current else {
            return match observation {
                Observation::Seen(Verdict::Stray) => Step::keep(Self {
                    subject: subject.clone(),
                    began_at: now,
                    state: SightingState::Suspected { since: now },
                }),
                _ => Step::drop_it(),
            };
        };
        match sighting.state {
            SightingState::Suspected { since } => {
                sighting.step_suspected(observation, since, active, now, policy)
            }
            SightingState::Flagged { under, .. } => {
                sighting.step_flagged(observation, under, active, now)
            }
            SightingState::StopPending { kind } => {
                sighting.step_stop_pending(observation, kind, active, now)
            }
            SightingState::Terminating { asked_at } => {
                sighting.step_terminating(observation, asked_at, active, now, policy)
            }
            SightingState::Killing {
                asked_at,
                seen_since,
            } => sighting.step_killing(observation, asked_at, seen_since, now),
            SightingState::Refused { .. } => sighting.step_refused(observation, now),
            SightingState::Ended { .. } => Step::keep(sighting),
        }
    }

    /// The sighting suspected again from `now`, with nothing recorded: what
    /// was seen under another mode is not what the mode now in force may act
    /// on (R-G9), so the process is confirmed again, in full.
    fn reconfirm(self, now: Timestamp) -> Step {
        Step::keep(Self::from_parts(
            self.subject,
            now,
            SightingState::Suspected { since: now },
        ))
    }

    fn step_suspected(
        self,
        observation: Observation,
        since: Timestamp,
        active: ActiveMode,
        now: Timestamp,
        policy: &GuardPolicy,
    ) -> Step {
        match observation {
            Observation::Seen(Verdict::Stray) if now.since(since) >= policy.confirm_after => {
                let event = WatchEvent::StraySeen {
                    at: now,
                    process: self.subject.process,
                    recipe: self.subject.recipe.clone(),
                    place: self.subject.place.clone(),
                };
                Step {
                    next: Some(self.with_state(SightingState::Flagged {
                        at: now,
                        under: active,
                    })),
                    stop: None,
                    event: Some(event),
                }
            }
            Observation::Seen(Verdict::Stray) => Step::keep(self),
            _ => Step::drop_it(),
        }
    }

    fn step_flagged(
        self,
        observation: Observation,
        under: ActiveMode,
        active: ActiveMode,
        now: Timestamp,
    ) -> Step {
        if let Some(end) = Self::left_alone(observation) {
            return self.ended(now, end);
        }
        match observation {
            Observation::Seen(Verdict::Stray) if under != active => self.reconfirm(now),
            Observation::Seen(Verdict::Stray) => match active {
                ActiveMode::Enforce => Step::ask(
                    self.with_state(SightingState::StopPending {
                        kind: StopKind::Graceful,
                    }),
                    StopKind::Graceful,
                ),
                ActiveMode::Shadow => Step::keep(self),
            },
            Observation::Missing => self.ended(now, SightingEnd::ExitedItself),
            Observation::Seen(
                Verdict::Covered(_) | Verdict::NotJudged(_) | Verdict::Unknown(_),
            )
            | Observation::TableUnreadable => Step::keep(self),
        }
    }

    fn step_stop_pending(
        self,
        observation: Observation,
        kind: StopKind,
        active: ActiveMode,
        now: Timestamp,
    ) -> Step {
        if let Some(end) = Self::left_alone(observation) {
            return self.ended(now, end);
        }
        match observation {
            Observation::Seen(Verdict::Stray) => match active {
                ActiveMode::Enforce => Step::ask(self, kind),
                // R-G9: decided under `enforce`, and `enforce` is not the mode.
                ActiveMode::Shadow => self.reconfirm(now),
            },
            Observation::Missing => match kind {
                StopKind::Graceful => self.ended(now, SightingEnd::GoneWhileStopping),
                // The gentle request was asked and recorded before the forced
                // one was decided, so it is what the process ended under.
                StopKind::Forced => self.stopped(now, StopKind::Graceful),
            },
            Observation::Seen(
                Verdict::Covered(_) | Verdict::NotJudged(_) | Verdict::Unknown(_),
            )
            | Observation::TableUnreadable => Step::keep(self),
        }
    }

    fn step_terminating(
        self,
        observation: Observation,
        asked_at: Timestamp,
        active: ActiveMode,
        now: Timestamp,
        policy: &GuardPolicy,
    ) -> Step {
        if let Some(end) = Self::left_alone(observation) {
            return self.ended(now, end);
        }
        match observation {
            // R-G9: asked under `enforce`, and `enforce` is not the mode.
            Observation::Seen(Verdict::Stray) if active != ActiveMode::Enforce => {
                self.reconfirm(now)
            }
            Observation::Seen(Verdict::Stray) if now.since(asked_at) >= policy.stop_grace => {
                Step::ask(
                    self.with_state(SightingState::StopPending {
                        kind: StopKind::Forced,
                    }),
                    StopKind::Forced,
                )
            }
            Observation::Missing => self.stopped(now, StopKind::Graceful),
            Observation::Seen(
                Verdict::Stray | Verdict::Covered(_) | Verdict::NotJudged(_) | Verdict::Unknown(_),
            )
            | Observation::TableUnreadable => Step::keep(self),
        }
    }

    /// A process asked with the stop it cannot refuse is not asked again, in
    /// any mode. A reading that finds it there is noted, so that it is known to
    /// have survived the request; the readings that say it is no longer a stray
    /// end the sighting as they end the other followed ones.
    fn step_killing(
        self,
        observation: Observation,
        asked_at: Timestamp,
        seen_since: bool,
        now: Timestamp,
    ) -> Step {
        if let Some(end) = Self::left_alone(observation) {
            return self.ended(now, end);
        }
        match observation {
            Observation::Missing => self.stopped(now, StopKind::Forced),
            Observation::Seen(Verdict::Stray | Verdict::Unknown(_)) if !seen_since => {
                Step::keep(self.with_state(SightingState::Killing {
                    asked_at,
                    seen_since: true,
                }))
            }
            Observation::Seen(_) | Observation::TableUnreadable => Step::keep(self),
        }
    }

    /// A process that may not be asked is not asked again, in any mode. It is
    /// followed until it is gone (which is only that it ended: nothing was
    /// sent), covered or no longer judged.
    fn step_refused(self, observation: Observation, now: Timestamp) -> Step {
        if let Some(end) = Self::left_alone(observation) {
            return self.ended(now, end);
        }
        match observation {
            Observation::Missing => self.ended(now, SightingEnd::ExitedItself),
            Observation::Seen(_) | Observation::TableUnreadable => Step::keep(self),
        }
    }

    /// What the answer to a [`Step::stop`] makes of the sighting (the second
    /// table above). Only a sighting that is to be asked takes an answer; any
    /// other comes back unchanged, whatever the answer.
    #[must_use]
    pub fn stop_answered(self, outcome: StopOutcome, now: Timestamp) -> Answered {
        let SightingState::StopPending { kind } = self.state else {
            return Answered {
                next: self,
                event: None,
            };
        };
        let process = self.subject.process;
        let asked = |state: SightingState| {
            let event = WatchEvent::StopAsked {
                at: now,
                process,
                kind,
                place: self.subject.place.clone(),
            };
            (self.with_state(state), event)
        };
        let (next, event) = match (outcome, kind) {
            (StopOutcome::Asked, StopKind::Graceful) => {
                asked(SightingState::Terminating { asked_at: now })
            }
            (StopOutcome::Asked, StopKind::Forced) => asked(SightingState::Killing {
                asked_at: now,
                seen_since: false,
            }),
            // The process is gone, and nothing says that a stop was asked of
            // it: it ended itself, and is not recorded as stopped.
            (StopOutcome::NotThere | StopOutcome::Replaced, StopKind::Graceful) => {
                self.cleared(now, SightingEnd::ExitedItself)
            }
            // The gentle request was asked and recorded before the forced one
            // was decided, so it is what the process ended under.
            (StopOutcome::NotThere | StopOutcome::Replaced, StopKind::Forced) => {
                self.stopped_by(now, StopKind::Graceful)
            }
            (StopOutcome::Denied, _) => {
                let event = WatchEvent::StopDenied {
                    at: now,
                    process,
                    kind,
                    place: self.subject.place.clone(),
                };
                // The process is still a stray that may not be asked: it is
                // kept, and never asked again, so this is recorded once.
                (
                    self.with_state(SightingState::Refused { kind, at: now }),
                    event,
                )
            }
        };
        Answered {
            next,
            event: Some(event),
        }
    }

    /// Ends the sighting because the guard was turned off: a suspected one is
    /// dropped without a record, one that is followed further ends as
    /// [`SightingEnd::GuardOff`], an ended one stays as it is.
    #[must_use]
    pub fn switch_off(self, now: Timestamp) -> Step {
        match self.state {
            SightingState::Suspected { .. } => Step::drop_it(),
            SightingState::Flagged { .. }
            | SightingState::StopPending { .. }
            | SightingState::Terminating { .. }
            | SightingState::Killing { .. }
            | SightingState::Refused { .. } => self.ended(now, SightingEnd::GuardOff),
            SightingState::Ended { .. } => Step::keep(self),
        }
    }
}

#[cfg(test)]
mod tests;
