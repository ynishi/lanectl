//! The shape of a command that a rule looks for.
//!
//! ```text
//!   ProcessPattern { program: [a, b], any_arg: [x, y], no_arg: [z],
//!                    lead: [l], script: [s] }
//!
//!   lead word of args  ==  the first arg that does not start with `-` or `+`,
//!                          where an option listed in value_flags is skipped
//!                          together with the arg after it (its value)
//!
//!   matches(program, args)  ==  program is a or b
//!                               AND (any_arg is empty OR some arg is x or y)
//!                               AND no arg is z
//!                               AND (lead is empty OR the lead word is l)
//!                               AND (script is empty OR the file name of the
//!                                    lead word is s)
//!
//!   loosened()  ==  the same pattern with `lead` taken out and its words asked
//!                   as one more "some arg is l" condition (None without a lead)
//! ```
//!
//! # Invariants
//!
//! - A pattern names at least one program, and no name in it is empty, so a
//!   pattern cannot match every process.
//! - Matching is string equality, with case, on whole words: a program name
//!   against the program name, an argument against a whole argument. There is
//!   no wildcard, no path and no substring, so what a pattern means is what is
//!   written in it. The one exception is `script`, which is compared with the
//!   file name of the lead word (the last part of a path), because an
//!   interpreter is given a path to the script it runs.
//! - `lead` is compared with the lead word as it is, never folded to a file
//!   name, so a value that happens to end like a subcommand is not one.
//! - The lead word is the one place that finds the first word of the arguments;
//!   `value_flags` are not a condition but the way it is found; a pattern does
//!   not hold them, the recipe does, and whoever matches passes its list
//!   ([`ProcessPattern::matches_with`]).
//! - An option that takes a value and is not in `value_flags` makes the lead
//!   word the value instead of the subcommand. That is not detected here;
//!   [`ProcessPattern::loosened`] is how a caller still sees such a command.
//!
//! # Errors
//!
//! [`InvalidPattern`] names what is missing or empty, or a `lead` word that
//! starts with `-` or `+` (the lead word is never one). [`InvalidValueFlag`]
//! names a `value_flags` word that does not start with `-`. Fix the list in the
//! settings file that built the pattern.

use thiserror::Error;

/// Why a list of names was refused as a pattern.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidPattern {
    /// The list of program names was empty, which would match nothing.
    #[error("a pattern needs at least one program name")]
    NoProgram,
    /// A name in one of the lists was empty.
    #[error("{list} holds an empty name")]
    EmptyName {
        /// The list that holds it: `program`, `any_arg` or `no_arg`.
        list: &'static str,
    },
    /// A word of `lead` starts with `-` or `+`. The search for the lead word
    /// skips such words, so a pattern with one could never match.
    #[error(
        "lead word {word:?} starts with `-` or `+`, which the first word of the arguments never does"
    )]
    LeadIsAnOption {
        /// The word.
        word: String,
    },
}

/// Why a list of options that take a value was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error(
    "value flag {word:?} does not start with `-`: a word that is not an option would make the search for the first word skip a real subcommand and the word after it"
)]
pub struct InvalidValueFlag {
    /// The word.
    pub word: String,
}

/// Checks the options of a recipe that take a value: each starts with `-`.
///
/// # Errors
///
/// [`InvalidValueFlag`] for the first word that does not.
pub fn check_value_flags(words: &[String]) -> Result<(), InvalidValueFlag> {
    match words.iter().find(|word| !word.starts_with('-')) {
        Some(word) => Err(InvalidValueFlag { word: word.clone() }),
        None => Ok(()),
    }
}

/// A command that a rule looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ProcessPattern {
    program: Vec<String>,
    any_arg: Vec<String>,
    no_arg: Vec<String>,
    lead: Vec<String>,
    script: Vec<String>,
    /// The words of a `lead` that a loosened pattern asks for among the
    /// arguments, in any position. Empty for every pattern that is not one.
    loose_lead: Vec<String>,
}

impl ProcessPattern {
    /// A pattern. `program` lists the program names it accepts (one of them
    /// must be the program); `any_arg` the arguments of which at least one must
    /// be present, with an empty list meaning no requirement; `no_arg` the
    /// arguments none of which may be present.
    ///
    /// # Errors
    ///
    /// [`InvalidPattern`] when `program` is empty or a name in a list is empty.
    pub fn new(
        program: Vec<String>,
        any_arg: Vec<String>,
        no_arg: Vec<String>,
    ) -> Result<Self, InvalidPattern> {
        if program.is_empty() {
            return Err(InvalidPattern::NoProgram);
        }
        for (list, names) in [
            ("program", &program),
            ("any_arg", &any_arg),
            ("no_arg", &no_arg),
        ] {
            if names.iter().any(String::is_empty) {
                return Err(InvalidPattern::EmptyName { list });
            }
        }
        Ok(Self {
            program,
            any_arg,
            no_arg,
            lead: Vec::new(),
            script: Vec::new(),
            loose_lead: Vec::new(),
        })
    }

    /// This pattern with the two conditions on the lead word: `lead` lists the
    /// words one of which the lead word must be (a subcommand), `script` the
    /// file names one of which the lead word's file name must be (the script
    /// an interpreter runs). An empty list is no condition. They replace the
    /// ones the pattern had.
    ///
    /// # Errors
    ///
    /// [`InvalidPattern::EmptyName`] when a name in a list is empty;
    /// [`InvalidPattern::LeadIsAnOption`] when a word of `lead` starts with `-`
    /// or `+`.
    pub fn with_lead(
        mut self,
        lead: Vec<String>,
        script: Vec<String>,
    ) -> Result<Self, InvalidPattern> {
        for (list, names) in [("lead", &lead), ("script", &script)] {
            if names.iter().any(String::is_empty) {
                return Err(InvalidPattern::EmptyName { list });
            }
        }
        if let Some(word) = lead
            .iter()
            .find(|word| word.starts_with('-') || word.starts_with('+'))
        {
            return Err(InvalidPattern::LeadIsAnOption { word: word.clone() });
        }
        self.lead = lead;
        self.script = script;
        Ok(self)
    }

    /// The same pattern with the `lead` condition taken out and its words
    /// asked for as "one of them is among the arguments, in any position" (rule
    /// R-D5d). `program`, `any_arg`, `no_arg` and `script` stay as they are,
    /// all of them still required. `None` for a pattern with no `lead`.
    pub fn loosened(&self) -> Option<Self> {
        if self.lead.is_empty() {
            return None;
        }
        Some(Self {
            lead: Vec::new(),
            loose_lead: self.lead.clone(),
            ..self.clone()
        })
    }

    /// The program names the pattern accepts.
    pub fn program(&self) -> &[String] {
        &self.program
    }

    /// The arguments of which one must be present; empty for no requirement.
    pub fn any_arg(&self) -> &[String] {
        &self.any_arg
    }

    /// The arguments none of which may be present.
    pub fn no_arg(&self) -> &[String] {
        &self.no_arg
    }

    /// The words one of which the lead word must be; empty for no requirement.
    pub fn lead(&self) -> &[String] {
        &self.lead
    }

    /// The file names one of which the lead word's file name must be; empty
    /// for no requirement.
    pub fn script(&self) -> &[String] {
        &self.script
    }

    /// Whether a process started as `program` with `args` fits the pattern,
    /// the lead word being found with no option that takes a value.
    pub fn matches(&self, program: &str, args: &[String]) -> bool {
        self.matches_with(program, args, &[])
    }

    /// Whether a process started as `program` with `args` fits the pattern.
    /// `value_flags` are the options that take a value, which the search for
    /// the lead word skips together with that value; they belong to the recipe,
    /// which gives the same list for all its patterns.
    pub fn matches_with(&self, program: &str, args: &[String], value_flags: &[String]) -> bool {
        let has = |names: &[String]| args.iter().any(|arg| names.contains(arg));
        self.program.iter().any(|name| name == program)
            && (self.any_arg.is_empty() || has(&self.any_arg))
            && (self.loose_lead.is_empty() || has(&self.loose_lead))
            && !has(&self.no_arg)
            && self.lead_fits(args, value_flags)
    }

    /// The `lead` and `script` conditions, which both read the lead word.
    fn lead_fits(&self, args: &[String], value_flags: &[String]) -> bool {
        if self.lead.is_empty() && self.script.is_empty() {
            return true;
        }
        let Some(word) = lead_word(args, value_flags) else {
            return false;
        };
        (self.lead.is_empty() || self.lead.iter().any(|name| name == word))
            && (self.script.is_empty() || {
                let file = word.rsplit('/').next().unwrap_or(word);
                self.script.iter().any(|name| name == file)
            })
    }
}

/// The first of `args` that does not start with `-` or `+`, an option listed
/// in `value_flags` being skipped together with the argument after it.
fn lead_word<'a>(args: &'a [String], value_flags: &[String]) -> Option<&'a str> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if value_flags.contains(arg) {
            rest.next();
        } else if !(arg.starts_with('-') || arg.starts_with('+')) {
            return Some(arg);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    fn pattern(program: &[&str], any_arg: &[&str], no_arg: &[&str]) -> ProcessPattern {
        ProcessPattern::new(list(program), list(any_arg), list(no_arg)).unwrap()
    }

    #[test]
    fn a_pattern_needs_a_program_and_no_name_may_be_empty() {
        assert_eq!(
            ProcessPattern::new(Vec::new(), list(&["build"]), Vec::new()),
            Err(InvalidPattern::NoProgram)
        );
        assert_eq!(
            ProcessPattern::new(list(&[""]), Vec::new(), Vec::new()),
            Err(InvalidPattern::EmptyName { list: "program" })
        );
        assert_eq!(
            ProcessPattern::new(list(&["cargo"]), list(&[""]), Vec::new()),
            Err(InvalidPattern::EmptyName { list: "any_arg" })
        );
        assert_eq!(
            ProcessPattern::new(list(&["cargo"]), Vec::new(), list(&[""])),
            Err(InvalidPattern::EmptyName { list: "no_arg" })
        );
    }

    #[test]
    fn any_of_the_listed_programs_matches_and_others_do_not() {
        let npm = pattern(&["npm", "yarn"], &[], &[]);
        assert!(npm.matches("npm", &[]));
        assert!(npm.matches("yarn", &list(&["install"])));
        assert!(!npm.matches("pnpm", &[]));
        assert!(!npm.matches("NPM", &[]), "names are compared with case");
    }

    #[test]
    fn an_empty_any_arg_asks_for_nothing_and_a_filled_one_needs_one_hit() {
        let free = pattern(&["cargo"], &[], &[]);
        assert!(free.matches("cargo", &[]));
        let build = pattern(&["cargo"], &["build", "test"], &[]);
        assert!(!build.matches("cargo", &[]));
        assert!(!build.matches("cargo", &list(&["fmt"])));
        assert!(build.matches("cargo", &list(&["--quiet", "test"])));
        assert!(build.matches("cargo", &list(&["build", "test"])));
    }

    #[test]
    fn one_forbidden_argument_is_enough_to_refuse() {
        let java = pattern(&["java"], &["GradleMain"], &["--status", "--stop"]);
        assert!(java.matches("java", &list(&["GradleMain", "build"])));
        assert!(!java.matches("java", &list(&["GradleMain", "--stop"])));
        assert!(!java.matches("java", &list(&["--status", "GradleMain"])));
    }

    #[test]
    fn an_argument_is_compared_whole_not_as_a_part() {
        let build = pattern(&["cargo"], &["build"], &[]);
        assert!(!build.matches("cargo", &list(&["build-script"])));
        assert!(!build.matches("cargo", &list(&["--build"])));
        let no_stop = pattern(&["java"], &[], &["--stop"]);
        assert!(no_stop.matches("java", &list(&["--stop-me"])));
    }

    #[test]
    fn a_path_is_not_a_program_name() {
        let cargo = pattern(&["cargo"], &[], &[]);
        assert!(!cargo.matches("/usr/bin/cargo", &[]));
    }

    #[test]
    fn the_lists_are_kept_as_given() {
        let built = pattern(&["a", "b"], &["x"], &["y"]);
        assert_eq!(built.program(), ["a", "b"]);
        assert_eq!(built.any_arg(), ["x"]);
        assert_eq!(built.no_arg(), ["y"]);
    }

    fn cargo_flags() -> Vec<String> {
        list(&["-C", "--config", "--color", "-Z"])
    }

    fn cargo_with(lead: &[&str]) -> ProcessPattern {
        pattern(&["cargo"], &[], &[])
            .with_lead(list(lead), Vec::new())
            .unwrap()
    }

    /// Matches with the options of Cargo and of Node that take a value.
    fn matched(pattern: &ProcessPattern, program: &str, args: &[&str]) -> bool {
        let mut flags = cargo_flags();
        flags.extend(list(&["-r", "--require"]));
        pattern.matches_with(program, &list(args), &flags)
    }

    #[test]
    fn a_lead_word_is_a_subcommand_found_after_options_and_their_values() {
        let heavy = cargo_with(&["build", "test", "run"]);
        let light = cargo_with(&["check", "clippy"]);
        let table: [(&[&str], bool, bool); 8] = [
            (&["check", "-p", "test"], false, true),
            (&["clippy", "--bin", "run"], false, true),
            (&["+nightly", "test"], true, false),
            (&["--color", "always", "build"], true, false),
            (&["-C", "build", "check"], false, true),
            (&["--foo", "x", "build"], false, false),
            (&["fmt"], false, false),
            (&[], false, false),
        ];
        for (args, is_heavy, is_light) in table {
            assert_eq!(matched(&heavy, "cargo", args), is_heavy, "heavy {args:?}");
            assert_eq!(matched(&light, "cargo", args), is_light, "light {args:?}");
        }
    }

    #[test]
    fn a_lead_is_compared_whole_and_not_as_a_file_name() {
        let heavy = cargo_with(&["build"]);
        assert!(!matched(&heavy, "cargo", &["/x/build"]));
        assert!(!matched(&heavy, "cargo", &["rebuild"]));
    }

    #[test]
    fn a_script_is_the_file_name_of_the_lead_word() {
        let npm = pattern(&["node"], &["test"], &[])
            .with_lead(Vec::new(), list(&["npm", "npm-cli.js"]))
            .unwrap();
        assert!(matched(&npm, "node", &["/x/npm", "test"]));
        assert!(matched(&npm, "node", &["npm-cli.js", "test"]));
        assert!(!matched(&npm, "node", &["/x/npm", "build"]));
        assert!(!matched(&npm, "node", &["/x/other", "test"]));
        assert!(!matched(&npm, "node", &["test"]));
        let vitest = pattern(&["node"], &[], &[])
            .with_lead(Vec::new(), list(&["vitest", "vitest.mjs"]))
            .unwrap();
        assert!(matched(
            &vitest,
            "node",
            &["--require", "y", "/x/vitest.mjs"]
        ));
        assert!(
            !matched(&vitest, "node", &["--other", "y", "/x/vitest.mjs"]),
            "an option that is not listed makes its value the lead word"
        );
    }

    #[test]
    fn a_loosened_pattern_asks_for_the_lead_words_anywhere_and_keeps_the_rest() {
        let heavy = pattern(&["cargo"], &["--quiet"], &["--list"])
            .with_lead(list(&["build", "test"]), Vec::new())
            .unwrap();
        let loose = heavy.loosened().unwrap();
        assert!(loose.lead().is_empty());
        assert!(matched(
            &loose,
            "cargo",
            &["--quiet", "--foo", "x", "build"]
        ));
        assert!(
            !matched(&loose, "cargo", &["--foo", "x", "build"]),
            "any_arg stays"
        );
        assert!(
            !matched(&loose, "cargo", &["--quiet", "build", "--list"]),
            "no_arg stays"
        );
        assert!(
            !matched(&loose, "rustc", &["--quiet", "build"]),
            "program stays"
        );
        assert!(!matched(&loose, "cargo", &["--quiet", "fmt"]));
        assert_eq!(
            loose.any_arg(),
            ["--quiet"],
            "the lead words are not mixed into any_arg"
        );
        assert_eq!(pattern(&["cargo"], &[], &[]).loosened(), None);
    }

    #[test]
    fn a_name_in_lead_or_script_may_not_be_empty() {
        assert_eq!(
            pattern(&["a"], &[], &[]).with_lead(list(&[""]), Vec::new()),
            Err(InvalidPattern::EmptyName { list: "lead" })
        );
        assert_eq!(
            pattern(&["a"], &[], &[]).with_lead(Vec::new(), list(&[""])),
            Err(InvalidPattern::EmptyName { list: "script" })
        );
    }
}
