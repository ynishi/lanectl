//! The last line of a command that names an owner: how many notes that owner has
//! not read.
//!
//! ```text
//!   argv (the Option of --owner) ──OwnerChoice::of──> Named(owner) | Default
//!   dispatch: the command ran ──Trailer::of(app, choice)──> read: unread(owner) ──> Trailer
//!             (a client of the daemon: Trailer::asked(daemon, choice) ──> POST /unread)
//!       Default ──────────────────────────────────────────> Nothing   (nothing is asked)
//!       Named, none unread ──────────────────────────────> Nothing
//!       Named, count unread ─────────────────────────────> Unread { owner, count }
//!       Named, the count could not be read ──────────────> Nothing, and a warning in the log
//!   main: result written to stdout and stderr ──> Trailer::line ──> one line on stderr
//! ```
//!
//! ```text
//!   lanectl: 2 unread notes for agent-a; read them with: lanectl inbox --owner agent-a
//! ```
//!
//! # Invariants
//!
//! - Whether the owner was named is read from the argument alone: the `Option`
//!   of the command's `--owner`. The form of a name is not looked at, so an
//!   owner that named itself `run-4242` is told as any other, and a run that
//!   named nobody is not.
//! - A [`Trailer`] is a value of its own, made before the store is closed and
//!   written after the result is. It is never given to [`exit_code`] or to a
//!   DTO, so it cannot change an exit code or the JSON: the type that those take
//!   does not have it.
//! - Nothing is marked read: only `lanectl inbox` does that.
//! - A count that could not be read is not "none unread": it is
//!   [`Trailer::Nothing`] and a warning in the log, which says which of the two
//!   it was.
//!
//! [`exit_code`]: super::exit::exit_code

use lanectl::app::App;
use lanectl::app::ports::{Clock, Store};
use lanectl::domain::ids::OwnerQuery;

use super::client::{self, Daemon};

/// Whether a command named its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerChoice {
    /// The command was given an owner, by this name.
    Named(OwnerQuery),
    /// It was not: it has none, or its owner is the name lanectl gave it.
    Default,
}

impl OwnerChoice {
    /// The choice an `--owner` argument made: `Some` when it was written.
    pub fn of(argument: Option<OwnerQuery>) -> Self {
        match argument {
            Some(owner) => Self::Named(owner),
            None => Self::Default,
        }
    }
}

/// What is said after the result of a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trailer {
    /// Nothing.
    Nothing,
    /// An owner has notes it did not read.
    Unread {
        /// Whose inbox.
        owner: OwnerQuery,
        /// How many notes, at least one.
        count: u64,
    },
}

impl Trailer {
    /// The trailer of a command whose owner choice was `choice`, with the count
    /// read from the store. Call it before the store is closed.
    pub async fn of<S, C, I, P, R, G, W, H, L, K, T>(
        app: &App<S, C, I, P, R, G, W, H, L, K, T>,
        choice: OwnerChoice,
    ) -> Self
    where
        S: Store,
        C: Clock,
    {
        let OwnerChoice::Named(owner) = choice else {
            return Self::Nothing;
        };
        let counted = app.unread(&owner).await;
        Self::from_count(owner, counted)
    }

    /// The trailer of a command that is a client of the daemon: the count is
    /// asked of `daemon`, which holds the store.
    pub(super) async fn asked(daemon: &Daemon, choice: OwnerChoice) -> Self {
        let OwnerChoice::Named(owner) = choice else {
            return Self::Nothing;
        };
        let counted = client::unread(daemon, &owner).await;
        Self::from_count(owner, counted)
    }

    /// What the count of `owner`'s unread notes comes to: nothing for none, the
    /// line for some, and, for a count that could not be read, nothing and a
    /// warning in the log (which is how "none unread" and "not counted" are told
    /// apart).
    fn from_count<E: std::fmt::Debug>(owner: OwnerQuery, counted: Result<u64, E>) -> Self {
        match counted {
            Ok(0) => Self::Nothing,
            Ok(count) => Self::Unread { owner, count },
            Err(error) => {
                tracing::warn!(
                    ?error,
                    %owner,
                    "the unread notes of the owner could not be counted; none is said"
                );
                Self::Nothing
            }
        }
    }

    /// The line to write, without its newline.
    pub fn line(&self) -> Option<String> {
        match self {
            Self::Nothing => None,
            Self::Unread { owner, count } => {
                let notes = if *count == 1 { "note" } else { "notes" };
                Some(format!(
                    "lanectl: {count} unread {notes} for {owner}; read them with: lanectl inbox --owner {owner}"
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(name: &str) -> OwnerQuery {
        OwnerQuery::new(name).unwrap()
    }

    #[test]
    fn an_owner_that_was_written_is_named_whatever_its_form() {
        assert_eq!(
            OwnerChoice::of(Some(owner("agent-a"))),
            OwnerChoice::Named(owner("agent-a"))
        );
        assert_eq!(
            OwnerChoice::of(Some(owner("run-4242"))),
            OwnerChoice::Named(owner("run-4242"))
        );
    }

    #[test]
    fn an_owner_that_was_not_written_is_the_default() {
        assert_eq!(OwnerChoice::of(None), OwnerChoice::Default);
    }

    #[test]
    fn a_count_of_none_or_one_that_could_not_be_read_is_no_trailer() {
        let none = Trailer::from_count(owner("agent-a"), Ok::<u64, String>(0));
        assert_eq!(none, Trailer::Nothing);
        let unread = Trailer::from_count(owner("agent-a"), Err("the store failed"));
        assert_eq!(unread, Trailer::Nothing);
        let some = Trailer::from_count(owner("agent-a"), Ok::<u64, String>(3));
        assert_eq!(
            some,
            Trailer::Unread {
                owner: owner("agent-a"),
                count: 3
            }
        );
    }

    #[test]
    fn nothing_says_nothing() {
        assert_eq!(Trailer::Nothing.line(), None);
    }

    #[test]
    fn unread_notes_say_how_many_and_how_to_read_them() {
        let trailer = Trailer::Unread {
            owner: owner("agent-a"),
            count: 2,
        };
        assert_eq!(
            trailer.line().unwrap(),
            "lanectl: 2 unread notes for agent-a; read them with: lanectl inbox --owner agent-a"
        );
    }

    #[test]
    fn one_unread_note_is_said_in_the_singular() {
        let trailer = Trailer::Unread {
            owner: owner("agent-a"),
            count: 1,
        };
        assert!(
            trailer
                .line()
                .unwrap()
                .starts_with("lanectl: 1 unread note for agent-a;")
        );
    }
}
