//! The notices a call says, kept for a test to read.

use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::{WaitNote, WaitNotices};

/// Keeps every note said to it, in order.
#[derive(Clone, Default)]
pub struct Recorder(Arc<Mutex<Vec<WaitNote>>>);

impl Recorder {
    fn state(&self) -> MutexGuard<'_, Vec<WaitNote>> {
        self.0.lock().unwrap()
    }

    /// What was said so far.
    pub fn notes(&self) -> Vec<WaitNote> {
        self.state().clone()
    }
}

impl WaitNotices for Recorder {
    fn say(&self, note: &WaitNote) {
        self.state().push(note.clone());
    }
}
