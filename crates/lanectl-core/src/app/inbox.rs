//! `inbox` and the count of unread notes: how an owner learns that something
//! happened in a place it worked in.
//!
//! ```text
//!   inbox (Take)   one write: letters(owner, Unread) ─ mark_read(those, now) ──> the notes, oldest first
//!   inbox (Peek)   one read:  letters(owner, Unread) ──────────────────────────> the notes, oldest first
//!   inbox (All)    one read:  letters(owner, Newest(50)), read or not ───────────> the notes, oldest first
//!   unread(owner)  one read:  unread(owner) ──────────────────────────────────> how many
//! ```
//!
//! # Invariants
//!
//! - A note is made when the event it is about is recorded (see the `hold`
//!   module); this module only reads them and marks them read.
//! - [`InboxMode::Take`] reads the unread notes and marks them read in one
//!   write, and the store's writes are serial, so two commands that run at the
//!   same time share the notes without either reading one twice. The notes of
//!   the report are as they were when they were read: a note that this call
//!   read is [`Read::Unread`] in it.
//! - [`InboxMode::Peek`] and [`InboxMode::All`] write nothing.
//! - What a note says is made from its event by the caller; the report holds the
//!   [`Letter`]s and no words.
//! - [`App::unread`] counts and marks nothing. The owner is an
//!   [`OwnerQuery`]: the count is of the notes of that name, as the inbox is.
//!
//! # Errors
//!
//! [`InboxError::Store`] when the store fails; nothing is marked read then.

use super::context::App;
use super::error::InboxError;
use super::ports::{Clock, Store, Which};
use crate::domain::ids::OwnerQuery;
use crate::domain::inbox::Letter;

/// How many notes `--all` lists at most: the newest.
pub const ALL_LIMIT: usize = 50;

/// What `inbox` does with the notes it lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxMode {
    /// List the unread notes, oldest first, and mark them read.
    Take,
    /// List the unread notes, oldest first, and mark nothing.
    Peek,
    /// List the newest [`ALL_LIMIT`] notes, read or not, oldest first, and mark
    /// nothing.
    All,
}

/// What `inbox` is asked for.
#[derive(Debug, Clone)]
pub struct InboxRequest {
    /// Whose inbox.
    pub owner: OwnerQuery,
    /// What to do with the notes.
    pub mode: InboxMode,
}

/// What `inbox` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct InboxReport {
    /// Whose inbox it was.
    pub owner: OwnerQuery,
    /// The notes, oldest first, as they were when they were read.
    pub letters: Vec<Letter>,
}

impl<S: Store, C: Clock, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T> {
    /// The notes of `request.owner` as `request.mode` says, oldest first.
    ///
    /// # Errors
    ///
    /// [`InboxError`] when the store fails.
    pub async fn inbox(&self, request: InboxRequest) -> Result<InboxReport, InboxError> {
        let InboxRequest { owner, mode } = request;
        let asked = owner.clone();
        let letters = match mode {
            InboxMode::Take => {
                let now = self.ports.clock.now();
                self.ports
                    .store
                    .write(move |tx| {
                        let letters = tx.letters(&asked, Which::Unread)?;
                        let ids: Vec<_> = letters.iter().map(|letter| letter.id).collect();
                        tx.mark_read(&ids, now)?;
                        Ok(letters)
                    })
                    .await?
            }
            InboxMode::Peek => {
                self.ports
                    .store
                    .read(move |tx| tx.letters(&asked, Which::Unread))
                    .await?
            }
            InboxMode::All => {
                self.ports
                    .store
                    .read(move |tx| tx.letters(&asked, Which::Newest(ALL_LIMIT)))
                    .await?
            }
        };
        Ok(InboxReport { owner, letters })
    }

    /// How many unread notes the inbox of `owner` holds. Marks nothing.
    ///
    /// # Errors
    ///
    /// [`InboxError`] when the store fails.
    pub async fn unread(&self, owner: &OwnerQuery) -> Result<u64, InboxError> {
        let asked = owner.clone();
        Ok(self.ports.store.read(move |tx| tx.unread(&asked)).await?)
    }
}
