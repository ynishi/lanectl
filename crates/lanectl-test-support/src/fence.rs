//! The fence of a test whose command counts the builds of the whole machine.
//!
//! A `clean` with a sweep and a guard that enforces both count every build that
//! runs anywhere on the machine, and the machine a test runs on runs real
//! builds of other sessions. A fenced sandbox turns every process pattern the
//! built-in recipes have off, so the only build lanectl can see is the one the
//! test starts with its own recipe and its own marker.
//!
//! Which recipes and which lists there are is read from `lanectl config show`,
//! never written here: a recipe or a list the built-ins gain is fenced with no
//! change to a test.

use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use serde_json::Value;

use super::Sandbox;

/// One recipe list that holds process patterns, as `config show` prints it.
#[derive(Debug, Clone, PartialEq)]
pub struct PatternList {
    /// The recipe's name; it may contain dots.
    pub recipe: String,
    /// The list's key in the recipe.
    pub key: String,
    /// The patterns.
    pub patterns: Vec<Value>,
}

/// The recipe a test names for itself: the one list that may hold a process
/// pattern in a fenced sandbox, and the marker that pattern must carry.
#[derive(Debug, Clone, Copy)]
pub struct OwnRecipe<'a> {
    /// The recipe's name.
    pub name: &'a str,
    /// The marker no other process on the machine has.
    pub marker: &'a str,
    /// The lines under the recipe's table heading, which `sandbox` writes.
    pub table: &'a str,
}

/// The entries of `config show` of `sandbox`.
fn entries(sandbox: &Sandbox) -> Vec<Value> {
    let ran = sandbox.lanectl(&["config", "show"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    serde_json::from_str(ran.stdout.trim()).unwrap()
}

/// Reads one entry of `config show` as a list of process patterns: key
/// `recipes.<name>.<key>` and a non-empty `Processes` value. Any other entry
/// is `None`.
pub fn pattern_list(entry: &Value) -> Option<PatternList> {
    let rest = entry["key"].as_str()?.strip_prefix("recipes.")?;
    let patterns = entry["value"]["Processes"].as_array()?;
    if patterns.is_empty() {
        return None;
    }
    let (recipe, key) = rest.rsplit_once('.')?;
    Some(PatternList {
        recipe: recipe.to_owned(),
        key: key.to_owned(),
        patterns: patterns.clone(),
    })
}

/// The pattern lists the built-in recipes have, from one `config show` of a
/// sandbox with an empty settings file, run with the lanectl at `program`. Run
/// once per test binary, with the program of the first call. Panics if a list
/// is not directly in a recipe (the recipe has a `class` entry in the same
/// output), as one below a sub-table of a recipe would be: the fence could not
/// empty it.
pub fn builtin_lists(program: &Path) -> &'static [PatternList] {
    static LISTS: OnceLock<Vec<PatternList>> = OnceLock::new();
    LISTS.get_or_init(|| {
        let sandbox = Sandbox::new(program);
        fs::write(sandbox.path().join("config.toml"), "").unwrap();
        let entries = entries(&sandbox);
        let lists: Vec<PatternList> = entries.iter().filter_map(pattern_list).collect();
        for list in &lists {
            let class = format!("recipes.{}.class", list.recipe);
            assert!(
                entries.iter().any(|entry| entry["key"] == class.as_str()),
                "a pattern list below a sub-table of a recipe: the fence cannot empty it: \
                 recipes.{}.{}",
                list.recipe,
                list.key,
            );
        }
        lists
    })
}

/// A sandbox that runs the lanectl at `program`, whose settings are `body`, the
/// table of the test's own recipe (`own`), and the fence: every pattern list of
/// every built-in recipe emptied. `body` must not have a table for `own.name`
/// or for a built-in recipe (`[recipes.<name>]`), but may have one below a
/// built-in's (`[recipes.<name>.clean]`). Checked before it is returned.
pub fn sandbox(program: impl AsRef<Path>, body: &str, own: &OwnRecipe<'_>) -> Sandbox {
    let program = program.as_ref();
    let sandbox = Sandbox::new(program);
    let mut config = String::from(body);
    config.push_str(&format!(
        "\n[recipes.\"{}\"]\n{}\n",
        own.name,
        own.table.trim_end()
    ));
    let mut recipes: Vec<&str> = Vec::new();
    for list in builtin_lists(program) {
        if !recipes.contains(&list.recipe.as_str()) {
            recipes.push(&list.recipe);
        }
    }
    for recipe in recipes {
        config.push_str(&format!("\n[recipes.\"{recipe}\"]\n"));
        for list in builtin_lists(program)
            .iter()
            .filter(|list| list.recipe == recipe)
        {
            config.push_str(&format!("{} = []\n", list.key));
        }
    }
    fs::write(sandbox.path().join("config.toml"), config).unwrap();
    assert_holds(&sandbox, own);
    sandbox
}

/// Panics unless the settings of `sandbox` have exactly one process pattern
/// list, that of `own`, with one pattern that carries the marker.
fn assert_holds(sandbox: &Sandbox, own: &OwnRecipe<'_>) {
    let lists: Vec<PatternList> = entries(sandbox).iter().filter_map(pattern_list).collect();
    for list in &lists {
        assert!(
            list.recipe == own.name
                && list.patterns.len() == 1
                && list.patterns[0].to_string().contains(own.marker),
            "the fence does not hold, and a build of another session could be seen by \
             this test's lanectl: {list:?}"
        );
    }
    assert_eq!(
        lists.len(),
        1,
        "the test's own recipe {} is not in the settings exactly once: {lists:?}",
        own.name
    );
}
