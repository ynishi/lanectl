//! Where a reclaim of space may look for resources: a root, and Allow and
//! Deny rules over it.
//!
//! ```text
//!   Pattern::parse(text)
//!        "/abs/dir"         ──> Prefix     the place and everything below it
//!        "name:<name>"      ──> Name       any path with a part of that name
//!        "glob:/abs/*/x"    ──> Glob       `*` and `?` inside a name, `**` for any number of names
//!
//!   Scope { root, rules, protection }
//!        verdict(path) ──> Allowed                      an Allow rule covers it
//!                      ──> Denied(OutsideRoot | Protected | HomeUnknown | Rule | NoAllow)
//!        entry(dir)    ──> Enter | Skip(why)   whether a walk goes into a directory
//!        refusal(path) ──> Option<DenyWhy>     closed whatever the Allow rules say
//!        starts()      ──> [Location]          where a walk starts: the fixed place of each Allow rule
//!        closes_inside(place) ──> bool         a Deny path or glob, or a protected place, below it
//! ```
//!
//! # Invariants
//!
//! - The rules say where a walk looks, never what is removed: an allowed
//!   path is removed only when it is a resource of a
//!   [`Kind`](super::kind::Kind). An Allow rule that names any other
//!   directory or file makes nothing in it removable but the resources
//!   inside.
//! - Default Deny: a path that no Allow rule covers is [`DenyWhy::NoAllow`].
//! - A place the operating system protects ([`entrance`]) is always denied,
//!   and no rule opens it; so is every path when the home is not known. So is
//!   a path outside the root.
//! - A Deny rule wins over an Allow rule that covers the same path.
//! - A rule covers a path when it matches the path or a place above it.
//! - [`Scope::entry`] is the one question a walk asks before it goes into a
//!   directory: a directory that is denied is never entered, and one below
//!   which no Allow rule could cover anything is not entered either.
//! - A walk starts at [`Scope::starts`], never above an Allow rule's fixed
//!   place: everything an Allow rule can cover lies in one of them.
//! - [`Scope::closes_inside`] is told from the rules and the path alone: a
//!   resource is never listed to learn whether it holds a closed place.

use core::fmt;

use thiserror::Error;

use super::location::{InvalidLocation, Location};
use crate::domain::protected::{Entrance, ProtectedPlace, Protection, entrance};

/// What a rule does with the paths it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Effect {
    /// The resources in the paths may be taken.
    Allow,
    /// The paths are never taken, and a walk does not go into them.
    Deny,
}

/// Why the text of a rule was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidRule {
    /// The text is empty, or a form with nothing after its marker.
    #[error("a rule must not be empty")]
    Empty,
    /// The path of a rule is not a location.
    #[error("not a location: {0}")]
    Location(#[source] InvalidLocation),
    /// A name rule holds a separator or is `.` or `..`.
    #[error("{0:?} is not one plain name")]
    Name(String),
    /// A glob is not absolute, or has an empty, `.` or `..` part.
    #[error("{0:?} is not an absolute glob of plain parts")]
    Glob(String),
}

/// One part of a glob.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Segment {
    /// `**`: any number of names, none included.
    AnyDepth,
    /// One name, with `*` and `?` in it.
    Name(String),
}

/// An absolute path pattern of names: `*` and `?` match inside one name, a part
/// that is `**` matches any number of names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Glob {
    text: String,
    segments: Vec<Segment>,
}

impl Glob {
    /// A glob from its text.
    ///
    /// # Errors
    ///
    /// [`InvalidRule::Glob`] when it is not absolute or a part is empty, `.`
    /// or `..`.
    pub fn parse(text: &str) -> Result<Self, InvalidRule> {
        let Some(rest) = text.strip_prefix('/') else {
            return Err(InvalidRule::Glob(text.to_owned()));
        };
        let mut segments = Vec::new();
        for part in rest.split('/') {
            if part.is_empty() || part == "." || part == ".." {
                return Err(InvalidRule::Glob(text.to_owned()));
            }
            segments.push(if part == "**" {
                Segment::AnyDepth
            } else {
                Segment::Name(part.to_owned())
            });
        }
        Ok(Self {
            text: text.to_owned(),
            segments,
        })
    }

    /// Whether the glob matches the whole of `parts`.
    fn matches(&self, parts: &[String]) -> bool {
        match_parts(&self.segments, parts)
    }

    /// Whether some path that starts with `parts` could match.
    fn may_extend(&self, parts: &[String]) -> bool {
        may_extend(&self.segments, parts)
    }

    /// The place every path the glob matches lies in: its leading names that
    /// hold no `*`, `?` or `**`.
    fn fixed_head(&self) -> Option<Location> {
        let mut head = std::path::PathBuf::from("/");
        for segment in &self.segments {
            match segment {
                Segment::Name(name) if !name.contains(['*', '?']) => head.push(name),
                Segment::Name(_) | Segment::AnyDepth => break,
            }
        }
        Location::new(head).ok()
    }
}

/// Whether `segments` match all of `parts`.
fn match_parts(segments: &[Segment], parts: &[String]) -> bool {
    match segments.split_first() {
        None => parts.is_empty(),
        Some((Segment::AnyDepth, rest)) => {
            (0..=parts.len()).any(|skip| match_parts(rest, parts.get(skip..).unwrap_or(&[])))
        }
        Some((Segment::Name(pattern), rest)) => match parts.split_first() {
            Some((head, tail)) => wildcard(pattern, head) && match_parts(rest, tail),
            None => false,
        },
    }
}

/// Whether `parts` could be the start of a path that `segments` match.
fn may_extend(segments: &[Segment], parts: &[String]) -> bool {
    match parts.split_first() {
        None => true,
        Some((head, tail)) => match segments.split_first() {
            None => false,
            Some((Segment::AnyDepth, _)) => true,
            Some((Segment::Name(pattern), rest)) => {
                wildcard(pattern, head) && may_extend(rest, tail)
            }
        },
    }
}

/// Whether `text` matches `pattern`, where `*` is any run of characters and
/// `?` is one character.
fn wildcard(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0_usize, 0_usize);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(c) if *c == '?' || Some(c) == text.get(t) => {
                p += 1;
                t += 1;
            }
            _ => match star {
                Some((star_p, star_t)) => {
                    p = star_p + 1;
                    t = star_t + 1;
                    star = Some((star_p, star_t + 1));
                }
                None => return false,
            },
        }
    }
    pattern
        .get(p..)
        .is_some_and(|rest| rest.iter().all(|c| *c == '*'))
}

/// Which paths a rule is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Pattern {
    /// A place and everything below it.
    Prefix(Location),
    /// Any path that has a part of this name.
    Name(String),
    /// The paths a glob matches, and everything below them.
    Glob(Glob),
}

/// The marker of a name rule.
const NAME_MARK: &str = "name:";
/// The marker of a glob rule.
const GLOB_MARK: &str = "glob:";

impl Pattern {
    /// A pattern from its text: an absolute path (a prefix), `name:<name>` or
    /// `glob:<absolute glob>`.
    ///
    /// # Errors
    ///
    /// [`InvalidRule`] naming what is wrong.
    pub fn parse(text: &str) -> Result<Self, InvalidRule> {
        if text.is_empty() {
            return Err(InvalidRule::Empty);
        }
        if let Some(name) = text.strip_prefix(NAME_MARK) {
            if name.is_empty() {
                return Err(InvalidRule::Empty);
            }
            if name == "." || name == ".." || name.contains('/') {
                return Err(InvalidRule::Name(name.to_owned()));
            }
            return Ok(Self::Name(name.to_owned()));
        }
        if let Some(glob) = text.strip_prefix(GLOB_MARK) {
            if glob.is_empty() {
                return Err(InvalidRule::Empty);
            }
            return Glob::parse(glob).map(Self::Glob);
        }
        Location::new(text)
            .map(Self::Prefix)
            .map_err(InvalidRule::Location)
    }

    /// Whether the pattern matches `path` itself (not a place above it).
    pub fn matches(&self, path: &Location) -> bool {
        match self {
            Self::Prefix(place) => place == path,
            Self::Name(name) => path.name().as_deref() == Some(name.as_str()),
            Self::Glob(glob) => glob.matches(&path.parts()),
        }
    }

    /// Whether the pattern matches `path` or a place above it.
    pub fn covers(&self, path: &Location) -> bool {
        match self {
            Self::Prefix(place) => place.contains(path),
            Self::Name(name) => path.parts().iter().any(|part| part == name),
            Self::Glob(glob) => {
                let parts = path.parts();
                (1..=parts.len()).any(|len| glob.matches(parts.get(..len).unwrap_or(&[])))
            }
        }
    }

    /// Whether the pattern could cover `dir` or something below it.
    pub fn may_cover_below(&self, dir: &Location) -> bool {
        match self {
            Self::Prefix(place) => place.overlaps(dir),
            Self::Name(_) => true,
            Self::Glob(glob) => self.covers(dir) || glob.may_extend(&dir.parts()),
        }
    }
}

impl fmt::Display for Pattern {
    /// The text the pattern was parsed from.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Prefix(place) => write!(f, "{place}"),
            Self::Name(name) => write!(f, "{NAME_MARK}{name}"),
            Self::Glob(glob) => write!(f, "{GLOB_MARK}{}", glob.text),
        }
    }
}

/// One rule: a pattern and what it does.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Rule {
    /// Allow or Deny.
    pub effect: Effect,
    /// The paths it is about.
    pub pattern: Pattern,
}

impl Rule {
    /// An Allow rule.
    pub const fn allow(pattern: Pattern) -> Self {
        Self {
            effect: Effect::Allow,
            pattern,
        }
    }

    /// A Deny rule.
    pub const fn deny(pattern: Pattern) -> Self {
        Self {
            effect: Effect::Deny,
            pattern,
        }
    }
}

/// Why a path is denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DenyWhy {
    /// It is not at or below the root.
    OutsideRoot,
    /// It is, or lies in, a place the operating system protects.
    Protected(ProtectedPlace),
    /// The home is not known, so whether it is protected cannot be told.
    HomeUnknown,
    /// A Deny rule covers it.
    Rule,
    /// No Allow rule covers it (the default).
    NoAllow,
}

/// The verdict on one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// A resource there may be taken.
    Allowed,
    /// It may not.
    Denied(DenyWhy),
}

/// Whether a walk goes into a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Entry {
    /// It does.
    Enter,
    /// It does not, and why.
    Skip(DenyWhy),
}

/// The root and the rules of a reclaim of space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    root: Location,
    rules: Vec<Rule>,
    protection: Protection,
}

impl Scope {
    /// A scope over `root` with `rules`, in which the places `protection`
    /// names are always denied.
    pub const fn new(root: Location, rules: Vec<Rule>, protection: Protection) -> Self {
        Self {
            root,
            rules,
            protection,
        }
    }

    /// The root: a walk lists its children, and takes nothing above them.
    pub const fn root(&self) -> &Location {
        &self.root
    }

    /// The rules, in the order given.
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// What every walk must keep out of.
    pub const fn protection(&self) -> &Protection {
        &self.protection
    }

    /// Why `path` is closed whatever the Allow rules say: outside the root,
    /// protected, the home not known, or covered by a Deny rule. `None` when
    /// none of those holds.
    pub fn refusal(&self, path: &Location) -> Option<DenyWhy> {
        if !self.root.contains(path) {
            return Some(DenyWhy::OutsideRoot);
        }
        match entrance(&self.protection.standing_of(path.as_path())) {
            Entrance::Protected(place) => return Some(DenyWhy::Protected(place)),
            Entrance::HomeUnknown => return Some(DenyWhy::HomeUnknown),
            Entrance::Open => {}
        }
        self.rules
            .iter()
            .any(|rule| rule.effect == Effect::Deny && rule.pattern.covers(path))
            .then_some(DenyWhy::Rule)
    }

    /// The verdict on `path`: the one place that says whether a resource at
    /// a path may be taken.
    pub fn verdict(&self, path: &Location) -> Verdict {
        if let Some(why) = self.refusal(path) {
            return Verdict::Denied(why);
        }
        if self
            .rules
            .iter()
            .filter(|rule| rule.effect == Effect::Allow)
            .any(|rule| self.allow_covers(&rule.pattern, path))
        {
            return Verdict::Allowed;
        }
        Verdict::Denied(DenyWhy::NoAllow)
    }

    /// Whether the Allow pattern `pattern` covers `path`. A name rule counts
    /// only the names below the root: a part of the root's own path (the
    /// user's name, `home`) does not open everything below it. A Deny rule
    /// counts every name ([`Pattern::covers`]): closing more is safe.
    fn allow_covers(&self, pattern: &Pattern, path: &Location) -> bool {
        match pattern {
            Pattern::Name(name) => {
                path.as_path()
                    .strip_prefix(self.root.as_path())
                    .is_ok_and(|below| {
                        below
                            .components()
                            .any(|part| part.as_os_str() == std::ffi::OsStr::new(name.as_str()))
                    })
            }
            Pattern::Prefix(_) | Pattern::Glob(_) => pattern.covers(path),
        }
    }

    /// Whether a walk goes into `dir`: never into one that is closed, and not
    /// into one below which no Allow rule could cover anything.
    pub fn entry(&self, dir: &Location) -> Entry {
        if let Some(why) = self.refusal(dir) {
            return Entry::Skip(why);
        }
        let open = self
            .rules
            .iter()
            .filter(|rule| rule.effect == Effect::Allow)
            .any(|rule| rule.pattern.may_cover_below(dir));
        if open {
            Entry::Enter
        } else {
            Entry::Skip(DenyWhy::NoAllow)
        }
    }

    /// Where a walk starts: the fixed place of each Allow rule (a path rule's
    /// place, the leading names of a glob), or the root for a name rule and
    /// for a place above the root. A place outside the root is no start, and
    /// one inside another start is not a start of its own. Nothing that lies
    /// outside every start can be allowed, so a walk from the starts finds
    /// what a walk from the root finds.
    pub fn starts(&self) -> Vec<Location> {
        let mut starts: Vec<Location> = Vec::new();
        for rule in self
            .rules
            .iter()
            .filter(|rule| rule.effect == Effect::Allow)
        {
            let place = match &rule.pattern {
                Pattern::Prefix(place) => Some(place.clone()),
                Pattern::Glob(glob) => glob.fixed_head(),
                Pattern::Name(_) => None,
            };
            let start = match place {
                Some(place) if self.root.contains(&place) => place,
                Some(place) if !place.contains(&self.root) => continue,
                Some(_) | None => self.root.clone(),
            };
            starts.push(start);
        }
        starts.sort();
        starts.dedup();
        let all = starts.clone();
        starts.retain(|start| {
            !all.iter()
                .any(|other| other != start && other.contains(start))
        });
        starts
    }

    /// Whether a place strictly below `place` may be closed, so that taking
    /// `place` whole would take what is closed: a Deny rule of a path below
    /// it, a Deny glob that could match below it, or a protected place below
    /// it. It is told from the rules and the path alone, without a look
    /// inside: a Deny name rule is asked of the path of `place` itself (by
    /// [`Scope::refusal`]), not of the names inside it, which no walk lists.
    pub fn closes_inside(&self, place: &Location) -> bool {
        if self.protection.holds_place_below(place.as_path()) {
            return true;
        }
        let parts = place.parts();
        self.rules
            .iter()
            .filter(|rule| rule.effect == Effect::Deny)
            .any(|rule| match &rule.pattern {
                Pattern::Prefix(denied) => denied != place && place.contains(denied),
                Pattern::Glob(glob) => glob.may_extend(&parts),
                Pattern::Name(_) => false,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::protected::HomeDir;

    fn at(text: &str) -> Location {
        Location::new(text).unwrap()
    }

    fn rule(effect: Effect, text: &str) -> Rule {
        Rule {
            effect,
            pattern: Pattern::parse(text).unwrap(),
        }
    }

    fn scope(rules: Vec<Rule>) -> Scope {
        Scope::new(
            at("/home/me"),
            rules,
            Protection::InHome(HomeDir::new("/home/me").unwrap()),
        )
    }

    #[test]
    fn a_rule_reads_as_a_prefix_a_name_or_a_glob() {
        assert!(matches!(Pattern::parse("/a/b"), Ok(Pattern::Prefix(_))));
        assert!(matches!(
            Pattern::parse("name:node_modules"),
            Ok(Pattern::Name(_))
        ));
        assert!(matches!(
            Pattern::parse("glob:/a/*/b"),
            Ok(Pattern::Glob(_))
        ));
        assert_eq!(Pattern::parse(""), Err(InvalidRule::Empty));
        assert!(Pattern::parse("name:a/b").is_err());
        assert!(Pattern::parse("glob:a/*").is_err());
        assert!(Pattern::parse("relative").is_err());
        for text in ["/a/b", "name:x", "glob:/a/**/b*"] {
            assert_eq!(Pattern::parse(text).unwrap().to_string(), text);
        }
    }

    #[test]
    fn with_no_rule_everything_is_denied() {
        let scope = scope(Vec::new());
        assert_eq!(
            scope.verdict(&at("/home/me/projects")),
            Verdict::Denied(DenyWhy::NoAllow)
        );
        assert_eq!(
            scope.entry(&at("/home/me/projects")),
            Entry::Skip(DenyWhy::NoAllow)
        );
    }

    #[test]
    fn an_allow_covers_its_place_and_what_lies_below() {
        let scope = scope(vec![rule(Effect::Allow, "/home/me/projects")]);
        // An allowed place is where resources are looked for: whether the
        // place itself may go is its kind's, not the rule's.
        assert_eq!(scope.verdict(&at("/home/me/projects")), Verdict::Allowed);
        assert_eq!(
            scope.verdict(&at("/home/me/projects/a/target")),
            Verdict::Allowed
        );
        assert_eq!(
            scope.verdict(&at("/home/me/other")),
            Verdict::Denied(DenyWhy::NoAllow)
        );
        // The home is walked on the way to the allowed place.
        assert_eq!(scope.entry(&at("/home/me")), Entry::Enter);
        assert_eq!(
            scope.entry(&at("/home/me/other")),
            Entry::Skip(DenyWhy::NoAllow)
        );
    }

    #[test]
    fn a_deny_wins_over_an_allow_and_is_never_entered() {
        let scope = scope(vec![
            rule(Effect::Allow, "/home/me/projects"),
            rule(Effect::Deny, "/home/me/projects/precious"),
        ]);
        assert_eq!(
            scope.verdict(&at("/home/me/projects/precious/target")),
            Verdict::Denied(DenyWhy::Rule)
        );
        assert_eq!(
            scope.entry(&at("/home/me/projects/precious")),
            Entry::Skip(DenyWhy::Rule)
        );
    }

    #[test]
    fn a_protected_place_is_denied_whatever_the_rules_say() {
        let scope = scope(vec![rule(Effect::Allow, "/home/me/Documents")]);
        assert_eq!(
            scope.verdict(&at("/home/me/Documents/x")),
            Verdict::Denied(DenyWhy::Protected(ProtectedPlace::Documents))
        );
        assert_eq!(
            scope.entry(&at("/home/me/Documents")),
            Entry::Skip(DenyWhy::Protected(ProtectedPlace::Documents))
        );
    }

    #[test]
    fn with_the_home_unknown_nothing_is_open() {
        let scope = Scope::new(
            at("/home/me"),
            vec![rule(Effect::Allow, "/home/me")],
            Protection::HomeUnknown,
        );
        assert_eq!(
            scope.verdict(&at("/home/me/x")),
            Verdict::Denied(DenyWhy::HomeUnknown)
        );
    }

    #[test]
    fn outside_the_root_is_denied() {
        let scope = scope(vec![rule(Effect::Allow, "/srv")]);
        assert_eq!(
            scope.verdict(&at("/srv/x")),
            Verdict::Denied(DenyWhy::OutsideRoot)
        );
    }

    #[test]
    fn a_name_rule_covers_any_path_through_that_name() {
        let scope = scope(vec![
            rule(Effect::Allow, "name:node_modules"),
            rule(Effect::Deny, "name:.ssh"),
        ]);
        assert_eq!(
            scope.verdict(&at("/home/me/p/node_modules")),
            Verdict::Allowed
        );
        assert_eq!(
            scope.verdict(&at("/home/me/.ssh/node_modules")),
            Verdict::Denied(DenyWhy::Rule)
        );
        assert_eq!(scope.entry(&at("/home/me/p")), Entry::Enter);
    }

    #[test]
    fn an_allowed_name_counts_only_below_the_root() {
        // `me` is a part of the root's own path: it does not open the home.
        let scope = scope(vec![rule(Effect::Allow, "name:me")]);
        assert_eq!(
            scope.verdict(&at("/home/me/projects/x")),
            Verdict::Denied(DenyWhy::NoAllow)
        );
        assert_eq!(scope.verdict(&at("/home/me/projects/me")), Verdict::Allowed);
        assert_eq!(
            scope.verdict(&at("/home/me/projects/me/x")),
            Verdict::Allowed
        );
    }

    #[test]
    fn a_glob_matches_names_and_depths() {
        let scope = scope(vec![rule(Effect::Allow, "glob:/home/me/Library/Caches/*")]);
        assert_eq!(
            scope.verdict(&at("/home/me/Library/Caches/com.x")),
            Verdict::Allowed
        );
        assert_eq!(
            scope.verdict(&at("/home/me/Library/Caches/com.x/deep")),
            Verdict::Allowed
        );
        assert_eq!(
            scope.verdict(&at("/home/me/Library/Caches")),
            Verdict::Denied(DenyWhy::NoAllow)
        );
        assert_eq!(scope.entry(&at("/home/me/Library")), Entry::Enter);
        assert_eq!(
            scope.entry(&at("/home/me/Library/Other")),
            Entry::Skip(DenyWhy::NoAllow)
        );
        let deep = Pattern::parse("glob:/a/**/target").unwrap();
        assert!(deep.matches(&at("/a/target")));
        assert!(deep.matches(&at("/a/x/y/target")));
        assert!(!deep.matches(&at("/a/x/y")));
        assert!(wildcard("b?ild*", "build-x"));
        assert!(!wildcard("b?ild", "bild"));
    }

    #[test]
    fn a_walk_starts_at_the_fixed_place_of_each_allow_rule() {
        let fixed = scope(vec![
            rule(Effect::Allow, "/home/me/projects"),
            rule(Effect::Allow, "/home/me/projects/a"),
            rule(Effect::Allow, "/home/me/.cargo/registry"),
            rule(Effect::Allow, "glob:/home/me/Library/Caches/*"),
            rule(Effect::Allow, "/srv"),
            rule(Effect::Deny, "/home/me/.cargo"),
        ]);
        assert_eq!(
            fixed.starts(),
            [
                at("/home/me/.cargo/registry"),
                at("/home/me/Library/Caches"),
                at("/home/me/projects"),
            ]
        );
        // A name rule can match anywhere: the walk starts at the root.
        let named = scope(vec![
            rule(Effect::Allow, "name:node_modules"),
            rule(Effect::Allow, "/home/me/projects"),
        ]);
        assert_eq!(named.starts(), [at("/home/me")]);
        assert!(scope(Vec::new()).starts().is_empty());
    }

    #[test]
    fn a_closed_place_inside_is_told_from_the_rules_and_the_path() {
        let scope = scope(vec![
            rule(Effect::Allow, "/home/me"),
            rule(Effect::Deny, "/home/me/p/target/keep"),
            rule(Effect::Deny, "glob:/home/me/q/*/secret"),
            rule(Effect::Deny, "name:.ssh"),
        ]);
        assert!(scope.closes_inside(&at("/home/me/p/target")));
        assert!(scope.closes_inside(&at("/home/me/q/node_modules")));
        assert!(!scope.closes_inside(&at("/home/me/r/target")));
        assert!(!scope.closes_inside(&at("/home/me/p/target/keep")));
        // Above a protected place: `Library` holds `Library/Mail`.
        assert!(scope.closes_inside(&at("/home/me/Library")));
    }
}
