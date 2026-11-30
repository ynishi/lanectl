//! Keeps: a place whose build output must not be removed.
//!
//! A keep is a person's (or a setting's) word that the build output of a
//! place stays. The place is a path, and the answer to "does this keep cover
//! that workspace" is a question about paths, so an adapter answers it for one
//! keep and one workspace ([`KeepRelation`]); this module decides everything
//! else.
//!
//! ```text
//!   settings  cleanup.keep = [path, ..]        ──> Keep::Settings { path }        (never stored)
//!   lanectl keep <dir> [--until ..] [--owner ..] ─> Keeps::declare ──> DeclaredKeep  (stored; one per (path, owner))
//!   lanectl unkeep <dir> [--owner ..]            ─> Keeps::unkeep  ──> Unkept { removed, standing }
//!
//!   Keeps::new(stored, settings) ──in_force(now)──> the keeps that count now
//!        │ for each: WorkspaceInspector::keep_relation(workspace, keep)   (the adapter: paths)
//!        ▼
//!   KeepAnswer::of([(keep, KeepRelation)])  ──> Covers(KeepRef) | Unknown(KeepRef) | Inside(keeps) | NotCovered
//!        │
//!        ▼
//!   plan(.., Findings { keep, .. }, ..)
//!        Covers ──> Keep(Declared(ref))     Unknown(ref) ──> Keep(KeepUnknown(ref))
//!        Inside(keeps) ──> go on                   (Boundaries::of(keep, group): the keeps are boundaries)
//! ```
//!
//! # Invariants
//!
//! - A keep is one of two kinds by origin. [`Keep::Settings`] is one line of
//!   `cleanup.keep`; it is made each time the settings are read and is never
//!   stored, so it cannot outlive the line. [`Keep::Declared`] is what
//!   `lanectl keep` put in the store. The store takes a [`DeclaredKeep`] and
//!   nothing else, so a settings keep cannot be written by mistake.
//! - There is one declaration for each (path, owner). [`Keeps::declare`] is the
//!   one place that decides it: declaring a path again by the same owner gives
//!   the stored declaration back with its new `until` (and the same id, so a
//!   reference to it still holds); another owner's declaration of the path
//!   stands beside it.
//! - [`Keeps::in_force`] is the one place that decides which keeps count: a
//!   keep with an `until` counts while `until` is later than now, and a keep
//!   without one, and every settings keep, always counts. A keep that has
//!   expired is treated as if it were not there.
//! - What an adapter says of one keep and one workspace is a
//!   [`KeepRelation`]. A keep path that does not exist now is not
//!   [`Unknown`](KeepRelation::Unknown): it covers no workspace that exists
//!   ([`Apart`](KeepRelation::Apart), or [`Inside`](KeepRelation::Inside) a
//!   workspace it is written under). `Unknown` is for a path that could not
//!   be read, and it keeps the workspace.
//! - [`KeepAnswer::of`] is the one place that puts the relations of every keep
//!   in force into one answer, strongest first: [`Covers`](KeepAnswer::Covers)
//!   (the first keep given that covers) over [`Unknown`](KeepAnswer::Unknown)
//!   (the first keep given whose path could not be read, named so that a report
//!   can say which) over [`Inside`](KeepAnswer::Inside) (all the keeps inside,
//!   with their paths) over [`NotCovered`](KeepAnswer::NotCovered). Which
//!   keep is named changes what a report says, not whether the workspace is
//!   kept.
//! - [`Keeps::superseded_by`] is the one place that decides which keeps a
//!   workspace was judged against over two looks: the later look's, and the
//!   earlier look's that the later does not name.
//! - A [`KeepPath`] is text the domain does not look into, like a
//!   [`WorkspaceKey`](crate::domain::ids::WorkspaceKey). That it is absolute
//!   and how two paths relate are the entry's and the adapter's, which have
//!   the platform.

use core::fmt;

use super::super::ids::{InvalidName, KeepId, OwnerName, OwnerQuery};
use super::super::time::Timestamp;

/// The path a keep names, as text. It is not empty.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeepPath(String);

impl KeepPath {
    /// Wraps a path the entry has made absolute and written the same way every
    /// time (no trailing separator).
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when `raw` is empty.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty { kind: "keep path" });
        }
        Ok(Self(raw))
    }

    /// The path as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for KeepPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A keep that `lanectl keep` put in the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredKeep {
    /// The surrogate key of the declaration.
    pub id: KeepId,
    /// The place whose output stays.
    pub path: KeepPath,
    /// Who asked for it.
    pub owner: OwnerName,
    /// When it was declared (the last time, for a path declared again).
    pub at: Timestamp,
    /// When it ends; `None` when it does not.
    pub until: Option<Timestamp>,
}

/// A place whose build output stays, by where the word came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keep {
    /// One line of the setting `cleanup.keep`. Never stored.
    Settings {
        /// The place whose output stays.
        path: KeepPath,
    },
    /// A declaration `lanectl keep` put in the store.
    Declared(DeclaredKeep),
}

impl Keep {
    /// The place whose output stays.
    pub fn path(&self) -> &KeepPath {
        match self {
            Self::Settings { path } => path,
            Self::Declared(declared) => &declared.path,
        }
    }

    /// Who asked for it; `None` for a line of the settings.
    pub fn owner(&self) -> Option<&OwnerName> {
        match self {
            Self::Settings { .. } => None,
            Self::Declared(declared) => Some(&declared.owner),
        }
    }

    /// When it ends; `None` when it does not (a settings keep never does).
    pub fn until(&self) -> Option<Timestamp> {
        match self {
            Self::Settings { .. } => None,
            Self::Declared(declared) => declared.until,
        }
    }

    /// The value that points at this keep.
    pub fn reference(&self) -> KeepRef {
        match self {
            Self::Settings { path } => KeepRef::Settings(path.clone()),
            Self::Declared(declared) => KeepRef::Declared(declared.id),
        }
    }

    /// Whether `reference` points at this keep.
    pub fn named_by(&self, reference: &KeepRef) -> bool {
        self.reference() == *reference
    }

    fn in_force(&self, now: Timestamp) -> bool {
        self.until().is_none_or(|until| until > now)
    }
}

/// Which keep: what [`KeepAnswer::Covers`] and
/// [`KeepReason::Declared`](super::KeepReason::Declared) carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeepRef {
    /// The line of the settings that names this path.
    Settings(KeepPath),
    /// The declaration with this id.
    Declared(KeepId),
}

/// What [`Keeps::find`] made of a reference: the keep it names among those
/// judged, or the reference alone. A report shows an unlisted reference by what
/// the reference carries (the path of a settings line, the id of a declared
/// keep), the same in every form it is shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepLookup<'a> {
    /// The keep the reference names.
    Found(&'a Keep),
    /// No keep among those judged is named by this reference.
    Unlisted(&'a KeepRef),
}

/// How one keep and one workspace stand to each other, as an adapter reads
/// the paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepRelation {
    /// The keep is the workspace or contains it.
    Covers,
    /// The keep is inside the workspace.
    Inside,
    /// Neither contains the other (a keep path that does not exist now is
    /// compared as written).
    Apart,
    /// The path could not be read; the workspace is kept for it, and the report
    /// names this keep.
    Unknown,
}

impl KeepRelation {
    /// Each keep with the relation the adapter gave it, in order. The adapter
    /// gives one relation for each keep; a keep it gave none for is
    /// [`Unknown`](Self::Unknown), so a missing answer keeps the workspace and
    /// never lets it go, and an extra answer is dropped.
    pub fn pair_up(keeps: &[Keep], relations: Vec<Self>) -> Vec<(Keep, Self)> {
        let given = relations
            .into_iter()
            .chain(core::iter::repeat(Self::Unknown));
        keeps.iter().cloned().zip(given).collect()
    }
}

/// What all the keeps in force say of one workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeepAnswer {
    /// A keep is the workspace or contains it; this one.
    Covers(KeepRef),
    /// No keep covers it, and these are inside it. They carry their paths:
    /// what is kept within a workspace is bounded by them, and the cleaning of
    /// the rest of the workspace goes around them
    /// ([`Boundaries::of`](super::Boundaries::of)).
    Inside(Vec<Keep>),
    /// No keep in force is near it.
    NotCovered,
    /// Whether a keep covers it could not be told, because the path of this
    /// keep (the first such one) could not be read.
    Unknown(KeepRef),
}

impl KeepAnswer {
    /// Puts the relation of each keep in force to one workspace into one
    /// answer, strongest first: `Covers` (the first one given), `Unknown` (the
    /// first one given), `Inside` (all of them), `NotCovered`.
    pub fn of(pairs: impl IntoIterator<Item = (Keep, KeepRelation)>) -> Self {
        let mut unknown = None;
        let mut inside = Vec::new();
        for (keep, relation) in pairs {
            match relation {
                KeepRelation::Covers => return Self::Covers(keep.reference()),
                KeepRelation::Unknown => {
                    unknown.get_or_insert_with(|| keep.reference());
                }
                KeepRelation::Inside => inside.push(keep),
                KeepRelation::Apart => {}
            }
        }
        match unknown {
            Some(reference) => Self::Unknown(reference),
            None if inside.is_empty() => Self::NotCovered,
            None => Self::Inside(inside),
        }
    }
}

/// The keeps of one moment: the declarations in the store and the lines of
/// the settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keeps(Vec<Keep>);

/// What declaring a keep did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    /// The declaration to store.
    pub keep: DeclaredKeep,
    /// The declaration of the same path by the same owner that this replaces.
    pub replaced: Option<DeclaredKeep>,
}

/// What removing a declaration found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unkept {
    /// The declaration to remove from the store; `None` when that owner had
    /// none on the path.
    pub removed: Option<DeclaredKeep>,
    /// The keeps in force that still name the path after it: other owners'
    /// declarations and the settings'.
    pub standing: Vec<Keep>,
}

/// Why a keep was not declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotDeclared {
    /// `until` is not later than now, so the keep would never count.
    UntilNotAfterNow,
}

impl Keeps {
    /// The declarations in the store, then the lines of the settings. A line
    /// of the settings that is listed twice is one keep.
    pub fn new(
        declared: impl IntoIterator<Item = DeclaredKeep>,
        from_settings: impl IntoIterator<Item = KeepPath>,
    ) -> Self {
        let mut keeps: Vec<Keep> = declared.into_iter().map(Keep::Declared).collect();
        for path in from_settings {
            let keep = Keep::Settings { path };
            if !keeps.contains(&keep) {
                keeps.push(keep);
            }
        }
        Self(keeps)
    }

    /// Every keep, in force or not, in the order given to [`new`](Self::new).
    pub fn all(&self) -> &[Keep] {
        &self.0
    }

    /// The keeps that count at `now`. This is the one place that decides it.
    pub fn in_force(&self, now: Timestamp) -> Self {
        Self(
            self.0
                .iter()
                .filter(|keep| keep.in_force(now))
                .cloned()
                .collect(),
        )
    }

    /// The keep `reference` points at, or the reference itself when no keep
    /// among these is named by it. This is the one place that finds a keep by
    /// its reference, and what a reference that names none carries is all a
    /// report has of it ([`KeepLookup::Unlisted`]).
    pub fn find<'a>(&'a self, reference: &'a KeepRef) -> KeepLookup<'a> {
        self.0
            .iter()
            .find(|keep| keep.named_by(reference))
            .map_or(KeepLookup::Unlisted(reference), KeepLookup::Found)
    }

    /// The keeps a workspace was judged against over two looks: the earlier
    /// look's that the later one does not name, then all of the later one's
    /// (the later read is the newer, so a keep declared again in between has its
    /// new end). This is the one place that decides it.
    pub fn superseded_by(&self, later: Self) -> Self {
        let mut all: Vec<Keep> = self
            .0
            .iter()
            .filter(|keep| matches!(later.find(&keep.reference()), KeepLookup::Unlisted(_)))
            .cloned()
            .collect();
        all.extend(later.0);
        Self(all)
    }

    /// Declares `path` for `owner` at `at`. This is the one place that decides
    /// what a declaration does to the ones there are: the owner's declaration
    /// of the same path is replaced (its `until`, and `at`, are the new ones,
    /// and its id stays); another owner's stands beside it.
    ///
    /// # Errors
    ///
    /// [`NotDeclared::UntilNotAfterNow`] when `until` is not later than `at`.
    pub fn declare(
        &self,
        id: KeepId,
        path: KeepPath,
        owner: OwnerName,
        at: Timestamp,
        until: Option<Timestamp>,
    ) -> Result<Declaration, NotDeclared> {
        if until.is_some_and(|until| until <= at) {
            return Err(NotDeclared::UntilNotAfterNow);
        }
        let replaced = self.declared_by(&path, &owner).cloned();
        let id = replaced.as_ref().map_or(id, |before| before.id);
        Ok(Declaration {
            keep: DeclaredKeep {
                id,
                path,
                owner,
                at,
                until,
            },
            replaced,
        })
    }

    /// What `owner` removing their declaration of `path` at `now` does, and
    /// which keeps still name the path. This is the one place that decides it.
    pub fn unkeep(&self, path: &KeepPath, owner: &OwnerQuery, now: Timestamp) -> Unkept {
        let removed = self
            .declared_where(path, |declared| owner.matches(declared))
            .cloned();
        let standing = self
            .0
            .iter()
            .filter(|keep| keep.path() == path && keep.in_force(now))
            .filter(|keep| match (&removed, keep) {
                (Some(gone), Keep::Declared(declared)) => declared.id != gone.id,
                _ => true,
            })
            .cloned()
            .collect();
        Unkept { removed, standing }
    }

    fn declared_by(&self, path: &KeepPath, owner: &OwnerName) -> Option<&DeclaredKeep> {
        self.declared_where(path, |declared| declared == owner)
    }

    fn declared_where(
        &self,
        path: &KeepPath,
        owner_is: impl Fn(&OwnerName) -> bool,
    ) -> Option<&DeclaredKeep> {
        self.0.iter().find_map(|keep| match keep {
            Keep::Declared(declared) if declared.path == *path && owner_is(&declared.owner) => {
                Some(declared)
            }
            Keep::Declared(_) | Keep::Settings { .. } => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, name, owner_query};
    use uuid::Uuid;

    fn path(raw: &str) -> KeepPath {
        KeepPath::new(raw).unwrap()
    }

    fn id(n: u128) -> KeepId {
        KeepId::new(Uuid::from_u128(n))
    }

    fn declared(n: u128, raw: &str, owner: &str, until: Option<i64>) -> DeclaredKeep {
        DeclaredKeep {
            id: id(n),
            path: path(raw),
            owner: name(owner),
            at: at(1),
            until: until.map(at),
        }
    }

    fn settings(raw: &str) -> Keep {
        Keep::Settings { path: path(raw) }
    }

    #[test]
    fn a_keep_path_is_text_that_is_not_empty() {
        assert_eq!(path("/work/a").as_str(), "/work/a");
        assert_eq!(path("/work/a").to_string(), "/work/a");
        assert_eq!(
            KeepPath::new("").unwrap_err(),
            InvalidName::Empty { kind: "keep path" }
        );
    }

    #[test]
    fn a_keep_says_its_path_its_owner_its_end_and_what_points_at_it() {
        let line = settings("/work/a");
        assert_eq!(line.path(), &path("/work/a"));
        assert_eq!(line.owner(), None);
        assert_eq!(line.until(), None);
        assert_eq!(line.reference(), KeepRef::Settings(path("/work/a")));
        let one = Keep::Declared(declared(1, "/work/b", "alpha", Some(50)));
        assert_eq!(one.path(), &path("/work/b"));
        assert_eq!(one.owner(), Some(&name("alpha")));
        assert_eq!(one.until(), Some(at(50)));
        assert_eq!(one.reference(), KeepRef::Declared(id(1)));
    }

    #[test]
    fn a_keep_counts_until_its_end_and_a_keep_without_an_end_and_a_setting_always_count() {
        let keeps = Keeps::new(
            [
                declared(1, "/w/a", "alpha", Some(100)),
                declared(2, "/w/b", "alpha", None),
            ],
            [path("/w/c")],
        );
        let ids = |now: i64| -> Vec<KeepRef> {
            keeps
                .in_force(at(now))
                .all()
                .iter()
                .map(Keep::reference)
                .collect()
        };
        let all = vec![
            KeepRef::Declared(id(1)),
            KeepRef::Declared(id(2)),
            KeepRef::Settings(path("/w/c")),
        ];
        assert_eq!(ids(99), all);
        // The end is the first moment the keep no longer counts.
        assert_eq!(ids(100), all[1..]);
        assert_eq!(ids(1_000_000), all[1..]);
    }

    #[test]
    fn a_line_of_the_settings_listed_twice_is_one_keep() {
        let keeps = Keeps::new([], [path("/w/a"), path("/w/b"), path("/w/a")]);
        assert_eq!(keeps.all(), [settings("/w/a"), settings("/w/b")]);
    }

    #[test]
    fn a_reference_finds_the_keep_it_points_at() {
        let keeps = Keeps::new([declared(1, "/w/a", "alpha", None)], [path("/w/b")]);
        let one = KeepRef::Declared(id(1));
        let KeepLookup::Found(found) = keeps.find(&one) else {
            panic!("the declaration is among the keeps");
        };
        assert_eq!(found.path(), &path("/w/a"));
        let on_line = KeepRef::Settings(path("/w/b"));
        let line = settings("/w/b");
        assert_eq!(keeps.find(&on_line), KeepLookup::Found(&line));
        let missing = KeepRef::Declared(id(9));
        assert_eq!(keeps.find(&missing), KeepLookup::Unlisted(&missing));
        let elsewhere = KeepRef::Settings(path("/w/zz"));
        assert_eq!(keeps.find(&elsewhere), KeepLookup::Unlisted(&elsewhere));
    }

    #[test]
    fn the_same_owner_declaring_a_path_again_replaces_it_and_keeps_its_id() {
        let keeps = Keeps::new([declared(1, "/w/a", "alpha", Some(100))], []);
        let again = keeps
            .declare(id(7), path("/w/a"), name("alpha"), at(50), None)
            .unwrap();
        assert_eq!(again.keep.id, id(1));
        assert_eq!(again.keep.until, None);
        assert_eq!(again.keep.at, at(50));
        assert_eq!(
            again.replaced,
            Some(declared(1, "/w/a", "alpha", Some(100)))
        );
    }

    #[test]
    fn another_owner_or_another_path_is_a_declaration_of_its_own() {
        let keeps = Keeps::new([declared(1, "/w/a", "alpha", None)], []);
        let other_owner = keeps
            .declare(id(7), path("/w/a"), name("beta"), at(5), None)
            .unwrap();
        assert_eq!(other_owner.keep.id, id(7));
        assert_eq!(other_owner.replaced, None);
        let other_path = keeps
            .declare(id(8), path("/w/b"), name("alpha"), at(5), None)
            .unwrap();
        assert_eq!(other_path.keep.id, id(8));
        assert_eq!(other_path.replaced, None);
    }

    #[test]
    fn a_keep_that_would_already_be_over_is_not_declared() {
        let keeps = Keeps::new([], []);
        for until in [at(10), at(9)] {
            let refused = keeps.declare(id(1), path("/w"), name("a"), at(10), Some(until));
            assert_eq!(refused, Err(NotDeclared::UntilNotAfterNow));
        }
        let ok = keeps.declare(id(1), path("/w"), name("a"), at(10), Some(at(11)));
        assert!(ok.is_ok());
    }

    #[test]
    fn unkeep_removes_only_that_owners_declaration_and_says_what_still_stands() {
        let keeps = Keeps::new(
            [
                declared(1, "/w/a", "alpha", None),
                declared(2, "/w/a", "beta", Some(500)),
                declared(3, "/w/a", "gamma", Some(5)),
                declared(4, "/w/b", "alpha", None),
            ],
            [path("/w/a")],
        );
        let done = keeps.unkeep(&path("/w/a"), &owner_query("alpha"), at(10));
        assert_eq!(done.removed, Some(declared(1, "/w/a", "alpha", None)));
        // beta's still counts; gamma's ended at 5; the settings line stands.
        assert_eq!(
            done.standing,
            [
                Keep::Declared(declared(2, "/w/a", "beta", Some(500))),
                settings("/w/a")
            ]
        );
    }

    #[test]
    fn a_declaration_under_the_default_form_of_a_name_is_taken_back_by_that_name_only() {
        let old = DeclaredKeep {
            owner: OwnerName::restore("run-123").unwrap(),
            ..declared(1, "/w/a", "alpha", None)
        };
        let keeps = Keeps::new([old.clone()], []);
        let done = keeps.unkeep(&path("/w/a"), &owner_query("run-123"), at(10));
        assert_eq!(done.removed, Some(old));
        let other = keeps.unkeep(&path("/w/a"), &owner_query("run-124"), at(10));
        assert_eq!(other.removed, None);
    }

    #[test]
    fn unkeep_of_nothing_removes_nothing_and_still_says_what_stands() {
        let keeps = Keeps::new([declared(2, "/w/a", "beta", None)], []);
        let done = keeps.unkeep(&path("/w/a"), &owner_query("alpha"), at(10));
        assert_eq!(done.removed, None);
        assert_eq!(
            done.standing,
            [Keep::Declared(declared(2, "/w/a", "beta", None))]
        );
        let elsewhere = keeps.unkeep(&path("/w/zz"), &owner_query("alpha"), at(10));
        assert_eq!(elsewhere.removed, None);
        assert!(elsewhere.standing.is_empty());
    }

    #[test]
    fn a_declaration_that_has_ended_is_still_removed_but_does_not_stand() {
        let keeps = Keeps::new([declared(1, "/w/a", "alpha", Some(5))], []);
        let done = keeps.unkeep(&path("/w/a"), &owner_query("alpha"), at(10));
        assert_eq!(done.removed, Some(declared(1, "/w/a", "alpha", Some(5))));
        assert!(done.standing.is_empty());
    }

    fn pair(keep: Keep, relation: KeepRelation) -> (Keep, KeepRelation) {
        (keep, relation)
    }

    #[test]
    fn no_keep_or_only_distant_ones_cover_nothing() {
        assert_eq!(KeepAnswer::of([]), KeepAnswer::NotCovered);
        let apart = [pair(settings("/w/x"), KeepRelation::Apart)];
        assert_eq!(KeepAnswer::of(apart), KeepAnswer::NotCovered);
    }

    #[test]
    fn the_answer_is_the_strongest_relation_covers_then_unknown_then_inside() {
        let inside = pair(settings("/w/a/in"), KeepRelation::Inside);
        let unknown = pair(settings("/w/u"), KeepRelation::Unknown);
        let covers = pair(settings("/w/a"), KeepRelation::Covers);
        let apart = pair(settings("/w/x"), KeepRelation::Apart);
        let all = [
            inside.clone(),
            unknown.clone(),
            covers.clone(),
            apart.clone(),
        ];
        assert_eq!(
            KeepAnswer::of(all),
            KeepAnswer::Covers(KeepRef::Settings(path("/w/a")))
        );
        let without_covers = [inside.clone(), unknown.clone(), apart.clone()];
        assert_eq!(
            KeepAnswer::of(without_covers),
            KeepAnswer::Unknown(KeepRef::Settings(path("/w/u")))
        );
        assert_eq!(
            KeepAnswer::of([apart, inside.clone()]),
            KeepAnswer::Inside(vec![inside.0])
        );
    }

    #[test]
    fn the_first_covering_keep_given_is_the_one_named() {
        let first = pair(
            Keep::Declared(declared(1, "/w", "alpha", None)),
            KeepRelation::Covers,
        );
        let second = pair(settings("/w/a"), KeepRelation::Covers);
        assert_eq!(
            KeepAnswer::of([first, second]),
            KeepAnswer::Covers(KeepRef::Declared(id(1)))
        );
    }

    #[test]
    fn every_keep_inside_is_carried_with_its_path_in_the_order_given() {
        let one = settings("/w/a/one");
        let two = Keep::Declared(declared(2, "/w/a/two", "alpha", None));
        let answer = KeepAnswer::of([
            pair(one.clone(), KeepRelation::Inside),
            pair(two.clone(), KeepRelation::Inside),
        ]);
        assert_eq!(answer, KeepAnswer::Inside(vec![one, two]));
    }

    #[test]
    fn a_keep_the_adapter_gave_no_relation_for_is_unknown_and_an_extra_relation_is_dropped() {
        let keeps = [settings("/w/a"), settings("/w/b")];
        let short = KeepRelation::pair_up(&keeps, vec![KeepRelation::Apart]);
        assert_eq!(
            short,
            [
                (settings("/w/a"), KeepRelation::Apart),
                (settings("/w/b"), KeepRelation::Unknown)
            ]
        );
        let long = KeepRelation::pair_up(
            &keeps[..1],
            vec![KeepRelation::Inside, KeepRelation::Covers],
        );
        assert_eq!(long, [(settings("/w/a"), KeepRelation::Inside)]);
        assert_eq!(
            KeepAnswer::of(short),
            KeepAnswer::Unknown(KeepRef::Settings(path("/w/b")))
        );
    }

    #[test]
    fn the_first_keep_that_could_not_be_read_is_the_one_named() {
        let first = Keep::Declared(declared(1, "/w/a", "alpha", None));
        let second = settings("/w/b");
        let answer = KeepAnswer::of([
            pair(settings("/w/x"), KeepRelation::Apart),
            pair(first, KeepRelation::Unknown),
            pair(second, KeepRelation::Unknown),
        ]);
        assert_eq!(answer, KeepAnswer::Unknown(KeepRef::Declared(id(1))));
    }

    #[test]
    fn a_workspace_judged_over_two_looks_has_the_later_keeps_and_the_earlier_ones_not_named_again()
    {
        let earlier = Keeps::new(
            [
                declared(1, "/w/a", "alpha", Some(100)),
                declared(2, "/w/b", "alpha", None),
            ],
            [path("/w/c")],
        );
        let later = Keeps::new(
            [
                declared(1, "/w/a", "alpha", None),
                declared(3, "/w/d", "beta", None),
            ],
            [],
        );
        let both = earlier.superseded_by(later);
        assert_eq!(
            both.all(),
            [
                Keep::Declared(declared(2, "/w/b", "alpha", None)),
                settings("/w/c"),
                Keep::Declared(declared(1, "/w/a", "alpha", None)),
                Keep::Declared(declared(3, "/w/d", "beta", None)),
            ]
        );
        assert_eq!(
            Keeps::default().superseded_by(Keeps::default()),
            Keeps::default()
        );
    }
}
