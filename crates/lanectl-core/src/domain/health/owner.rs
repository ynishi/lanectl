//! Who a reaction answers: a watched resource, or a schedule (rule R-S6).
//!
//! ```text
//!   ReactionOwner::Gauge(GaugeKind)       "disk" | "memory" | "swap"
//!   ReactionOwner::Schedule(ScheduleName) "schedule:<name>"
//!
//!   ReactionOrder::owner() ──> ReactionOwner ──> the events ReactionRan, ReactionSkipped,
//!                                                ReactionAbandoned and ReactionTimedOut carry it
//! ```
//!
//! # Invariants
//!
//! - The name an owner is shown by is made by [`ReactionOwner::name`]. A
//!   resource's name is [`GaugeKind::name`], so the text of an alert's events
//!   is what it was before schedules existed.
//! - What a store keeps is made by [`ReactionOwner::to_fields`] and read back
//!   by [`ReactionOwner::from_fields`], the one pair that says which of the
//!   two fields (`resource` or `schedule`) applies; a store never sets both
//!   and never neither.
//! - A schedule's name holds no `:`, so no schedule can be named like a
//!   resource, and the prefix is told from the name.
//! - [`ReactionOwner::gauge`] and [`ReactionOwner::schedule`] only say which
//!   of the two it is; nothing is decided from them that the owner's own
//!   functions do not already decide.

use thiserror::Error;

use super::kind::GaugeKind;
use super::schedule::{InvalidScheduleName, ScheduleName};

/// The text before a schedule's name in the name of its owner.
const SCHEDULE_PREFIX: &str = "schedule:";

/// The fields a store keeps an owner in. The names of the fields, `resource`
/// and `schedule`, are the names of these two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerFields {
    /// The resource's name, for an owner that is one.
    pub resource: Option<String>,
    /// The schedule's name, for an owner that is one.
    pub schedule: Option<String>,
}

/// Why two stored fields are no owner.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidOwnerFields {
    /// Both a resource and a schedule were set.
    #[error("both a resource and a schedule are set")]
    Both,
    /// Neither was set.
    #[error("neither a resource nor a schedule is set")]
    Neither,
    /// The resource is not one that is watched.
    #[error("{0:?} is not a resource")]
    UnknownResource(String),
    /// The schedule's name is refused.
    #[error("not a schedule name")]
    BadSchedule(#[source] InvalidScheduleName),
}

/// Who an order, and the events that come of it, answer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReactionOwner {
    /// The shortage of a resource.
    Gauge(GaugeKind),
    /// A schedule that fell due.
    Schedule(ScheduleName),
}

impl ReactionOwner {
    /// The name, as the record and the output spell it: the resource's name,
    /// or `schedule:` and the schedule's.
    pub fn name(&self) -> String {
        match self {
            Self::Gauge(kind) => kind.name().to_owned(),
            Self::Schedule(name) => format!("{SCHEDULE_PREFIX}{name}"),
        }
    }

    /// The two fields a store keeps an owner in: exactly one is set.
    pub fn to_fields(&self) -> OwnerFields {
        match self {
            Self::Gauge(kind) => OwnerFields {
                resource: Some(kind.name().to_owned()),
                schedule: None,
            },
            Self::Schedule(name) => OwnerFields {
                resource: None,
                schedule: Some(name.as_str().to_owned()),
            },
        }
    }

    /// The owner two stored fields say: exactly one of them must be set, and
    /// its text must name a resource or a schedule.
    ///
    /// # Errors
    ///
    /// [`InvalidOwnerFields`] when both or neither is set, or the text is no
    /// resource or schedule name.
    pub fn from_fields(
        resource: Option<&str>,
        schedule: Option<&str>,
    ) -> Result<Self, InvalidOwnerFields> {
        match (resource, schedule) {
            (Some(text), None) => GaugeKind::from_name(text)
                .map(Self::Gauge)
                .ok_or_else(|| InvalidOwnerFields::UnknownResource(text.to_owned())),
            (None, Some(text)) => ScheduleName::new(text)
                .map(Self::Schedule)
                .map_err(InvalidOwnerFields::BadSchedule),
            (Some(_), Some(_)) => Err(InvalidOwnerFields::Both),
            (None, None) => Err(InvalidOwnerFields::Neither),
        }
    }

    /// The resource, when the owner is one.
    pub const fn gauge(&self) -> Option<GaugeKind> {
        match self {
            Self::Gauge(kind) => Some(*kind),
            Self::Schedule(_) => None,
        }
    }

    /// The schedule, when the owner is one.
    pub const fn schedule(&self) -> Option<&ScheduleName> {
        match self {
            Self::Gauge(_) => None,
            Self::Schedule(name) => Some(name),
        }
    }
}

impl From<GaugeKind> for ReactionOwner {
    fn from(kind: GaugeKind) -> Self {
        Self::Gauge(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule(name: &str) -> ReactionOwner {
        ReactionOwner::Schedule(ScheduleName::new(name).unwrap())
    }

    #[test]
    fn a_resource_keeps_the_name_it_always_had_and_a_schedule_has_a_prefix() {
        let cases = [
            (ReactionOwner::Gauge(GaugeKind::DiskFree), "disk"),
            (ReactionOwner::Gauge(GaugeKind::MemoryAvailable), "memory"),
            (ReactionOwner::Gauge(GaugeKind::SwapUsed), "swap"),
            (schedule("free-disk"), "schedule:free-disk"),
        ];
        for (owner, name) in cases {
            assert_eq!(owner.name(), name);
        }
    }

    #[test]
    fn the_fields_of_an_owner_read_back_and_name_exactly_one_of_the_two() {
        for owner in [
            ReactionOwner::Gauge(GaugeKind::DiskFree),
            ReactionOwner::Gauge(GaugeKind::SwapUsed),
            schedule("free-disk"),
        ] {
            let fields = owner.to_fields();
            assert!(fields.resource.is_some() != fields.schedule.is_some());
            assert_eq!(
                ReactionOwner::from_fields(fields.resource.as_deref(), fields.schedule.as_deref()),
                Ok(owner)
            );
        }
    }

    #[test]
    fn fields_that_are_no_owner_are_refused() {
        use InvalidOwnerFields::{BadSchedule, Both, Neither, UnknownResource};
        assert_eq!(ReactionOwner::from_fields(None, None), Err(Neither));
        assert_eq!(
            ReactionOwner::from_fields(Some("disk"), Some("a")),
            Err(Both)
        );
        assert_eq!(
            ReactionOwner::from_fields(Some("cpu"), None),
            Err(UnknownResource("cpu".into()))
        );
        for text in ["", "a:b", "a/b"] {
            assert!(matches!(
                ReactionOwner::from_fields(None, Some(text)),
                Err(BadSchedule(_))
            ));
        }
    }

    #[test]
    fn an_owner_says_which_of_the_two_it_is() {
        let gauge = ReactionOwner::Gauge(GaugeKind::SwapUsed);
        assert_eq!(gauge.gauge(), Some(GaugeKind::SwapUsed));
        assert_eq!(gauge.schedule(), None);
        let owner = schedule("nightly");
        assert_eq!(owner.gauge(), None);
        assert_eq!(owner.schedule().map(ScheduleName::as_str), Some("nightly"));
    }
}
