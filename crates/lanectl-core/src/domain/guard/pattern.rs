//! The shape of a command that a rule looks for.
//!
//! ```text
//!   ProcessPattern { program: [a, b], any_arg: [x, y], no_arg: [z] }
//!
//!   matches(program, args)  ==  program is a or b
//!                               AND (any_arg is empty OR some arg is x or y)
//!                               AND no arg is z
//! ```
//!
//! # Invariants
//!
//! - A pattern names at least one program, and no name in it is empty, so a
//!   pattern cannot match every process.
//! - Matching is string equality, with case, on whole words: a program name
//!   against the program name, an argument against a whole argument. There is
//!   no wildcard, no path and no substring, so what a pattern means is what is
//!   written in it.
//!
//! # Errors
//!
//! [`InvalidPattern`] names what is missing or empty. Fix the list in the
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
}

/// A command that a rule looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessPattern {
    program: Vec<String>,
    any_arg: Vec<String>,
    no_arg: Vec<String>,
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

    /// Whether a process started as `program` with `args` fits the pattern.
    pub fn matches(&self, program: &str, args: &[String]) -> bool {
        let has = |names: &[String]| args.iter().any(|arg| names.contains(arg));
        self.program.iter().any(|name| name == program)
            && (self.any_arg.is_empty() || has(&self.any_arg))
            && !has(&self.no_arg)
    }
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
}
