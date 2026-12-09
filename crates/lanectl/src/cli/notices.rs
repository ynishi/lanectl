//! What `run`, `acquire` and `wait` say on stderr while they wait: each note as
//! one line of JSON.
//!
//! ```text
//!   WaitNote ──note_text──> its JSON ──"lanectl: " + JSON──> stderr, one line
//! ```
//!
//! A failure to write to stderr is ignored: a closed stderr must not end a
//! wait.

use std::io::Write;

use lanectl::app::ports::{WaitNote, WaitNotices};

/// Writes the notes of a call to stderr.
#[derive(Debug, Clone, Copy, Default)]
pub struct StderrNotices;

impl WaitNotices for StderrNotices {
    fn say(&self, note: &WaitNote) {
        say_text(&note_text(note));
    }
}

/// Writes `text` on stderr, as one line that starts with `lanectl: `.
pub fn say_text(text: &str) {
    let line = format!("lanectl: {text}\n");
    // Nothing to do when stderr is gone.
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

/// The JSON of a note.
pub fn note_text(note: &WaitNote) -> String {
    serde_json::to_string(note).unwrap_or_else(|error| format!("{note:?} ({error})"))
}
