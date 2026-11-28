//! Following a build entry that no lease covers, from the first sight of it to
//! the end (rules R-G6 and R-G9, for the modes that only record).
//!
//! A [`Sighting`] is what the guard keeps about one process while it is outside
//! a lease. One function, [`Sighting::step`], decides the next state and the
//! event to record; nothing else changes a sighting.
//!
//! ```text
//!                   Seen(Stray)                      Suspected { since }
//!   (none) ───────────────────────────────────────>      │
//!                                                        │ Seen(Stray) for confirm_after
//!                                                        ▼
//!                                                   Flagged { at }  ── StraySeen
//!                                                        │
//!                    Seen(Covered)                       ├──> Ended(CoveredLater)   ── StrayCleared
//!                    Seen(NotJudged)                     ├──> Ended(NoLongerJudged) ── StrayCleared
//!                    Missing                             ├──> Ended(ExitedItself)   ── StrayCleared
//!                    mode off                            └──> Ended(GuardOff)       ── StrayCleared
//!
//!   Suspected + anything but Seen(Stray)  ──> dropped, nothing recorded
//! ```
//!
//! | state | `Seen(Stray)` | `Seen(Covered)` | `Seen(NotJudged)` | `Seen(Unknown)` | `Missing` | `TableUnreadable` |
//! |---|---|---|---|---|---|---|
//! | (none) | `Suspected{since: now}` | | | | | |
//! | `Suspected{since}` | `Flagged{at: now}` and `StraySeen` once `confirm_after` has passed since `since`, else unchanged | dropped | dropped | dropped | dropped | dropped |
//! | `Flagged{at}` | unchanged | `Ended(CoveredLater)` and `StrayCleared` | `Ended(NoLongerJudged)` and `StrayCleared` | unchanged | `Ended(ExitedItself)` and `StrayCleared` | unchanged |
//! | `Ended` | over; a process that is a stray again starts a new sighting | | | | | |
//!
//! # Invariants
//!
//! - A process is flagged only after it has been judged a stray at every
//!   round for `confirm_after` (R-G6). Any other input to a suspected process
//!   drops it, so the time is counted again from the next stray reading.
//!   A sighting that was dropped leaves no trace and no event.
//! - A flagged sighting is ended only by the readings that say what happened to
//!   the process. A reading that says nothing about it (`Unknown`, an
//!   unreadable table) leaves it as it was.
//! - An ended sighting is never stepped again: whatever is passed for it
//!   comes back unchanged. The same process that is a stray again later starts
//!   a new sighting, which has its own `began_at`, so the two are two records.
//! - Every sighting that was flagged has exactly one `StraySeen` and, once
//!   ended, exactly one `StrayCleared`; a suspected one has neither.
//! - With the mode `Off` nothing is followed: [`Sighting::step`] ends what is
//!   live as [`Sighting::switch_off`] does, and starts nothing.
//! - What a reader needs to know about a sighting is [`Sighting::standing`]:
//!   followed or not, finding or not. Callers match on [`Standing`] and do not
//!   rebuild those questions from [`SightingState`]; the stored form keeps its
//!   own tag for each state and builds its conditions from them.
//! - Nothing here stops a process. Stopping, and the states that go with it,
//!   are not part of the model yet.

use super::judge::Verdict;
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
}

impl GuardMode {
    /// The mode as it is written in the settings: `off` or `shadow`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Shadow => "shadow",
        }
    }

    /// The mode a settings value names, or `None` for any other text.
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Off, Self::Shadow]
            .into_iter()
            .find(|mode| mode.name() == name)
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

/// Why a flagged sighting ended.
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
    /// Over.
    Cleared,
}

impl Standing {
    /// Whether a sighting with this standing is still followed.
    pub const fn is_live(self) -> bool {
        match self {
            Self::Suspected | Self::Stray => true,
            Self::Cleared => false,
        }
    }
}

impl SightingState {
    /// The standing this state gives a sighting.
    pub const fn standing(self) -> Standing {
        match self {
            Self::Suspected { .. } => Standing::Suspected,
            Self::Flagged { .. } => Standing::Stray,
            Self::Ended { .. } => Standing::Cleared,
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

/// What a step returns: the sighting to keep, if any, and what to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The sighting after the step; `None` when none is kept.
    pub next: Option<Sighting>,
    /// The event to record, if the step is one worth recording.
    pub event: Option<WatchEvent>,
}

impl Step {
    fn keep(sighting: Sighting) -> Self {
        Self {
            next: Some(sighting),
            event: None,
        }
    }

    fn drop_it() -> Self {
        Self {
            next: None,
            event: None,
        }
    }
}

impl Sighting {
    /// A sighting put together from stored parts. A suspected sighting began
    /// when it was first suspected, whatever `began_at` says.
    pub fn from_parts(subject: Subject, began_at: Timestamp, state: SightingState) -> Self {
        let began_at = match state {
            SightingState::Suspected { since } => since,
            SightingState::Flagged { .. } | SightingState::Ended { .. } => began_at,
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
    /// [`Standing::Stray`] or [`Standing::Cleared`].
    pub fn standing(&self) -> Standing {
        self.state.standing()
    }

    /// Whether the sighting is still followed: suspected or a stray.
    pub fn is_live(&self) -> bool {
        self.standing().is_live()
    }

    fn with_state(&self, state: SightingState) -> Self {
        Self {
            subject: self.subject.clone(),
            began_at: self.began_at,
            state,
        }
    }

    fn ended(self, now: Timestamp, end: SightingEnd) -> Step {
        let event = WatchEvent::StrayCleared {
            at: now,
            process: self.subject.process,
            reason: end,
        };
        Step {
            next: Some(self.with_state(SightingState::Ended { at: now, end })),
            event: Some(event),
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
        if policy.mode == GuardMode::Off {
            return current.map_or_else(Step::drop_it, |sighting| sighting.switch_off(now));
        }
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
            SightingState::Suspected { since } => match observation {
                Observation::Seen(Verdict::Stray) if now.since(since) >= policy.confirm_after => {
                    let event = WatchEvent::StraySeen {
                        at: now,
                        process: sighting.subject.process,
                        recipe: sighting.subject.recipe.clone(),
                    };
                    Step {
                        next: Some(sighting.with_state(SightingState::Flagged { at: now })),
                        event: Some(event),
                    }
                }
                Observation::Seen(Verdict::Stray) => Step::keep(sighting),
                _ => Step::drop_it(),
            },
            SightingState::Flagged { .. } => match observation {
                Observation::Seen(Verdict::Covered(_)) => {
                    sighting.ended(now, SightingEnd::CoveredLater)
                }
                Observation::Seen(Verdict::NotJudged(_)) => {
                    sighting.ended(now, SightingEnd::NoLongerJudged)
                }
                Observation::Missing => sighting.ended(now, SightingEnd::ExitedItself),
                Observation::Seen(Verdict::Stray | Verdict::Unknown(_))
                | Observation::TableUnreadable => Step::keep(sighting),
            },
            SightingState::Ended { .. } => Step::keep(sighting),
        }
    }

    /// Ends the sighting because the guard was turned off: a suspected one is
    /// dropped without a record, a flagged one ends as
    /// [`SightingEnd::GuardOff`], an ended one stays as it is.
    #[must_use]
    pub fn switch_off(self, now: Timestamp) -> Step {
        match self.state {
            SightingState::Suspected { .. } => Step::drop_it(),
            SightingState::Flagged { .. } => self.ended(now, SightingEnd::GuardOff),
            SightingState::Ended { .. } => Step::keep(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::guard::judge::{Coverage, NotJudged, Why};
    use crate::domain::testkit::{at, lease_id, pid, recipe_name, secs};

    const CONFIRM: u64 = 15;

    fn policy() -> GuardPolicy {
        GuardPolicy {
            mode: GuardMode::Shadow,
            confirm_after: secs(CONFIRM),
        }
    }

    fn subject() -> Subject {
        Subject {
            process: pid(50, 10),
            recipe: recipe_name("cargo"),
            command: CommandSummary {
                program: "cargo".into(),
                args: vec!["build".into()],
            },
        }
    }

    fn suspected_at(since: i64) -> Sighting {
        Sighting::from_parts(
            subject(),
            at(since),
            SightingState::Suspected { since: at(since) },
        )
    }

    fn flagged_at(began: i64, flagged: i64) -> Sighting {
        Sighting::from_parts(
            subject(),
            at(began),
            SightingState::Flagged { at: at(flagged) },
        )
    }

    fn ended_at(end: SightingEnd, when: i64) -> Sighting {
        Sighting::from_parts(subject(), at(0), SightingState::Ended { at: at(when), end })
    }

    fn step(current: Option<Sighting>, observation: Observation, now: i64) -> Step {
        Sighting::step(current, &subject(), observation, at(now), &policy())
    }

    fn covered() -> Observation {
        Observation::Seen(Verdict::Covered(Coverage::ByAncestry(lease_id(1))))
    }

    fn stray() -> Observation {
        Observation::Seen(Verdict::Stray)
    }

    fn cleared(end: SightingEnd, now: i64) -> Option<WatchEvent> {
        Some(WatchEvent::StrayCleared {
            at: at(now),
            process: pid(50, 10),
            reason: end,
        })
    }

    fn not_judged() -> [Observation; 3] {
        [
            Observation::Seen(Verdict::NotJudged(NotJudged::Daemon)),
            Observation::Seen(Verdict::NotJudged(NotJudged::Exempt)),
            Observation::Seen(Verdict::NotJudged(NotJudged::NotHeavy)),
        ]
    }

    fn unknown() -> [Observation; 5] {
        [
            Observation::Seen(Verdict::Unknown(Why::CommandUnreadable)),
            Observation::Seen(Verdict::Unknown(Why::ExemptionUnknown)),
            Observation::Seen(Verdict::Unknown(Why::OtherUser)),
            Observation::Seen(Verdict::Unknown(Why::OwnerUnreadable)),
            Observation::Seen(Verdict::Unknown(Why::LocationUnreadable)),
        ]
    }

    fn not_stray() -> Vec<Observation> {
        let mut all = vec![
            covered(),
            Observation::Missing,
            Observation::TableUnreadable,
        ];
        all.extend(not_judged());
        all.extend(unknown());
        all
    }

    #[test]
    fn a_process_never_seen_that_is_a_stray_is_suspected_from_now() {
        let next = step(None, stray(), 100);
        assert_eq!(next.next, Some(suspected_at(100)));
        assert_eq!(next.event, None);
    }

    #[test]
    fn a_process_never_seen_that_is_anything_else_is_not_followed() {
        for observation in not_stray() {
            let next = step(None, observation, 100);
            assert_eq!(
                next,
                Step {
                    next: None,
                    event: None
                },
                "{observation:?}"
            );
        }
    }

    #[test]
    fn a_suspected_stray_stays_suspected_until_the_confirming_time_has_passed() {
        for now in [101, 110, 114] {
            let next = step(Some(suspected_at(100)), stray(), now);
            assert_eq!(next.next, Some(suspected_at(100)), "at {now}");
            assert_eq!(next.event, None);
        }
    }

    #[test]
    fn a_suspected_stray_is_flagged_when_exactly_the_confirming_time_has_passed_and_after() {
        for now in [115, 116, 400] {
            let next = step(Some(suspected_at(100)), stray(), now);
            assert_eq!(next.next, Some(flagged_at(100, now)), "at {now}");
            assert_eq!(
                next.event,
                Some(WatchEvent::StraySeen {
                    at: at(now),
                    process: pid(50, 10),
                    recipe: recipe_name("cargo"),
                })
            );
        }
    }

    #[test]
    fn a_suspected_process_is_dropped_by_any_input_that_is_not_a_stray_reading() {
        for observation in not_stray() {
            let next = step(Some(suspected_at(100)), observation, 105);
            assert_eq!(
                next,
                Step {
                    next: None,
                    event: None
                },
                "{observation:?}"
            );
        }
    }

    #[test]
    fn the_confirming_time_starts_again_after_a_reading_that_is_not_a_stray() {
        let mut current = step(None, stray(), 100).next;
        current = step(current, stray(), 110).next;
        assert_eq!(current, Some(suspected_at(100)));
        current = step(current, Observation::TableUnreadable, 112).next;
        assert_eq!(current, None);
        current = step(current, stray(), 114).next;
        assert_eq!(current, Some(suspected_at(114)));
        let still = step(current, stray(), 120);
        assert_eq!(still.next, Some(suspected_at(114)), "6 s of 15 s");
        assert_eq!(still.event, None);
        let flagged = step(still.next, stray(), 129);
        assert_eq!(flagged.next, Some(flagged_at(114, 129)));
    }

    #[test]
    fn a_flagged_stray_that_is_still_a_stray_or_unknown_or_unreadable_stays_as_it_is() {
        let mut stays = unknown().to_vec();
        stays.push(stray());
        stays.push(Observation::TableUnreadable);
        for observation in stays {
            let next = step(Some(flagged_at(100, 115)), observation, 200);
            assert_eq!(next.next, Some(flagged_at(100, 115)), "{observation:?}");
            assert_eq!(next.event, None, "{observation:?}");
        }
    }

    #[test]
    fn a_flagged_stray_that_a_lease_covers_ends_as_covered_later() {
        let next = step(Some(flagged_at(100, 115)), covered(), 130);
        assert_eq!(next.next, Some(ended_with(SightingEnd::CoveredLater, 130)));
        assert_eq!(next.event, cleared(SightingEnd::CoveredLater, 130));
    }

    fn ended_with(end: SightingEnd, when: i64) -> Sighting {
        Sighting::from_parts(
            subject(),
            at(100),
            SightingState::Ended { at: at(when), end },
        )
    }

    #[test]
    fn a_flagged_stray_that_is_no_longer_judged_ends_as_such_whatever_the_reason() {
        for observation in not_judged() {
            let next = step(Some(flagged_at(100, 115)), observation, 130);
            assert_eq!(
                next.next,
                Some(ended_with(SightingEnd::NoLongerJudged, 130))
            );
            assert_eq!(next.event, cleared(SightingEnd::NoLongerJudged, 130));
        }
    }

    #[test]
    fn a_flagged_stray_that_is_missing_from_the_listing_ended_by_itself() {
        let next = step(Some(flagged_at(100, 115)), Observation::Missing, 130);
        assert_eq!(next.next, Some(ended_with(SightingEnd::ExitedItself, 130)));
        assert_eq!(next.event, cleared(SightingEnd::ExitedItself, 130));
    }

    #[test]
    fn an_ended_sighting_is_never_stepped_again() {
        let mut inputs = not_stray();
        inputs.push(stray());
        for end in [
            SightingEnd::CoveredLater,
            SightingEnd::NoLongerJudged,
            SightingEnd::ExitedItself,
            SightingEnd::GuardOff,
        ] {
            for observation in &inputs {
                let before = ended_at(end, 50);
                let next = step(Some(before.clone()), *observation, 900);
                assert_eq!(next.next, Some(before), "{end:?} {observation:?}");
                assert_eq!(next.event, None);
            }
        }
    }

    #[test]
    fn a_process_that_is_a_stray_again_after_an_ended_sighting_starts_a_new_one() {
        let ended = step(Some(flagged_at(100, 115)), Observation::Missing, 130).next;
        assert!(ended.is_some_and(|sighting| !sighting.is_live()));
        let again = step(None, stray(), 500).next.unwrap();
        assert_eq!(again.began_at(), at(500));
        assert!(again.is_live());
    }

    #[test]
    fn turning_the_guard_off_drops_a_suspected_sighting_and_ends_a_flagged_one() {
        let off = GuardPolicy {
            mode: GuardMode::Off,
            confirm_after: secs(CONFIRM),
        };
        let suspected = suspected_at(100).switch_off(at(200));
        assert_eq!(
            suspected,
            Step {
                next: None,
                event: None
            }
        );
        let flagged = flagged_at(100, 115).switch_off(at(200));
        assert_eq!(flagged.next, Some(ended_with(SightingEnd::GuardOff, 200)));
        assert_eq!(flagged.event, cleared(SightingEnd::GuardOff, 200));
        let over = ended_at(SightingEnd::ExitedItself, 150);
        let kept = over.clone().switch_off(at(200));
        assert_eq!(
            kept,
            Step {
                next: Some(over),
                event: None
            }
        );

        let through_step = Sighting::step(
            Some(flagged_at(100, 115)),
            &subject(),
            stray(),
            at(200),
            &off,
        );
        assert_eq!(through_step, flagged_at(100, 115).switch_off(at(200)));
        let nothing = Sighting::step(None, &subject(), stray(), at(200), &off);
        assert_eq!(
            nothing,
            Step {
                next: None,
                event: None
            }
        );
    }

    #[test]
    fn a_sighting_tells_what_it_follows_and_whether_it_is_live() {
        let sighting = flagged_at(100, 115);
        assert_eq!(sighting.process(), pid(50, 10));
        assert_eq!(sighting.recipe(), &recipe_name("cargo"));
        assert_eq!(sighting.command().program, "cargo");
        assert_eq!(sighting.command().args, ["build"]);
        assert_eq!(sighting.subject(), &subject());
        assert_eq!(sighting.began_at(), at(100));
        assert_eq!(sighting.state(), SightingState::Flagged { at: at(115) });
        assert!(sighting.is_live());
        assert!(suspected_at(1).is_live());
        assert!(!ended_at(SightingEnd::GuardOff, 1).is_live());
    }

    #[test]
    fn a_mode_is_written_as_its_name_and_no_other_text_is_a_mode() {
        for mode in [GuardMode::Off, GuardMode::Shadow] {
            assert_eq!(GuardMode::from_name(mode.name()), Some(mode));
        }
        assert_eq!(GuardMode::Off.name(), "off");
        assert_eq!(GuardMode::Shadow.name(), "shadow");
        assert_eq!(GuardMode::from_name("enforce"), None);
        assert_eq!(GuardMode::from_name("Shadow"), None);
    }

    #[test]
    fn a_suspected_sighting_began_when_it_was_first_suspected() {
        let sighting =
            Sighting::from_parts(subject(), at(7), SightingState::Suspected { since: at(9) });
        assert_eq!(sighting.began_at(), at(9));
    }
}
