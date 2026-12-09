//! What `run` and `acquire` say on stderr while they wait, when `run` runs
//! inside the slot of another, and what `wait` says while it follows jobs.
//!
//! ```text
//!   WaitNote ──note_text──> one sentence ──"lanectl: " + sentence──> stderr, one line
//!
//!   Voice::Began / NewReason / NewHolders   waiting for a slot: <reason>; <n> ahead
//!   Voice::Still { waited }                 still waiting (1m): <reason>; <n> ahead
//!   Voice::Granted { waited }               got a slot after 1m
//!   Nested { lease, holder }                running inside the slot of lease <id> (held by <name>); no new slot is taken
//!   NestingUnknown(why)                     could not tell whether this run is inside a slot (<why>); it waits for a slot of its own
//!   Watching { live }                       waiting for 2 jobs to end                      (`wait`, at its start)
//!   StillWatching { live, waited }          still waiting for 1 job to end (1m)            (`wait`, at each reminder)
//! ```
//!
//! # Invariants
//!
//! - The reason of a position is [`wait_reason_text`], the words `status` and
//!   the refusals use; no second sentence for a reason is made here.
//! - This module only turns a note into words. Whether to speak, when, and how
//!   long the wait has lasted were decided by the domain
//!   ([`Narration`](lanectl::domain::queue::Narration)) and arrive in the note.
//! - Every line starts with `lanectl: `, as the lines of [`super::explain`] do.
//! - A failure to write to stderr is ignored: a closed stderr must not end a
//!   wait or a command.

use std::io::Write;

use lanectl::app::ports::{WaitNote, WaitNotices};
use lanectl::domain::guard::NestingUnknown;
use lanectl::domain::queue::{LinePosition, Voice};
use lanectl::domain::time::Span;

use super::text::{jobs_text, wait_reason_text};

/// Writes the notes of a call to stderr.
#[derive(Debug, Clone, Copy, Default)]
pub struct StderrNotices;

impl WaitNotices for StderrNotices {
    fn say(&self, note: &WaitNote) {
        say_text(&note_text(note));
    }
}

/// Writes the sentence of a note on stderr, as one line that starts with
/// `lanectl: `.
pub fn say_text(text: &str) {
    let line = format!("lanectl: {text}\n");
    // Nothing to do when stderr is gone.
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

/// The sentence of a note, without the `lanectl: ` that starts the line.
pub fn note_text(note: &WaitNote) -> String {
    match note {
        WaitNote::Voice(voice) => voice_text(voice),
        WaitNote::Nested { lease, holder } => format!(
            "running inside the slot of lease {lease} (held by {holder}); no new slot is taken"
        ),
        WaitNote::NestingUnknown(why) => format!(
            "could not tell whether this run is inside a slot ({}); it waits for a slot of its own",
            nesting_unknown_text(*why)
        ),
        WaitNote::Watching { live } => format!("waiting for {} to end", jobs_text(*live)),
        WaitNote::StillWatching { live, waited } => format!(
            "still waiting for {} to end ({})",
            jobs_text(*live),
            span_text(*waited)
        ),
    }
}

/// Where a job stands in the line, in words: the reason and how many are ahead.
pub fn position_text(position: &LinePosition) -> String {
    format!(
        "{}; {} ahead",
        wait_reason_text(&position.reason),
        position.ahead
    )
}

fn voice_text(voice: &Voice) -> String {
    match voice {
        Voice::Began(position) => format!("waiting for a slot: {}", position_text(position)),
        Voice::NewReason(position) | Voice::NewHolders(position) => {
            format!("now waiting for a slot: {}", position_text(position))
        }
        Voice::Still { position, waited } => format!(
            "still waiting ({}): {}",
            span_text(*waited),
            position_text(position)
        ),
        Voice::Granted { waited } => format!("got a slot after {}", span_text(*waited)),
        Voice::Quiet => String::new(),
    }
}

fn nesting_unknown_text(why: NestingUnknown) -> &'static str {
    match why {
        NestingUnknown::ListUnreadable => "the list of processes could not be read",
        NestingUnknown::SelfUnreadable => "this process could not be read",
        NestingUnknown::SelfNotListed => "this process is not in the list of processes",
    }
}

/// A length of time as a person says it: `45s`, `1m`, `1m30s`, `2h`, `2h5m`.
/// Whole seconds; the rest is cut off.
pub fn span_text(span: Span) -> String {
    let secs = span.as_secs();
    let (hours, minutes, seconds) = (secs / 3600, secs % 3600 / 60, secs % 60);
    let mut text = String::new();
    if hours > 0 {
        text.push_str(&format!("{hours}h"));
        if minutes > 0 {
            text.push_str(&format!("{minutes}m"));
        }
        return text;
    }
    if minutes > 0 {
        text.push_str(&format!("{minutes}m"));
    }
    if seconds > 0 || minutes == 0 {
        text.push_str(&format!("{seconds}s"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanectl::domain::ids::{LeaseId, OwnerName};
    use lanectl::domain::queue::WaitReason;
    use uuid::Uuid;

    fn held_by(names: &[&str], ahead: usize) -> LinePosition {
        LinePosition::new(
            ahead,
            WaitReason::NoFreeSlot {
                holders: names.iter().map(|n| OwnerName::new(*n).unwrap()).collect(),
            },
        )
    }

    #[test]
    fn the_beginning_names_the_reason_in_the_words_of_status_and_the_number_ahead() {
        let note = WaitNote::Voice(Voice::Began(held_by(&["agent-a"], 2)));
        assert_eq!(
            note_text(&note),
            "waiting for a slot: every slot is held (by agent-a); 2 ahead"
        );
    }

    #[test]
    fn a_change_says_now_and_a_long_wait_says_how_long() {
        let changed = WaitNote::Voice(Voice::NewReason(LinePosition::new(
            1,
            WaitReason::BehindOthers,
        )));
        assert_eq!(
            note_text(&changed),
            "now waiting for a slot: free slots are taken by the jobs ahead; 1 ahead"
        );
        let still = WaitNote::Voice(Voice::Still {
            position: held_by(&["agent-b"], 1),
            waited: Span::from_secs(60),
        });
        assert_eq!(
            note_text(&still),
            "still waiting (1m): every slot is held (by agent-b); 1 ahead"
        );
    }

    #[test]
    fn a_slot_that_came_says_how_long_the_wait_lasted() {
        let note = WaitNote::Voice(Voice::Granted {
            waited: Span::from_secs(95),
        });
        assert_eq!(note_text(&note), "got a slot after 1m35s");
    }

    #[test]
    fn a_wait_for_jobs_says_how_many_it_follows_and_how_long_it_has_lasted() {
        assert_eq!(
            note_text(&WaitNote::Watching { live: 1 }),
            "waiting for 1 job to end"
        );
        assert_eq!(
            note_text(&WaitNote::Watching { live: 2 }),
            "waiting for 2 jobs to end"
        );
        let still = WaitNote::StillWatching {
            live: 2,
            waited: Span::from_secs(120),
        };
        assert_eq!(note_text(&still), "still waiting for 2 jobs to end (2m)");
    }

    #[test]
    fn running_inside_a_slot_names_the_lease_and_the_holder() {
        let lease = LeaseId::new(Uuid::from_u128(7));
        let note = WaitNote::Nested {
            lease,
            holder: OwnerName::new("agent-a").unwrap(),
        };
        assert_eq!(
            note_text(&note),
            format!(
                "running inside the slot of lease {lease} (held by agent-a); no new slot is taken"
            )
        );
    }

    #[test]
    fn what_could_not_be_read_says_what() {
        for (why, words) in [
            (NestingUnknown::ListUnreadable, "the list of processes"),
            (NestingUnknown::SelfUnreadable, "this process could not"),
            (NestingUnknown::SelfNotListed, "not in the list"),
        ] {
            let text = note_text(&WaitNote::NestingUnknown(why));
            assert!(text.contains(words), "{text}");
            assert!(text.contains("a slot of its own"), "{text}");
        }
    }

    #[test]
    fn a_length_is_said_in_hours_minutes_and_seconds() {
        let text = |secs| span_text(Span::from_secs(secs));
        assert_eq!(text(0), "0s");
        assert_eq!(text(45), "45s");
        assert_eq!(text(60), "1m");
        assert_eq!(text(90), "1m30s");
        assert_eq!(text(7200), "2h");
        assert_eq!(text(7500), "2h5m");
    }
}
