//! When a workspace was last used, from the jobs lanectl ran in it and from
//! when its build output was last written (rule R-U2).
//!
//! A workspace lanectl ran a job in has a time of its last job. A work tree
//! that only lies under a root the user named has none, and a person may build
//! in any workspace without lanectl: the time the output was last written is
//! a second clue, if it can be trusted.
//!
//! ```text
//!   job records ───────────────────────────────> Activity.job     Option<Timestamp>
//!   Cleaner::places ──> Places
//!        OutputClock::for_recipes(&Places) ──> ClockRead
//!             Ask         ──> OutputClockReader::written ──> OutputSeen
//!             NotAsked    ──────────────────────────────> OutputSeen::NotAsked
//!             Unreadable  ──────────────────────────────> OutputSeen::Unreadable
//!   Activity { job, output }
//!        Activity::last() ──> LastUse   (only `plan` calls it)
//!
//!      output \ job        a job at j                   no job
//!      Unreadable          Unknown                      Unknown
//!      NotAsked            At(j)                        NotTracked
//!      NoOutput            At(j)                        Nothing
//!      Written(t)          At(max(j, t))                At(t)
//! ```
//!
//! # Invariants
//!
//! - [`Activity::last`] is the one place that puts the two clues into a last
//!   use, and only [`plan`](super::plan) calls it and matches on the result.
//! - A time that could not be read is never taken for no time: an output that
//!   was asked for and could not be read ([`OutputSeen::Unreadable`]) makes
//!   the last use [`LastUse::Unknown`] whether or not a job is known, because
//!   the unread clue may be the newer.
//! - Not knowing is not the same as nothing to do. A workspace with no job
//!   whose time was not asked for ([`OutputSeen::NotAsked`]) is
//!   [`LastUse::NotTracked`]: there is no clue to say it was not used. Only a
//!   workspace with no job whose recipes were all trusted and that has no
//!   output at all is [`LastUse::Nothing`]: there is nothing to clean.
//! - [`OutputClock::for_recipes`] decides whether the time is asked for, from
//!   the places found, and is the only place that does. The time of what a
//!   build wrote shows that a build ran only for a build system measured to
//!   write where it is read; the rest are [`OutputClock::Untrusted`] (the
//!   default), and one of them anywhere in a workspace means the time of the
//!   workspace's output is not asked for. Places that could not be read are
//!   not known to hold none, so the answer is [`ClockRead::Unreadable`].
//! - The time is read twice for a workspace that is held, before the hold and
//!   after it, like the job time: what ran in between is seen.

use thiserror::Error;

use super::Places;
use crate::domain::time::Timestamp;

/// Why a text is not an output clock.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{text:?} is not an output clock; they are {names}")]
pub struct UnknownOutputClock {
    /// What was written.
    pub text: String,
    /// The names there are, as a list.
    pub names: String,
}

/// Whether the time at which a recipe's output was last written is taken to
/// show that a build ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OutputClock {
    /// It is: a build changes the time of the output, as measured.
    Trusted,
    /// It is not known to be, so it is not read.
    #[default]
    Untrusted,
}

impl OutputClock {
    /// Every output clock.
    pub const ALL: [Self; 2] = [Self::Trusted, Self::Untrusted];

    /// The name as written in the settings.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Untrusted => "untrusted",
        }
    }

    /// The clock a name gives.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|clock| clock.name() == name)
    }

    /// The names, as a list, for a message.
    pub fn names_text() -> String {
        Self::ALL
            .into_iter()
            .map(|clock| format!("\"{}\"", clock.name()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The clock a name in the settings gives.
    ///
    /// # Errors
    ///
    /// [`UnknownOutputClock`] when the name is not one of [`Self::ALL`].
    pub fn parse(name: &str) -> Result<Self, UnknownOutputClock> {
        Self::from_name(name).ok_or_else(|| UnknownOutputClock {
            text: name.to_owned(),
            names: Self::names_text(),
        })
    }

    /// Whether the time of the output of the recipes found in `places` is to be
    /// read. This is the one place that decides it (rule R-U2).
    pub fn for_recipes(places: &Places) -> ClockRead {
        if !places.unreadable.is_empty() {
            return ClockRead::Unreadable;
        }
        // A recipe cleaned by a tool has no clock: lanectl cannot read the
        // time of what a program removes, so it counts as one that is not
        // trusted.
        let untrusted = places
            .found
            .iter()
            .any(|found| found.recipe.means.clock() != Some(Self::Trusted));
        if untrusted {
            ClockRead::NotAsked
        } else {
            ClockRead::Ask
        }
    }
}

/// What [`OutputClock::for_recipes`] says to do about the time of the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockRead {
    /// Every recipe found is trusted: read it.
    Ask,
    /// A recipe found is not trusted: do not read it.
    NotAsked,
    /// The places could not be read: the recipes are not known, and the time
    /// of the output is [`OutputSeen::Unreadable`].
    Unreadable,
}

/// What is known of when the output of a workspace was last written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputSeen {
    /// The newest time of what was read, among all the output directories.
    Written(Timestamp),
    /// It was read, and there is no output directory.
    NoOutput,
    /// It was to be read, and it could not be.
    Unreadable,
    /// It was not asked for ([`ClockRead::NotAsked`]).
    NotAsked,
}

/// The clues to when a workspace was last used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activity {
    /// The newest time of any job recorded in the workspace, if any.
    pub job: Option<Timestamp>,
    /// What is known of when its output was last written.
    pub output: OutputSeen,
}

/// What the clues add up to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastUse {
    /// It was last used at this time.
    At(Timestamp),
    /// A clue could not be read, so when it was last used is not known.
    Unknown,
    /// There is no clue: no job is known and the time of the output was not
    /// asked for.
    NotTracked,
    /// There is nothing to clean: no job is known and no output stands.
    Nothing,
}

impl Activity {
    /// When the workspace was last used. This is the one place that decides it,
    /// and only [`plan`](super::plan) calls it.
    pub fn last(&self) -> LastUse {
        match (self.output, self.job) {
            (OutputSeen::Unreadable, _) => LastUse::Unknown,
            (OutputSeen::Written(written), Some(job)) => LastUse::At(written.max(job)),
            (OutputSeen::Written(written), None) => LastUse::At(written),
            (OutputSeen::NotAsked | OutputSeen::NoOutput, Some(job)) => LastUse::At(job),
            (OutputSeen::NotAsked, None) => LastUse::NotTracked,
            (OutputSeen::NoOutput, None) => LastUse::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        ArtifactRule, CleanMeans, CleanTool, FoundPlace, PlaceDir, PlaceRecipe, ToolProgram,
        ToolScope,
    };
    use super::*;
    use crate::domain::testkit::{at, recipe_name};

    fn found(name: &str, clock: OutputClock) -> FoundPlace {
        FoundPlace {
            dir: PlaceDir::root(),
            recipe: PlaceRecipe::new(
                recipe_name(name),
                vec![format!("{name}.marker")],
                CleanMeans::dirs(
                    vec![ArtifactRule::new("out", vec![format!("{name}.marker")], false).unwrap()],
                    clock,
                ),
            ),
        }
    }

    fn found_by_tool(name: &str) -> FoundPlace {
        let tool = CleanTool::new(
            ToolProgram::new("/opt/tools/bin/cleaner").unwrap(),
            vec!["{workspace}".to_owned()],
            ToolScope::Workspace,
        )
        .unwrap();
        FoundPlace {
            dir: PlaceDir::root(),
            recipe: PlaceRecipe::new(
                recipe_name(name),
                vec![format!("{name}.marker")],
                CleanMeans::Tool(tool),
            ),
        }
    }

    #[test]
    fn a_recipe_cleaned_by_a_tool_has_no_clock_so_the_time_is_not_asked_for() {
        let only_a_tool = Places {
            found: vec![found_by_tool("node")],
            unreadable: Vec::new(),
        };
        assert_eq!(OutputClock::for_recipes(&only_a_tool), ClockRead::NotAsked);
        let with_a_trusted_one = Places {
            found: vec![found("cargo", OutputClock::Trusted), found_by_tool("node")],
            unreadable: Vec::new(),
        };
        assert_eq!(
            OutputClock::for_recipes(&with_a_trusted_one),
            ClockRead::NotAsked
        );
    }

    fn activity(job: Option<i64>, output: OutputSeen) -> Activity {
        Activity {
            job: job.map(at),
            output,
        }
    }

    #[test]
    fn the_clock_has_names_and_untrusted_is_the_default() {
        assert_eq!(OutputClock::default(), OutputClock::Untrusted);
        for clock in OutputClock::ALL {
            assert_eq!(OutputClock::from_name(clock.name()), Some(clock));
            assert_eq!(OutputClock::parse(clock.name()), Ok(clock));
        }
        assert_eq!(OutputClock::from_name("sometimes"), None);
        let refused = OutputClock::parse("sometimes").unwrap_err();
        assert_eq!(refused.names, "\"trusted\", \"untrusted\"");
        assert!(refused.to_string().contains("\"sometimes\""));
    }

    #[test]
    fn the_time_is_asked_for_only_when_every_recipe_found_is_trusted() {
        let none = Places::default();
        assert_eq!(OutputClock::for_recipes(&none), ClockRead::Ask);
        let trusted = Places {
            found: vec![
                found("a", OutputClock::Trusted),
                found("b", OutputClock::Trusted),
            ],
            unreadable: Vec::new(),
        };
        assert_eq!(OutputClock::for_recipes(&trusted), ClockRead::Ask);
        let mixed = Places {
            found: vec![
                found("a", OutputClock::Trusted),
                found("b", OutputClock::Untrusted),
            ],
            unreadable: Vec::new(),
        };
        assert_eq!(OutputClock::for_recipes(&mixed), ClockRead::NotAsked);
    }

    #[test]
    fn places_that_could_not_be_read_make_the_time_unreadable_before_any_recipe_is_weighed() {
        let some = |clock| Places {
            found: vec![found("a", clock)],
            unreadable: vec![PlaceDir::new("secret").unwrap()],
        };
        assert_eq!(
            OutputClock::for_recipes(&some(OutputClock::Trusted)),
            ClockRead::Unreadable
        );
        assert_eq!(
            OutputClock::for_recipes(&some(OutputClock::Untrusted)),
            ClockRead::Unreadable
        );
    }

    #[test]
    fn an_output_that_could_not_be_read_makes_the_last_use_unknown_whatever_the_job() {
        for job in [None, Some(100)] {
            assert_eq!(
                activity(job, OutputSeen::Unreadable).last(),
                LastUse::Unknown
            );
        }
    }

    #[test]
    fn without_a_job_the_clues_say_not_tracked_nothing_or_the_time_written() {
        assert_eq!(
            activity(None, OutputSeen::NotAsked).last(),
            LastUse::NotTracked
        );
        assert_eq!(
            activity(None, OutputSeen::NoOutput).last(),
            LastUse::Nothing
        );
        assert_eq!(
            activity(None, OutputSeen::Written(at(7))).last(),
            LastUse::At(at(7))
        );
    }

    #[test]
    fn with_a_job_the_last_use_is_the_newer_of_the_job_and_the_output() {
        assert_eq!(
            activity(Some(100), OutputSeen::NotAsked).last(),
            LastUse::At(at(100))
        );
        assert_eq!(
            activity(Some(100), OutputSeen::NoOutput).last(),
            LastUse::At(at(100))
        );
        assert_eq!(
            activity(Some(100), OutputSeen::Written(at(50))).last(),
            LastUse::At(at(100))
        );
        assert_eq!(
            activity(Some(100), OutputSeen::Written(at(150))).last(),
            LastUse::At(at(150))
        );
    }
}
