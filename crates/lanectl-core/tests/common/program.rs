//! The program files, answered from memory: what an executable looks like is
//! set by the test, and which program asks is one fixed path.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use lanectl_core::app::ports::{ProgramError, ProgramFiles};
use lanectl_core::domain::watch::{Mark, ProgramSeen};

/// The path of the program that asks, unless a test says another.
pub const HERE: &str = "/abs/path/bin/lanectl";

/// The mark of the program that asks, unless a test says another.
pub const HERE_MARK: &str = "100:1";

#[derive(Debug)]
struct State {
    marks: HashMap<String, Mark>,
    here: ProgramSeen,
    here_fails: bool,
}

/// What the files of the programs look like, as a test says.
#[derive(Debug, Clone)]
pub struct ScriptedPrograms(Arc<Mutex<State>>);

impl Default for ScriptedPrograms {
    fn default() -> Self {
        let here = ProgramSeen {
            shown: HERE.to_owned(),
            mark: Mark::Read(HERE_MARK.to_owned()),
        };
        let marks = HashMap::from([(HERE.to_owned(), here.mark.clone())]);
        Self(Arc::new(Mutex::new(State {
            marks,
            here,
            here_fails: false,
        })))
    }
}

impl ScriptedPrograms {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// The file at `shown` looks like `mark` from now on.
    pub fn set(&self, shown: &str, mark: Mark) {
        self.state().marks.insert(shown.to_owned(), mark);
    }

    /// The program that asks cannot be named from now on.
    pub fn cannot_name_the_caller(&self) {
        self.state().here_fails = true;
    }

    /// The program that asks is the one at `shown`, which looks like `mark`.
    pub fn ask_from(&self, shown: &str, mark: Mark) {
        let mut state = self.state();
        state.marks.insert(shown.to_owned(), mark.clone());
        state.here = ProgramSeen {
            shown: shown.to_owned(),
            mark,
        };
    }
}

impl ProgramFiles for ScriptedPrograms {
    async fn mark(&self, shown: &str) -> Mark {
        self.state()
            .marks
            .get(shown)
            .cloned()
            .unwrap_or(Mark::Missing)
    }

    async fn here(&self) -> Result<ProgramSeen, ProgramError> {
        let state = self.state();
        if state.here_fails {
            return Err(ProgramError::Here("planted by the test".into()));
        }
        Ok(state.here.clone())
    }
}
