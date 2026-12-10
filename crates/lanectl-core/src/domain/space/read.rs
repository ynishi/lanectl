//! A fact an adapter read for the reclaim of space, or the fact that it could
//! not.
//!
//! # Invariants
//!
//! - A fact that could not be read is [`Read::Failed`], never a zero, a
//!   `false`, an empty list or "none": the rule that uses it says what a
//!   failed read means, and for the reclaim it keeps the resource.

/// A fact the adapter read, or the fact that it could not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum Read<T> {
    /// It was read.
    Got(T),
    /// It could not be read (a failed command, a time limit, a file that could
    /// not be looked at).
    Failed,
}

impl<T> Read<T> {
    /// The value, when it was read.
    pub fn got(self) -> Option<T> {
        match self {
            Self::Got(value) => Some(value),
            Self::Failed => None,
        }
    }
}
