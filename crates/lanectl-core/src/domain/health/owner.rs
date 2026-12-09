//! Who a reaction answers: one level of a watched resource, or a schedule
//! (rules R-S6 and R-L7).
//!
//! ```text
//!   ReactionOwner::Gauge(Alarm)           "disk" | "disk critical" | "disk:data" | "memory" | "swap critical" ...
//!   ReactionOwner::Schedule(ScheduleName) "schedule:<name>"
//!
//!   ReactionOrder::owner() ──> ReactionOwner ──> the events ReactionRan, ReactionSkipped,
//!                                                ReactionAbandoned and ReactionTimedOut carry it
//!
//!   to_fields / from_fields:   resource     the gauge's name        (an alarm's)
//!                              level        the level's name, only when it is not the first
//!                              schedule     the schedule's name     (a schedule's)
//! ```
//!
//! # Invariants
//!
//! - The name an owner is shown by is made by [`ReactionOwner::name`]. A
//!   gauge's name is [`Alarm::name`], so the text of an alert's events for the
//!   first level is what it was before levels and added disks existed.
//! - What a store keeps is made by [`ReactionOwner::to_fields`] and read back
//!   by [`ReactionOwner::from_fields`], the one pair that says which of the
//!   fields (`resource` and `level`, or `schedule`) applies; a store never sets
//!   both a resource and a schedule and never neither, and never sets a
//!   `level` without a resource. The first level is not written, so a row made
//!   before levels existed is read as the first level, and what is written for
//!   the first level is what was written then.
//! - A schedule's name holds no `:`, so no schedule can be named like a
//!   resource, and the prefix is told from the name.
//! - [`ReactionOwner::alarm`] and [`ReactionOwner::schedule`] only say which
//!   of the two it is; nothing is decided from them that the owner's own
//!   functions do not already decide.

use thiserror::Error;

use super::gauge_id::{Alarm, InvalidAlarmFields};
use super::schedule::{InvalidScheduleName, ScheduleName};

/// The text before a schedule's name in the name of its owner.
const SCHEDULE_PREFIX: &str = "schedule:";

/// The fields a store keeps an owner in. The names of the fields, `resource`,
/// `level` and `schedule`, are the names of these three.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerFields {
    /// The resource's name, for an owner that is one.
    pub resource: Option<String>,
    /// The level's name, for an owner that is a resource's alarm of a level
    /// that is not the first.
    pub level: Option<String>,
    /// The schedule's name, for an owner that is one.
    pub schedule: Option<String>,
}

/// Why stored fields are no owner.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidOwnerFields {
    /// Both a resource and a schedule were set.
    #[error("both a resource and a schedule are set")]
    Both,
    /// Neither was set.
    #[error("neither a resource nor a schedule is set")]
    Neither,
    /// A level was set for a schedule.
    #[error("a level is set for a schedule")]
    LevelWithSchedule,
    /// A level was set and no resource.
    #[error("a level is set without a resource")]
    LevelWithoutResource,
    /// The resource is not one that is watched.
    #[error("{0:?} is not a resource")]
    UnknownResource(String),
    /// The level is not one that a rule has.
    #[error("{0:?} is not a level")]
    UnknownLevel(String),
    /// The schedule's name is refused.
    #[error("not a schedule name")]
    BadSchedule(#[source] InvalidScheduleName),
}

/// Who an order, and the events that come of it, answer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum ReactionOwner {
    /// The shortage of one level of a resource.
    Gauge(Alarm),
    /// A schedule that fell due.
    Schedule(ScheduleName),
}

impl ReactionOwner {
    /// The name, as the record and the output spell it: the alarm's name, or
    /// `schedule:` and the schedule's.
    pub fn name(&self) -> String {
        match self {
            Self::Gauge(alarm) => alarm.name(),
            Self::Schedule(name) => format!("{SCHEDULE_PREFIX}{name}"),
        }
    }

    /// The fields a store keeps an owner in: a resource, with a level when it
    /// is not the first, or a schedule.
    pub fn to_fields(&self) -> OwnerFields {
        match self {
            Self::Gauge(alarm) => {
                let fields = alarm.to_fields();
                OwnerFields {
                    resource: Some(fields.resource),
                    level: fields.level,
                    schedule: None,
                }
            }
            Self::Schedule(name) => OwnerFields {
                resource: None,
                level: None,
                schedule: Some(name.as_str().to_owned()),
            },
        }
    }

    /// The owner stored fields say: exactly one of a resource and a schedule
    /// must be set, a level only with a resource, and the text must name a
    /// resource, a level or a schedule.
    ///
    /// # Errors
    ///
    /// [`InvalidOwnerFields`] when both or neither of a resource and a schedule
    /// is set, a level is set for a schedule or without a resource, or a text
    /// is no resource, level or schedule name.
    pub fn from_fields(
        resource: Option<&str>,
        level: Option<&str>,
        schedule: Option<&str>,
    ) -> Result<Self, InvalidOwnerFields> {
        match (resource, schedule) {
            (Some(text), None) => {
                Alarm::from_fields(text, level)
                    .map(Self::Gauge)
                    .map_err(|error| match error {
                        InvalidAlarmFields::Gauge(_) => {
                            InvalidOwnerFields::UnknownResource(text.to_owned())
                        }
                        InvalidAlarmFields::Level(level) => InvalidOwnerFields::UnknownLevel(level),
                    })
            }
            (None, Some(_)) if level.is_some() => Err(InvalidOwnerFields::LevelWithSchedule),
            (None, Some(text)) => ScheduleName::new(text)
                .map(Self::Schedule)
                .map_err(InvalidOwnerFields::BadSchedule),
            (Some(_), Some(_)) => Err(InvalidOwnerFields::Both),
            (None, None) if level.is_some() => Err(InvalidOwnerFields::LevelWithoutResource),
            (None, None) => Err(InvalidOwnerFields::Neither),
        }
    }

    /// The alarm, when the owner is a resource's.
    pub const fn alarm(&self) -> Option<&Alarm> {
        match self {
            Self::Gauge(alarm) => Some(alarm),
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

impl From<Alarm> for ReactionOwner {
    fn from(alarm: Alarm) -> Self {
        Self::Gauge(alarm)
    }
}

#[cfg(test)]
mod tests {
    use super::super::gauge_id::{DiskName, DiskSlot, GaugeId, Level};
    use super::*;

    fn schedule(name: &str) -> ReactionOwner {
        ReactionOwner::Schedule(ScheduleName::new(name).unwrap())
    }

    fn gauge(gauge: GaugeId, level: Level) -> ReactionOwner {
        ReactionOwner::Gauge(Alarm { gauge, level })
    }

    fn disk() -> GaugeId {
        GaugeId::Disk(DiskSlot::Main)
    }

    fn data() -> GaugeId {
        GaugeId::Disk(DiskSlot::Named(DiskName::new("data").unwrap()))
    }

    #[test]
    fn a_resource_keeps_the_name_it_always_had_and_a_schedule_has_a_prefix() {
        let cases = [
            (gauge(disk(), Level::Warning), "disk"),
            (gauge(GaugeId::Memory, Level::Warning), "memory"),
            (gauge(GaugeId::Swap, Level::Warning), "swap"),
            (gauge(disk(), Level::Critical), "disk critical"),
            (gauge(data(), Level::Warning), "disk:data"),
            (gauge(data(), Level::Critical), "disk:data critical"),
            (schedule("free-disk"), "schedule:free-disk"),
        ];
        for (owner, name) in cases {
            assert_eq!(owner.name(), name);
        }
    }

    #[test]
    fn the_fields_of_an_owner_read_back_and_name_exactly_one_of_the_two() {
        for owner in [
            gauge(disk(), Level::Warning),
            gauge(disk(), Level::Critical),
            gauge(data(), Level::Warning),
            gauge(data(), Level::Critical),
            gauge(GaugeId::Swap, Level::Warning),
            gauge(GaugeId::Memory, Level::Critical),
            schedule("free-disk"),
        ] {
            let fields = owner.to_fields();
            assert!(fields.resource.is_some() != fields.schedule.is_some());
            assert_eq!(
                ReactionOwner::from_fields(
                    fields.resource.as_deref(),
                    fields.level.as_deref(),
                    fields.schedule.as_deref()
                ),
                Ok(owner)
            );
        }
    }

    #[test]
    fn the_first_level_is_not_written_and_a_later_one_is() {
        let first = gauge(disk(), Level::Warning).to_fields();
        assert_eq!(first.resource.as_deref(), Some("disk"));
        assert_eq!(first.level, None);
        let second = gauge(data(), Level::Critical).to_fields();
        assert_eq!(second.resource.as_deref(), Some("disk:data"));
        assert_eq!(second.level.as_deref(), Some("critical"));
        assert_eq!(schedule("a").to_fields().level, None);
        // A row that has no level is the first level.
        assert_eq!(
            ReactionOwner::from_fields(Some("swap"), None, None),
            Ok(gauge(GaugeId::Swap, Level::Warning))
        );
    }

    #[test]
    fn fields_that_are_no_owner_are_refused() {
        use InvalidOwnerFields::{
            BadSchedule, Both, LevelWithSchedule, LevelWithoutResource, Neither, UnknownLevel,
            UnknownResource,
        };
        assert_eq!(ReactionOwner::from_fields(None, None, None), Err(Neither));
        assert_eq!(
            ReactionOwner::from_fields(Some("disk"), None, Some("a")),
            Err(Both)
        );
        assert_eq!(
            ReactionOwner::from_fields(Some("cpu"), None, None),
            Err(UnknownResource("cpu".into()))
        );
        assert_eq!(
            ReactionOwner::from_fields(Some("disk:a/b"), None, None),
            Err(UnknownResource("disk:a/b".into()))
        );
        assert_eq!(
            ReactionOwner::from_fields(Some("disk"), Some("severe"), None),
            Err(UnknownLevel("severe".into()))
        );
        assert_eq!(
            ReactionOwner::from_fields(None, Some("critical"), Some("a")),
            Err(LevelWithSchedule)
        );
        assert_eq!(
            ReactionOwner::from_fields(None, Some("critical"), None),
            Err(LevelWithoutResource)
        );
        for text in ["", "a:b", "a/b"] {
            assert!(matches!(
                ReactionOwner::from_fields(None, None, Some(text)),
                Err(BadSchedule(_))
            ));
        }
    }

    #[test]
    fn an_owner_says_which_of_the_two_it_is() {
        let owner = gauge(GaugeId::Swap, Level::Critical);
        assert_eq!(
            owner.alarm(),
            Some(&Alarm {
                gauge: GaugeId::Swap,
                level: Level::Critical
            })
        );
        assert_eq!(owner.schedule(), None);
        let owner = schedule("nightly");
        assert_eq!(owner.alarm(), None);
        assert_eq!(owner.schedule().map(ScheduleName::as_str), Some("nightly"));
    }
}
