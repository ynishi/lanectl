//! What a sweep that removes does, in the order it does it: the plan that
//! [`Sweep::decide`](super::Sweep::decide) hands over, the witness that a stored
//! hold turns it into, and the items that witness gives out one at a time
//! (requirement REQ-37, decision DEC-35).
//!
//! ```text
//!   Sweep::decide ──> SweepStep::Run(SweepLaunch::Remove(RemovalPlan { frees, spec }))     a plan, not an allowance
//!
//!   RemovalPlan::confirm(self, &AllHoldReceipt, now, needs) ──> Ok(SweepRemoval) | Err(RemovalStop)
//!        the hold has `needs` left                                                          NoRoom
//!
//!   SweepRemoval  (made by `confirm` alone; not Clone; every judgement of the loop is its)
//!        next(standing, now) ──> NextItem
//!             Item(RemovalItem)         the next entry, in the order written (or listed): remove it
//!             NeedsListing(ListRequest) `empty`: list what is in `frees` first
//!             End                       it is over: ask `finish`
//!        record(ItemOutcome)            what the port said of the item it was given
//!        listed(Vec<ListedName>)        what the port listed: which names become items, which are left
//!        unlisted(EntryRefusal)         the port could not list
//!        finish(self) ──> RemovalEnd { Done | Unlisted | Refused | Failed | Stopped }
//!
//!   what ends it, decided in `next`, `record` and `unlisted` alone (the witness's own `Ending`):
//!        the entries are used up                       Done
//!        the budget or the cancel (Standing::Stop)     Stopped(Stopped(cause))
//!        the hold has less than `needs` left           Stopped(NoRoom)
//!        an item the port refused                      Refused { entry, why }
//!        an item that failed                           Failed { entry, kind }
//!        the listing could not be made                 Unlisted(why)
//! ```
//!
//! # Invariants
//!
//! - A [`SweepRemoval`] is made by [`RemovalPlan::confirm`] alone, under an
//!   [`AllHoldReceipt`] (a hold that was written to the store). A dry run has no
//!   receipt, so it cannot confirm and removes nothing.
//! - A [`RemovalItem`] is made by [`SweepRemoval::next`] alone and the port that
//!   removes takes it by value, so one entry is removed once and no path reaches
//!   the port that the plan did not name. A [`ListRequest`] is made by
//!   [`SweepRemoval::next`] alone too.
//! - The use case only feeds the port's answers in. When to stop and how it
//!   ended are [`SweepRemoval::next`], [`record`](SweepRemoval::record),
//!   [`unlisted`](SweepRemoval::unlisted) and [`finish`](SweepRemoval::finish):
//!   once the witness has ended, [`next`](SweepRemoval::next) says
//!   [`NextItem::End`] and nothing recorded changes it. The counts are the
//!   witness's.
//! - Which names of a listing become items is [`SweepRemoval::listed`] alone
//!   (the listing of `empty`): a name that is not UTF-8, not a plain name
//!   ([`SweepEntry::parse`]), a link, the mount point of another volume or
//!   neither a directory nor a file is not an item and is counted as left
//!   behind, and the removal goes on. Only the
//!   first [`LEFT_SHOWN`] are kept by name.
//! - Whether one item may be removed (a link on the way, outside, on another
//!   volume, too shallow) is the adapter's, and it says it as an
//!   [`ItemOutcome`] of the domain.
//! - The unit that can be stopped is an item: the budget, the cancel and the room
//!   of the hold are looked at before each item, never in the middle of one.
//!
//! # Errors
//!
//! None: what went wrong is a [`RemovalEnd`], a [`RemovalStop`] or an
//! [`EntryRefusal`].

use std::collections::VecDeque;

use super::budget::{Standing, StopCause};
use super::sweep::{RemovalSpec, SweepDir, SweepEntry};
use crate::domain::names::named;
use crate::domain::queue::AllHoldReceipt;
use crate::domain::time::{Span, Timestamp};
use crate::domain::worktree::hold_has_room;

/// How many names a [`LeftTally`] keeps by name.
pub const LEFT_SHOWN: usize = 10;

/// What a sweep that removes would do, as decided: the directory and what is
/// removed in it. A plan is not an allowance: it can be copied (a dry run holds
/// one), and it removes nothing; only [`confirm`](Self::confirm) turns it into a
/// [`SweepRemoval`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalPlan {
    frees: SweepDir,
    spec: RemovalSpec,
}

impl RemovalPlan {
    /// A plan of what [`Sweep::decide`](super::Sweep::decide) said runs.
    pub(super) fn new(frees: SweepDir, spec: RemovalSpec) -> Self {
        Self { frees, spec }
    }

    /// The directory entries are relative to.
    pub fn frees(&self) -> &SweepDir {
        &self.frees
    }

    /// What is removed in it.
    pub fn spec(&self) -> &RemovalSpec {
        &self.spec
    }

    /// Whether the plan may be carried out now, under the hold `receipt` is
    /// for: the hold has at least `needs` left at `now` (one item cannot be
    /// stopped once it is started, as the removal of a work copy cannot).
    ///
    /// # Errors
    ///
    /// [`RemovalStop::NoRoom`] when it has not. The hold is still held: ending
    /// it is the caller's.
    pub fn confirm(
        self,
        receipt: &AllHoldReceipt,
        now: Timestamp,
        needs: Span,
    ) -> Result<SweepRemoval, RemovalStop> {
        let (taken, until) = (receipt.taken(), receipt.until());
        if !hold_has_room(taken, until.since(taken), now, needs) {
            return Err(RemovalStop::NoRoom);
        }
        let (pending, listing) = match self.spec {
            RemovalSpec::Entries(entries) => (entries.into_vec().into(), Listing::NotNeeded),
            RemovalSpec::Contents => (VecDeque::new(), Listing::Needed),
        };
        Ok(SweepRemoval {
            frees: self.frees,
            taken,
            until,
            needs,
            pending,
            listing,
            tally: RemovalTally::default(),
            current: None,
            ending: Ending::Running,
        })
    }
}

/// Why the removal did not go on: the work was told to stop, or the hold has
/// too little time left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum RemovalStop {
    /// The budget was over, or the cleaning was cancelled.
    Stopped(StopCause),
    /// The hold has less time left than an item may take.
    NoRoom,
}

impl RemovalStop {
    /// How a removal ended that was stopped before it began: nothing removed.
    pub const fn not_started(self) -> RemovalEnd {
        RemovalEnd::Stopped {
            why: self,
            removed: 0,
        }
    }
}

/// Why one entry may not be removed, as the adapter found it. Nothing was
/// removed for it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum EntryRefusal {
    /// The directory the entries are in is not where it was: its canonical
    /// path is no longer what it was written as.
    Moved,
    /// The directory the entries are in is not a directory.
    NotADirectory,
    /// The directory the entries are in has fewer than three parts.
    TooShallow,
    /// A link stands on the way, or is the entry itself.
    Link {
        /// The part of the path that is a link.
        part: String,
    },
    /// The part is on another volume than the directory.
    OtherVolume {
        /// The part of the path that is on another volume.
        part: String,
    },
    /// Something on the way could not be looked at.
    Unreadable,
}

named! {
    /// Why an item failed, once it was allowed: what the file system said, as
    /// the adapter reads it. The name is how the record and the output write it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum RemovalFailure {
        /// A directory or file could not be removed for lack of permission.
        PermissionDenied => "permission_denied",
        /// Something is in use.
        Busy => "busy",
        /// The tree is deeper than the walk goes.
        TooDeep => "too_deep",
        /// The process has no descriptors left.
        NoDescriptors => "no_descriptors",
        /// A directory that was emptied was not empty when it was removed.
        NotEmptied => "not_emptied",
        /// Anything else the file system said.
        Other => "other",
    }
}

/// What the port says of one item it was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemOutcome {
    /// It was removed, with everything below it, but the mounts left in it.
    Removed {
        /// How many mounts below it were left (not crossed). For the output;
        /// no judgement goes by it.
        kept_mounts: u32,
    },
    /// It was not there.
    Absent,
    /// It was not removed, and why.
    Refused(EntryRefusal),
    /// It was removed in part or not at all, and why.
    Failed(RemovalFailure),
}

/// What kind of thing a listed name is, as the adapter found it (a link is not
/// followed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListedKind {
    /// A directory.
    Dir,
    /// A regular file.
    File,
    /// A symbolic link.
    Link,
    /// A directory on another device than the directory listed: the mount
    /// point of another volume, which is not crossed.
    Mount,
    /// Anything else (a socket, a device).
    Other,
}

/// One name the adapter found in the directory, as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListedName {
    /// A name that is text.
    Utf8 {
        /// The name.
        name: String,
        /// What it is.
        kind: ListedKind,
    },
    /// A name that is not UTF-8.
    NotUtf8 {
        /// The name as it is shown (lossy), for the output only.
        shown: String,
    },
}

named! {
    /// Why a name of the listing was not removed.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum LeftWhy {
        /// The name is not UTF-8.
        NotUtf8 => "not_utf8",
        /// The name is not a plain name ([`SweepEntry::parse`] refused it).
        NotPlainName => "not_plain_name",
        /// It is a link.
        Link => "link",
        /// It is the mount point of another volume.
        Mount => "mount",
        /// It is neither a directory nor a file.
        Other => "other",
    }
}

/// A name that was left, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct LeftBehind {
    /// The name, as it is shown.
    pub name: String,
    /// Why it was left.
    pub why: LeftWhy,
}

/// What a listing left behind: how many, and the first [`LEFT_SHOWN`] by name,
/// so that a detail does not grow with a directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct LeftTally {
    count: u32,
    first: Vec<LeftBehind>,
}

impl LeftTally {
    /// How many names were left.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// The first of them, at most [`LEFT_SHOWN`].
    pub fn first(&self) -> &[LeftBehind] {
        &self.first
    }

    /// A tally read back from the record. `None` when it cannot be one: more
    /// names kept than the cap, or than were counted.
    pub fn recorded(count: u32, first: Vec<LeftBehind>) -> Option<Self> {
        let kept = u32::try_from(first.len()).ok()?;
        (first.len() <= LEFT_SHOWN && kept <= count).then_some(Self { count, first })
    }

    fn push(&mut self, left: LeftBehind) {
        self.count = self.count.saturating_add(1);
        if self.first.len() < LEFT_SHOWN {
            self.first.push(left);
        }
    }
}

/// How a removal ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum RemovalEnd {
    /// Every entry was dealt with.
    Done {
        /// How many items were removed.
        removed: u32,
        /// How many were not there.
        absent: u32,
        /// What a listing left behind (`empty`); nothing for entries.
        left: LeftTally,
        /// How many mounts were left in what was removed.
        kept_mounts: u32,
    },
    /// The directory could not be listed (`empty`): nothing was removed.
    Unlisted(EntryRefusal),
    /// An item was refused, and the rest were not tried.
    Refused {
        /// The entry.
        entry: SweepEntry,
        /// Why.
        why: EntryRefusal,
        /// How many were removed before it.
        removed: u32,
    },
    /// An item failed, and the rest were not tried.
    Failed {
        /// The entry.
        entry: SweepEntry,
        /// What the file system said.
        kind: RemovalFailure,
        /// How many were removed before it.
        removed: u32,
    },
    /// It was stopped between two items.
    Stopped {
        /// Why.
        why: RemovalStop,
        /// How many were removed before it.
        removed: u32,
    },
}

/// One entry to remove, which only [`SweepRemoval::next`] makes and the port
/// takes by value.
///
/// ```compile_fail
/// use lanectl_core::domain::cleanup::{RemovalItem, SweepDir, SweepEntry};
///
/// fn forge(frees: SweepDir, entry: SweepEntry) -> RemovalItem {
///     RemovalItem { frees, entry }
/// }
/// ```
///
/// It is not `Clone`:
///
/// ```compile_fail
/// use lanectl_core::domain::cleanup::RemovalItem;
///
/// fn twice(item: RemovalItem) -> (RemovalItem, RemovalItem) {
///     (item.clone(), item)
/// }
/// ```
///
/// and the port that removes consumes it, so one is removed once:
///
/// ```compile_fail
/// use lanectl_core::app::ports::Cleaner;
/// use lanectl_core::domain::cleanup::RemovalItem;
///
/// async fn twice(cleaner: &impl Cleaner, item: RemovalItem) {
///     cleaner.remove_item(item).await;
///     cleaner.remove_item(item).await;
/// }
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct RemovalItem {
    frees: SweepDir,
    entry: SweepEntry,
}

impl RemovalItem {
    /// The directory the entry is relative to.
    pub fn frees(&self) -> &SweepDir {
        &self.frees
    }

    /// The entry.
    pub fn entry(&self) -> &SweepEntry {
        &self.entry
    }
}

/// The question to the port to list what is in the directory a sweep empties,
/// which only [`SweepRemoval::next`] makes.
///
/// ```compile_fail
/// use lanectl_core::domain::cleanup::{ListRequest, SweepDir};
///
/// fn forge(frees: SweepDir) -> ListRequest {
///     ListRequest { frees }
/// }
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct ListRequest {
    frees: SweepDir,
}

impl ListRequest {
    /// The directory to list.
    pub fn frees(&self) -> &SweepDir {
        &self.frees
    }
}

/// What a [`SweepRemoval`] asks for next.
#[derive(Debug, PartialEq, Eq)]
pub enum NextItem {
    /// Remove this entry.
    Item(RemovalItem),
    /// List the directory first.
    NeedsListing(ListRequest),
    /// It is over: [`SweepRemoval::finish`] says how.
    End,
}

/// Whether the listing of `empty` is still to be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Listing {
    /// Entries were written: there is nothing to list.
    NotNeeded,
    /// It has not been made.
    Needed,
    /// It was made.
    Done,
}

/// How it ended, without the counts.
#[derive(Debug, PartialEq, Eq)]
enum EndKind {
    Done,
    Unlisted(EntryRefusal),
    Refused {
        entry: SweepEntry,
        why: EntryRefusal,
    },
    Failed {
        entry: SweepEntry,
        kind: RemovalFailure,
    },
    Stopped(RemovalStop),
}

/// Whether the witness is still going, or how it ended.
#[derive(Debug, PartialEq, Eq)]
enum Ending {
    Running,
    Finished(EndKind),
}

/// What the items came to so far.
#[derive(Debug, Default, PartialEq, Eq)]
struct RemovalTally {
    removed: u32,
    absent: u32,
    kept_mounts: u32,
    left: LeftTally,
}

/// The allowance to carry out a removal under a hold that was written to the
/// store, and the state of carrying it out. Made only by
/// [`RemovalPlan::confirm`]; its fields are private and it is not `Clone`:
///
/// ```compile_fail
/// use lanectl_core::domain::cleanup::SweepRemoval;
///
/// fn forge(other: SweepRemoval) -> SweepRemoval {
///     SweepRemoval { ..other }
/// }
/// ```
///
/// ```compile_fail
/// use lanectl_core::domain::cleanup::SweepRemoval;
///
/// fn twice(removal: SweepRemoval) -> (SweepRemoval, SweepRemoval) {
///     (removal.clone(), removal)
/// }
/// ```
#[derive(Debug)]
pub struct SweepRemoval {
    frees: SweepDir,
    taken: Timestamp,
    until: Timestamp,
    needs: Span,
    pending: VecDeque<SweepEntry>,
    listing: Listing,
    tally: RemovalTally,
    /// The entry of the item `next` gave last, which no outcome has been
    /// recorded for.
    current: Option<SweepEntry>,
    ending: Ending,
}

impl SweepRemoval {
    /// What to do next, with the standing of the work (the budget and the
    /// cancel, which the use case reads) and the time. Looked at in this order:
    /// a removal that has ended says [`NextItem::End`]; entries used up end it
    /// as done; the standing and then the room of the hold stop it between two
    /// items; the listing of `empty` is asked for before the first item.
    pub fn next(&mut self, standing: Standing, now: Timestamp) -> NextItem {
        if let Ending::Finished(_) = self.ending {
            return NextItem::End;
        }
        let used_up = !matches!(self.listing, Listing::Needed) && self.pending.is_empty();
        if used_up {
            return self.end(EndKind::Done);
        }
        if let Standing::Stop(cause) = standing {
            return self.end(EndKind::Stopped(RemovalStop::Stopped(cause)));
        }
        if !hold_has_room(self.taken, self.until.since(self.taken), now, self.needs) {
            return self.end(EndKind::Stopped(RemovalStop::NoRoom));
        }
        if let Listing::Needed = self.listing {
            return NextItem::NeedsListing(ListRequest {
                frees: self.frees.clone(),
            });
        }
        match self.pending.pop_front() {
            Some(entry) => {
                self.current = Some(entry.clone());
                NextItem::Item(RemovalItem {
                    frees: self.frees.clone(),
                    entry,
                })
            }
            None => self.end(EndKind::Done),
        }
    }

    fn end(&mut self, kind: EndKind) -> NextItem {
        self.ending = Ending::Finished(kind);
        NextItem::End
    }

    /// What the port said of the item `next` gave last. A removed item and an
    /// absent one are counted; a refused one and a failed one end the removal
    /// (the rest are not tried). Nothing changes after the end, and an outcome
    /// with no item given is not counted.
    pub fn record(&mut self, outcome: ItemOutcome) {
        if let Ending::Finished(_) = self.ending {
            return;
        }
        let Some(entry) = self.current.take() else {
            return;
        };
        match outcome {
            ItemOutcome::Removed { kept_mounts } => {
                self.tally.removed = self.tally.removed.saturating_add(1);
                self.tally.kept_mounts = self.tally.kept_mounts.saturating_add(kept_mounts);
            }
            ItemOutcome::Absent => self.tally.absent = self.tally.absent.saturating_add(1),
            ItemOutcome::Refused(why) => {
                self.ending = Ending::Finished(EndKind::Refused { entry, why });
            }
            ItemOutcome::Failed(kind) => {
                self.ending = Ending::Finished(EndKind::Failed { entry, kind });
            }
        }
    }

    /// The listing could not be made: the removal ends, with nothing removed.
    pub fn unlisted(&mut self, why: EntryRefusal) {
        if let Ending::Finished(_) = self.ending {
            return;
        }
        self.ending = Ending::Finished(EndKind::Unlisted(why));
    }

    /// The names the port listed, once, when it was asked to: the one place that
    /// says which become items. A UTF-8 name that [`SweepEntry::parse`]
    /// accepts and that is a directory (of the same volume) or a file becomes
    /// an item, in the order
    /// listed; every other name is left behind and counted, and the removal goes
    /// on, so one link does not stop a whole directory from being emptied.
    pub fn listed(&mut self, names: Vec<ListedName>) {
        if let Ending::Finished(_) = self.ending {
            return;
        }
        if !matches!(self.listing, Listing::Needed) {
            return;
        }
        self.listing = Listing::Done;
        for listed in names {
            match listed {
                ListedName::NotUtf8 { shown } => self.tally.left.push(LeftBehind {
                    name: shown,
                    why: LeftWhy::NotUtf8,
                }),
                ListedName::Utf8 { name, kind } => match SweepEntry::parse(&name) {
                    Err(_) => self.tally.left.push(LeftBehind {
                        name,
                        why: LeftWhy::NotPlainName,
                    }),
                    Ok(_) if kind == ListedKind::Link => self.tally.left.push(LeftBehind {
                        name,
                        why: LeftWhy::Link,
                    }),
                    Ok(_) if kind == ListedKind::Mount => self.tally.left.push(LeftBehind {
                        name,
                        why: LeftWhy::Mount,
                    }),
                    Ok(_) if kind == ListedKind::Other => self.tally.left.push(LeftBehind {
                        name,
                        why: LeftWhy::Other,
                    }),
                    Ok(entry) => self.pending.push_back(entry),
                },
            }
        }
    }

    /// How it ended, from how the witness ended and what it counted. A removal
    /// that is finished while it still goes (the caller gave up before
    /// [`NextItem::End`]) is a stop by the cancel.
    pub fn finish(self) -> RemovalEnd {
        let Self { tally, ending, .. } = self;
        let removed = tally.removed;
        match ending {
            Ending::Finished(EndKind::Done) => RemovalEnd::Done {
                removed,
                absent: tally.absent,
                left: tally.left,
                kept_mounts: tally.kept_mounts,
            },
            Ending::Finished(EndKind::Unlisted(why)) => RemovalEnd::Unlisted(why),
            Ending::Finished(EndKind::Refused { entry, why }) => RemovalEnd::Refused {
                entry,
                why,
                removed,
            },
            Ending::Finished(EndKind::Failed { entry, kind }) => RemovalEnd::Failed {
                entry,
                kind,
                removed,
            },
            Ending::Finished(EndKind::Stopped(why)) => RemovalEnd::Stopped { why, removed },
            Ending::Running => RemovalEnd::Stopped {
                why: RemovalStop::Stopped(StopCause::Cancelled),
                removed,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, secs};

    fn entry(raw: &str) -> SweepEntry {
        SweepEntry::parse(raw).unwrap()
    }

    fn frees() -> SweepDir {
        SweepDir::new("/work/caches").unwrap()
    }

    /// A hold taken at 100 that ends at 1000, and 100 seconds needed.
    fn receipt() -> AllHoldReceipt {
        AllHoldReceipt::for_test(Vec::new(), at(100), at(1_000))
    }

    fn plan_of(entries: &[&str]) -> RemovalPlan {
        let entries: Vec<SweepEntry> = entries.iter().map(|raw| entry(raw)).collect();
        RemovalPlan::new(frees(), RemovalSpec::entries(entries).unwrap())
    }

    fn removal_of(entries: &[&str]) -> SweepRemoval {
        plan_of(entries)
            .confirm(&receipt(), at(100), secs(100))
            .unwrap()
    }

    fn contents() -> SweepRemoval {
        RemovalPlan::new(frees(), RemovalSpec::Contents)
            .confirm(&receipt(), at(100), secs(100))
            .unwrap()
    }

    fn item(next: NextItem) -> RemovalItem {
        match next {
            NextItem::Item(item) => item,
            other => panic!("not an item: {other:?}"),
        }
    }

    fn utf8(name: &str, kind: ListedKind) -> ListedName {
        ListedName::Utf8 {
            name: name.to_owned(),
            kind,
        }
    }

    #[test]
    fn a_plan_is_confirmed_only_while_the_hold_has_the_time_one_item_may_take() {
        // Taken at 100, ends at 1000, 100 needed: 900 is the last moment.
        assert!(
            plan_of(&["a"])
                .confirm(&receipt(), at(900), secs(100))
                .is_ok()
        );
        assert!(matches!(
            plan_of(&["a"]).confirm(&receipt(), at(901), secs(100)),
            Err(RemovalStop::NoRoom)
        ));
        assert_eq!(
            RemovalStop::NoRoom.not_started(),
            RemovalEnd::Stopped {
                why: RemovalStop::NoRoom,
                removed: 0
            }
        );
    }

    #[test]
    fn entries_come_out_one_at_a_time_in_the_order_written_with_the_directory() {
        let mut removal = removal_of(&["8.12/transforms", "build-cache-1"]);
        let first = item(removal.next(Standing::Go, at(100)));
        assert_eq!(first.frees(), &frees());
        assert_eq!(first.entry().as_str(), "8.12/transforms");
        removal.record(ItemOutcome::Removed { kept_mounts: 0 });
        let second = item(removal.next(Standing::Go, at(101)));
        assert_eq!(second.entry().as_str(), "build-cache-1");
        removal.record(ItemOutcome::Absent);
        assert_eq!(removal.next(Standing::Go, at(102)), NextItem::End);
        assert_eq!(
            removal.finish(),
            RemovalEnd::Done {
                removed: 1,
                absent: 1,
                left: LeftTally::default(),
                kept_mounts: 0
            }
        );
    }

    #[test]
    fn the_kept_mounts_of_the_items_are_added_up() {
        let mut removal = removal_of(&["a", "b"]);
        for kept in [2, 3] {
            item(removal.next(Standing::Go, at(100)));
            removal.record(ItemOutcome::Removed { kept_mounts: kept });
        }
        assert_eq!(removal.next(Standing::Go, at(100)), NextItem::End);
        assert!(matches!(
            removal.finish(),
            RemovalEnd::Done {
                removed: 2,
                kept_mounts: 5,
                ..
            }
        ));
    }

    #[test]
    fn a_stop_between_items_ends_it_and_the_cause_is_the_one_the_standing_gave() {
        for cause in StopCause::ALL {
            let mut removal = removal_of(&["a", "b"]);
            item(removal.next(Standing::Go, at(100)));
            removal.record(ItemOutcome::Removed { kept_mounts: 0 });
            assert_eq!(
                removal.next(Standing::Stop(cause), at(100)),
                NextItem::End,
                "{cause:?}"
            );
            assert_eq!(
                removal.finish(),
                RemovalEnd::Stopped {
                    why: RemovalStop::Stopped(cause),
                    removed: 1
                }
            );
        }
    }

    #[test]
    fn a_stop_before_the_first_item_removes_nothing_and_the_cancel_is_said_first() {
        let mut removal = removal_of(&["a"]);
        assert_eq!(
            removal.next(Standing::Stop(StopCause::Budget), at(5_000)),
            NextItem::End,
            "the standing is looked at before the room of the hold"
        );
        assert_eq!(
            removal.finish(),
            RemovalEnd::Stopped {
                why: RemovalStop::Stopped(StopCause::Budget),
                removed: 0
            }
        );
    }

    #[test]
    fn the_hold_running_out_between_two_items_stops_it() {
        let mut removal = removal_of(&["a", "b"]);
        item(removal.next(Standing::Go, at(800)));
        removal.record(ItemOutcome::Removed { kept_mounts: 0 });
        assert_eq!(removal.next(Standing::Go, at(901)), NextItem::End);
        assert_eq!(
            removal.finish(),
            RemovalEnd::Stopped {
                why: RemovalStop::NoRoom,
                removed: 1
            }
        );
    }

    #[test]
    fn a_refused_item_ends_it_and_the_rest_are_not_tried() {
        let mut removal = removal_of(&["a", "b/c", "d"]);
        item(removal.next(Standing::Go, at(100)));
        removal.record(ItemOutcome::Removed { kept_mounts: 0 });
        let second = item(removal.next(Standing::Go, at(100)));
        assert_eq!(second.entry().as_str(), "b/c");
        removal.record(ItemOutcome::Refused(EntryRefusal::Link {
            part: "b".to_owned(),
        }));
        assert_eq!(removal.next(Standing::Go, at(100)), NextItem::End);
        assert_eq!(
            removal.finish(),
            RemovalEnd::Refused {
                entry: entry("b/c"),
                why: EntryRefusal::Link {
                    part: "b".to_owned()
                },
                removed: 1
            }
        );
    }

    #[test]
    fn a_failed_item_ends_it_with_what_the_file_system_said() {
        let mut removal = removal_of(&["a", "b"]);
        item(removal.next(Standing::Go, at(100)));
        removal.record(ItemOutcome::Failed(RemovalFailure::PermissionDenied));
        assert_eq!(removal.next(Standing::Go, at(100)), NextItem::End);
        assert_eq!(
            removal.finish(),
            RemovalEnd::Failed {
                entry: entry("a"),
                kind: RemovalFailure::PermissionDenied,
                removed: 0
            }
        );
    }

    #[test]
    fn what_is_recorded_after_the_end_or_with_no_item_given_changes_nothing() {
        let mut removal = removal_of(&["a", "b"]);
        removal.record(ItemOutcome::Failed(RemovalFailure::Busy));
        item(removal.next(Standing::Go, at(100)));
        removal.record(ItemOutcome::Refused(EntryRefusal::Moved));
        removal.record(ItemOutcome::Removed { kept_mounts: 4 });
        removal.unlisted(EntryRefusal::Unreadable);
        removal.listed(vec![utf8("x", ListedKind::File)]);
        assert_eq!(removal.next(Standing::Go, at(100)), NextItem::End);
        assert_eq!(
            removal.finish(),
            RemovalEnd::Refused {
                entry: entry("a"),
                why: EntryRefusal::Moved,
                removed: 0
            }
        );
    }

    #[test]
    fn a_removal_given_up_before_its_end_is_a_stop_by_the_cancel() {
        assert_eq!(
            removal_of(&["a"]).finish(),
            RemovalEnd::Stopped {
                why: RemovalStop::Stopped(StopCause::Cancelled),
                removed: 0
            }
        );
    }

    #[test]
    fn empty_asks_for_the_listing_first_and_the_names_become_items_in_the_order_listed() {
        let mut removal = contents();
        let NextItem::NeedsListing(request) = removal.next(Standing::Go, at(100)) else {
            panic!("no listing asked for");
        };
        assert_eq!(request.frees(), &frees());
        removal.listed(vec![
            utf8("modules-2", ListedKind::Dir),
            utf8("notes.txt", ListedKind::File),
        ]);
        let names: Vec<String> = std::iter::from_fn(|| match removal.next(Standing::Go, at(100)) {
            NextItem::Item(item) => {
                removal.record(ItemOutcome::Removed { kept_mounts: 0 });
                Some(item.entry().as_str().to_owned())
            }
            _ => None,
        })
        .collect();
        assert_eq!(names, ["modules-2", "notes.txt"]);
        assert!(matches!(
            removal.finish(),
            RemovalEnd::Done {
                removed: 2,
                absent: 0,
                ..
            }
        ));
    }

    #[test]
    fn a_link_a_name_that_is_not_text_and_a_name_that_is_not_plain_are_left_and_it_goes_on() {
        let mut removal = contents();
        assert!(matches!(
            removal.next(Standing::Go, at(100)),
            NextItem::NeedsListing(_)
        ));
        removal.listed(vec![
            utf8("link", ListedKind::Link),
            ListedName::NotUtf8 {
                shown: "caf\u{fffd}".to_owned(),
            },
            utf8("..", ListedKind::Dir),
            utf8("socket", ListedKind::Other),
            utf8("volume", ListedKind::Mount),
            utf8("data", ListedKind::Dir),
        ]);
        let only = item(removal.next(Standing::Go, at(100)));
        assert_eq!(only.entry().as_str(), "data");
        removal.record(ItemOutcome::Removed { kept_mounts: 0 });
        assert_eq!(removal.next(Standing::Go, at(100)), NextItem::End);
        let RemovalEnd::Done { removed, left, .. } = removal.finish() else {
            panic!("not done");
        };
        assert_eq!(removed, 1);
        assert_eq!(left.count(), 5);
        let why: Vec<(&str, LeftWhy)> = left
            .first()
            .iter()
            .map(|left| (left.name.as_str(), left.why))
            .collect();
        assert_eq!(
            why,
            [
                ("link", LeftWhy::Link),
                ("caf\u{fffd}", LeftWhy::NotUtf8),
                ("..", LeftWhy::NotPlainName),
                ("socket", LeftWhy::Other),
                ("volume", LeftWhy::Mount),
            ]
        );
    }

    #[test]
    fn only_the_first_names_left_behind_are_kept_by_name_and_all_are_counted() {
        let mut removal = contents();
        removal.next(Standing::Go, at(100));
        let names: Vec<ListedName> = (0..LEFT_SHOWN + 5)
            .map(|n| utf8(&format!("link-{n}"), ListedKind::Link))
            .collect();
        removal.listed(names);
        assert_eq!(removal.next(Standing::Go, at(100)), NextItem::End);
        let RemovalEnd::Done { left, .. } = removal.finish() else {
            panic!("not done");
        };
        assert_eq!(left.count(), u32::try_from(LEFT_SHOWN + 5).unwrap());
        assert_eq!(left.first().len(), LEFT_SHOWN);
        assert_eq!(left.first()[0].name, "link-0");
    }

    #[test]
    fn a_tally_read_back_is_one_only_if_it_could_have_been_made() {
        let one = LeftBehind {
            name: "x".to_owned(),
            why: LeftWhy::Link,
        };
        assert!(LeftTally::recorded(1, vec![one.clone()]).is_some());
        assert!(LeftTally::recorded(0, Vec::new()).is_some());
        assert!(LeftTally::recorded(0, vec![one.clone()]).is_none());
        assert!(LeftTally::recorded(99, vec![one.clone(); LEFT_SHOWN + 1]).is_none());
    }

    #[test]
    fn a_listing_that_could_not_be_made_ends_it_with_nothing_removed() {
        let mut removal = contents();
        assert!(matches!(
            removal.next(Standing::Go, at(100)),
            NextItem::NeedsListing(_)
        ));
        removal.unlisted(EntryRefusal::Unreadable);
        assert_eq!(removal.next(Standing::Go, at(100)), NextItem::End);
        assert_eq!(
            removal.finish(),
            RemovalEnd::Unlisted(EntryRefusal::Unreadable)
        );
    }

    #[test]
    fn an_empty_directory_is_done_with_nothing_removed_and_the_listing_is_taken_once() {
        let mut removal = contents();
        removal.next(Standing::Go, at(100));
        removal.listed(Vec::new());
        removal.listed(vec![utf8("late", ListedKind::File)]);
        assert_eq!(removal.next(Standing::Go, at(100)), NextItem::End);
        assert_eq!(
            removal.finish(),
            RemovalEnd::Done {
                removed: 0,
                absent: 0,
                left: LeftTally::default(),
                kept_mounts: 0
            }
        );
    }

    #[test]
    fn a_stop_is_said_before_the_listing_is_asked_for() {
        let mut removal = contents();
        assert_eq!(
            removal.next(Standing::Stop(StopCause::Cancelled), at(100)),
            NextItem::End
        );
        assert_eq!(
            removal.finish(),
            RemovalEnd::Stopped {
                why: RemovalStop::Stopped(StopCause::Cancelled),
                removed: 0
            }
        );
    }

    #[test]
    fn each_failure_and_each_reason_to_leave_has_one_name_that_reads_back() {
        for failure in RemovalFailure::ALL {
            assert_eq!(RemovalFailure::from_name(failure.name()), Some(failure));
        }
        for why in LeftWhy::ALL {
            assert_eq!(LeftWhy::from_name(why.name()), Some(why));
        }
        assert_eq!(RemovalFailure::from_name("tired"), None);
    }
}
