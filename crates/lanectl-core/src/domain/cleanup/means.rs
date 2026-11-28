//! How the output of a workspace is taken away: by the directory rules of the
//! recipes found there, or by a tool the user named (rules R-U4, R-U5, R-U8
//! and R-U13 of the cleanup, decision DEC-12).
//!
//! ```text
//!   Recipe ──clean──> CleanMeans
//!                       Dirs { rules, clock }   the directories a recipe names are removed by lanectl
//!                       Tool(CleanTool)         a program the user named removes what it will
//!
//!   settings [[cleanup.targets]] ──> TargetRule { under, tool }
//!   adapter: which rule's `under` holds the workspace (the deepest) ──> TargetMatch
//!
//!   means_for(TargetMatch, &Places) ──> WorkspaceMeans
//!        Override(CleanTool)                a TargetRule applies: that tool and no recipe's means
//!        PerRecipe([(recipe, CleanMeans)])  each recipe found, with its own means
//!        Unknown                            the adapter could not tell: no means at all in this run
//!   WorkspaceMeans::steps(workspace, &Places) ──> [Step]   (none for Unknown)
//!        Step::Dirs { place, rules }        what the directory rules of one place remove
//!        Step::Tool(ToolStep)               one run of one tool, by its scope:
//!             ToolScope::Workspace  once, at the workspace, `{workspace}` is the workspace
//!             ToolScope::Place      once for each place found, `{place}` is the place
//! ```
//!
//! # Invariants
//!
//! - A recipe's means is one of the two, never both: [`CleanMeans`] is a sum.
//!   A tool has no clock: lanectl cannot read the time of what a program
//!   removes, so a recipe cleaned by a tool never makes the time of the output
//!   count as a use ([`OutputClock::for_recipes`](super::OutputClock::for_recipes)).
//! - A [`CleanTool`] names a program and its arguments, and its [`ToolScope`]
//!   says what one run covers. The arguments hold the marker of the scope
//!   (`{workspace}` or `{place}`) and not the marker of the other one: a tool
//!   made for one workspace is never handed a place and the other way round.
//!   [`CleanTool::arguments`] is the one place the markers become directories.
//! - That a program is an absolute path is the entry's to check before it makes
//!   a [`ToolProgram`] (the domain reads no path): a name that would be found
//!   through `PATH`, or a path relative to anything, is refused when the
//!   settings are read, because the daemon and a shell resolve them
//!   differently.
//! - What a tool removes is the tool's. lanectl guarantees what it is given and
//!   when it runs (see [`WorkspaceMeans::steps`] and the use case `clean`): a
//!   workspace or a place that holds no boundary, under the hold of the
//!   workspace. It does not guarantee the tool stays inside it.
//! - A tool takes no slot of a lane. A tool is not a build: it removes what a
//!   build left, and the workspace it works in is already held in the queue, so
//!   a job for it waits (DEC-3) however many slots are free. Making a tool wait
//!   for a slot as well would keep the workspace held, and its jobs waiting,
//!   for as long as the slots are taken, for no gain; that alternative was
//!   refused. A tool that starts a build is not what this is for, and nothing
//!   here names one.
//! - A tool runs for one workspace at a time, one run after the other.
//! - A [`TargetRule`] is the user's, from their own settings file only, never
//!   from a repository. Which one holds a workspace is a question about paths:
//!   the adapter answers it as a [`TargetMatch`], and [`means_for`] decides
//!   from the answer and from the places found after the hold.
//! - "No rule holds it" and "it could not be told" are different answers, and
//!   [`means_for`] is the one place that says what the second one means: the
//!   workspace is cleaned by no means in this run ([`WorkspaceMeans::Unknown`]),
//!   not by the recipes' directory rules, because the tool that was given the
//!   work trees under a directory is the user's decision and the recipes'
//!   rules might remove what it would have been left to. A rule whose
//!   directory does not exist matches nothing and is not "could not tell"; only
//!   a directory that could not be read is.
//!
//! # Errors
//!
//! [`InvalidCleanTool`] names what is wrong with a program or with the
//! arguments of a tool written in the settings.

use core::fmt;

use thiserror::Error;

use super::{ArtifactRule, OutputClock, PlaceDir, Places};
use crate::domain::ids::{InvalidName, RecipeName, WorkspaceKey};
use crate::domain::job::CommandLine;

/// What a run of a tool covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolScope {
    /// The tool runs once for the workspace, and its arguments hold
    /// `{workspace}`.
    Workspace,
    /// The tool runs once for each place a recipe was found at, and its
    /// arguments hold `{place}`.
    Place,
}

impl ToolScope {
    /// Every scope.
    pub const ALL: [Self; 2] = [Self::Workspace, Self::Place];

    /// The name as written in the settings.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Place => "place",
        }
    }

    /// The scope a name gives.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|scope| scope.name() == name)
    }

    /// The names, as a list, for a message.
    pub fn names_text() -> String {
        Self::ALL
            .into_iter()
            .map(|scope| format!("\"{}\"", scope.name()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The marker the arguments of a tool of this scope must hold, and which
    /// [`CleanTool::arguments`] replaces with the directory.
    pub const fn marker(self) -> &'static str {
        match self {
            Self::Workspace => "{workspace}",
            Self::Place => "{place}",
        }
    }

    /// The marker of the other scope, which the arguments must not hold.
    const fn other_marker(self) -> &'static str {
        match self {
            Self::Workspace => Self::Place.marker(),
            Self::Place => Self::Workspace.marker(),
        }
    }
}

/// Why a tool written in the settings was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidCleanTool {
    /// The program was empty or held a NUL.
    #[error("the program is empty or holds a NUL")]
    BadProgram,
    /// The arguments do not hold the marker of the scope.
    #[error("with scope {scope:?} the arguments must hold {marker}, the directory the tool is given", scope = .scope.name(), marker = .scope.marker())]
    MarkerMissing {
        /// The scope that was written.
        scope: ToolScope,
    },
    /// The arguments hold the marker of the other scope.
    #[error(
        "with scope {scope:?} the arguments must not hold {found}, which is for scope {other:?}",
        scope = .scope.name(),
        found = .scope.other_marker(),
        other = .other.name()
    )]
    OtherMarker {
        /// The scope that was written.
        scope: ToolScope,
        /// The scope the marker belongs to.
        other: ToolScope,
    },
}

/// The program of a tool, as the settings write it: the text of an absolute
/// path. The entry made it absolute; the domain reads no path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ToolProgram(String);

impl ToolProgram {
    /// Wraps the path of a program.
    ///
    /// # Errors
    ///
    /// [`InvalidCleanTool::BadProgram`] when it is empty or holds a NUL.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidCleanTool> {
        let raw = raw.into();
        if raw.is_empty() || raw.contains('\0') {
            return Err(InvalidCleanTool::BadProgram);
        }
        Ok(Self(raw))
    }

    /// The path as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ToolProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A program that removes build output instead of lanectl's own rules, with
/// the arguments it is given and what one run of it covers.
///
/// A tool takes no slot of a lane. It is not a job and not a build, and the
/// workspace it works in is already held in the queue, so a job for it waits
/// however many slots are free; making the tool wait for a slot too would keep
/// the workspace held, and its jobs waiting, for as long as the slots are
/// taken. That alternative was refused. A command that starts a build is not a
/// tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanTool {
    program: ToolProgram,
    args: Vec<String>,
    scope: ToolScope,
}

impl CleanTool {
    /// A tool of `scope`.
    ///
    /// # Errors
    ///
    /// [`InvalidCleanTool::MarkerMissing`] when no argument holds the marker of
    /// `scope`, and [`InvalidCleanTool::OtherMarker`] when one holds the marker
    /// of the other scope.
    pub fn new(
        program: ToolProgram,
        args: Vec<String>,
        scope: ToolScope,
    ) -> Result<Self, InvalidCleanTool> {
        let holds = |marker: &str| args.iter().any(|arg| arg.contains(marker));
        if !holds(scope.marker()) {
            return Err(InvalidCleanTool::MarkerMissing { scope });
        }
        if holds(scope.other_marker()) {
            let other = ToolScope::ALL
                .into_iter()
                .find(|candidate| *candidate != scope)
                .unwrap_or(scope);
            return Err(InvalidCleanTool::OtherMarker { scope, other });
        }
        Ok(Self {
            program,
            args,
            scope,
        })
    }

    /// The program.
    pub fn program(&self) -> &ToolProgram {
        &self.program
    }

    /// The arguments as written, with the marker in them.
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// What one run covers.
    pub fn scope(&self) -> ToolScope {
        self.scope
    }

    /// The arguments of the run for `place` of `workspace`, the marker of the
    /// scope replaced by the directory: the workspace itself for
    /// [`ToolScope::Workspace`], the absolute directory of the place for
    /// [`ToolScope::Place`]. This is the one place the markers are replaced.
    pub fn arguments(&self, workspace: &WorkspaceKey, place: &PlaceDir) -> Vec<String> {
        let directory = match self.scope {
            ToolScope::Workspace => workspace.as_str().to_owned(),
            ToolScope::Place if place.is_root() => workspace.as_str().to_owned(),
            ToolScope::Place => format!("{workspace}/{place}"),
        };
        self.args
            .iter()
            .map(|arg| arg.replace(self.scope.marker(), &directory))
            .collect()
    }

    /// The places one run of this tool is made for, among the places a recipe
    /// was found at: the workspace itself once for [`ToolScope::Workspace`],
    /// each of `found` for [`ToolScope::Place`].
    fn places(&self, found: &[PlaceDir]) -> Vec<PlaceDir> {
        match self.scope {
            ToolScope::Workspace => vec![PlaceDir::root()],
            ToolScope::Place => found.to_vec(),
        }
    }
}

/// How a recipe's output is taken away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanMeans {
    /// lanectl removes the directories the rules name, and `clock` says
    /// whether the time they were last written shows a build.
    Dirs {
        /// The output directories.
        rules: Vec<ArtifactRule>,
        /// Whether the time of those directories is trusted.
        clock: OutputClock,
    },
    /// A tool removes it, and its time is not read.
    Tool(CleanTool),
}

impl Default for CleanMeans {
    /// No output directory, and the time of nothing trusted: a recipe that
    /// names no output.
    fn default() -> Self {
        Self::dirs(Vec::new(), OutputClock::default())
    }
}

impl CleanMeans {
    /// The directory rules `rules`, whose time is trusted or not as `clock`
    /// says.
    pub fn dirs(rules: Vec<ArtifactRule>, clock: OutputClock) -> Self {
        Self::Dirs { rules, clock }
    }

    /// The output directories lanectl removes by rule; none for a tool.
    pub fn dir_rules(&self) -> &[ArtifactRule] {
        match self {
            Self::Dirs { rules, .. } => rules,
            Self::Tool(_) => &[],
        }
    }

    /// The clock of the directory rules; none for a tool, which has no
    /// directory lanectl can read the time of.
    pub fn clock(&self) -> Option<OutputClock> {
        match self {
            Self::Dirs { clock, .. } => Some(*clock),
            Self::Tool(_) => None,
        }
    }

    /// The tool, when a tool removes the output.
    pub fn tool(&self) -> Option<&CleanTool> {
        match self {
            Self::Dirs { .. } => None,
            Self::Tool(tool) => Some(tool),
        }
    }
}

/// A directory under which the work trees are cleaned by a tool, as text. It
/// is not empty. That it is absolute is the entry's, and what it leads to is
/// the adapter's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TargetDir(String);

impl TargetDir {
    /// Wraps a directory written the same way every time (no trailing
    /// separator).
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when `raw` is empty.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty {
                kind: "target directory",
            });
        }
        Ok(Self(raw))
    }

    /// The directory as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TargetDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// "The work trees at or below this directory are cleaned by this tool, and
/// not by their recipes' means."
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetRule {
    /// The directory the rule is for.
    pub under: TargetDir,
    /// The tool that cleans the work trees at or below it.
    pub tool: CleanTool,
}

/// What the adapter says of the target rules and one workspace: which rule's
/// directory holds it, the deepest one when several do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetMatch {
    /// No rule's directory holds the workspace.
    None,
    /// This rule's does.
    Rule(TargetRule),
    /// The adapter could not tell: a rule's directory could not be read, or
    /// the look did not finish. What that means is [`means_for`]'s.
    Unknown,
}

/// Who asked for a run of a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolBy {
    /// A target rule.
    Target,
    /// The recipe whose means is the tool.
    Recipe(RecipeName),
}

/// One run of a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStep {
    /// Who asked for it.
    pub by: ToolBy,
    /// The place it is for (the workspace itself for a tool of
    /// [`ToolScope::Workspace`]): where it runs and what a boundary is asked
    /// of.
    pub place: PlaceDir,
    /// The program.
    pub program: ToolProgram,
    /// Its final arguments: the marker of the scope is the directory.
    pub args: Vec<String>,
}

impl ToolStep {
    /// The program with its final arguments, as a command to start.
    pub fn command(&self) -> CommandLine {
        CommandLine::new(self.program.as_str().to_owned(), self.args.clone())
    }
}

/// One piece of the work of a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// The directories the rules of the recipes found at one place name.
    Dirs {
        /// The place.
        place: PlaceDir,
        /// Each rule with its recipe, in the order found.
        rules: Vec<(RecipeName, ArtifactRule)>,
    },
    /// One run of one tool.
    Tool(ToolStep),
}

/// How one workspace is cleaned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceMeans {
    /// A target rule applies: its tool does the removing, and the means of the
    /// recipes found does not.
    Override(CleanTool),
    /// Each recipe found, with its own means.
    PerRecipe(Vec<(RecipeName, CleanMeans)>),
    /// It could not be told whether a target rule holds the workspace, so it is
    /// cleaned by no means in this run: no tool and no directory rule. The use
    /// case reports and records that it was left alone
    /// ([`Kept::MeansUnknown`](super::Kept::MeansUnknown)).
    Unknown,
}

/// How the workspace is cleaned (rule R-U4): the tool of the target rule that
/// holds it, if any, and else the means of each recipe found in `places`; and
/// by none when the adapter could not tell whether a rule holds it (the one
/// place that says so). The places are the ones searched after the hold was
/// taken.
pub fn means_for(target: TargetMatch, places: &Places) -> WorkspaceMeans {
    match target {
        TargetMatch::Rule(rule) => WorkspaceMeans::Override(rule.tool),
        TargetMatch::Unknown => WorkspaceMeans::Unknown,
        TargetMatch::None => {
            let mut recipes: Vec<(RecipeName, CleanMeans)> = Vec::new();
            for found in &places.found {
                if !recipes.iter().any(|(name, _)| *name == found.recipe.name) {
                    recipes.push((found.recipe.name.clone(), found.recipe.means.clone()));
                }
            }
            WorkspaceMeans::PerRecipe(recipes)
        }
    }
}

impl WorkspaceMeans {
    /// The work, in order: first the directories the rules name, place by place
    /// in the order found, then the runs of the tools, each with its final
    /// arguments. Nothing here asks whether a boundary is in a place: that is
    /// [`Boundaries::allows`](super::Boundaries::allows)'s, asked by the use
    /// case for each tool step before it starts. None for
    /// [`WorkspaceMeans::Unknown`]: no means, no work.
    pub fn steps(&self, workspace: &WorkspaceKey, places: &Places) -> Vec<Step> {
        match self {
            Self::Unknown => Vec::new(),
            Self::Override(tool) => tool_steps(ToolBy::Target, tool, workspace, &places.dirs()),
            Self::PerRecipe(recipes) => {
                let mut steps: Vec<Step> = Vec::new();
                for place in places.dirs() {
                    let rules: Vec<(RecipeName, ArtifactRule)> = recipes
                        .iter()
                        .filter(|(name, _)| places.has(&place, name))
                        .flat_map(|(name, means)| {
                            means
                                .dir_rules()
                                .iter()
                                .map(|rule| (name.clone(), rule.clone()))
                        })
                        .collect();
                    if !rules.is_empty() {
                        steps.push(Step::Dirs { place, rules });
                    }
                }
                for (name, means) in recipes {
                    if let CleanMeans::Tool(tool) = means {
                        let found = places.places_of(name);
                        steps.extend(tool_steps(
                            ToolBy::Recipe(name.clone()),
                            tool,
                            workspace,
                            &found,
                        ));
                    }
                }
                steps
            }
        }
    }
}

/// The runs of `tool` for the workspace, over the places `found`.
fn tool_steps(
    by: ToolBy,
    tool: &CleanTool,
    workspace: &WorkspaceKey,
    found: &[PlaceDir],
) -> Vec<Step> {
    tool.places(found)
        .into_iter()
        .map(|place| {
            Step::Tool(ToolStep {
                by: by.clone(),
                program: tool.program().clone(),
                args: tool.arguments(workspace, &place),
                place,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::{FoundPlace, PlaceRecipe};
    use super::*;
    use crate::domain::testkit::recipe_name;

    fn program(raw: &str) -> ToolProgram {
        ToolProgram::new(raw).unwrap()
    }

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_owned()).collect()
    }

    fn tool(scope: ToolScope, args: &[&str]) -> CleanTool {
        CleanTool::new(program("/opt/tools/bin/cleaner"), words(args), scope).unwrap()
    }

    fn workspace(raw: &str) -> WorkspaceKey {
        WorkspaceKey::new(raw).unwrap()
    }

    fn at(raw: &str) -> PlaceDir {
        PlaceDir::new(raw).unwrap()
    }

    fn rule(dir: &str) -> ArtifactRule {
        ArtifactRule::new(dir, words(&["x.marker"]), false).unwrap()
    }

    fn found(dir: &str, name: &str, means: CleanMeans) -> FoundPlace {
        FoundPlace {
            dir: at(dir),
            recipe: PlaceRecipe::new(recipe_name(name), words(&["x.marker"]), means),
        }
    }

    fn dirs(names: &[&str]) -> CleanMeans {
        CleanMeans::dirs(
            names.iter().map(|dir| rule(dir)).collect(),
            OutputClock::Trusted,
        )
    }

    #[test]
    fn a_scope_has_a_name_and_the_marker_of_its_own() {
        for scope in ToolScope::ALL {
            assert_eq!(ToolScope::from_name(scope.name()), Some(scope));
        }
        assert_eq!(ToolScope::from_name("both"), None);
        assert_eq!(ToolScope::Workspace.marker(), "{workspace}");
        assert_eq!(ToolScope::Place.marker(), "{place}");
        assert_eq!(ToolScope::names_text(), "\"workspace\", \"place\"");
    }

    #[test]
    fn a_program_is_not_empty_and_holds_no_nul() {
        assert!(ToolProgram::new("/opt/tools/bin/cleaner").is_ok());
        assert_eq!(ToolProgram::new(""), Err(InvalidCleanTool::BadProgram));
        assert_eq!(ToolProgram::new("/a\0b"), Err(InvalidCleanTool::BadProgram));
    }

    #[test]
    fn the_arguments_must_hold_the_marker_of_the_scope_and_not_the_other() {
        let make = |scope, args: &[&str]| {
            CleanTool::new(program("/opt/tools/bin/cleaner"), words(args), scope)
        };
        assert!(make(ToolScope::Workspace, &["--all", "{workspace}"]).is_ok());
        assert!(make(ToolScope::Workspace, &["--dir={workspace}/out"]).is_ok());
        assert!(make(ToolScope::Place, &["{place}"]).is_ok());
        assert_eq!(
            make(ToolScope::Workspace, &["--all"]),
            Err(InvalidCleanTool::MarkerMissing {
                scope: ToolScope::Workspace
            })
        );
        assert_eq!(
            make(ToolScope::Place, &["{workspace}"]),
            Err(InvalidCleanTool::MarkerMissing {
                scope: ToolScope::Place
            })
        );
        assert_eq!(
            make(ToolScope::Workspace, &["{workspace}", "{place}"]),
            Err(InvalidCleanTool::OtherMarker {
                scope: ToolScope::Workspace,
                other: ToolScope::Place
            })
        );
        assert_eq!(
            make(ToolScope::Place, &["{place}", "{workspace}"]),
            Err(InvalidCleanTool::OtherMarker {
                scope: ToolScope::Place,
                other: ToolScope::Workspace
            })
        );
        let said = make(ToolScope::Place, &["x"]).unwrap_err().to_string();
        assert!(said.contains("{place}"), "{said}");
    }

    #[test]
    fn the_marker_becomes_the_workspace_or_the_absolute_directory_of_the_place() {
        let key = workspace("/work/a");
        let for_workspace = tool(ToolScope::Workspace, &["--clean", "{workspace}", "-x"]);
        assert_eq!(
            for_workspace.arguments(&key, &PlaceDir::root()),
            ["--clean", "/work/a", "-x"]
        );
        let for_place = tool(ToolScope::Place, &["--dir={place}/out", "{place}"]);
        assert_eq!(
            for_place.arguments(&key, &at("crates/b")),
            ["--dir=/work/a/crates/b/out", "/work/a/crates/b"]
        );
        assert_eq!(
            for_place.arguments(&key, &PlaceDir::root()),
            ["--dir=/work/a/out", "/work/a"],
            "the place of the workspace itself is the workspace"
        );
        let step = ToolStep {
            by: ToolBy::Target,
            place: at("crates/b"),
            program: for_place.program().clone(),
            args: for_place.arguments(&key, &at("crates/b")),
        };
        let command = step.command();
        assert_eq!(command.program(), "/opt/tools/bin/cleaner");
        assert_eq!(command.args(), step.args);
    }

    #[test]
    fn means_is_directories_with_a_clock_or_a_tool_without_one() {
        let by_dirs = dirs(&["target"]);
        assert_eq!(by_dirs.dir_rules().len(), 1);
        assert_eq!(by_dirs.clock(), Some(OutputClock::Trusted));
        assert!(by_dirs.tool().is_none());
        let by_tool = CleanMeans::Tool(tool(ToolScope::Workspace, &["{workspace}"]));
        assert!(by_tool.dir_rules().is_empty());
        assert_eq!(by_tool.clock(), None);
        assert!(by_tool.tool().is_some());
        assert_eq!(
            CleanMeans::default(),
            CleanMeans::dirs(Vec::new(), OutputClock::Untrusted)
        );
    }

    fn target_rule(under: &str) -> TargetRule {
        TargetRule {
            under: TargetDir::new(under).unwrap(),
            tool: tool(ToolScope::Workspace, &["{workspace}"]),
        }
    }

    #[test]
    fn a_target_rule_gives_its_tool_whatever_the_recipes_found() {
        let places = Places {
            found: vec![found("", "cargo", dirs(&["target"]))],
            unreadable: Vec::new(),
        };
        let rule = target_rule("/work");
        assert_eq!(
            means_for(TargetMatch::Rule(rule.clone()), &places),
            WorkspaceMeans::Override(rule.tool)
        );
        assert_eq!(
            TargetDir::new(""),
            Err(InvalidName::Empty {
                kind: "target directory"
            })
        );
    }

    #[test]
    fn an_answer_that_could_not_be_told_is_no_means_at_all_whatever_the_recipes_found() {
        let by_tool = CleanMeans::Tool(tool(ToolScope::Place, &["{place}"]));
        for places in [
            Places::default(),
            Places {
                found: vec![
                    found("", "cargo", dirs(&["target"])),
                    found("a", "node", by_tool),
                ],
                unreadable: Vec::new(),
            },
        ] {
            let means = means_for(TargetMatch::Unknown, &places);
            assert_eq!(means, WorkspaceMeans::Unknown);
            assert!(
                means.steps(&workspace("/w"), &places).is_empty(),
                "no directory rule and no tool is used for it: the recipes must not clean what a rule may have given to a tool"
            );
        }
        assert_ne!(
            means_for(TargetMatch::Unknown, &Places::default()),
            means_for(TargetMatch::None, &Places::default()),
            "not knowing is not the same as no rule holding it"
        );
    }

    #[test]
    fn without_a_target_rule_each_recipe_found_gives_its_own_means_once() {
        let by_tool = CleanMeans::Tool(tool(ToolScope::Place, &["{place}"]));
        let places = Places {
            found: vec![
                found("", "cargo", dirs(&["target"])),
                found("a", "cargo", dirs(&["target"])),
                found("", "node", by_tool.clone()),
            ],
            unreadable: Vec::new(),
        };
        assert_eq!(
            means_for(TargetMatch::None, &places),
            WorkspaceMeans::PerRecipe(vec![
                (recipe_name("cargo"), dirs(&["target"])),
                (recipe_name("node"), by_tool),
            ])
        );
        assert_eq!(
            means_for(TargetMatch::None, &Places::default()),
            WorkspaceMeans::PerRecipe(Vec::new())
        );
    }

    #[test]
    fn the_steps_of_directory_rules_are_one_for_each_place_with_the_rules_found_there() {
        let places = Places {
            found: vec![
                found("", "cargo", dirs(&["target"])),
                found("a", "cargo", dirs(&["target"])),
                found("a", "gradle", dirs(&["build"])),
            ],
            unreadable: Vec::new(),
        };
        let means = means_for(TargetMatch::None, &places);
        let steps = means.steps(&workspace("/w"), &places);
        let shown: Vec<(String, Vec<String>)> = steps
            .iter()
            .map(|step| match step {
                Step::Dirs { place, rules } => (
                    place.to_string(),
                    rules
                        .iter()
                        .map(|(recipe, rule)| format!("{recipe}:{}", rule.dir()))
                        .collect(),
                ),
                Step::Tool(_) => panic!("no tool was named"),
            })
            .collect();
        assert_eq!(
            shown,
            [
                (".".to_owned(), vec!["cargo:target".to_owned()]),
                (
                    "a".to_owned(),
                    vec!["cargo:target".to_owned(), "gradle:build".to_owned()]
                ),
            ]
        );
    }

    #[test]
    fn a_tool_of_the_workspace_runs_once_and_a_tool_of_places_once_for_each_place_of_its_recipe() {
        let node = |scope: ToolScope| {
            let marker = scope.marker();
            CleanMeans::Tool(tool(scope, &[marker]))
        };
        let places = Places {
            found: vec![
                found("", "cargo", dirs(&["target"])),
                found("", "node", node(ToolScope::Workspace)),
                found("web", "node", node(ToolScope::Workspace)),
            ],
            unreadable: Vec::new(),
        };
        let key = workspace("/w");
        let steps = means_for(TargetMatch::None, &places).steps(&key, &places);
        assert_eq!(steps.len(), 2, "{steps:?}");
        let Step::Tool(step) = &steps[1] else {
            panic!("the tool comes after the directories: {steps:?}")
        };
        assert_eq!(step.by, ToolBy::Recipe(recipe_name("node")));
        assert_eq!(step.place, PlaceDir::root());
        assert_eq!(step.args, ["/w"]);

        let places = Places {
            found: vec![
                found("", "node", node(ToolScope::Place)),
                found("web", "node", node(ToolScope::Place)),
                found("api", "cargo", dirs(&["target"])),
            ],
            unreadable: Vec::new(),
        };
        let steps = means_for(TargetMatch::None, &places).steps(&key, &places);
        let runs: Vec<(String, Vec<String>)> = steps
            .iter()
            .filter_map(|step| match step {
                Step::Tool(step) => Some((step.place.to_string(), step.args.clone())),
                Step::Dirs { .. } => None,
            })
            .collect();
        assert_eq!(
            runs,
            [
                (".".to_owned(), vec!["/w".to_owned()]),
                ("web".to_owned(), vec!["/w/web".to_owned()]),
            ]
        );
    }

    #[test]
    fn a_target_tool_is_run_for_the_workspace_or_for_each_place_found_of_any_recipe() {
        let places = Places {
            found: vec![
                found("", "cargo", dirs(&["target"])),
                found("a", "cargo", dirs(&["target"])),
            ],
            unreadable: Vec::new(),
        };
        let key = workspace("/w");
        let whole = WorkspaceMeans::Override(tool(ToolScope::Workspace, &["{workspace}"]));
        let steps = whole.steps(&key, &places);
        assert_eq!(steps.len(), 1);
        assert!(matches!(
            &steps[0],
            Step::Tool(ToolStep { by: ToolBy::Target, place, .. }) if place.is_root()
        ));
        let each = WorkspaceMeans::Override(tool(ToolScope::Place, &["{place}"]));
        assert_eq!(each.steps(&key, &places).len(), 2);
        assert!(
            each.steps(&key, &Places::default()).is_empty(),
            "no place was found, so there is none to give"
        );
        assert_eq!(
            whole.steps(&key, &Places::default()).len(),
            1,
            "a tool of the workspace needs no place"
        );
    }
}
