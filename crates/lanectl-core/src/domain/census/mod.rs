//! The census: what the disk holds that no holding of the ledger accounts for
//! (requirement REQ-33, decision DEC-33).
//!
//! The census only reads. An adapter walks the disk and answers with a
//! [`Snapshot`] of values; this module classifies it and decides what is
//! recorded. It never removes anything and has no way to ask for it.
//!
//! ```text
//!   adapter (DiskLedgerProbe::survey) ──> Snapshot { held, top, unreadable, withheld, reported }
//!        the adapter compares the paths: each listed directory says its Placement
//!        (Held(holding) | Outside | Unknown) and the listed directory it lies in
//!        before it enters a directory it asks entrance(&Protection::standing_of(path)):
//!        a protected place is not entered, and is a Withheld, not an unreadable
//!
//!   classify(&Ledger, &Snapshot, &CensusTerms) ──> CensusFindings
//!        unaccounted   under no root, with a residual of min_size or more
//!        small / held / gone   leave the reported ones
//!        incomplete    could not be told: not "under no root", not "gone"
//!        withheld      not looked at (a protected place, a directory with one in it, a scan root
//!                      the home being unknown): each with its reason
//!        stale         placed in a holding the ledger does not have
//!        mismatch      the sizes do not add up
//!
//!   CensusFindings::to_report(&Reported, &CensusTerms, at) ──> CensusReportStep { events, reported }
//!        events: WatchEvent::DiskUnaccounted, for a directory new or grown by min_growth
//! ```
//!
//! # Invariants
//!
//! - [`classify()`] compares no path text: where a directory lies, and whether a
//!   reported directory still exists, are values the adapter answers
//!   ([`Placement`], [`DirState`]). A listed directory says which listed
//!   directory it lies in, so the residual of a directory is its size less the
//!   sizes of the directories and the roots of the ledger listed in it.
//! - What cannot be read is not guessed: a placement that could not be made, a
//!   directory that could not be read, a reported directory that could not be
//!   looked at and a root whose size could not be read make the directory
//!   `incomplete`, never small and never gone. A directory that could not be
//!   read all of is still unaccounted when what was read of it already leaves
//!   `min_size` under no root: its residual is then less than it is, not more,
//!   so that is no guess. Sizes that do not add up
//!   are a [`Mismatch`], recorded; the adapter's way of counting and this
//!   module's assumption disagree, and no residual is made up from them.
//! - What the census must not look at is not read and counted as less. A place
//!   the operating system protects ([`entrance`], the one judgement of it) is
//!   never entered: the directory is a [`Withheld`] with the reason
//!   [`WithheldWhy::Protected`], and a listed directory with one in it is
//!   [`WithheldWhy::ShortOfProtected`], which keeps it from being `small` as an
//!   unreadable one is kept, and is said with its own reason: a directory that
//!   was not looked at by choice is not one that could not be read. With the
//!   home unknown on a platform that has such places, no scan root is walked
//!   ([`WithheldWhy::HomeUnknown`]).
//! - [`CensusFindings::to_report`] is the one place that decides whether a
//!   directory is recorded: once when it is first unaccounted, and again when it
//!   has grown by the terms' `min_growth` since it was last reported. A
//!   directory that left the largest and came back is not reported again. A
//!   directory that is small, held or gone leaves [`Reported`], and is
//!   recorded as new when it is unaccounted again.
//!
//! # Errors
//!
//! [`InvalidCensusTerms`] says which of `min_size` and `min_growth` is zero.

mod classify;
mod report;
mod snapshot;

pub use classify::{CensusFindings, Mismatch, Unaccounted, classify};
// The places every walk of the disk keeps out of, the census's among them.
pub use crate::domain::protected::{
    Entrance, HomeDir, ProtectedPlace, Protection, Standing, entrance,
};
pub use report::{CensusReportStep, Reported};
pub use snapshot::{
    CensusRoot, CensusTerms, DirPath, DirState, HeldSize, InvalidCensusTerms, Placement, Snapshot,
    TopDir, Withheld, WithheldWhy,
};
