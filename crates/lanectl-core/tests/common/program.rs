//! The program files, answered from memory: what an executable looks like is
//! set by the test, and the program that runs is one fixed path.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use lanectl_core::app::ports::{ProgramError, ProgramFiles};
use lanectl_core::domain::watch::{Mark, ProgramSeen};

/// The path of the program that runs.
pub const HERE: &str = "/abs/path/bin/lanectl";

/// The mark of the program that runs, unless a test says another.
pub const HERE_MARK: &str = "100:1";

/// What the files of the programs look like, as a test says.
#[derive(Debug, Clone)]
pub struct ScriptedPrograms(Arc<Mutex<HashMap<String, Mark>>>);

impl Default for ScriptedPrograms {
    fn default() -> Self {
        let marks = HashMap::from([(HERE.to_owned(), Mark::Read(HERE_MARK.to_owned()))]);
        Self(Arc::new(Mutex::new(marks)))
    }
}

impl ScriptedPrograms {
    /// The file at `shown` looks like `mark` from now on.
    pub fn set(&self, shown: &str, mark: Mark) {
        self.0.lock().unwrap().insert(shown.to_owned(), mark);
    }
}

impl ProgramFiles for ScriptedPrograms {
    async fn mark(&self, shown: &str) -> Mark {
        self.0
            .lock()
            .unwrap()
            .get(shown)
            .cloned()
            .unwrap_or(Mark::Missing)
    }

    async fn here(&self) -> Result<ProgramSeen, ProgramError> {
        Ok(ProgramSeen {
            shown: HERE.to_owned(),
            mark: self.mark(HERE).await,
        })
    }
}
