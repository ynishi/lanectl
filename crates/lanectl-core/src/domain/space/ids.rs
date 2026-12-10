//! The ids of the things of a reclaim that have a life: a claim, a selection
//! and a removal.
//!
//! # Invariants
//!
//! - An id is made by the caller (a port of the application) and passed in;
//!   nothing here makes one.

use core::fmt;

use uuid::Uuid;

macro_rules! space_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// Wraps a UUID the caller generated.
            pub const fn new(id: Uuid) -> Self {
                Self(id)
            }

            /// The wrapped UUID.
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }
    };
}

space_id! {
    /// Identifies one claim of a lane's run on a resource, from its start to
    /// its release.
    ClaimId
}

space_id! {
    /// Identifies one selection: what one reclaim chose to remove.
    SelectionId
}

space_id! {
    /// Identifies the removal of one occupant.
    RemovalId
}
