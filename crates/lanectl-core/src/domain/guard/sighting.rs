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
//! | (none) | `Suspected{since: now}`; for a subject below a stray, `Suspected{since: the time its root was first suspected}` | | | | | |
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
//!   the asking has got; whether it is over, when and why, is
//!   [`Sighting::finish`], and when it was flagged is [`Sighting::flagged_at`].
//!   Callers match on those and do not rebuild the questions from
//!   [`SightingState`]; the stored form keeps its own tag for each kind of
//!   state ([`SightingStateKind::name`]) and builds its conditions from them.
//!   What a stored form is made of is told by `Sighting::state_parts` alone, and
//!   a sighting is made from a kind and those parts by `Sighting::from_stored`
//!   alone: which parts a kind has and which it has not is decided there, and
//!   the store only spells them as columns.
//! - A suspected sighting has the same `since` and `began_at`, and only
//!   [`Sighting::from_parts`] makes it so: every sighting is made through it,
//!   the stored form of a suspected state holds no time of its own, and its
//!   `since` is read back from `began_at`.
//! - A process below a stray is followed by the same table as any other: it has
//!   one sighting, its subject has the [`Origin::Below`] that names its root,
//!   and the only thing the origin changes is where a new sighting starts
//!   counting the confirming time from (R-T7): the first `step` of a process
//!   below a stray starts it `Suspected` since its root was first suspected, and
//!   the next one flags it when `confirm_after` has passed since then. A process
//!   below a stray that is no longer one is read as not judged and ends as
//!   [`SightingEnd::NoLongerJudged`]. The origin is never changed after the
//!   sighting is made.
//! - Whether a sighting asked its process to stop is told by
//!   [`Sighting::asked_fate`], and nowhere else: a refusal is not asking.
//! - A sighting keeps the [`Place`] of the round that first saw its process, in
//!   its [`Subject`], and no later round replaces it. The events a sighting
//!   makes copy that place at the moment they are made, so an event does not
//!   need the sighting to be looked up again to say where the process was.

use super::classify::{Class, Classified};
use super::descent::BelowTarget;
use super::judge::Verdict;
use super::place::{MisfitColumn, NoPlace, Place, Whereabouts};
use super::stop::{StopKind, StopOutcome};
use crate::domain::ids::RecipeName;
use crate::domain::names::{listed, named};
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::WatchEvent;

named! {
    /// What the guard does with what it sees. The name of a mode is how it is
    /// written in the settings.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum GuardMode {
        /// Nothing: the process table is not read.
        Off => "off",
        /// Strays are recorded and shown, and nothing is stopped.
        Shadow => "shadow",
        /// Strays are recorded and shown, and asked to stop.
        Enforce => "enforce",
    }
}

impl GuardMode {
    /// The names of the modes, in the order of the declaration, as a list for
    /// a message: `"off", "shadow" and "enforce"`.
    pub fn names_text() -> String {
        listed(&Self::NAMES)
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

impl GuardPolicy {
    /// How long after its root was asked to stop (and the root's sighting
    /// ended) a process below that root is still followed when its parent is
    /// gone: twice the confirming time and twice the grace, which is what a
    /// process that appeared just before the root was asked needs to be
    /// confirmed and asked in its turn.
    pub fn tracking_limit(&self) -> Span {
        let micros = |span: Span| span.as_micros().saturating_mul(2);
        Span::from_micros(micros(self.confirm_after).saturating_add(micros(self.stop_grace)))
    }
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

named! {
    lists()
    /// Which of the reasons of a [`SightingEnd`] a reason is, without the kind
    /// of stop. The name is the first part of the name of the reason
    /// ([`SightingEnd::name`]).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SightingEndKind {
        /// [`SightingEnd::CoveredLater`].
        CoveredLater => "covered_later",
        /// [`SightingEnd::NoLongerJudged`].
        NoLongerJudged => "no_longer_judged",
        /// [`SightingEnd::ExitedItself`].
        ExitedItself => "exited_itself",
        /// [`SightingEnd::GuardOff`].
        GuardOff => "guard_off",
        /// [`SightingEnd::Stopped`], of whichever kind of stop.
        Stopped => "stopped",
        /// [`SightingEnd::GoneWhileStopping`].
        GoneWhileStopping => "gone_while_stopping",
    }
}

impl SightingEnd {
    /// Which of the reasons this is, without the kind of stop.
    pub const fn kind(self) -> SightingEndKind {
        match self {
            Self::CoveredLater => SightingEndKind::CoveredLater,
            Self::NoLongerJudged => SightingEndKind::NoLongerJudged,
            Self::ExitedItself => SightingEndKind::ExitedItself,
            Self::GuardOff => SightingEndKind::GuardOff,
            Self::Stopped { .. } => SightingEndKind::Stopped,
            Self::GoneWhileStopping => SightingEndKind::GoneWhileStopping,
        }
    }

    /// The reason as it is written down: the name of its kind, and for a stop
    /// the name of the kind of stop after an underscore (`stopped_graceful`).
    pub fn name(self) -> String {
        match self {
            Self::Stopped { by } => format!("{}_{}", self.kind().name(), by.name()),
            Self::CoveredLater
            | Self::NoLongerJudged
            | Self::ExitedItself
            | Self::GuardOff
            | Self::GoneWhileStopping => self.kind().name().to_owned(),
        }
    }

    /// Every reason, in the order of [`SightingEndKind`], a stop once for each
    /// kind of stop.
    pub fn all() -> Vec<Self> {
        SightingEndKind::ALL
            .into_iter()
            .flat_map(|kind| match kind {
                SightingEndKind::CoveredLater => vec![Self::CoveredLater],
                SightingEndKind::NoLongerJudged => vec![Self::NoLongerJudged],
                SightingEndKind::ExitedItself => vec![Self::ExitedItself],
                SightingEndKind::GuardOff => vec![Self::GuardOff],
                SightingEndKind::Stopped => StopKind::ALL
                    .into_iter()
                    .map(|by| Self::Stopped { by })
                    .collect(),
                SightingEndKind::GoneWhileStopping => vec![Self::GoneWhileStopping],
            })
            .collect()
    }

    /// The reason a written name stands for, or `None` for any other text.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::all().into_iter().find(|end| end.name() == name)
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

/// How a followed process came to be one: a stray by its own judgement, or
/// below a stray (rule R-T6). It is a fact fixed when the process is found, and
/// no later round changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The process is a heavy build that no lease covers.
    Itself,
    /// The process is below a stray, which is `root`, the topmost stray above
    /// it, and is followed as a stray with the root.
    Below {
        /// The topmost stray of its own judgement above the process.
        root: ProcessIdentity,
        /// When the root was first suspected: the time the confirming of the
        /// root counts from, which the process below shares (rule R-T7).
        since: Timestamp,
    },
}

named! {
    /// Which of the kinds of [`Origin`] an origin is. The name is the one the
    /// kind is written under.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum OriginKind {
        /// A stray by its own judgement.
        Itself => "itself",
        /// Below a stray.
        Below => "below",
    }
}

impl Origin {
    /// Which kind of origin this is.
    pub const fn kind(&self) -> OriginKind {
        match self {
            Self::Itself => OriginKind::Itself,
            Self::Below { .. } => OriginKind::Below,
        }
    }

    /// The name the origin is written under: `itself` or `below`
    /// ([`OriginKind::name`]).
    pub fn name(&self) -> &'static str {
        self.kind().name()
    }

    /// The root the process is below, or `None` for a stray by its own
    /// judgement.
    pub const fn root(&self) -> Option<ProcessIdentity> {
        match self {
            Self::Itself => None,
            Self::Below { root, .. } => Some(*root),
        }
    }

    /// When the root was first suspected, or `None` for a stray by its own
    /// judgement.
    pub const fn root_since(&self) -> Option<Timestamp> {
        match self {
            Self::Itself => None,
            Self::Below { since, .. } => Some(*since),
        }
    }

    /// When a sighting of a process with this origin starts to count the
    /// confirming time from: `now` for a stray by its own judgement, and the
    /// time its root was first suspected for one below a stray (R-T7).
    pub const fn suspected_since(&self, now: Timestamp) -> Timestamp {
        match self {
            Self::Itself => now,
            Self::Below { since, .. } => *since,
        }
    }

    /// The origin a kind and the columns that go with it stand for. The root
    /// columns belong to [`OriginKind::Below`] alone, and it needs all three.
    ///
    /// # Errors
    ///
    /// [`MisfitColumn`] naming the column that does not fit the kind.
    pub fn from_parts(
        kind: OriginKind,
        root_pid: Option<u32>,
        root_started_at: Option<Timestamp>,
        root_since: Option<Timestamp>,
    ) -> Result<Self, MisfitColumn> {
        match kind {
            OriginKind::Itself => {
                if root_pid.is_some() {
                    return Err(MisfitColumn("root_pid"));
                }
                if root_started_at.is_some() {
                    return Err(MisfitColumn("root_started_at"));
                }
                if root_since.is_some() {
                    return Err(MisfitColumn("root_since"));
                }
                Ok(Self::Itself)
            }
            OriginKind::Below => {
                let pid = root_pid.ok_or(MisfitColumn("root_pid"))?;
                let started_at = root_started_at.ok_or(MisfitColumn("root_started_at"))?;
                let since = root_since.ok_or(MisfitColumn("root_since"))?;
                Ok(Self::Below {
                    root: ProcessIdentity::new(pid, started_at),
                    since,
                })
            }
        }
    }
}

/// What is known about the process a sighting follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    /// The process.
    pub process: ProcessIdentity,
    /// The recipe whose heavy pattern it matched, or its root's when it is
    /// below a stray.
    pub recipe: RecipeName,
    /// What it was started with.
    pub command: CommandSummary,
    /// Where it was found when it was first seen. A later round does not
    /// change it.
    pub place: Place,
    /// How it came to be followed.
    pub origin: Origin,
}

impl Subject {
    /// The subject of a process that `target` says is below a stray: its own
    /// command, the recipe of its root, a place that was not read (the
    /// directory of a process below a stray is not asked for) and an origin
    /// that names the root and the time its confirming counts from. `None` when
    /// the process or its root is not a heavy process of `classified`, or the
    /// command of the process was not read; such a process is not one
    /// [`Descent`](super::Descent) gives a target for.
    pub fn below(classified: &Classified, target: &BelowTarget) -> Option<Self> {
        let (process, _) = classified.get(&target.process)?;
        let (program, args) = process.read_command()?;
        let Some(Class::Heavy { recipe, .. }) = classified.class(&target.root) else {
            return None;
        };
        Some(Self {
            process: target.process,
            recipe: recipe.clone(),
            command: CommandSummary {
                program: program.to_owned(),
                args: args.to_vec(),
            },
            place: Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead)),
            origin: Origin::Below {
                root: target.root,
                since: target.since,
            },
        })
    }
}

/// Whether, and how far, a sighting got in asking its process to stop: the one
/// answer that [`Descent`](super::Descent) reads about a root and about a
/// process below it, so
/// that nothing outside this module tells the states apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskedFate {
    /// The process is being asked, and is still there to be: the request is
    /// decided or sent and the sighting is not over.
    Asking,
    /// The process was asked to stop, or went away while it was to be asked,
    /// and the sighting ended at this time.
    AskedAndEnded {
        /// When the sighting ended.
        at: Timestamp,
    },
    /// No request was made of it: it was not yet flagged, the system refused
    /// the request ([`SightingState::Refused`]), or it ended in some other way.
    NotAsked,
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

named! {
    lists(pub)
    /// Which of the states a [`SightingState`] is, without what it holds. The
    /// name is the one the state is written under, and the one place the names
    /// are spelt.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SightingStateKind {
        /// [`SightingState::Suspected`].
        Suspected => "suspected",
        /// [`SightingState::Flagged`].
        Flagged => "flagged",
        /// [`SightingState::StopPending`].
        StopPending => "stop_pending",
        /// [`SightingState::Terminating`].
        Terminating => "terminating",
        /// [`SightingState::Killing`].
        Killing => "killing",
        /// [`SightingState::Refused`].
        Refused => "refused",
        /// [`SightingState::Ended`].
        Ended => "ended",
    }
}

impl SightingStateKind {
    /// The standing a state of this kind gives a sighting: the one place that
    /// says it, for every state of the kind.
    pub const fn standing(self) -> Standing {
        match self {
            Self::Suspected => Standing::Suspected,
            Self::Flagged => Standing::Stray,
            Self::StopPending | Self::Terminating | Self::Killing => Standing::Stopping,
            Self::Refused => Standing::Refused,
            Self::Ended => Standing::Cleared,
        }
    }
}

/// Why a sighting that is over ended, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finish {
    /// When it ended.
    pub at: Timestamp,
    /// Why.
    pub end: SightingEnd,
}

/// What a state holds, for the stored form of a sighting: the one place that
/// says which parts each kind of state has. A part a kind does not have is
/// `None`.
#[cfg(any(feature = "infra", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StateParts {
    /// The time the state holds: when it was flagged, asked or refused, or
    /// ended.
    pub(crate) at: Option<Timestamp>,
    /// Why a sighting that is over ended.
    pub(crate) end: Option<SightingEnd>,
    /// The mode a flagged sighting was flagged under.
    pub(crate) under: Option<ActiveMode>,
    /// The kind of stop a sighting is to be asked with, or was refused.
    pub(crate) stop: Option<StopKind>,
    /// Whether a round has seen the process after the stop it cannot refuse
    /// was recorded as asked.
    pub(crate) seen_since: Option<bool>,
}

/// One of the parts of [`StateParts`].
#[cfg(any(feature = "infra", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatePart {
    /// [`StateParts::at`].
    At,
    /// [`StateParts::end`].
    End,
    /// [`StateParts::under`].
    Under,
    /// [`StateParts::stop`].
    Stop,
    /// [`StateParts::seen_since`].
    SeenSince,
}

/// A part that is missing from the kind of state that has it, or is there for
/// the kind that has not.
#[cfg(any(feature = "infra", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the part {0:?} does not fit the kind of the state")]
pub(crate) struct MisfitPart(pub(crate) StatePart);

/// The part a kind of state has, or the misfit it is when it is missing.
#[cfg(any(feature = "infra", test))]
fn has<T>(part: Option<T>, which: StatePart) -> Result<T, MisfitPart> {
    part.ok_or(MisfitPart(which))
}

/// The misfit a part is when a kind of state that has none of it has it.
#[cfg(any(feature = "infra", test))]
fn lacks<T>(part: Option<T>, which: StatePart) -> Result<(), MisfitPart> {
    if part.is_some() {
        Err(MisfitPart(which))
    } else {
        Ok(())
    }
}

impl SightingState {
    /// Which kind of state this is.
    pub const fn kind(self) -> SightingStateKind {
        match self {
            Self::Suspected { .. } => SightingStateKind::Suspected,
            Self::Flagged { .. } => SightingStateKind::Flagged,
            Self::StopPending { .. } => SightingStateKind::StopPending,
            Self::Terminating { .. } => SightingStateKind::Terminating,
            Self::Killing { .. } => SightingStateKind::Killing,
            Self::Refused { .. } => SightingStateKind::Refused,
            Self::Ended { .. } => SightingStateKind::Ended,
        }
    }

    /// The standing this state gives a sighting: that of its kind
    /// ([`SightingStateKind::standing`]).
    pub const fn standing(self) -> Standing {
        self.kind().standing()
    }

    /// Why the sighting ended and when, or `None` for a state that is not
    /// over.
    pub const fn finish(self) -> Option<Finish> {
        match self {
            Self::Ended { at, end } => Some(Finish { at, end }),
            Self::Suspected { .. }
            | Self::Flagged { .. }
            | Self::StopPending { .. }
            | Self::Terminating { .. }
            | Self::Killing { .. }
            | Self::Refused { .. } => None,
        }
    }

    /// When the sighting was flagged, for as long as it is in the state
    /// `Flagged`; `None` in any other, a state that has gone on to the asking
    /// included.
    const fn flagged_at(self) -> Option<Timestamp> {
        match self {
            Self::Flagged { at, .. } => Some(at),
            Self::Suspected { .. }
            | Self::StopPending { .. }
            | Self::Terminating { .. }
            | Self::Killing { .. }
            | Self::Refused { .. }
            | Self::Ended { .. } => None,
        }
    }

    /// What the state holds, for the stored form. A suspected state gives no
    /// part, not even its time: the sighting's `began_at` is that time, because
    /// [`Sighting::from_parts`] makes a suspected sighting begin when it was
    /// first suspected, and `from_parts` of this type gives `since` back from
    /// it. The two are the same only because of that rule.
    #[cfg(any(feature = "infra", test))]
    const fn parts(self) -> StateParts {
        let none = StateParts {
            at: None,
            end: None,
            under: None,
            stop: None,
            seen_since: None,
        };
        match self {
            Self::Suspected { .. } => none,
            Self::Flagged { at, under } => StateParts {
                at: Some(at),
                under: Some(under),
                ..none
            },
            Self::StopPending { kind } => StateParts {
                stop: Some(kind),
                ..none
            },
            Self::Terminating { asked_at } => StateParts {
                at: Some(asked_at),
                ..none
            },
            Self::Killing {
                asked_at,
                seen_since,
            } => StateParts {
                at: Some(asked_at),
                seen_since: Some(seen_since),
                ..none
            },
            Self::Refused { kind, at } => StateParts {
                at: Some(at),
                stop: Some(kind),
                ..none
            },
            Self::Ended { at, end } => StateParts {
                at: Some(at),
                end: Some(end),
                ..none
            },
        }
    }

    /// The state of `kind` that `parts` stand for. The parts a kind has must
    /// all be there and no other may be, checked in the order of the fields of
    /// [`StateParts`]. A suspected state has no time among its parts, so its
    /// `since` is `began_at`, the time the sighting began.
    #[cfg(any(feature = "infra", test))]
    fn from_parts(
        kind: SightingStateKind,
        began_at: Timestamp,
        parts: StateParts,
    ) -> Result<Self, MisfitPart> {
        let StateParts {
            at,
            end,
            under,
            stop,
            seen_since,
        } = parts;
        match kind {
            SightingStateKind::Suspected => {
                lacks(at, StatePart::At)?;
                lacks(end, StatePart::End)?;
                lacks(under, StatePart::Under)?;
                lacks(stop, StatePart::Stop)?;
                lacks(seen_since, StatePart::SeenSince)?;
                Ok(Self::Suspected { since: began_at })
            }
            SightingStateKind::Flagged => {
                let at = has(at, StatePart::At)?;
                lacks(end, StatePart::End)?;
                let under = has(under, StatePart::Under)?;
                lacks(stop, StatePart::Stop)?;
                lacks(seen_since, StatePart::SeenSince)?;
                Ok(Self::Flagged { at, under })
            }
            SightingStateKind::StopPending => {
                lacks(at, StatePart::At)?;
                lacks(end, StatePart::End)?;
                lacks(under, StatePart::Under)?;
                let kind = has(stop, StatePart::Stop)?;
                lacks(seen_since, StatePart::SeenSince)?;
                Ok(Self::StopPending { kind })
            }
            SightingStateKind::Terminating => {
                let asked_at = has(at, StatePart::At)?;
                lacks(end, StatePart::End)?;
                lacks(under, StatePart::Under)?;
                lacks(stop, StatePart::Stop)?;
                lacks(seen_since, StatePart::SeenSince)?;
                Ok(Self::Terminating { asked_at })
            }
            SightingStateKind::Killing => {
                let asked_at = has(at, StatePart::At)?;
                lacks(end, StatePart::End)?;
                lacks(under, StatePart::Under)?;
                lacks(stop, StatePart::Stop)?;
                let seen_since = has(seen_since, StatePart::SeenSince)?;
                Ok(Self::Killing {
                    asked_at,
                    seen_since,
                })
            }
            SightingStateKind::Refused => {
                let at = has(at, StatePart::At)?;
                lacks(end, StatePart::End)?;
                lacks(under, StatePart::Under)?;
                let kind = has(stop, StatePart::Stop)?;
                lacks(seen_since, StatePart::SeenSince)?;
                Ok(Self::Refused { kind, at })
            }
            SightingStateKind::Ended => {
                let at = has(at, StatePart::At)?;
                let end = has(end, StatePart::End)?;
                lacks(under, StatePart::Under)?;
                lacks(stop, StatePart::Stop)?;
                lacks(seen_since, StatePart::SeenSince)?;
                Ok(Self::Ended { at, end })
            }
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

    /// The name of the state as it is written down: the name of its kind
    /// ([`SightingStateKind::name`]), whose declaration is the one place the
    /// names are spelt.
    pub const fn name(self) -> &'static str {
        self.kind().name()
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
    /// A sighting put together from a subject, when it began and a state, with
    /// no stored form in between: a sighting from its stored form is made by
    /// `Sighting::from_stored`. A suspected sighting began when it was first
    /// suspected, whatever `began_at` says; this is the one place that makes
    /// it so, and every sighting is made through it.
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

    /// The sighting a stored form stands for: the `subject` and `began_at` it
    /// holds, and the state of `kind` that `parts` make. It is the inverse of
    /// `Sighting::state_parts` together with `SightingState::kind`.
    ///
    /// # Errors
    ///
    /// [`MisfitPart`] naming the first part that is missing from the kind that
    /// has it, or is there for a kind that has not.
    #[cfg(any(feature = "infra", test))]
    pub(crate) fn from_stored(
        subject: Subject,
        began_at: Timestamp,
        kind: SightingStateKind,
        parts: StateParts,
    ) -> Result<Self, MisfitPart> {
        let state = SightingState::from_parts(kind, began_at, parts)?;
        Ok(Self::from_parts(subject, began_at, state))
    }

    /// What the state of the sighting holds, for the stored form: with
    /// `Sighting::from_stored`, the one way between a sighting and the parts
    /// the store spells as columns.
    #[cfg(any(feature = "infra", test))]
    pub(crate) fn state_parts(&self) -> StateParts {
        self.state.parts()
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

    /// How the process came to be followed.
    pub fn origin(&self) -> Origin {
        self.subject.origin
    }

    /// Where the sighting stands.
    pub fn state(&self) -> SightingState {
        self.state
    }

    /// Why the sighting ended and when, or `None` while it is followed
    /// ([`SightingState::finish`]). It is `Some` exactly when the standing is
    /// [`Standing::Cleared`].
    pub fn finish(&self) -> Option<Finish> {
        self.state.finish()
    }

    /// When the sighting was flagged, for as long as it is in the state
    /// `Flagged`; `None` in any other, one that has gone on to the asking
    /// included. It is `Some` exactly when the standing is [`Standing::Stray`].
    pub fn flagged_at(&self) -> Option<Timestamp> {
        self.state.flagged_at()
    }

    /// Whether the process was asked to stop, and if the sighting is over, when
    /// it ended: the one place the states that stand for asking are told from
    /// the others. A refusal is not asking ([`AskedFate::NotAsked`]): nothing
    /// was sent.
    pub fn asked_fate(&self) -> AskedFate {
        match self.state {
            SightingState::StopPending { .. }
            | SightingState::Terminating { .. }
            | SightingState::Killing { .. } => AskedFate::Asking,
            SightingState::Ended {
                at,
                end: SightingEnd::Stopped { .. } | SightingEnd::GoneWhileStopping,
            } => AskedFate::AskedAndEnded { at },
            SightingState::Suspected { .. }
            | SightingState::Flagged { .. }
            | SightingState::Refused { .. }
            | SightingState::Ended { .. } => AskedFate::NotAsked,
        }
    }

    /// What the sighting is worth to a reader: [`Standing::Suspected`],
    /// [`Standing::Stray`], [`Standing::Stopping`], [`Standing::Refused`] or
    /// [`Standing::Cleared`].
    pub fn standing(&self) -> Standing {
        self.state.standing()
    }

    /// Whether the sighting is still followed: suspected, a stray, stopping or
    /// refused.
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
        Self::from_parts(self.subject.clone(), self.began_at, state)
    }

    /// The sighting over, for `end`, with the event that closes it: the
    /// process is no longer outside a lease, or is no longer followed.
    fn cleared(&self, now: Timestamp, end: SightingEnd) -> (Self, WatchEvent) {
        let event = WatchEvent::StrayCleared {
            at: now,
            process: self.subject.process,
            reason: end,
            place: self.subject.place.clone(),
            origin: self.subject.origin,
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
            origin: self.subject.origin,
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
                Observation::Seen(Verdict::Stray) => {
                    // A process below a stray is confirmed with its root: the
                    // time counts from when the root was first suspected.
                    let since = subject.origin.suspected_since(now);
                    Step::keep(Self::from_parts(
                        subject.clone(),
                        since,
                        SightingState::Suspected { since },
                    ))
                }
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
                    origin: self.subject.origin,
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
                origin: self.subject.origin,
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
                    origin: self.subject.origin,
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
mod below_tests;
#[cfg(test)]
mod tests;
