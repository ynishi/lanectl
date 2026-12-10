//! Whether a work copy is removed whole, in two steps: a candidate before any
//! hold, and the allowance to remove under a hold that was written to the
//! store (requirement REQ-35, decision DEC-33).
//!
//! ```text
//!   plan_remove(&Removable, &RemoveFacts, now) ──> RemovePlan::{ Candidate(RemoveCandidate) | Keep(StayWhy) }
//!        the order, the first that decides is the answer, and a doubt keeps the copy:
//!          1 the place of the root, its key, the keeps    Missing | NotPlainDir | Overlaps | PlaceUnknown | KeyUnread | Kept | KeepInside | KeepUnknown
//!          2 the volume of a disk alert                   OtherVolume | VolumeUnknown
//!          3 the walk of the root (its size)              Unreadable
//!          4 another work tree inside                     InnerWorkTree
//!          5 processes inside                             ProcessesInside | InsideUnknown
//!          6 the owner                                    HolderUnread | HolderActive | HolderUnknown
//!          7 the grace                                    InGrace { ended, until }     (the end of the grace itself is a candidate)
//!   RemoveCandidate::confirm(self, &HoldReceipt, &RecheckFacts, work_budget, now) ──> Ok(WholeRemoval) | Err(StayWhy)
//!        the hold is the one of the candidate's key                                   NotHeld
//!        the root is spelt as it was                                                  KeyUnread | RootMoved
//!        the same checks of the fast facts, read again, by the same functions         (1, 5, 6 and 7 above)
//!        the hold has time left for the removal                                       NoRoom
//! ```
//!
//! # Invariants
//!
//! - There is one entry for each of the two questions, and the caller matches
//!   on what it returns: [`plan_remove`] says whether a copy is a candidate
//!   (nothing is removed on its word), [`RemoveCandidate::confirm`] whether a
//!   candidate may be removed now, under the hold. Both look at the fast facts
//!   ([`RecheckFacts`]) through the same private functions, so what keeps a
//!   copy before the hold keeps it under the hold.
//! - A [`WholeRemoval`] is made by [`RemoveCandidate::confirm`] alone: its
//!   fields are private and it is not `Clone`, so there is no allowance to be
//!   forged, and one allowance removes one copy once (the port that removes
//!   takes it by value).
//! - [`RemoveFacts`] has every fact, so a caller cannot forget to read one. A
//!   fact that could not be read, or that could not be told, is a value
//!   ([`Read::Failed`], [`Inside::Unknown`], [`Inner::Unknown`],
//!   [`RootPlace::Unknown`], [`HolderEnd::Unknown`]) and keeps the copy.
//! - The walk of the whole root (its size, another work tree inside) is done
//!   once, before the hold. Under the hold only what changes fast is read
//!   again.
//! - Nothing here reads the file system, a process or the clock, and no path
//!   text is compared: the root is a key the adapter spelt, compared for
//!   equality, and where the root stands is an answer of the adapter.
//!
//! # Errors
//!
//! None: a copy that stays says why ([`StayWhy`]).

use super::holder::{HolderDoubt, HolderEnd};
use super::ledger::Removable;
use super::place::{OverlapWith, PlaceProblem, RootPlace};
use crate::domain::cleanup::{KeepAnswer, KeepRef, KeptWhole, VolumeAnswer, VolumeFinding};
use crate::domain::guard::{Inside, InsideDoubt};
use crate::domain::health::Bytes;
use crate::domain::ids::{HoldingName, WorkspaceKey};
use crate::domain::queue::HoldReceipt;
use crate::domain::time::{Span, Timestamp};
use crate::domain::worktree::{Inner, Read, hold_has_room};

/// What changes fast, and is read again under the hold: no walk of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecheckFacts {
    /// The root spelt as a workspace key is spelt, as `WorkspaceInspector::resolve_dir`
    /// spells it now: the one reader of that spelling.
    pub key: Read<WorkspaceKey>,
    /// Where the root stands.
    pub place: RootPlace,
    /// What the keeps in force say of the root.
    pub keep: KeepAnswer,
    /// Which processes work inside the root.
    pub inside: Inside,
    /// Whether the owner has ended, and when; [`Read::Failed`] when the store
    /// could not be read.
    pub holder: Read<HolderEnd>,
}

/// What the app read for a removable work copy before any hold. Every field is
/// always read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveFacts {
    /// What is read again under the hold.
    pub recheck: RecheckFacts,
    /// What the whole root takes: the walk of all of it.
    pub size: Read<Bytes>,
    /// Whether another work tree is inside the root.
    pub inner: Inner,
    /// Whether the root is on the volume a disk alert is about:
    /// [`VolumeFinding::NotNeeded`] when the run is not over a volume.
    pub volume: VolumeFinding,
}

/// Why a work copy stays.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum StayWhy {
    /// Nothing is at the root: there is nothing to remove.
    Missing,
    /// The root is a link, a file or something else that is not a directory.
    NotPlainDir,
    /// The root overlaps another holding's root, a workspace lanectl knows (a
    /// work copy is asked against none, so it is never this), or a directory
    /// lanectl never removes.
    Overlaps(OverlapWith),
    /// Where the root stands could not be told.
    PlaceUnknown,
    /// A keep covers the root.
    Kept(KeepRef),
    /// Keeps lie inside the root, and a removal of all of it would go through
    /// them.
    KeepInside(Vec<KeepRef>),
    /// Whether a keep covers the root could not be told, for this keep.
    KeepUnknown(KeepRef),
    /// The root is on another volume than the one a disk alert is about.
    OtherVolume,
    /// Which volume the root is on could not be told.
    VolumeUnknown,
    /// The walk of the root failed, so its size and what is in it are not known.
    Unreadable,
    /// Another work tree is, or may be, inside the root.
    InnerWorkTree(Inner),
    /// This many processes work inside the root.
    ProcessesInside(u32),
    /// Which processes work inside the root could not be told.
    InsideUnknown(InsideDoubt),
    /// The owner has not ended.
    HolderActive,
    /// Whether the owner has ended could not be told.
    HolderUnknown(HolderDoubt),
    /// The store could not be read for the owner.
    HolderUnread,
    /// The owner ended, and the grace has not passed.
    InGrace {
        /// When the owner ended.
        ended: Timestamp,
        /// When the grace passes.
        until: Timestamp,
    },
    /// The key of the root could not be spelt.
    KeyUnread,
    /// The hold the receipt is for is not the hold of the candidate's root.
    NotHeld,
    /// Under the hold, the root is spelt otherwise than when it was planned:
    /// it moved, or a link on the way was changed.
    RootMoved,
    /// The hold has too little time left for a removal.
    NoRoom,
}

impl From<PlaceProblem> for StayWhy {
    /// What a place with a problem is, as the reason a work copy stays: the
    /// one mapping from [`PlaceProblem::of`].
    fn from(problem: PlaceProblem) -> Self {
        match problem {
            PlaceProblem::Missing => Self::Missing,
            PlaceProblem::NotPlainDir => Self::NotPlainDir,
            PlaceProblem::Overlaps(with) => Self::Overlaps(with),
            PlaceProblem::Unknown => Self::PlaceUnknown,
        }
    }
}

impl From<KeptWhole> for StayWhy {
    /// What [`KeepAnswer::whole`] decided, as the reason a work copy stays.
    fn from(kept: KeptWhole) -> Self {
        match kept {
            KeptWhole::Covers(keep) => Self::Kept(keep),
            KeptWhole::Unknown(keep) => Self::KeepUnknown(keep),
            KeptWhole::Inside(keeps) => Self::KeepInside(keeps.into()),
        }
    }
}

/// A work copy that [`plan_remove`] found removable: not yet allowed to be
/// removed. It keeps what the walk found (the size) for the confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveCandidate {
    holding: HoldingName,
    root_key: WorkspaceKey,
    grace: Span,
    size: Bytes,
}

impl RemoveCandidate {
    /// The holding.
    pub fn holding(&self) -> &HoldingName {
        &self.holding
    }

    /// The root as a workspace key: what a hold is taken for.
    pub fn root_key(&self) -> &WorkspaceKey {
        &self.root_key
    }

    /// What the root took when it was walked.
    pub fn size(&self) -> Bytes {
        self.size
    }
}

/// The allowance to remove one work copy whole: made only by
/// [`RemoveCandidate::confirm`], under a hold that was written to the store, and
/// consumed by the port that removes (`Cleaner::remove_whole`). It is not
/// `Clone` and its fields are private, so it cannot be copied or made:
///
/// ```compile_fail
/// use lanectl_core::domain::holding::WholeRemoval;
/// use lanectl_core::domain::health::Bytes;
/// use lanectl_core::domain::ids::{HoldingName, WorkspaceKey};
///
/// fn forge(holding: HoldingName, root_key: WorkspaceKey) -> WholeRemoval {
///     WholeRemoval { holding, root_key, size: Bytes::new(0), unplaced: 0 }
/// }
/// ```
///
/// ```compile_fail
/// use lanectl_core::domain::holding::WholeRemoval;
///
/// fn twice(removal: WholeRemoval) -> (WholeRemoval, WholeRemoval) {
///     (removal.clone(), removal)
/// }
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct WholeRemoval {
    holding: HoldingName,
    root_key: WorkspaceKey,
    size: Bytes,
    unplaced: u32,
}

impl WholeRemoval {
    /// The holding.
    pub fn holding(&self) -> &HoldingName {
        &self.holding
    }

    /// The root, the key of the directory that is removed.
    pub fn root_key(&self) -> &WorkspaceKey {
        &self.root_key
    }

    /// What the root took when it was walked.
    pub fn size(&self) -> Bytes {
        self.size
    }

    /// How many processes that could not be placed were not counted inside the
    /// root when it was looked at last.
    pub fn unplaced(&self) -> u32 {
        self.unplaced
    }
}

/// What [`plan_remove`] says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovePlan {
    /// A candidate: the copy may be removed once a hold is written and
    /// [`RemoveCandidate::confirm`] says so.
    Candidate(RemoveCandidate),
    /// It stays, for this reason.
    Keep(StayWhy),
}

/// Where the root stands, its key, and the keeps: the checks that come first,
/// by [`plan_remove`] and again under the hold. The key of the root when none
/// of them keeps the copy.
fn standing(facts: &RecheckFacts) -> Result<&WorkspaceKey, StayWhy> {
    PlaceProblem::of(facts.place.clone()).map_err(StayWhy::from)?;
    let key = match &facts.key {
        Read::Got(key) => key,
        Read::Failed => return Err(StayWhy::KeyUnread),
    };
    match facts.keep.whole() {
        None => Ok(key),
        Some(why) => Err(why.into()),
    }
}

/// Whether the root is on the volume a disk alert is about.
fn on_the_volume(volume: VolumeFinding) -> Result<(), StayWhy> {
    match volume {
        VolumeFinding::NotNeeded | VolumeFinding::Asked(VolumeAnswer::Same) => Ok(()),
        VolumeFinding::Asked(VolumeAnswer::Other) => Err(StayWhy::OtherVolume),
        VolumeFinding::Asked(VolumeAnswer::Unknown) => Err(StayWhy::VolumeUnknown),
    }
}

/// Whether no other work tree is inside the root.
fn no_work_tree_inside(inner: Inner) -> Result<(), StayWhy> {
    match inner {
        Inner::None => Ok(()),
        Inner::Some { .. } | Inner::Unknown | Inner::TimedOut | Inner::Cancelled => {
            Err(StayWhy::InnerWorkTree(inner))
        }
    }
}

/// The processes inside, the owner, and the grace: the checks that come last,
/// by [`plan_remove`] and again under the hold. How many processes that could
/// not be placed were not counted, when none of them keeps the copy.
fn settled(facts: &RecheckFacts, grace: Span, now: Timestamp) -> Result<u32, StayWhy> {
    let unplaced = match &facts.inside {
        Inside::Clear { unplaced } => *unplaced,
        Inside::Some { count } => return Err(StayWhy::ProcessesInside(*count)),
        Inside::Unknown(doubt) => return Err(StayWhy::InsideUnknown(doubt.clone())),
    };
    match &facts.holder {
        Read::Failed => return Err(StayWhy::HolderUnread),
        Read::Got(HolderEnd::Active) => return Err(StayWhy::HolderActive),
        Read::Got(HolderEnd::Unknown(doubt)) => return Err(StayWhy::HolderUnknown(*doubt)),
        Read::Got(HolderEnd::Ended(ended)) => {
            let until = ended.saturating_add(grace);
            if until > now {
                return Err(StayWhy::InGrace {
                    ended: *ended,
                    until,
                });
            }
        }
    }
    Ok(unplaced)
}

/// Whether a work copy is a candidate for removal: the one decision before
/// any hold, from the copy, what was read of it and the time. The first of
/// these that decides is the answer, and a doubt keeps the copy:
///
/// 1. where the root stands (not there, not a plain directory, overlapping
///    another root or a guarded directory), its key, and the keeps;
/// 2. the volume of a disk alert;
/// 3. the walk of the root, which must have been read;
/// 4. another work tree inside;
/// 5. processes inside;
/// 6. the owner, which must be known to have ended;
/// 7. the grace: it passes at `ended + grace`, and a copy is a candidate at that
///    very time.
///
/// What a candidate still has to pass is [`RemoveCandidate::confirm`]: the hold,
/// and the same checks of the fast facts again.
pub fn plan_remove(holding: &Removable<'_>, facts: &RemoveFacts, now: Timestamp) -> RemovePlan {
    match candidate_of(holding, facts, now) {
        Ok(candidate) => RemovePlan::Candidate(candidate),
        Err(why) => RemovePlan::Keep(why),
    }
}

fn candidate_of(
    holding: &Removable<'_>,
    facts: &RemoveFacts,
    now: Timestamp,
) -> Result<RemoveCandidate, StayWhy> {
    let key = standing(&facts.recheck)?;
    on_the_volume(facts.volume)?;
    let size = match facts.size {
        Read::Got(size) => size,
        Read::Failed => return Err(StayWhy::Unreadable),
    };
    no_work_tree_inside(facts.inner)?;
    settled(&facts.recheck, holding.grace(), now)?;
    Ok(RemoveCandidate {
        holding: holding.name().clone(),
        root_key: key.clone(),
        grace: holding.grace(),
        size,
    })
}

impl RemoveCandidate {
    /// Whether the candidate may be removed now, under the hold `held` (whose
    /// group has the candidate's key as its target), from the fast facts read
    /// again under it and the time. In this order:
    ///
    /// 1. the hold is of the candidate's root ([`StayWhy::NotHeld`]);
    /// 2. the root is spelt as it was ([`StayWhy::KeyUnread`],
    ///    [`StayWhy::RootMoved`]);
    /// 3. the checks [`plan_remove`] makes of the fast facts: where the root
    ///    stands, the keeps, the processes inside, the owner and the grace,
    ///    by the same functions;
    /// 4. the hold has time left for `work_budget` of removal
    ///    ([`StayWhy::NoRoom`]).
    ///
    /// The walk of the root is not done again.
    ///
    /// # Errors
    ///
    /// The [`StayWhy`] of the first check that keeps the copy. The hold is
    /// still held: ending it is the caller's.
    pub fn confirm(
        self,
        held: &HoldReceipt,
        facts: &RecheckFacts,
        work_budget: Span,
        now: Timestamp,
    ) -> Result<WholeRemoval, StayWhy> {
        let hold = held.cleaning();
        if *hold.target() != self.root_key {
            return Err(StayWhy::NotHeld);
        }
        match &facts.key {
            Read::Failed => return Err(StayWhy::KeyUnread),
            Read::Got(key) if *key != self.root_key => return Err(StayWhy::RootMoved),
            Read::Got(_) => {}
        }
        standing(facts)?;
        let unplaced = settled(facts, self.grace, now)?;
        let max_hold = hold.until().since(hold.began_at());
        if !hold_has_room(hold.began_at(), max_hold, now, work_budget) {
            return Err(StayWhy::NoRoom);
        }
        Ok(WholeRemoval {
            holding: self.holding,
            root_key: self.root_key,
            size: self.size,
            unplaced,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::holding::tests::{bare, holding_name, root};
    use super::super::holding::{HoldingParts, WorkOwner};
    use super::super::kind::HoldingKind;
    use super::super::ledger::{Ledger, ledger_of};
    use super::*;
    use crate::domain::cleanup::{Keep, KeepPath, WorkspaceGroup};
    use crate::domain::queue::Cleaning;
    use crate::domain::testkit::{at, name, pid, secs};

    const ROOT: &str = "/w/copy";

    /// The grace of the copy in these tests.
    const GRACE: u64 = 600;

    fn key(raw: &str) -> WorkspaceKey {
        WorkspaceKey::new(raw).unwrap()
    }

    fn ledger() -> Ledger {
        ledger_of(
            vec![HoldingParts {
                name: holding_name("copy"),
                root: root(ROOT),
                owner: Some(WorkOwner::Job),
                grace: Some(secs(GRACE)),
                ..bare(HoldingKind::WorkCopy)
            }],
            Vec::new(),
        )
    }

    /// The owner ended at 1000: the grace passes at 1600.
    fn recheck() -> RecheckFacts {
        RecheckFacts {
            key: Read::Got(key(ROOT)),
            place: RootPlace::Plain,
            keep: KeepAnswer::NotCovered,
            inside: Inside::Clear { unplaced: 0 },
            holder: Read::Got(HolderEnd::Ended(at(1_000))),
        }
    }

    fn facts() -> RemoveFacts {
        RemoveFacts {
            recheck: recheck(),
            size: Read::Got(Bytes::new(5)),
            inner: Inner::None,
            volume: VolumeFinding::NotNeeded,
        }
    }

    fn plan(facts: &RemoveFacts, now: i64) -> RemovePlan {
        plan_remove(&ledger().removable()[0], facts, at(now))
    }

    fn keeps(facts: &RemoveFacts, now: i64, why: StayWhy) {
        assert_eq!(plan(facts, now), RemovePlan::Keep(why));
    }

    fn candidate() -> RemoveCandidate {
        match plan(&facts(), 1_600) {
            RemovePlan::Candidate(candidate) => candidate,
            other => panic!("not a candidate: {other:?}"),
        }
    }

    fn keep_ref(path: &str) -> KeepRef {
        KeepRef::Settings(KeepPath::new(path).unwrap())
    }

    fn with(edit: impl FnOnce(&mut RemoveFacts)) -> RemoveFacts {
        let mut facts = facts();
        edit(&mut facts);
        facts
    }

    #[test]
    fn a_copy_that_nothing_keeps_is_a_candidate_with_its_key_and_the_size_that_was_walked() {
        let found = candidate();
        assert_eq!(found.holding(), &holding_name("copy"));
        assert_eq!(found.root_key(), &key(ROOT));
        assert_eq!(found.size(), Bytes::new(5));
    }

    #[test]
    fn where_the_root_stands_decides_first() {
        let cases = [
            (RootPlace::Missing, StayWhy::Missing),
            (RootPlace::NotPlainDir, StayWhy::NotPlainDir),
            (
                RootPlace::Overlaps(OverlapWith::Holding(holding_name("cache"))),
                StayWhy::Overlaps(OverlapWith::Holding(holding_name("cache"))),
            ),
            (
                RootPlace::Overlaps(OverlapWith::Workspace(key("/w/a"))),
                StayWhy::Overlaps(OverlapWith::Workspace(key("/w/a"))),
            ),
            (RootPlace::Unknown, StayWhy::PlaceUnknown),
        ];
        for (place, why) in cases {
            // Whatever else is wrong, the place is the answer.
            let facts = with(|facts| {
                facts.recheck.place = place;
                facts.recheck.keep = KeepAnswer::Covers(keep_ref("/k"));
                facts.size = Read::Failed;
            });
            keeps(&facts, 1_600, why);
        }
    }

    #[test]
    fn a_key_that_could_not_be_spelt_keeps_the_copy_before_the_keeps_are_looked_at() {
        let facts = with(|facts| {
            facts.recheck.key = Read::Failed;
            facts.recheck.keep = KeepAnswer::Covers(keep_ref("/k"));
        });
        keeps(&facts, 1_600, StayWhy::KeyUnread);
    }

    #[test]
    fn a_keep_that_covers_is_inside_or_could_not_be_read_keeps_the_copy() {
        let covers = with(|facts| facts.recheck.keep = KeepAnswer::Covers(keep_ref("/k")));
        keeps(&covers, 1_600, StayWhy::Kept(keep_ref("/k")));
        let unknown = with(|facts| facts.recheck.keep = KeepAnswer::Unknown(keep_ref("/k")));
        keeps(&unknown, 1_600, StayWhy::KeepUnknown(keep_ref("/k")));
        let inside = with(|facts| {
            facts.recheck.keep = KeepAnswer::Inside(vec![Keep::Settings {
                path: KeepPath::new("/w/copy/keep").unwrap(),
            }]);
        });
        keeps(
            &inside,
            1_600,
            StayWhy::KeepInside(vec![keep_ref("/w/copy/keep")]),
        );
    }

    #[test]
    fn another_volume_and_a_volume_that_is_not_known_keep_the_copy_and_the_same_one_does_not() {
        let other = with(|facts| facts.volume = VolumeFinding::Asked(VolumeAnswer::Other));
        keeps(&other, 1_600, StayWhy::OtherVolume);
        let unknown = with(|facts| facts.volume = VolumeFinding::Asked(VolumeAnswer::Unknown));
        keeps(&unknown, 1_600, StayWhy::VolumeUnknown);
        let same = with(|facts| facts.volume = VolumeFinding::Asked(VolumeAnswer::Same));
        assert!(matches!(plan(&same, 1_600), RemovePlan::Candidate(_)));
    }

    #[test]
    fn a_walk_that_failed_keeps_the_copy() {
        let facts = with(|facts| facts.size = Read::Failed);
        keeps(&facts, 1_600, StayWhy::Unreadable);
    }

    #[test]
    fn another_work_tree_inside_or_one_that_could_not_be_ruled_out_keeps_the_copy() {
        for inner in [
            Inner::Some { count: 2 },
            Inner::Unknown,
            Inner::TimedOut,
            Inner::Cancelled,
        ] {
            let facts = with(|facts| facts.inner = inner);
            keeps(&facts, 1_600, StayWhy::InnerWorkTree(inner));
        }
    }

    #[test]
    fn a_process_inside_or_not_knowing_keeps_the_copy_and_unplaced_ones_do_not() {
        let some = with(|facts| facts.recheck.inside = Inside::Some { count: 3 });
        keeps(&some, 1_600, StayWhy::ProcessesInside(3));
        let unknown = with(|facts| facts.recheck.inside = Inside::unlisted());
        keeps(
            &unknown,
            1_600,
            StayWhy::InsideUnknown(InsideDoubt::Listing),
        );
        let unplaced = with(|facts| facts.recheck.inside = Inside::Clear { unplaced: 4 });
        assert!(matches!(plan(&unplaced, 1_600), RemovePlan::Candidate(_)));
    }

    #[test]
    fn an_owner_that_has_not_ended_or_is_not_known_keeps_the_copy() {
        let active = with(|facts| facts.recheck.holder = Read::Got(HolderEnd::Active));
        keeps(&active, 1_600, StayWhy::HolderActive);
        let unknown =
            with(|facts| facts.recheck.holder = Read::Got(HolderEnd::Unknown(HolderDoubt::NoJob)));
        keeps(&unknown, 1_600, StayWhy::HolderUnknown(HolderDoubt::NoJob));
        let unread = with(|facts| facts.recheck.holder = Read::Failed);
        keeps(&unread, 1_600, StayWhy::HolderUnread);
    }

    #[test]
    fn the_grace_passes_at_the_end_of_the_owner_plus_the_grace_and_that_time_is_a_candidate() {
        keeps(
            &facts(),
            1_599,
            StayWhy::InGrace {
                ended: at(1_000),
                until: at(1_600),
            },
        );
        assert!(matches!(plan(&facts(), 1_600), RemovePlan::Candidate(_)));
        assert!(matches!(plan(&facts(), 9_000), RemovePlan::Candidate(_)));
    }

    #[test]
    fn the_first_check_that_keeps_is_the_answer_when_several_do() {
        let mut facts = facts();
        facts.recheck.holder = Read::Got(HolderEnd::Active);
        keeps(&facts, 1_600, StayWhy::HolderActive);
        facts.recheck.inside = Inside::Some { count: 1 };
        keeps(&facts, 1_600, StayWhy::ProcessesInside(1));
        facts.inner = Inner::Unknown;
        keeps(&facts, 1_600, StayWhy::InnerWorkTree(Inner::Unknown));
        facts.size = Read::Failed;
        keeps(&facts, 1_600, StayWhy::Unreadable);
        facts.volume = VolumeFinding::Asked(VolumeAnswer::Other);
        keeps(&facts, 1_600, StayWhy::OtherVolume);
        facts.recheck.keep = KeepAnswer::Covers(keep_ref("/k"));
        keeps(&facts, 1_600, StayWhy::Kept(keep_ref("/k")));
        facts.recheck.place = RootPlace::Missing;
        keeps(&facts, 1_600, StayWhy::Missing);
    }

    // ── under the hold ───────────────────────────────────────────────────────

    /// A hold of the root taken at 1600 that ends 1800 seconds later.
    fn receipt_of(target: &str) -> HoldReceipt {
        HoldReceipt::for_test(Cleaning::begin(
            WorkspaceGroup::alone(key(target)),
            name("lanectl-clean"),
            pid(1, 0),
            at(1_600),
            at(1_600 + 1_800),
        ))
    }

    fn receipt() -> HoldReceipt {
        receipt_of(ROOT)
    }

    fn confirm(facts: &RecheckFacts, now: i64) -> Result<WholeRemoval, StayWhy> {
        candidate().confirm(&receipt(), facts, secs(900), at(now))
    }

    #[test]
    fn a_candidate_under_its_hold_with_nothing_changed_is_allowed_to_be_removed() {
        let removal = confirm(&recheck(), 1_600).unwrap();
        assert_eq!(removal.holding(), &holding_name("copy"));
        assert_eq!(removal.root_key(), &key(ROOT));
        assert_eq!(removal.size(), Bytes::new(5));
        assert_eq!(removal.unplaced(), 0);
    }

    #[test]
    fn the_processes_that_could_not_be_placed_when_it_was_looked_at_last_are_carried() {
        let facts = RecheckFacts {
            inside: Inside::Clear { unplaced: 2 },
            ..recheck()
        };
        assert_eq!(confirm(&facts, 1_600).unwrap().unplaced(), 2);
    }

    #[test]
    fn a_hold_of_another_root_is_not_the_hold_of_the_candidate() {
        let outcome =
            candidate().confirm(&receipt_of("/w/other"), &recheck(), secs(900), at(1_600));
        assert_eq!(outcome, Err(StayWhy::NotHeld));
    }

    #[test]
    fn what_changed_under_the_hold_keeps_the_copy() {
        // A job came.
        let job = RecheckFacts {
            holder: Read::Got(HolderEnd::Active),
            ..recheck()
        };
        assert_eq!(confirm(&job, 1_600), Err(StayWhy::HolderActive));
        // A process went in.
        let process = RecheckFacts {
            inside: Inside::Some { count: 1 },
            ..recheck()
        };
        assert_eq!(confirm(&process, 1_600), Err(StayWhy::ProcessesInside(1)));
        // A keep was declared.
        let kept = RecheckFacts {
            keep: KeepAnswer::Covers(keep_ref("/k")),
            ..recheck()
        };
        assert_eq!(confirm(&kept, 1_600), Err(StayWhy::Kept(keep_ref("/k"))));
        // The root became a link.
        let link = RecheckFacts {
            place: RootPlace::NotPlainDir,
            ..recheck()
        };
        assert_eq!(confirm(&link, 1_600), Err(StayWhy::NotPlainDir));
        // The store could not be read for the owner.
        let unread = RecheckFacts {
            holder: Read::Failed,
            ..recheck()
        };
        assert_eq!(confirm(&unread, 1_600), Err(StayWhy::HolderUnread));
    }

    #[test]
    fn the_grace_is_looked_at_again_under_the_hold() {
        // The owner came and went again meanwhile: it ended at 1500, and its
        // grace passes at 2100.
        let later = RecheckFacts {
            holder: Read::Got(HolderEnd::Ended(at(1_500))),
            ..recheck()
        };
        assert_eq!(
            confirm(&later, 1_600),
            Err(StayWhy::InGrace {
                ended: at(1_500),
                until: at(2_100),
            })
        );
    }

    #[test]
    fn a_root_that_is_spelt_otherwise_under_the_hold_is_not_the_one_that_was_planned() {
        let moved = RecheckFacts {
            key: Read::Got(key("/w/elsewhere")),
            ..recheck()
        };
        assert_eq!(confirm(&moved, 1_600), Err(StayWhy::RootMoved));
        let unread = RecheckFacts {
            key: Read::Failed,
            ..recheck()
        };
        assert_eq!(confirm(&unread, 1_600), Err(StayWhy::KeyUnread));
        // Becoming a link also changes the key: the key is told first.
        let link = RecheckFacts {
            key: Read::Got(key("/w/target-of-the-link")),
            place: RootPlace::NotPlainDir,
            ..recheck()
        };
        assert_eq!(confirm(&link, 1_600), Err(StayWhy::RootMoved));
    }

    #[test]
    fn a_hold_with_less_time_left_than_the_budget_keeps_the_copy_and_exactly_the_budget_does_not() {
        // Taken at 1600, ends at 3400, and 900 is needed: 2500 is the last moment.
        assert!(confirm(&recheck(), 2_500).is_ok());
        assert_eq!(confirm(&recheck(), 2_501), Err(StayWhy::NoRoom));
    }
}
